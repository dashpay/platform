//! Spend context, note reservation, spend planning, protocol-version dispatch checks,
//! and recorded-anchor extraction for shielded note spends.

use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;

use dash_sdk::Sdk;
use dpp::fee::Credits;
use dpp::shielded::builder::{OrchardProver, SpendableNote};
use dpp::shielded::SerializedAction;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::{Anchor, ExtractedNoteCommitment, Note};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use super::super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use super::super::activity_recorder::LiveEntryParams;
use super::super::anchor_cache::{fetch_recorded_anchor_set, RecordedAnchorCache};
use super::super::keys::{AccountViewingKeys, OrchardKeySet};
use super::super::note_selection::{
    ensure_allowed_denomination, ensure_plan_holds, ensure_positive_amount,
    ensure_spend_kind_active, ensure_withdrawal_amount_in_range,
    plan_spend as plan_spend_from_notes, select_notes_for_denomination, select_notes_with_fee,
    ShieldedFeeKind, ShieldedSpendAmount, ShieldedSpendKind, ShieldedSpendPlan, SPEND_MIN_ACTIONS,
};
use super::super::store::{ShieldedNote, ShieldedStore, SpendContext, SubwalletId};
use super::redrive::{settle_failed_spend, PendingSpend, SpendFailure, SpendResultWait};
use super::{
    confirm_unless_proved_failed, deserialize_note, queue_shielded_changeset,
    record_activity_status, record_pending_activity, ActivityRef,
};
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

const MAX_ANCHOR_PROBE_DEPTH: usize = 100;

/// Shared execution context bundling the common arguments for shielded spend-out operations.
pub(super) struct SpendCtx<'a, S: ShieldedStore, P: OrchardProver> {
    pub(super) sdk: &'a Arc<Sdk>,
    pub(super) store: &'a Arc<RwLock<S>>,
    pub(super) anchor_cache: Option<&'a RecordedAnchorCache>,
    pub(super) persister: Option<&'a WalletPersister>,
    pub(super) wallet_id: WalletId,
    pub(super) keys: &'a OrchardKeySet,
    pub(super) account: u32,
    pub(super) prover: &'a P,
}

impl<'a, S: ShieldedStore, P: OrchardProver> SpendCtx<'a, S, P> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        sdk: &'a Arc<Sdk>,
        store: &'a Arc<RwLock<S>>,
        anchor_cache: Option<&'a RecordedAnchorCache>,
        persister: Option<&'a WalletPersister>,
        wallet_id: WalletId,
        keys: &'a OrchardKeySet,
        account: u32,
        prover: &'a P,
    ) -> Self {
        Self {
            sdk,
            store,
            anchor_cache,
            persister,
            wallet_id,
            keys,
            account,
            prover,
        }
    }

    pub(super) fn subwallet_id(&self) -> SubwalletId {
        SubwalletId::new(self.wallet_id, self.account)
    }
    pub(super) fn viewing_keys(&self) -> AccountViewingKeys {
        self.keys.viewing_keys()
    }
    pub(super) fn activity_ref(&self) -> ActivityRef<'a, S> {
        ActivityRef::new(
            self.store,
            self.persister,
            self.wallet_id,
            self.subwallet_id(),
        )
    }

    pub(super) fn pending_spend<'b>(
        &'b self,
        pending_entry: &'b Option<ShieldedActivityEntry>,
        anchor: [u8; 32],
        anchor_height: u64,
        notes: &'b [ShieldedNote],
    ) -> PendingSpend<'b, S> {
        PendingSpend {
            store: self.store,
            id: self.subwallet_id(),
            pending_entry,
            anchor,
            anchor_height,
            notes,
        }
    }

    pub(super) async fn extract_spends(
        &self,
        notes: &[ShieldedNote],
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError> {
        let cache = self
            .anchor_cache
            .and_then(|c| c.for_sdk(self.sdk))
            .filter(|c| expected_plan.is_none() && c.can_reuse());
        match cache {
            Some(_) if notes.is_empty() => Err(no_notes_err()),
            Some(c) => {
                select_spends_with_anchor_cache(self.store, c, notes, || async {
                    Ok(fetch_recorded_anchor_set(self.sdk).await?)
                })
                .await
            }
            None => extract_spends_and_recorded_anchor(self.sdk, self.store, notes).await,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn record_out(
        &self,
        views: &AccountViewingKeys,
        kind: ShieldedActivityKind,
        direction: ShieldedDirection,
        amount: u64,
        fee: Credits,
        counterparty: Option<Vec<u8>>,
        memo: Option<Vec<u8>>,
        actions: &[SerializedAction],
        spent_notes: &[ShieldedNote],
    ) -> Option<ShieldedActivityEntry> {
        let params = LiveEntryParams {
            kind,
            direction,
            amount,
            fee: Some(fee),
            counterparty,
            memo,
            actions,
            spent_notes,
        };
        record_pending_activity(self.activity_ref(), views, params).await
    }

    /// Invalidate cached anchors on error and settle either a proved/affected-state success or failure.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn settle_result<T>(
        &self,
        result: Result<T, SpendFailure>,
        wait: SpendResultWait,
        entry: &Option<ShieldedActivityEntry>,
        notes: &[ShieldedNote],
        mut reservation: NoteReservation<S>,
        operation: &'static str,
        label: &str,
    ) -> Result<T, PlatformWalletError> {
        if result.is_err() {
            if let Some(cache) = self.anchor_cache.and_then(|c| c.for_sdk(self.sdk)) {
                cache.invalidate();
            }
        }
        let val = match result {
            Ok(v) => v,
            Err(f) => {
                return Err(settle_failed_spend(
                    self.activity_ref(),
                    entry,
                    reservation,
                    operation,
                    f,
                )
                .await)
            }
        };
        reservation.hand_over();
        let id = self.subwallet_id();
        match wait {
            SpendResultWait::ExecutionProved => {
                record_activity_status(
                    self.activity_ref(),
                    entry,
                    ShieldedActivityStatus::Confirmed,
                    None,
                )
                .await;
                if let Err(e) =
                    mark_notes_spent(self.store, self.persister, self.wallet_id, id, notes).await
                {
                    warn!(account = self.account, error = %e, "{label} succeeded; spent-state heals on sync");
                }
            }
            SpendResultWait::AffectedState => {
                settle_affected_state_spend(
                    self.store,
                    self.persister,
                    self.wallet_id,
                    id,
                    entry,
                    notes,
                    operation,
                )
                .await?;
            }
        }
        Ok(val)
    }
}

fn no_notes_err() -> PlatformWalletError {
    PlatformWalletError::ShieldedBuildError(
        "no spendable notes selected — anchor undefined".to_string(),
    )
}

async fn select_spends_with_anchor_cache<S, F, Fut>(
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    notes: &[ShieldedNote],
    fetch: F,
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError>
where
    S: ShieldedStore,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(HashSet<[u8; 32]>, u64), PlatformWalletError>>,
{
    let size_before = match store.try_read() {
        Ok(guard) => match guard.tree_size() {
            Ok(size) => {
                if let Some((rec, h)) = anchor_cache.get(size) {
                    match select_recorded_spends(&*guard, notes, &rec) {
                        Err(PlatformWalletError::ShieldedNoRecordedAnchor(_)) => {
                            debug!(tree_size = size, "cached anchor set misses; refetching");
                        }
                        selected => return selected.map(|(s, a)| (s, a, h)),
                    }
                }
                Some(size)
            }
            Err(e) => {
                debug!(error = %e, "tree_size unavailable; skipping recorded-anchor cache");
                None
            }
        },
        Err(_) => None,
    };

    let started = anchor_cache.stamp();
    let (recorded, height) = fetch().await?;
    let recorded = Arc::new(recorded);
    if let Some(size) = size_before {
        anchor_cache.insert(Arc::clone(&recorded), started, size, height);
    }
    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded).map(|(s, a)| (s, a, height))
}

pub(super) async fn extract_spends_and_recorded_anchor<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    notes: &[ShieldedNote],
) -> Result<(Vec<SpendableNote>, Anchor, u64), PlatformWalletError> {
    if notes.is_empty() {
        return Err(no_notes_err());
    }
    let (recorded, height) = fetch_recorded_anchor_set(sdk).await?;
    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded).map(|(s, a)| (s, a, height))
}

/// Pick the shallowest checkpoint depth whose tree root is in `recorded` and witness every note.
pub(super) fn select_recorded_spends<S: ShieldedStore>(
    store: &S,
    notes: &[ShieldedNote],
    recorded: &HashSet<[u8; 32]>,
) -> Result<(Vec<SpendableNote>, Anchor), PlatformWalletError> {
    let prepared: Vec<(u64, Note, ExtractedNoteCommitment)> = notes
        .iter()
        .map(|n| {
            let note = deserialize_note(&n.note_data).ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "Failed to deserialize note at position {}",
                    n.position
                ))
            })?;
            let cmx = ExtractedNoteCommitment::from_bytes(&n.cmx)
                .into_option()
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "invalid stored cmx for note at position {}",
                        n.position
                    ))
                })?;
            Ok((n.position, note, cmx))
        })
        .collect::<Result<_, PlatformWalletError>>()?;

    let build_at_depth = |depth: usize, strict: bool| {
        let mut spends = Vec::with_capacity(prepared.len());
        let mut anchor: Option<Anchor> = None;
        for (pos, note, cmx) in &prepared {
            let path = match store.witness_at_depth(*pos, depth) {
                Ok(Some(p)) => p,
                Ok(None) if strict => {
                    return Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(format!(
                        "no checkpoint of the commitment tree covers the note at position {pos} yet; \
                         try again after the next shielded sync, which checkpoints the tree"
                    )));
                }
                Err(e) if strict => {
                    return Err(PlatformWalletError::ShieldedStoreError(format!(
                        "witness for the note at position {pos}: {e}"
                    )));
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    warn!(position = *pos, depth, error = %e, "anchor probe: skipping depth");
                    return Ok(None);
                }
            };
            let root = path.root(*cmx);
            match &anchor {
                None => anchor = Some(root),
                Some(prev) if prev.to_bytes() != root.to_bytes() => {
                    return Err(PlatformWalletError::ShieldedBuildError(format!(
                        "witness anchor mismatch across selected notes (position {pos})"
                    )));
                }
                _ => {}
            }
            spends.push(SpendableNote {
                note: *note,
                merkle_path: path,
            });
        }
        Ok(Some((spends, anchor.ok_or_else(no_notes_err)?)))
    };

    let (spends, anchor) = build_at_depth(0, true)?.ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(
            "depth-0 witness probe returned no witness for a selected note".to_string(),
        )
    })?;
    if recorded.contains(&anchor.to_bytes()) {
        return Ok((spends, anchor));
    }
    for depth in 1..MAX_ANCHOR_PROBE_DEPTH {
        match build_at_depth(depth, false)? {
            Some((s, a)) if recorded.contains(&a.to_bytes()) => return Ok((s, a)),
            Some(_) => continue,
            None => break,
        }
    }
    Err(PlatformWalletError::ShieldedNoRecordedAnchor(
        "no recorded anchor covers the selected notes; wait for the next shielded sync".to_string(),
    ))
}

/// Mark `notes` spent for `id` and queue both the stored spent notes and their nullifiers
/// under a downgraded read guard so concurrent syncs or clears cannot overtake the round.
pub(in crate::wallet::shielded) async fn mark_notes_spent<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<(), PlatformWalletError> {
    let mut changeset = ShieldedChangeSet::default();
    let mut store = store.write().await;
    for note in notes {
        let marked = store
            .mark_spent(id, &note.nullifier)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        if marked {
            if let Ok(Some(stored)) = store.get_note(id, &note.nullifier) {
                changeset.record_note(id, stored);
            }
            changeset.record_nullifier_spent(id, note.nullifier);
        }
    }
    let _round_guard = store.downgrade();
    queue_shielded_changeset(persister, wallet_id, changeset);
    Ok(())
}

/// Select unspent notes and reserve them atomically under a single store write lock.
pub(super) async fn reserve_unspent_notes<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    kind: ShieldedSpendKind,
    expected_plan: Option<&[u8; 32]>,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    ensure_verified_network_version_supported(sdk)?;
    ensure_positive_amount(amount)?;
    ensure_spend_kind_active(kind, platform_version)?;
    if let ShieldedSpendKind::Withdrawal { core_fee_per_byte } = kind {
        ensure_withdrawal_amount_in_range(amount, core_fee_per_byte, platform_version)?;
    }
    let plan = expected_plan.map(|d| (kind, d));
    reserve_notes_matching(
        Some(sdk),
        store,
        id,
        amount,
        SPEND_MIN_ACTIONS,
        kind.fee_kind(),
        plan,
        usize::MAX,
        platform_version,
    )
    .await
}

fn unsupported_network_err(network: u32) -> PlatformWalletError {
    PlatformWalletError::NetworkProtocolVersionUnsupported {
        network,
        latest_supported: PlatformVersion::latest().protocol_version,
    }
}

fn ensure_verified_network_version_supported(sdk: &Arc<Sdk>) -> Result<(), PlatformWalletError> {
    match sdk.protocol_version_info().verified_version {
        Some(n) if PlatformVersion::get(n).is_err() => Err(unsupported_network_err(n)),
        _ => Ok(()),
    }
}

/// Refuse a spend if the protocol version applied by the network moved away from `platform_version`.
pub(super) fn ensure_version_unchanged(
    sdk: &Arc<Sdk>,
    platform_version: &PlatformVersion,
    expected_plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    let captured = platform_version.protocol_version;
    if network_applies_version(sdk, captured) {
        return Ok(());
    }
    let applied = match sdk.protocol_version_info().verified_version {
        Some(n) => PlatformVersion::get(n).map_err(|_| unsupported_network_err(n))?,
        None => sdk.version(),
    };
    Err(match expected_plan {
        Some(_) => PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None,
        },
        None => PlatformWalletError::ShieldedBuildError(format!(
            "the protocol version moved from {captured} to {} while the spend was prepared",
            applied.protocol_version
        )),
    })
}

fn network_applies_version(sdk: &Arc<Sdk>, captured: u32) -> bool {
    sdk.version().protocol_version == captured
        && !matches!(sdk.protocol_version_info().verified_version, Some(n) if n != captured)
}

/// Whether the saved `SpendContext` of a pending spend still matches the SDK's active version and fee.
pub(super) fn recovery_context_holds(
    sdk: &Arc<Sdk>,
    context: &SpendContext,
    note_count: usize,
) -> bool {
    let actions = note_count.max(SPEND_MIN_ACTIONS);
    network_applies_version(sdk, context.operation_version)
        && !matches!(context.network_version, Some(n) if n != context.operation_version)
        && context
            .fee_kind
            .compute(actions, sdk.version())
            .is_ok_and(|fee| fee == context.planned_fee)
}

fn ensure_plan_version_matches_network(
    sdk: &Arc<Sdk>,
    captured: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let v = captured.protocol_version;
    let net = sdk
        .protocol_version_info()
        .verified_version
        .filter(|n| *n != v)
        .or_else(|| (sdk.version().protocol_version != v).then(|| sdk.version().protocol_version));
    match net {
        Some(n) if PlatformVersion::get(n).is_err() => Err(unsupported_network_err(n)),
        Some(n) => Err(PlatformWalletError::ShieldedBuildError(format!(
            "the SDK builds at protocol version {v} but the network runs {n}, \
             so a spend would be priced at a version the network does not apply"
        ))),
        None => Ok(()),
    }
}

fn ensure_built_fee(
    built: Credits,
    selected: Credits,
    applied: Credits,
    plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    if built == selected && applied == selected {
        return Ok(());
    }
    Err(match plan {
        Some(_) => PlatformWalletError::ShieldedPlanChanged { fresh_selection: None },
        None => PlatformWalletError::ShieldedBuildError(format!(
            "the built fee {built} and the fee the network applies {applied} are not the selected fee {selected}"
        )),
    })
}

/// Version and fee invariant re-verified immediately before every dispatch of a built spend.
pub(super) struct DispatchCheck<'a> {
    pub(super) sdk: &'a Arc<Sdk>,
    pub(super) platform_version: &'a PlatformVersion,
    pub(super) fee_kind: ShieldedFeeKind,
    pub(super) note_count: usize,
    pub(super) selected_fee: Credits,
    pub(super) built_fee: Credits,
    pub(super) expected_plan: Option<&'a [u8; 32]>,
}

impl DispatchCheck<'_> {
    pub(super) fn spend_context(&self) -> SpendContext {
        SpendContext {
            operation_version: self.platform_version.protocol_version,
            network_version: self.sdk.protocol_version_info().verified_version,
            fee_kind: self.fee_kind,
            planned_fee: self.selected_fee,
        }
    }

    pub(super) fn ensure_holds(&self) -> Result<(), PlatformWalletError> {
        ensure_version_unchanged(self.sdk, self.platform_version, self.expected_plan)?;
        let applied = self
            .fee_kind
            .compute(self.note_count.max(SPEND_MIN_ACTIONS), self.sdk.version())
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        ensure_built_fee(
            self.built_fee,
            self.selected_fee,
            applied,
            self.expected_plan,
        )
    }
}

/// Plan a `kind` spend of `amount` from `account`'s notes without reserving any notes.
pub async fn plan_spend<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    account: u32,
    kind: ShieldedSpendKind,
    amount: ShieldedSpendAmount,
) -> Result<ShieldedSpendPlan, PlatformWalletError> {
    let version = sdk.version();
    ensure_plan_version_matches_network(sdk, version)?;
    let id = SubwalletId::new(wallet_id, account);
    let unspent = store
        .read()
        .await
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    ensure_plan_version_matches_network(sdk, version)?;
    plan_spend_from_notes(&unspent, kind, amount, version)
}

pub(super) async fn reserve_notes_covering_at_most<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    reserve_notes_matching(
        None,
        store,
        id,
        amount,
        outputs,
        fee_kind,
        None,
        max_notes,
        platform_version,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn reserve_notes_matching<S: ShieldedStore>(
    network_gate: Option<&Arc<Sdk>>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: ShieldedFeeKind,
    expected_plan: Option<(ShieldedSpendKind, &[u8; 32])>,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    let mut guard = store.write().await;
    if let Some(sdk) = network_gate {
        match expected_plan {
            Some((_, d)) => ensure_version_unchanged(sdk, platform_version, Some(d))?,
            None => ensure_verified_network_version_supported(sdk)?,
        }
    }
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let sel = match select_notes_with_fee(&unspent, amount, outputs, fee_kind, platform_version) {
        Err(
            PlatformWalletError::ShieldedNoUnspentNotes
            | PlatformWalletError::ShieldedInsufficientBalance { .. }
            | PlatformWalletError::ShieldedSpendTooManyNotes { .. },
        ) if expected_plan.is_some() => {
            return Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None,
            })
        }
        other => other?,
    };
    if let Some((kind, expected)) = expected_plan {
        ensure_plan_holds(expected, kind, amount, sel.2, &sel.0, platform_version)?;
    }
    let (selected, total, exact_fee) =
        (sel.0.into_iter().cloned().collect::<Vec<_>>(), sel.1, sel.2);
    if selected.len() > max_notes {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: selected.len(),
            max_notes,
        });
    }
    let res = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total, exact_fee, res))
}

/// Mark `notes` pending under an already-held store write lock and return their RAII guard.
pub(in crate::wallet::shielded) fn mark_notes_pending<S: ShieldedStore>(
    locked: &mut S,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> Result<NoteReservation<S>, PlatformWalletError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let reservation = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
    let mut marked = Vec::with_capacity(notes.len());
    for note in notes {
        if let Err(e) = locked.mark_pending_by(id, &note.nullifier, reservation) {
            release_reserved_notes(locked, id, &marked, reservation);
            return Err(PlatformWalletError::ShieldedStoreError(e.to_string()));
        }
        marked.push(note.nullifier);
    }
    Ok(NoteReservation {
        store: Arc::clone(store),
        id,
        nullifiers: marked,
        reservation,
        handed_over: false,
    })
}

/// RAII guard for notes reserved by an in-flight spend; releases them on drop unless handed over.
pub(in crate::wallet::shielded) struct NoteReservation<S: ShieldedStore> {
    store: Arc<RwLock<S>>,
    id: SubwalletId,
    nullifiers: Vec<[u8; 32]>,
    reservation: u64,
    pub(super) handed_over: bool,
}

impl<S: ShieldedStore> NoteReservation<S> {
    pub(in crate::wallet::shielded) fn hand_over(&mut self) {
        self.handed_over = true;
    }
    pub(in crate::wallet::shielded) fn reclaim(&mut self) {
        self.handed_over = false;
    }

    pub(in crate::wallet::shielded) async fn retire_undelivered(
        mut self,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> bool {
        self.handed_over = true;
        let mut store = self.store.write().await;
        match store.retire_undelivered_spend(self.id, activity_id, commitments) {
            Ok(true) => {
                release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
                self.nullifiers.clear();
                true
            }
            Ok(false) => false,
            Err(e) => {
                warn!(error = %e, "retire_undelivered_spend failed; keeping notes");
                false
            }
        }
    }

    pub(in crate::wallet::shielded) async fn cancel(mut self) {
        self.handed_over = false;
        let mut store = self.store.write().await;
        release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
        self.nullifiers.clear();
    }
}

impl<S: ShieldedStore> Drop for NoteReservation<S> {
    fn drop(&mut self) {
        if self.handed_over || self.nullifiers.is_empty() {
            return;
        }
        let (id, res, nfs) = (
            self.id,
            self.reservation,
            std::mem::take(&mut self.nullifiers),
        );
        if let Ok(mut store) = self.store.try_write() {
            release_reserved_notes(&mut *store, id, &nfs, res);
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            warn!("dropped spend outside runtime; notes stay until restart");
            return;
        };
        let store = Arc::clone(&self.store);
        rt.spawn(async move { release_reserved_notes(&mut *store.write().await, id, &nfs, res) });
    }
}

fn release_reserved_notes<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    nfs: &[[u8; 32]],
    res: u64,
) {
    for nf in nfs {
        if let Err(e) = store.clear_pending_reserved_by(id, nf, res) {
            warn!(error = %e, "releasing dropped spend note failed; next sync reconciles");
        }
    }
}

pub(super) async fn reserve_unspent_notes_for_denomination<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    denomination: u64,
    min_actions: usize,
    num_keys: usize,
) -> Result<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>), PlatformWalletError> {
    ensure_allowed_denomination(denomination, sdk.version())?;
    let mut guard = store.write().await;
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    let (sel, total, fee) = select_notes_for_denomination(
        &unspent,
        denomination,
        min_actions,
        num_keys,
        sdk.version(),
    )?;
    let owned: Vec<ShieldedNote> = sel.into_iter().cloned().collect();
    let res = mark_notes_pending(&mut *guard, store, id, &owned)?;
    Ok((owned, total, fee, res))
}

/// Settle an affected-state note spend (types 22 and 29): always mark the proven-spent
/// nullifiers spent, and confirm the row unless already proved `Failed`.
pub(in crate::wallet::shielded) async fn settle_affected_state_spend<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    selected_notes: &[ShieldedNote],
    operation: &'static str,
) -> Result<(), PlatformWalletError> {
    let t = ActivityRef::new(store, persister, wallet_id, id);
    let failed = confirm_unless_proved_failed(t, pending_entry).await;
    if let Err(e) = mark_notes_spent(store, persister, wallet_id, id, selected_notes).await {
        warn!(account = id.account_index, operation, error = %e, "spent-state update failed; heals on sync");
    }
    if failed {
        warn!(
            account = id.account_index,
            operation, "result arrived for already-failed spend"
        );
        return Err(PlatformWalletError::ShieldedSpendNotExecuted { operation });
    }
    Ok(())
}

/// Attach `anchor`, `anchor_height`, and `pending_entry.id` to each selected note's reservation.
pub(super) async fn arm_pending_release<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    anchor: [u8; 32],
    anchor_height: u64,
    pending_entry: &Option<ShieldedActivityEntry>,
    notes: &[ShieldedNote],
) -> Result<bool, PlatformWalletError> {
    let Some(entry) = pending_entry else {
        return Ok(false);
    };
    let mut store = store.write().await;
    for note in notes {
        store.set_pending_spend(id, &note.nullifier, anchor, entry.id, Some(anchor_height)).map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!(
                "the spend's note reservation could not carry its anchor, so it is not broadcast: {e}"
            ))
        })?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use dash_sdk::dapi_grpc::platform::v0::get_shielded_anchors_request::{
        self, GetShieldedAnchorsRequestV0,
    };
    use dash_sdk::dapi_grpc::platform::v0::GetShieldedAnchorsRequest;
    use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
    use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};
    use dash_sdk::SdkBuilder;
    use dashcore::Network;
    use dpp::address_funds::PlatformAddress;
    use dpp::prelude::Identifier;
    use dpp::shielded::compute_minimum_shielded_fee;
    use dpp::version::PlatformVersion as Pv;
    use grovedb_commitment_tree::ProvingKey;
    use tempfile::TempDir;
    use tokio::sync::OwnedRwLockWriteGuard;

    use super::*;
    use crate::error::PlatformWalletError as E;
    use crate::wallet::shielded::anchor_cache::FetchStamp;
    use crate::wallet::shielded::file_store::FileBackedShieldedStore;
    use crate::wallet::shielded::note_selection::{
        ShieldedSpendAmount as Amt, ShieldedSpendKind as Kind,
    };
    use crate::wallet::shielded::operations::test_helpers::{
        credit_note, mem_store_with, redrives, sdk_at, td, unspent_len,
    };
    use crate::wallet::shielded::operations::{
        identity_top_up_from_pool_with_plan, transfer_with_plan, unshield, unshield_with_plan,
        withdraw_with_plan,
    };
    use crate::wallet::shielded::prover::CachedOrchardProver;
    use crate::wallet::shielded::store::InMemoryShieldedStore;
    use crate::wallet::shielded::test_kit::{
        open_file_store, real_note, test_keys, UnreachableProver,
    };

    const NOTE: u64 = 100_000_000_000;
    const WID: WalletId = [0x71; 32];
    const ID: SubwalletId = SubwalletId {
        wallet_id: WID,
        account_index: 0,
    };
    const ALL_KINDS: [Kind; 4] = [
        Kind::Transfer,
        Kind::Unshield,
        Kind::Withdrawal {
            core_fee_per_byte: 1,
        },
        Kind::IdentityTopUp,
    ];

    fn filler(b: u8) -> [u8; 32] {
        let mut c = [0u8; 32];
        c[0] = b;
        c
    }
    fn owned(pos: u64) -> ShieldedNote {
        real_note(&test_keys(0x42, 0), pos, 100_000, 1)
    }
    fn mk(p: u8, val: u64) -> ShieldedNote {
        credit_note(p, val, p)
    }
    fn latest_sdk() -> Arc<Sdk> {
        Arc::new(sdk_at(Pv::latest()))
    }
    fn start_ver(k: Kind) -> u32 {
        if matches!(k, Kind::IdentityTopUp) {
            14
        } else {
            13
        }
    }
    fn is_plan_none<T>(r: &Result<T, E>) -> bool {
        matches!(
            r,
            Err(E::ShieldedPlanChanged {
                fresh_selection: None
            })
        )
    }
    fn anchors_req() -> GetShieldedAnchorsRequest {
        let v0 = GetShieldedAnchorsRequestV0 {
            prove: true,
            token_id: None,
        };
        GetShieldedAnchorsRequest {
            version: Some(get_shielded_anchors_request::Version::V0(v0)),
        }
    }
    fn sel1(
        s: &FileBackedShieldedStore,
        n: &ShieldedNote,
        set: &HashSet<[u8; 32]>,
    ) -> Result<(Vec<SpendableNote>, Anchor), E> {
        select_recorded_spends(s, std::slice::from_ref(n), set)
    }
    fn cache_at(
        ttl: Option<Duration>,
        set: HashSet<[u8; 32]>,
        stamp: FetchStamp,
        sz: u64,
        h: u64,
    ) -> RecordedAnchorCache {
        let c = ttl.map_or_else(RecordedAnchorCache::new, RecordedAnchorCache::with_ttl);
        c.insert(Arc::new(set), stamp, sz, h);
        c
    }
    async fn cached_anc(
        s: &Arc<RwLock<FileBackedShieldedStore>>,
        c: &RecordedAnchorCache,
        n: &ShieldedNote,
        calls: &AtomicUsize,
        set: &HashSet<[u8; 32]>,
    ) -> ([u8; 32], u64) {
        let (_, a, h) = select_spends_with_anchor_cache(s, c, std::slice::from_ref(n), || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok((set.clone(), 100)))
        })
        .await
        .unwrap();
        (a.to_bytes(), h)
    }
    async fn res_at(
        sdk: &Arc<Sdk>,
        s: &Arc<RwLock<InMemoryShieldedStore>>,
        amt: u64,
        kind: Kind,
        d: Option<&[u8; 32]>,
        pv: &Pv,
    ) -> Result<
        (
            Vec<ShieldedNote>,
            u64,
            u64,
            NoteReservation<InMemoryShieldedStore>,
        ),
        E,
    > {
        reserve_unspent_notes(sdk, s, ID, amt, kind, d, pv).await
    }
    async fn res_tx(
        s: &Arc<RwLock<InMemoryShieldedStore>>,
        amt: u64,
        d: Option<&[u8; 32]>,
    ) -> Result<
        (
            Vec<ShieldedNote>,
            u64,
            u64,
            NoteReservation<InMemoryShieldedStore>,
        ),
        E,
    > {
        res_at(&latest_sdk(), s, amt, Kind::Transfer, d, Pv::latest()).await
    }
    async fn plan_tx(s: &Arc<RwLock<InMemoryShieldedStore>>, amt: u64) -> ShieldedSpendPlan {
        plan_spend(&latest_sdk(), s, WID, 0, Kind::Transfer, Amt::Exact(amt))
            .await
            .unwrap()
    }

    async fn run_spend<S: ShieldedStore, P: OrchardProver>(
        sdk: &Arc<Sdk>,
        st: &Arc<RwLock<S>>,
        c: &RecordedAnchorCache,
        kind: Kind,
        amt: u64,
        d: Option<&[u8; 32]>,
        p: &P,
    ) -> Result<(), E> {
        let k = test_keys(0x42, 0);
        match kind {
            Kind::Transfer => {
                transfer_with_plan(
                    sdk,
                    st,
                    c,
                    None,
                    WID,
                    &k,
                    0,
                    &k.default_address,
                    amt,
                    [0; 36],
                    p,
                    d,
                )
                .await
            }
            Kind::Unshield => {
                unshield_with_plan(
                    sdk,
                    st,
                    c,
                    None,
                    WID,
                    &k,
                    0,
                    &PlatformAddress::P2pkh([9; 20]),
                    amt,
                    p,
                    d,
                )
                .await
            }
            Kind::Withdrawal {
                core_fee_per_byte: f,
            } => {
                withdraw_with_plan(
                    sdk,
                    st,
                    c,
                    None,
                    WID,
                    &k,
                    0,
                    &dashcore::Address::dummy(Network::Testnet, 1),
                    amt,
                    f,
                    p,
                    d,
                )
                .await
            }
            Kind::IdentityTopUp => identity_top_up_from_pool_with_plan(
                sdk,
                st,
                c,
                None,
                WID,
                &k,
                0,
                Identifier::new([5; 32]),
                amt,
                p,
                d,
            )
            .await
            .map(|_| ()),
        }
    }

    struct VersionCase {
        _dir: TempDir,
        sdk: Arc<Sdk>,
        store: Arc<RwLock<FileBackedShieldedStore>>,
        plan: ShieldedSpendPlan,
        cache: RecordedAnchorCache,
        anchor: [u8; 32],
    }

    impl VersionCase {
        async fn setup(kind: Kind, served: u32, pinned: bool) -> Self {
            let dir = td();
            let mut store = open_file_store(dir.path());
            let note = real_note(&test_keys(0x42, 0), 0, 10 * NOTE, 1);
            store.append_commitment(&note.cmx, true).unwrap();
            store.checkpoint_tree(1).unwrap();
            let anchor = store.tree_anchor().unwrap();
            store.save_note(ID, &note).unwrap();
            let store = Arc::new(RwLock::new(store));

            let start = Pv::get(start_ver(kind)).unwrap();
            let b = SdkBuilder::new_mock();
            let mut sdk = (if pinned {
                b.with_version(start)
            } else {
                b.with_initial_version(start)
            })
            .build()
            .unwrap();
            sdk.mock().set_response_protocol_version(served);
            sdk.mock()
                .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
                .await
                .unwrap();
            let sdk = Arc::new(sdk);
            let plan = plan_spend(&sdk, &store, WID, 0, kind, Amt::Exact(NOTE))
                .await
                .unwrap();
            Self {
                _dir: dir,
                sdk,
                store,
                plan,
                cache: RecordedAnchorCache::with_ttl(Duration::ZERO),
                anchor,
            }
        }

        async fn warm(mut self) -> Self {
            let sz = self.store.read().await.tree_size().unwrap();
            let c = RecordedAnchorCache::new();
            let b = c.for_sdk(&self.sdk).unwrap();
            b.insert(Arc::new(HashSet::from([self.anchor])), b.stamp(), sz, 1);
            self.cache = c;
            self
        }

        fn move_now(sdk: &Arc<Sdk>) {
            let latest = Pv::latest().protocol_version;
            std::thread::scope(|s| {
                s.spawn(|| {
                    sdk.as_ref()
                        .clone()
                        .mock()
                        .set_response_protocol_version(latest);
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    rt.block_on(ShieldedAnchors::fetch_current_with_metadata(sdk))
                        .unwrap();
                });
            });
            assert_eq!(sdk.protocol_version_number(), latest);
        }

        async fn plan_now(&self, k: Kind) -> Result<ShieldedSpendPlan, E> {
            plan_spend(&self.sdk, &self.store, WID, 0, k, Amt::Exact(NOTE)).await
        }
        async fn run(&self, k: Kind, d: Option<&[u8; 32]>) -> Result<(), E> {
            run_spend(
                &self.sdk,
                &self.store,
                &self.cache,
                k,
                NOTE,
                d,
                &UnreachableProver,
            )
            .await
        }
        async fn run_with<P: OrchardProver>(
            &self,
            k: Kind,
            d: Option<&[u8; 32]>,
            p: &P,
        ) -> Result<(), E> {
            run_spend(&self.sdk, &self.store, &self.cache, k, NOTE, d, p).await
        }
        async fn assert_clean(&self) {
            let g = self.store.read().await;
            assert!(
                g.get_unspent_notes(ID).unwrap().len() == 1
                    && g.pending_redrives(ID).unwrap().is_empty()
            );
            assert!(g
                .get_activity(ID, 0, 10)
                .unwrap()
                .iter()
                .all(|r| r.status != ShieldedActivityStatus::Pending));
        }
    }

    #[derive(Clone, Copy)]
    enum MoveWhen {
        Proving,
        Recording,
        VerifiedProving,
    }

    struct MovingProver {
        when: MoveWhen,
        sdk: Arc<Sdk>,
        store: Arc<RwLock<FileBackedShieldedStore>>,
        held: Mutex<Option<OwnedRwLockWriteGuard<FileBackedShieldedStore>>>,
        key: &'static CachedOrchardProver,
    }

    impl OrchardProver for MovingProver {
        fn proving_key(&self) -> &ProvingKey {
            match self.when {
                MoveWhen::Proving => VersionCase::move_now(&self.sdk),
                MoveWhen::VerifiedProving => self
                    .sdk
                    .mock_verified_protocol_version(Pv::latest().protocol_version)
                    .unwrap(),
                MoveWhen::Recording => {
                    *self.held.lock().unwrap() = Some(self.store.clone().try_write_owned().unwrap())
                }
            }
            OrchardProver::proving_key(&self.key)
        }
    }

    #[test]
    fn probe_selects_shallowest_recorded_checkpoint_and_distinguishes_errors() {
        let dir = td();
        let mut s = open_file_store(dir.path());
        let n0 = owned(0);
        for c in [&n0.cmx, &filler(0xA1), &filler(0xA2)] {
            s.append_commitment(c, true).unwrap();
        }
        s.checkpoint_tree(3).unwrap();
        let r1 = s.tree_anchor().unwrap();
        let (sp, a) = sel1(&s, &n0, &HashSet::from([r1])).unwrap();
        assert_eq!((sp.len(), a.to_bytes()), (1, r1));

        for b in [0xB1, 0xB2, 0xB3] {
            s.append_commitment(&filler(b), true).unwrap();
        }
        s.checkpoint_tree(6).unwrap();
        let r2 = s.tree_anchor().unwrap();
        s.append_commitment(&filler(0xC1), true).unwrap();
        s.checkpoint_tree(7).unwrap();
        let d0 = s.tree_anchor().unwrap();
        let (sp, a) = sel1(&s, &n0, &HashSet::from([r1, r2])).unwrap();
        assert!(sp.len() == 1 && a.to_bytes() == r2 && a.to_bytes() != d0);
        assert!(matches!(
            sel1(&s, &n0, &HashSet::new()),
            Err(E::ShieldedNoRecordedAnchor(_))
        ));

        let dir2 = td();
        let mut s2 = open_file_store(dir2.path());
        s2.append_commitment(&filler(0xA0), true).unwrap();
        s2.checkpoint_tree(1).unwrap();
        let r_old = s2.tree_anchor().unwrap();
        let n1 = owned(1);
        s2.append_commitment(&n1.cmx, true).unwrap();
        let e1 = sel1(&s2, &n1, &HashSet::new())
            .err()
            .expect("expected error");
        assert!(
            matches!(&e1, E::ShieldedMerkleWitnessUnavailable(m) if m.contains("position 1") && m.contains("after the next shielded sync"))
        );
        let e2 = sel1(&s2, &owned(5), &HashSet::new())
            .err()
            .expect("expected error");
        assert!(
            matches!(&e2, E::ShieldedStoreError(m) if m.contains("position 5") && m.contains("not in the commitment tree"))
        );
        s2.checkpoint_tree(2).unwrap();
        assert!(matches!(
            sel1(&s2, &n1, &HashSet::from([r_old])),
            Err(E::ShieldedNoRecordedAnchor(_))
        ));

        let db = rusqlite::Connection::open(dir2.path().join("tree.sqlite")).unwrap();
        db.execute_batch("DROP TABLE commitment_tree_shards;")
            .unwrap();
        let e3 = sel1(&s2, &n1, &HashSet::new())
            .err()
            .expect("expected error");
        assert!(matches!(&e3, E::ShieldedStoreError(m) if m.contains("position 1")));
    }

    #[tokio::test]
    async fn anchor_cache_reuse_ttl_growth_contention_and_invalidation() {
        let dir = td();
        let mut raw = open_file_store(dir.path());
        let n = owned(0);
        for c in [&n.cmx, &filler(0xA1), &filler(0xA2)] {
            raw.append_commitment(c, true).unwrap();
        }
        raw.checkpoint_tree(3).unwrap();
        let root = raw.tree_anchor().unwrap();
        raw.append_commitment(&filler(0xC1), true).unwrap();
        raw.checkpoint_tree(4).unwrap();
        let store = Arc::new(RwLock::new(raw));
        let set = HashSet::from([root]);
        let size = store.read().await.tree_size().unwrap();

        let (unc, cached) = (
            RecordedAnchorCache::with_ttl(Duration::ZERO),
            RecordedAnchorCache::new(),
        );
        let (c0, c1) = (AtomicUsize::new(0), AtomicUsize::new(0));
        for _ in 0..3 {
            assert_eq!(cached_anc(&store, &unc, &n, &c0, &set).await, (root, 100));
            assert_eq!(
                cached_anc(&store, &cached, &n, &c1, &set).await,
                (root, 100)
            );
        }
        assert_eq!(
            (c0.load(Ordering::SeqCst), c1.load(Ordering::SeqCst)),
            (3, 1)
        );

        let pref = cache_at(None, set.clone(), FetchStamp::now(), size, 99);
        let c2 = AtomicUsize::new(0);
        for exp in [99, 100] {
            let (a, h) = cached_anc(&store, &pref, &n, &c2, &set).await;
            assert_eq!(
                (a, h, c2.load(Ordering::SeqCst)),
                (root, exp, usize::from(exp == 100))
            );
            pref.invalidate();
        }

        let stale = cache_at(
            None,
            HashSet::from([[0xEE; 32]]),
            FetchStamp::now(),
            size,
            100,
        );
        let c3 = AtomicUsize::new(0);
        assert_eq!(cached_anc(&store, &stale, &n, &c3, &set).await, (root, 100));
        assert_eq!(cached_anc(&store, &stale, &n, &c3, &set).await, (root, 100));
        assert_eq!(c3.load(Ordering::SeqCst), 1);

        let ttl = cache_at(
            Some(Duration::from_secs(30)),
            set.clone(),
            FetchStamp::ago(Duration::from_secs(31)),
            size,
            100,
        );
        let c4 = AtomicUsize::new(0);
        cached_anc(&store, &ttl, &n, &c4, &set).await;
        assert_eq!(c4.load(Ordering::SeqCst), 1);

        let marker = [0xEE; 32];
        let cont = cache_at(
            None,
            HashSet::from([root, marker]),
            FetchStamp::now(),
            size,
            100,
        );
        let guard = store.write().await;
        let c5 = AtomicUsize::new(0);
        let fut = select_spends_with_anchor_cache(&store, &cont, std::slice::from_ref(&n), || {
            drop(guard);
            c5.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok((set.clone(), 100)))
        });
        let (_, a, h) = tokio::time::timeout(Duration::from_secs(5), fut)
            .await
            .expect("no deadlock")
            .unwrap();
        assert_eq!((a.to_bytes(), h, c5.load(Ordering::SeqCst)), (root, 100, 1));
        assert!(cont.get(size).unwrap().0.contains(&marker));

        let root2 = {
            let mut s = store.write().await;
            s.append_commitment(&filler(0xB1), true).unwrap();
            s.append_commitment(&filler(0xB2), true).unwrap();
            s.checkpoint_tree(6).unwrap();
            s.tree_anchor().unwrap()
        };
        let c6 = AtomicUsize::new(0);
        assert_eq!(
            cached_anc(&store, &cached, &n, &c6, &HashSet::from([root, root2]))
                .await
                .0,
            root2
        );
        assert_eq!(c6.load(Ordering::SeqCst), 1);

        let (keys, wid) = (test_keys(0x42, 0), [0x31; 32]);
        let id = SubwalletId::new(wid, 0);
        store
            .write()
            .await
            .save_note(id, &real_note(&keys, 50, 1_000_000_000_000_000, 1))
            .unwrap();
        let new_sz = store.read().await.tree_size().unwrap();
        let (owner, other) = (Arc::new(Sdk::new_mock()), Arc::new(Sdk::new_mock()));
        let sdk_cache = RecordedAnchorCache::new();
        let bound = sdk_cache.for_sdk(&owner).unwrap();
        bound.insert(Arc::new(HashSet::from([root2])), bound.stamp(), new_sz, 100);
        let to = PlatformAddress::P2pkh([0x22; 20]);
        assert!(unshield(
            &other,
            &store,
            bound,
            None,
            wid,
            &keys,
            0,
            &to,
            1_000,
            &UnreachableProver
        )
        .await
        .is_err());
        let req = anchors_req();
        let (c_oth, c_own) = (
            (*other).clone().mock().request_count(&req).await,
            (*owner).clone().mock().request_count(&req).await,
        );
        assert!(c_oth == 1 && c_own == 0 && bound.get(new_sz).is_some());
        let r2 = unshield(
            &owner,
            &store,
            bound,
            None,
            wid,
            &keys,
            0,
            &to,
            1_000,
            &UnreachableProver,
        )
        .await;
        assert!(matches!(r2, Err(E::ShieldedStoreError(_))) && bound.get(new_sz).is_none());
    }

    #[tokio::test]
    async fn plan_reservation_address_type_and_exhaustion_checks() {
        let (v15, empty, pq, k) = (
            Arc::new(sdk_at(Pv::get(15).unwrap())),
            mem_store_with(ID, &[]).await,
            PlatformAddress::P2pqkh([9; 32]),
            test_keys(0x42, 0),
        );
        let r = unshield_with_plan(
            &v15,
            &empty,
            &RecordedAnchorCache::new(),
            None,
            WID,
            &k,
            0,
            &pq,
            NOTE,
            &UnreachableProver,
            None,
        )
        .await;
        assert!(
            matches!(r, Err(E::ShieldedBuildError(m)) if m.contains("protocol version 15 does not have"))
        );

        let six: Vec<ShieldedNote> = (0..6).map(|i| mk(i, NOTE)).collect();
        let store = mem_store_with(ID, &six).await;
        let amt = 4 * NOTE + 1;
        let p = plan_tx(&store, amt).await;
        assert_eq!(
            (p.note_count(), p.fee, unspent_len(&store, ID).await),
            (5, compute_minimum_shielded_fee(5, Pv::latest()).unwrap(), 6)
        );

        let (sel, tot, fee, res) = res_tx(&store, amt, Some(&p.digest)).await.unwrap();
        let mut nfs: Vec<[u8; 32]> = sel.iter().map(|n| n.nullifier).collect();
        nfs.sort_unstable();
        assert_eq!(
            (nfs, tot, fee, unspent_len(&store, ID).await),
            (p.nullifiers.clone(), p.total_input, p.fee, 1)
        );
        res.cancel().await;

        let single = mem_store_with(ID, &[mk(0, NOTE)]).await;
        assert!(matches!(
            res_at(
                &latest_sdk(),
                &single,
                NOTE / 2,
                Kind::IdentityTopUp,
                None,
                Pv::get(13).unwrap()
            )
            .await,
            Err(E::ShieldedBuildError(_))
        ));
        res_at(
            &latest_sdk(),
            &single,
            NOTE / 2,
            Kind::IdentityTopUp,
            None,
            Pv::get(14).unwrap(),
        )
        .await
        .unwrap()
        .3
        .cancel()
        .await;

        for added in [true, false] {
            let s = mem_store_with(ID, &six).await;
            let p = plan_tx(&s, amt).await;
            if added {
                s.write().await.save_note(ID, &mk(9, 10 * NOTE)).unwrap();
            } else {
                s.write().await.mark_spent(ID, &p.nullifiers[0]).unwrap();
            }
            let before = unspent_len(&s, ID).await;
            assert!(
                matches!(
                    res_tx(&s, amt, Some(&p.digest)).await,
                    Err(E::ShieldedPlanChanged { .. })
                ) && unspent_len(&s, ID).await == before
            );
        }

        for left in [0u8, 2] {
            let s = mem_store_with(ID, &six).await;
            let p = plan_tx(&s, amt).await;
            for pos in left..6u8 {
                s.write().await.mark_spent(ID, &[pos; 32]).unwrap();
            }
            assert!(matches!(
                res_tx(&s, amt, Some(&p.digest)).await,
                Err(E::ShieldedPlanChanged { .. })
            ));
            assert!(matches!(
                res_tx(&s, amt, None).await,
                Err(E::ShieldedNoUnspentNotes | E::ShieldedInsufficientBalance { .. })
            ));
        }

        let mut many = vec![mk(0, 20 * NOTE)];
        many.extend((1..=17).map(|i| mk(i, NOTE)));
        let sm = mem_store_with(ID, &many).await;
        let pm = plan_tx(&sm, 16 * NOTE).await;
        sm.write().await.mark_spent(ID, &[0; 32]).unwrap();
        let pe = res_tx(&sm, 16 * NOTE, Some(&pm.digest))
            .await
            .err()
            .unwrap();
        assert!(
            matches!(pe, E::ShieldedPlanChanged { .. })
                && !pe.to_string().contains("0 notes")
                && pe.to_string().contains("plan the spend again")
        );
        assert!(matches!(
            res_tx(&sm, 16 * NOTE, None).await,
            Err(E::ShieldedSpendTooManyNotes {
                needed: 17,
                max: 16
            })
        ));

        for kind in [Kind::Transfer, Kind::IdentityTopUp] {
            let s = mem_store_with(ID, &six[..3]).await;
            let p = plan_spend(&latest_sdk(), &s, WID, 0, kind, Amt::Exact(NOTE))
                .await
                .unwrap();
            let c = RecordedAnchorCache::with_ttl(Duration::ZERO);
            assert!(matches!(
                run_spend(
                    &latest_sdk(),
                    &s,
                    &c,
                    kind,
                    NOTE,
                    Some(&p.digest),
                    &UnreachableProver
                )
                .await,
                Err(E::Sdk(_))
            ));
            s.write().await.save_note(ID, &mk(9, 10 * NOTE)).unwrap();
            assert!(matches!(
                run_spend(
                    &latest_sdk(),
                    &s,
                    &c,
                    kind,
                    NOTE,
                    Some(&p.digest),
                    &UnreachableProver
                )
                .await,
                Err(E::ShieldedPlanChanged { .. })
            ));
            assert_eq!(unspent_len(&s, ID).await, 4);
        }
    }

    #[tokio::test]
    async fn captured_version_built_fee_and_concurrent_version_move_checks() {
        let cap = Pv::get(13).unwrap();
        let six: Vec<ShieldedNote> = (0..6).map(|i| mk(i, NOTE)).collect();
        let amt = 4 * NOTE + 1;
        let store = mem_store_with(ID, &six).await;
        let p = plan_spend_from_notes(&six, Kind::Transfer, Amt::Exact(amt), cap).unwrap();
        assert!(is_plan_none(
            &res_at(
                &latest_sdk(),
                &store,
                amt,
                Kind::Transfer,
                Some(&p.digest),
                cap
            )
            .await
        ));
        let (_, _, fee, r) = res_at(
            &Arc::new(sdk_at(cap)),
            &store,
            amt,
            Kind::Transfer,
            Some(&p.digest),
            cap,
        )
        .await
        .unwrap();
        assert_eq!(fee, p.fee);
        r.cancel().await;

        let s2 = mem_store_with(ID, &six[..3]).await;
        let p14 = plan_spend_from_notes(
            &six[..3],
            Kind::IdentityTopUp,
            Amt::Exact(NOTE),
            Pv::get(14).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            res_at(
                &latest_sdk(),
                &s2,
                NOTE,
                Kind::IdentityTopUp,
                Some(&p14.digest),
                Pv::latest()
            )
            .await,
            Err(E::ShieldedPlanChanged { .. })
        ));

        let d = [7; 32];
        ensure_built_fee(500, 500, 500, Some(&d)).unwrap();
        ensure_built_fee(500, 500, 500, None).unwrap();
        for (b, a) in [(510, 500), (500, 530)] {
            assert!(is_plan_none(&ensure_built_fee(b, 500, a, Some(&d))));
            assert!(matches!(
                ensure_built_fee(b, 500, a, None),
                Err(E::ShieldedBuildError(_))
            ));
        }

        let case = VersionCase::setup(Kind::Transfer, 13, true).await;
        let mut held = case.store.write().await;
        let mut res = Box::pin(reserve_unspent_notes(
            &case.sdk,
            &case.store,
            ID,
            NOTE,
            Kind::Transfer,
            Some(&case.plan.digest),
            cap,
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(res.as_mut().poll(&mut cx).is_pending());
        held.mark_spent(ID, &case.plan.nullifiers[0]).unwrap();
        held.save_note(ID, &mk(9, 10 * NOTE)).unwrap();
        case.sdk
            .mock_verified_protocol_version(Pv::latest().protocol_version)
            .unwrap();
        drop(held);
        let Poll::Ready(r) = res.as_mut().poll(&mut cx) else {
            panic!("ready")
        };
        assert!(is_plan_none(&r) && unspent_len(&case.store, ID).await == 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn version_moves_during_or_after_anchor_fetch_and_pinned_sdk_checks() {
        let (latest, req) = (Pv::latest().protocol_version, anchors_req());
        let key: &'static CachedOrchardProver = Box::leak(Box::default());
        let mut proving_tasks = Vec::with_capacity(ALL_KINDS.len() * 3);
        for kind in ALL_KINDS {
            for (planned, warm) in [(true, false), (false, false), (true, true)] {
                let mut c = VersionCase::setup(kind, latest, false).await;
                if warm {
                    c = c.warm().await;
                }
                let err = c.run(kind, planned.then_some(&c.plan.digest)).await;
                assert_eq!(c.sdk.protocol_version_number(), latest);
                assert_eq!(
                    c.plan_now(kind).await.unwrap().fee == c.plan.fee,
                    matches!(kind, Kind::IdentityTopUp)
                );
                match (planned, &err) {
                    (
                        true,
                        Err(E::ShieldedPlanChanged {
                            fresh_selection: None,
                        }),
                    ) => {}
                    (false, Err(E::ShieldedBuildError(m))) => assert!(
                        m.contains(&start_ver(kind).to_string()) && m.contains(&latest.to_string())
                    ),
                    _ => panic!("{kind:?} planned={planned} warm={warm}: {err:?}"),
                }
                if warm {
                    assert_eq!((*c.sdk).clone().mock().request_count(&req).await, 1);
                }
                c.assert_clean().await;
            }

            let c = VersionCase::setup(kind, start_ver(kind), true).await;
            c.sdk.mock_verified_protocol_version(latest).unwrap();
            assert!(
                is_plan_none(&c.run(kind, Some(&c.plan.digest)).await)
                    && c.sdk.protocol_version_number() == start_ver(kind)
            );
            c.assert_clean().await;

            for (when, pinned) in [
                (MoveWhen::Proving, false),
                (MoveWhen::Recording, false),
                (MoveWhen::VerifiedProving, true),
            ] {
                proving_tasks.push(tokio::spawn(async move {
                    let c = VersionCase::setup(kind, start_ver(kind), pinned).await;
                    let prover = MovingProver {
                        when,
                        sdk: c.sdk.clone(),
                        store: c.store.clone(),
                        held: Mutex::new(None),
                        key,
                    };
                    let mut spend = Box::pin(c.run_with(kind, Some(&c.plan.digest), &prover));
                    let res = if matches!(when, MoveWhen::Recording) {
                        loop {
                            assert!(std::future::poll_fn(|cx| Poll::Ready(
                                spend.as_mut().poll(cx)
                            ))
                            .await
                            .is_pending());
                            if prover.held.lock().unwrap().is_some() {
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                        VersionCase::move_now(&c.sdk);
                        drop(prover.held.lock().unwrap().take());
                        spend.await
                    } else {
                        spend.await
                    };
                    assert!(is_plan_none(&res));
                    c.assert_clean().await;
                }));
            }
        }
        for task in proving_tasks {
            task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn planning_and_spending_refuse_mismatched_and_unsupported_network_versions() {
        let (latest, unsup) = (
            Pv::latest().protocol_version,
            Pv::latest().protocol_version + 1,
        );
        let is_unsup = |r: &Result<(), E>| matches!(r, Err(E::NetworkProtocolVersionUnsupported { network, latest_supported }) if *network == unsup && *latest_supported == latest);

        let c = VersionCase::setup(Kind::Unshield, 13, true).await;
        c.sdk.mock_verified_protocol_version(latest).unwrap();
        assert!(
            matches!(c.plan_now(Kind::Unshield).await, Err(E::ShieldedBuildError(m)) if m.contains("13") && m.contains(&latest.to_string()))
        );
        c.sdk.mock_verified_protocol_version(unsup).unwrap();
        assert!(
            matches!(c.plan_now(Kind::Unshield).await, Err(E::NetworkProtocolVersionUnsupported { network, latest_supported }) if network == unsup && latest_supported == latest)
        );

        let c2 = VersionCase::setup(Kind::Unshield, 13, true).await;
        let held = c2.store.write().await;
        let mut planning = Box::pin(c2.plan_now(Kind::Unshield));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(planning.as_mut().poll(&mut cx).is_pending());
        c2.sdk.mock_verified_protocol_version(latest).unwrap();
        drop(held);
        let Poll::Ready(r) = planning.as_mut().poll(&mut cx) else {
            panic!("ready")
        };
        assert!(
            matches!(r, Err(E::ShieldedBuildError(m)) if m.contains("13") && m.contains(&latest.to_string()))
        );

        for kind in ALL_KINDS {
            for planned in [true, false] {
                let c = VersionCase::setup(kind, start_ver(kind), true).await;
                c.sdk.mock_verified_protocol_version(unsup).unwrap();
                let held = c.store.read().await;
                let mut sp = Box::pin(c.run(kind, planned.then_some(&c.plan.digest)));
                let Poll::Ready(res) = sp.as_mut().poll(&mut cx) else {
                    panic!("waited")
                };
                assert!(is_unsup(&res) && held.get_unspent_notes(ID).unwrap().len() == 1);
                drop((sp, held));

                let c = VersionCase::setup(kind, start_ver(kind), true).await;
                let held = c.store.read().await;
                let mut sp = Box::pin(c.run(kind, planned.then_some(&c.plan.digest)));
                assert!(sp.as_mut().poll(&mut cx).is_pending());
                c.sdk.mock_verified_protocol_version(unsup).unwrap();
                drop(held);
                let Poll::Ready(res) = sp.as_mut().poll(&mut cx) else {
                    panic!("reached anchor")
                };
                assert!(is_unsup(&res));
                drop(sp);
                assert_eq!(
                    (
                        unspent_len(&c.store, ID).await,
                        redrives(&c.store, ID).await.len()
                    ),
                    (1, 0)
                );
            }
        }

        let wd = Kind::Withdrawal {
            core_fee_per_byte: 1,
        };
        for planned in [true, false] {
            let c = VersionCase::setup(wd, 13, true).await;
            let (d, zc) = (
                planned.then_some(c.plan.digest),
                RecordedAnchorCache::with_ttl(Duration::ZERO),
            );
            assert!(matches!(
                run_spend(&c.sdk, &c.store, &zc, wd, 1, d.as_ref(), &UnreachableProver).await,
                Err(E::ShieldedWithdrawalAmountOutOfRange { .. })
            ));
            c.sdk.mock_verified_protocol_version(unsup).unwrap();
            assert!(is_unsup(
                &run_spend(&c.sdk, &c.store, &zc, wd, 1, d.as_ref(), &UnreachableProver).await
            ));

            let ct = VersionCase::setup(Kind::Transfer, 13, true).await;
            let dt = planned.then_some(ct.plan.digest);
            for mark in [false, true] {
                if mark {
                    ct.sdk.mock_verified_protocol_version(unsup).unwrap();
                }
                assert!(matches!(
                    ct.run(Kind::IdentityTopUp, dt.as_ref()).await,
                    Err(E::Sdk(dash_sdk::Error::ProtocolVersionNotActive { .. }))
                ));
            }

            let c14 = VersionCase::setup(Kind::IdentityTopUp, 14, true).await;
            c14.sdk.mock_verified_protocol_version(unsup).unwrap();
            assert!(is_unsup(
                &c14.run(Kind::IdentityTopUp, planned.then_some(&c14.plan.digest))
                    .await
            ));
        }
    }
}
