//! Shielded note synchronization with scan-based spend detection.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use dash_sdk::platform::shielded::{
    sync_shielded_notes_stream, try_decrypt_note, try_recover_outgoing_note,
};
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;
use futures::{Stream, StreamExt};
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note as OrchardNote, PaymentAddress};
use tokio::sync::{RwLock, RwLockWriteGuard};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::activity::ShieldedActivityStatus;
use super::activity_recorder::with_status;
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId};
use super::tips::is_shielded_identity_account;
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// On-chain MMR chunk size for the shielded notes tree — must stay in lock-step with
/// `SHIELDED_NOTES_CHUNK_POWER` in `rs-drive/src/drive/shielded/paths.rs` (`1 << 11 = 2048`).
/// `start_index` aligns to this regardless of how many chunks one query spans; multi-chunk fetches
/// still have to begin on a chunk boundary because that's what the server-side range proof bisects
/// against. Hardcoded rather than imported because `rs-platform-wallet` doesn't depend on `drive`
/// directly — bump here and there together if the chunk power ever changes.
pub(super) const CHUNK_SIZE: u64 = 2048;

const MAX_CONCURRENT_CHUNK_FETCHES: usize = 16;

/// Stream batches one foreign-key scan ATTEMPT may consume before pausing
/// with the retryable
/// [`PlatformWalletError::ShieldedForeignScanBudgetExhausted`].
///
/// The bound that closes dashpay/platform#4306: a syntactically valid but
/// never-funded invitation key can otherwise drive a genesis-to-tip scan —
/// "no note yet" and "note further ahead" are indistinguishable mid-stream —
/// so a hostile link costs an unbounded trial-decryption walk per attempt.
/// With the budget, each attempt costs at most `FOREIGN_SCAN_BATCH_BUDGET`
/// batches (a batch is at least one 2048-note MMR chunk, so ≥ ~260k trial
/// decryptions — generously past any realistic honest claim) and progress is
/// checkpointed, so attempts COMPOUND instead of restarting: a genuinely
/// deep note is still reached across retries, while the hostile case pays
/// bounded work per attempt no matter what the link claims.
///
/// The invite's birth-height hint cannot replace this: heights don't map to
/// tree positions here (see [`scan_notes_for_foreign_key`]) — and the hint
/// arrives in the attacker-controlled link anyway.
pub(crate) const FOREIGN_SCAN_BATCH_BUDGET: u64 = 128;

/// Result of one note-sync pass.
#[derive(Debug, Clone, Default)]
pub struct SyncNotesResult {
    /// Per-account count of new notes discovered in this pass.
    pub new_notes_per_account: BTreeMap<u32, usize>,
    /// Number of **new** positions scanned this pass — i.e. commitments at positions `>=
    /// already_have` that the SDK returned.
    pub total_scanned: u64,
}

impl SyncNotesResult {
    /// Total new notes across every account.
    pub fn total_new_notes(&self) -> usize {
        self.new_notes_per_account.values().sum()
    }
}

/// Summary of a full sync (notes + nullifiers + balances).
#[derive(Debug, Clone, Default)]
pub struct ShieldedSyncSummary {
    /// Note-sync result.
    pub notes_result: SyncNotesResult,
    /// Per-account count of notes newly detected as spent.
    pub newly_spent_per_account: BTreeMap<u32, usize>,
    /// Per-account unspent balance after sync.
    pub balances: BTreeMap<u32, u64>,
    /// True when the pass was short-circuited by the caught-up cooldown (see
    /// [`super::CAUGHT_UP_COOLDOWN`]) — no SDK fetch, no trial-decrypt, no nullifier scan.
    pub is_cooldown_skip: bool,
}

impl ShieldedSyncSummary {
    /// Sum of unspent balances across accounts, rejecting an unrepresentable
    /// wallet total even when every individual account balance fits in `u64`.
    pub fn balance_total(&self) -> Result<u64, PlatformWalletError> {
        checked_balance_sum(self.balances.values())
    }

    /// Sum of unspent balances across the ordinary accounts, the ones a send
    /// from the wallet's ordinary accounts can spend. Identity accounts
    /// ([`is_shielded_identity_account`]) are bound and scanned with the
    /// wallet but are left out. Rejects an unrepresentable total as
    /// [`Self::balance_total`] does.
    pub fn ordinary_balance_total(&self) -> Result<u64, PlatformWalletError> {
        checked_balance_sum(
            self.balances
                .iter()
                .filter(|(account, _)| !is_shielded_identity_account(**account))
                .map(|(_, balance)| balance),
        )
    }

    /// Sum of newly-spent counts across accounts.
    pub fn total_newly_spent(&self) -> usize {
        self.newly_spent_per_account.values().sum()
    }
}

/// Sum of `balances`, rejecting a total that does not fit in `u64`.
fn checked_balance_sum<'a>(
    mut balances: impl Iterator<Item = &'a u64>,
) -> Result<u64, PlatformWalletError> {
    balances.try_fold(0u64, |total, balance| {
        total.checked_add(*balance).ok_or_else(|| {
            PlatformWalletError::ShieldedStoreError(
                "wallet-wide shielded balance exceeds u64".to_string(),
            )
        })
    })
}

/// Result of a multi-subwallet note-sync pass.
#[derive(Debug, Clone, Default)]
pub struct MultiSyncNotesResult {
    /// Per-subwallet count of new notes discovered in this pass.
    pub per_subwallet_new_notes: BTreeMap<SubwalletId, usize>,
    /// Per-subwallet count of notes newly detected as spent in this pass via scan-based nullifier
    /// matching (each scanned action's `nullifier` replayed against the per-subwallet store).
    pub per_subwallet_newly_spent: BTreeMap<SubwalletId, usize>,
    /// Wire-level scan volume this pass — encrypted notes pulled from Platform (decrypted +
    /// skipped), computed as `(aligned_start + total_notes_scanned).saturating_sub(already_have)`.
    pub total_scanned: u64,
    /// Accumulated persistence changeset spanning every touched subwallet. The caller decides
    /// whether to queue it on the shared `WalletPersister`.
    pub changeset: ShieldedChangeSet,
    /// The highest proved height this pass's scan covers: every action appended at or below it, and
    /// so every nullifier spent there, was scanned, by this pass or an earlier one, and replayed
    /// against the notes.
    pub covered_height: Option<u64>,
}

impl MultiSyncNotesResult {
    /// Total new notes across every subwallet.
    pub fn total_new_notes(&self) -> usize {
        self.per_subwallet_new_notes.values().sum()
    }

    /// Split out the per-account map for `wallet_id`. Useful for callers that want to feed a single
    /// wallet's slice back into the legacy per-wallet [`SyncNotesResult`] shape.
    pub fn per_account_for(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
    ) -> BTreeMap<u32, usize> {
        self.per_subwallet_new_notes
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect()
    }
}

/// Generations a sync pass re-checks under the store write guard before each
/// write, since it no longer holds that lock across its download.
#[derive(Debug, Default)]
pub(crate) struct StoreEpoch(std::sync::Mutex<Generations>);

#[derive(Debug, Default, Clone)]
struct Generations {
    tree: u64,
    wallets: BTreeMap<WalletId, u64>,
    purges: BTreeMap<SubwalletId, u64>,
}

impl Generations {
    fn wallet(&self, wallet_id: &WalletId) -> u64 {
        self.wallets.get(wallet_id).copied().unwrap_or(0)
    }

    fn purges(&self, id: &SubwalletId) -> u64 {
        self.purges.get(id).copied().unwrap_or(0)
    }
}

impl StoreEpoch {
    fn lock(&self) -> std::sync::MutexGuard<'_, Generations> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn watch(&self) -> EpochWatch<'_> {
        EpochWatch {
            epoch: self,
            observed: self.lock().clone(),
        }
    }

    pub(crate) fn bump_wallet<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
        wallet_id: WalletId,
    ) {
        *self.lock().wallets.entry(wallet_id).or_default() += 1;
    }

    pub(crate) fn bump_purged<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
        ids: impl IntoIterator<Item = SubwalletId>,
    ) {
        let mut generations = self.lock();
        for id in ids {
            *generations.purges.entry(id).or_default() += 1;
        }
    }

    pub(crate) fn bump_all<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
    ) {
        let mut generations = self.lock();
        generations.tree += 1;
        generations.wallets.clear();
        generations.purges.clear();
    }
}

/// The [`StoreEpoch`] generations a sync pass observed before snapshotting.
#[derive(Debug)]
pub(crate) struct EpochWatch<'a> {
    epoch: &'a StoreEpoch,
    observed: Generations,
}

impl EpochWatch<'_> {
    pub(super) fn still_current(&self, subwallets: &[(SubwalletId, AccountViewingKeys)]) -> bool {
        let now = self.epoch.lock();
        now.tree == self.observed.tree
            && subwallets
                .iter()
                .all(|(id, _)| now.wallet(&id.wallet_id) == self.observed.wallet(&id.wallet_id))
    }

    pub(super) fn state_kept(&self, id: &SubwalletId) -> bool {
        let now = self.epoch.lock();
        now.tree == self.observed.tree && now.purges(id) == self.observed.purges(id)
    }
}

/// Outcome of one [`sync_notes_across`] attempt.
#[derive(Debug)]
pub(super) enum NoteSyncOutcome {
    /// The pass committed; carries its result.
    Completed(MultiSyncNotesResult),
    /// A concurrent store mutation (see [`StoreEpoch`]) invalidated the pass's snapshot
    /// mid-download. Nothing but already-appended tree leaves was written — no checkpoint, notes,
    /// spends or watermarks — which is the same state an interrupted pass leaves behind: the next
    /// pass re-fetches from the unchanged watermarks, gate-skips those leaves, and checkpoints them
    /// on commit even if it appends nothing new itself. The caller should retry from a fresh
    /// registry snapshot.
    Superseded,
    /// `cancel` fired before the stream ended. Nothing is published but the tree leaves already
    /// appended — no notes, spent marks or watermarks — and those are checkpointed only if the
    /// store is free and the snapshot still current; otherwise the next completed pass checkpoints
    /// them. Takes precedence over [`Self::Superseded`]: both write nothing, and a stopped pass
    /// must not be retried. A consumed prefix is not a complete scan — a receipt in it may already
    /// be spent by an action in a chunk it never reached, and the ledger can't hold such a note
    /// without offering it for selection. The next pass re-walks from the last completed watermark
    /// and gate-skips the appended leaves, so a stop costs only the download and decryption of the
    /// chunks it had consumed.
    Cancelled,
    /// It met a gap between two fetched ranges and published nothing, as a cancelled pass does. The
    /// pool holds notes this pass did not read, so the pass is not a completed one and the next
    /// must not be skipped as caught up. See the gap note on [`sync_notes_across`].
    StoppedAtGap,
}

impl NoteSyncOutcome {
    #[cfg(test)]
    pub(super) fn finished(self) -> MultiSyncNotesResult {
        match self {
            NoteSyncOutcome::Completed(result) => result,
            other => panic!("the pass did not complete: {other:?}"),
        }
    }
}

const APPEND_SLICE: usize = 256;

/// Scan once with the first viewing key and trial-decrypt locally for the others. Append each
/// position once, marked if any account decrypted it. An empty registry requires no fetch.
/// Spending authority is not needed.
///
/// # Locking
///
/// Watch `epoch` before snapshotting the registry. Decrypt outside the lock; never hold the store
/// across network I/O. Check [`snapshot_still_current`] on every acquisition or return
/// [`NoteSyncOutcome::Superseded`]. Append in [`APPEND_SLICE`] chunks. Spends witness
/// checkpoints, so intervening appends stay invisible until the single commit of checkpoint,
/// notes, outgoing activity, spends and watermarks.
///
/// # Cancellation
///
/// Observe cancellation before scanning, while waiting for the initial read or an append lock,
/// and between batches. Once the stream ends, finish the commit even if cancelled, subject to the
/// snapshot check.
///
/// # A gap between ranges
///
/// Concurrently fetched ranges can be proved at different heights. Stop at a gap as for
/// cancellation: publish no partial results. A later range might already spend an earlier
/// receipt. Rewalk from the last completed watermark.
pub(super) async fn sync_notes_across<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_progress: Option<&super::coordinator::ShieldedProgressCallback>,
    on_tree_progress: Option<&super::coordinator::ShieldedTreeProgressCallback>,
    cancel: &CancellationToken,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    sync_notes_from_stream(
        store,
        epoch,
        subwallets,
        on_tree_progress,
        cancel,
        |aligned_start, tree_size| {
            let mut sync_config =
                dash_sdk::platform::shielded::notes_sync::types::ShieldedSyncConfig {
                    max_concurrent: MAX_CONCURRENT_CHUNK_FETCHES,
                    ..Default::default()
                };
            if let Some(cb) = on_progress {
                // A new subwallet or partial tail rewinds the stream start. Clamp reported
                // downloads to the initial tree size so absolute progress cannot regress behind
                // already checked leaves.
                let cb = cb.clone();
                sync_config.on_chunk_completed =
                    Some(Arc::new(move |downloaded: u64, height: u64| {
                        cb(downloaded.max(tree_size), height);
                    }));
            }
            let driver_ivk = &subwallets[0].1.prepared_ivk;
            sync_shielded_notes_stream(sdk, driver_ivk, aligned_start, Some(sync_config))
        },
    )
    .await
}

pub(super) async fn sync_notes_from_stream<S, F, St>(
    store: &Arc<RwLock<S>>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_tree_progress: Option<&super::coordinator::ShieldedTreeProgressCallback>,
    cancel: &CancellationToken,
    open_stream: F,
) -> Result<NoteSyncOutcome, PlatformWalletError>
where
    S: ShieldedStore,
    F: FnOnce(u64, u64) -> St,
    St: Stream<Item = Result<ShieldedChunkBatch, dash_sdk::Error>>,
{
    if subwallets.is_empty() {
        return Ok(NoteSyncOutcome::Completed(MultiSyncNotesResult::default()));
    }
    if cancel.is_cancelled() {
        debug!("Shielded note sync cancelled before the scan started");
        return Ok(NoteSyncOutcome::Cancelled);
    }

    let (watermarks, already_have, tree_size) = {
        let Some(store) = cancel.run_until_cancelled(store.read()).await else {
            debug!("Shielded note sync cancelled while waiting for the store lock");
            return Ok(NoteSyncOutcome::Cancelled);
        };
        let mut watermarks: BTreeMap<SubwalletId, u64> = BTreeMap::new();
        let mut min_idx: Option<u64> = None;
        for (id, _) in subwallets {
            let idx = store
                .last_synced_note_index(*id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            watermarks.insert(*id, idx);
            min_idx = Some(min_idx.map_or(idx, |m| m.min(idx)));
        }
        let tree_size = store
            .tree_size()
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        (watermarks, min_idx.unwrap_or(0), tree_size)
    };
    let aligned_start = (already_have / CHUNK_SIZE) * CHUNK_SIZE;

    info!(
        subwallets = subwallets.len(),
        already_have, aligned_start, tree_size, "Starting multi-subwallet shielded note sync"
    );

    let mut total_target: u64 = tree_size;

    let driver_id = &subwallets[0].0;

    let mut decrypted_by_subwallet: BTreeMap<SubwalletId, Vec<DiscoveredNote>> = BTreeMap::new();

    let mut recovered_outgoing_by_subwallet: BTreeMap<SubwalletId, Vec<RecoveredOutgoing>> =
        BTreeMap::new();

    let mut leaves_committed: u64 = tree_size;
    let mut total_notes_scanned: u64 = 0;
    let mut last_nonempty: Option<(u64, bool)> = None;

    // Save receipts before applying scanned nullifiers. Every action spends a note; each store
    // ignores foreign nullifiers. Tree order places receipt before spend, including within this
    // pass.
    let mut scanned_actions: Vec<ScannedAction> = Vec::new();

    let mut scanned_to = aligned_start;
    let mut covered_height: Option<u64> = None;
    let mut highest_batch_height: Option<u64> = None;
    let mut stopped_at_gap = false;
    let cancelled = 'scan: {
        let stream = open_stream(aligned_start, tree_size);
        futures::pin_mut!(stream);

        loop {
            let item = tokio::select! {
                biased;
                _ = cancel.cancelled() => break 'scan true,
                next = stream.next() => match next {
                    Some(item) => item,
                    None => break 'scan false,
                },
            };
            let batch = item.map_err(|e| PlatformWalletError::ShieldedSyncFailed(e.to_string()))?;
            total_target = total_target.max(batch.total_count);
            if batch.start_index > scanned_to && !batch.notes.is_empty() {
                info!(
                    scanned_to,
                    next_range = batch.start_index,
                    "Shielded note sync read a range that starts past the positions read so \
                     far; stopping at the gap and publishing nothing, the next pass reads it"
                );
                stopped_at_gap = true;
                break 'scan false;
            }
            total_notes_scanned += batch.notes.len() as u64;
            highest_batch_height = highest_batch_height.max(Some(batch.block_height));
            if batch.start_index <= scanned_to {
                let end = batch.start_index.saturating_add(batch.notes.len() as u64);
                scanned_to = scanned_to.max(end);
                if end >= batch.total_count {
                    covered_height = covered_height.max(Some(batch.block_height));
                }
            }
            if !batch.notes.is_empty() {
                last_nonempty = Some((batch.start_index, batch.is_partial));
            }

            let mut new_commitments: Vec<[u8; 32]> = Vec::new();
            for (i, raw_note) in batch.notes.iter().enumerate() {
                let nf_bytes =
                    <[u8; 32]>::try_from(raw_note.nullifier.as_slice()).map_err(|_| {
                        PlatformWalletError::ShieldedSyncFailed("Invalid nullifier length".into())
                    })?;
                let cmx_bytes: [u8; 32] = raw_note.cmx.as_slice().try_into().map_err(|_| {
                    PlatformWalletError::ShieldedSyncFailed("Invalid cmx length".into())
                })?;
                scanned_actions.push(ScannedAction {
                    nullifier: nf_bytes,
                    cmx: cmx_bytes,
                    proved_at: batch.block_height,
                });
                let global_pos = batch.start_index + i as u64;
                if global_pos < tree_size {
                    continue;
                }
                new_commitments.push(cmx_bytes);
            }

            for slice in new_commitments.chunks(APPEND_SLICE) {
                let Some(mut guard) = cancel.run_until_cancelled(store.write()).await else {
                    break 'scan true;
                };
                if !snapshot_still_current(&*guard, epoch, subwallets, leaves_committed)? {
                    return Ok(superseded(leaves_committed));
                }
                for cmx_bytes in slice {
                    guard.append_commitment(cmx_bytes, true).map_err(|e| {
                        PlatformWalletError::ShieldedTreeUpdateFailed(e.to_string())
                    })?;
                    leaves_committed += 1;
                }
            }

            if let Some(cb) = on_tree_progress {
                cb(leaves_committed, total_target);
            }

            for dn in batch.decrypted {
                decrypted_by_subwallet
                    .entry(*driver_id)
                    .or_default()
                    .push(DiscoveredNote {
                        position: dn.position,
                        cmx: dn.cmx,
                        note: dn.note,
                        block_height: batch.block_height,
                    });
            }
            for (id, views) in subwallets.iter().skip(1) {
                for (i, raw_note) in batch.notes.iter().enumerate() {
                    let position = batch.start_index + i as u64;
                    if let Some((note, _addr)) = try_decrypt_note(&views.prepared_ivk, raw_note) {
                        let cmx_bytes: [u8; 32] = match raw_note.cmx.as_slice().try_into() {
                            Ok(b) => b,
                            Err(_) => continue,
                        };
                        decrypted_by_subwallet
                            .entry(*id)
                            .or_default()
                            .push(DiscoveredNote {
                                position,
                                cmx: cmx_bytes,
                                note,
                                block_height: batch.block_height,
                            });
                    }
                }
            }

            for (id, views) in subwallets.iter() {
                for raw_note in batch.notes.iter() {
                    if let Some((note, recipient, memo)) =
                        try_recover_outgoing_note(&views.outgoing_viewing_key, raw_note)
                    {
                        recovered_outgoing_by_subwallet
                            .entry(*id)
                            .or_default()
                            .push(RecoveredOutgoing {
                                note,
                                recipient,
                                memo,
                                block_height: batch.block_height,
                            });
                    }
                }
            }
        }
    };

    let next_start_index = match last_nonempty {
        Some((s, true)) => s,
        _ => aligned_start + total_notes_scanned,
    };
    info!(
        total_scanned = total_notes_scanned,
        decrypted_for_driver = decrypted_by_subwallet
            .get(driver_id)
            .map(|v| v.len())
            .unwrap_or(0),
        next_start_index,
        cancelled,
        stopped_at_gap,
        "SDK stream consumed"
    );

    // A cancelled pass, and one that stopped at a gap, ends here: nothing
    // the prefix decrypted is saved, replayed, watermarked or handed to the
    // caller. See the cancellation and gap notes on `sync_notes_across` for
    // why a consumed prefix must not reach the ledger.
    if cancelled || stopped_at_gap {
        let outcome = if cancelled {
            NoteSyncOutcome::Cancelled
        } else {
            NoteSyncOutcome::StoppedAtGap
        };
        return finish_unpublished(
            store,
            epoch,
            subwallets,
            tree_size,
            leaves_committed,
            total_notes_scanned,
            outcome,
        );
    }

    let mut store = store.write().await;
    if !snapshot_still_current(&*store, epoch, subwallets, leaves_committed)? {
        return Ok(superseded(leaves_committed));
    }

    checkpoint_tree_at(&mut *store, leaves_committed)?;

    if let (Some(height), false) = (highest_batch_height, scanned_actions.is_empty()) {
        store
            .note_spend_scan_height(height)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    }

    let spent_elsewhere =
        spends_spent_elsewhere(&saved_spend_inputs(&*store, subwallets), &scanned_actions);

    let mut per_subwallet_new_notes: BTreeMap<SubwalletId, usize> = BTreeMap::new();
    let mut changeset = ShieldedChangeSet::default();
    for (id, discovered) in &decrypted_by_subwallet {
        let Some((_, views)) = subwallets.iter().find(|(s, _)| s == id) else {
            continue;
        };
        let sub_watermark = watermarks.get(id).copied().unwrap_or(0);
        for d in discovered {
            if d.position < sub_watermark {
                continue;
            }
            let nullifier = d.note.nullifier(&views.full_viewing_key).to_bytes();
            let value = d.note.value().inner();
            debug!(
                wallet_id = %hex::encode(id.wallet_id),
                account = id.account_index,
                position = d.position,
                value,
                "Note DECRYPTED"
            );
            let note_data = serialize_note(&d.note);
            let is_spent = store
                .is_note_spent(*id, &nullifier)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            let shielded_note = super::store::ShieldedNote {
                note_data,
                position: d.position,
                cmx: d.cmx,
                nullifier,
                block_height: d.block_height,
                is_spent,
                value,
            };
            store
                .save_note(*id, &shielded_note)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            changeset.record_note(*id, shielded_note);
            *per_subwallet_new_notes.entry(*id).or_default() += 1;
        }
    }

    let mut per_subwallet_new_outgoing: BTreeMap<SubwalletId, usize> = BTreeMap::new();
    for (id, recovered) in &recovered_outgoing_by_subwallet {
        for r in recovered {
            let outgoing_note = super::store::ShieldedOutgoingNote {
                cmx: ExtractedNoteCommitment::from(r.note.commitment()).to_bytes(),
                recipient: r.recipient.to_raw_address_bytes().to_vec(),
                value: r.note.value().inner(),
                memo: r.memo.to_vec(),
                block_height: r.block_height,
            };
            let newly = store
                .record_outgoing_note(*id, &outgoing_note)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            if newly {
                debug!(
                    wallet_id = %hex::encode(id.wallet_id),
                    account = id.account_index,
                    value = outgoing_note.value,
                    "Outgoing note RECOVERED via OVK"
                );
                changeset.record_outgoing_note(*id, outgoing_note);
                *per_subwallet_new_outgoing.entry(*id).or_default() += 1;
            }
        }
    }
    if !per_subwallet_new_outgoing.is_empty() {
        info!(
            new_outgoing_total = per_subwallet_new_outgoing.values().sum::<usize>(),
            "OVK-recovered outgoing notes this pass"
        );
    }

    let subwallet_ids: Vec<SubwalletId> = subwallets.iter().map(|(id, _)| *id).collect();
    let newly_spent_per_subwallet = apply_scanned_nullifier_spends(
        &mut *store,
        &subwallet_ids,
        scanned_actions.iter().map(|action| &action.nullifier),
        &mut changeset,
    )
    .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;

    fail_spends_spent_elsewhere(
        &mut *store,
        &spent_elsewhere,
        covered_height,
        &mut changeset,
    );

    let new_index = scanned_to;
    for (id, _) in subwallets {
        let advanced = watermarks.get(id).copied().unwrap_or(0).max(new_index);
        store
            .set_last_synced_note_index(*id, advanced)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        changeset.record_synced_index(*id, advanced);
    }
    drop(store);

    info!(
        new_notes_total = per_subwallet_new_notes.values().sum::<usize>(),
        new_index, "Multi-subwallet shielded sync finished"
    );

    let scanned_volume = (aligned_start + total_notes_scanned).saturating_sub(already_have);
    Ok(NoteSyncOutcome::Completed(MultiSyncNotesResult {
        per_subwallet_new_notes,
        per_subwallet_newly_spent: newly_spent_per_subwallet,
        total_scanned: scanned_volume,
        changeset,
        covered_height,
    }))
}

fn snapshot_still_current<S: ShieldedStore>(
    store: &S,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    expected_tree_size: u64,
) -> Result<bool, PlatformWalletError> {
    if !epoch.still_current(subwallets) {
        return Ok(false);
    }
    let tree_size = store
        .tree_size()
        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    Ok(tree_size == expected_tree_size)
}

fn superseded(leaves_committed: u64) -> NoteSyncOutcome {
    info!(
        leaves_committed,
        "Shielded note sync superseded by a concurrent store change; abandoning this pass"
    );
    NoteSyncOutcome::Superseded
}

fn finish_unpublished<S: ShieldedStore>(
    store: &RwLock<S>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    tree_size: u64,
    leaves_committed: u64,
    total_scanned: u64,
    outcome: NoteSyncOutcome,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    let mut checkpointed = false;
    if leaves_committed > tree_size {
        if let Ok(mut guard) = store.try_write() {
            if snapshot_still_current(&*guard, epoch, subwallets, leaves_committed)? {
                checkpoint_tree_at(&mut *guard, leaves_committed)?;
                checkpointed = true;
            }
        }
    }
    info!(
        total_scanned,
        leaves_committed,
        checkpointed,
        ?outcome,
        "Shielded note sync stopped; tree progress kept, nothing published"
    );
    Ok(outcome)
}

/// Checkpoint the tree at its true post-append leaf count, a no-op for an
/// empty tree. The tree only ever grows, so this id is strictly monotonic
/// and collision-free across consecutive syncs — unlike
/// `result.next_start_index` (rewinds to the last partial chunk's start)
/// or `aligned_start + total_notes_scanned` (can repeat when a lagging
/// subwallet rewinds the fetch). shardtree's `checkpoint(id)` silently
/// dedups duplicate ids; a non-monotonic id pins depth-0 at the first
/// checkpoint while later appends extend the tree past it, so the depth-0
/// witness then reflects a state Platform never recorded.
fn checkpoint_tree_at<S: ShieldedStore>(
    store: &mut S,
    leaves_committed: u64,
) -> Result<(), PlatformWalletError> {
    if leaves_committed == 0 {
        return Ok(());
    }
    let checkpoint_id: u32 = leaves_committed.try_into().map_err(|_| {
        PlatformWalletError::ShieldedTreeUpdateFailed(format!(
            "commitment tree size {leaves_committed} exceeds u32 checkpoint-id range"
        ))
    })?;
    store
        .checkpoint_tree(checkpoint_id)
        .map_err(|e| PlatformWalletError::ShieldedTreeUpdateFailed(e.to_string()))
}

fn apply_scanned_nullifier_spends<'a, S: ShieldedStore>(
    store: &mut S,
    subwallet_ids: &[SubwalletId],
    scanned_nullifiers: impl Iterator<Item = &'a [u8; 32]> + Clone,
    changeset: &mut ShieldedChangeSet,
) -> Result<BTreeMap<SubwalletId, usize>, S::Error> {
    let mut newly_spent_per_subwallet: BTreeMap<SubwalletId, usize> = BTreeMap::new();
    if scanned_nullifiers.clone().next().is_none() {
        return Ok(newly_spent_per_subwallet);
    }
    for id in subwallet_ids {
        let mut spent_count = 0usize;
        for nf in scanned_nullifiers.clone() {
            if store.mark_spent(*id, nf)? {
                changeset.record_nullifier_spent(*id, *nf);
                spent_count += 1;
            }
        }
        if spent_count > 0 {
            newly_spent_per_subwallet.insert(*id, spent_count);
            info!(
                wallet_id = %hex::encode(id.wallet_id),
                account = id.account_index,
                spent_count,
                "Notes newly detected as spent (scan-based)"
            );
        }
    }
    Ok(newly_spent_per_subwallet)
}

/// One note a saved spend consumes, as its saved transition spends it.
struct SavedSpendInput {
    id: SubwalletId,
    cmx: [u8; 32],
    record: Arc<PendingRedrive>,
}

/// A saved spend an action other than its own took an input of.
struct SpendSpentElsewhere {
    record: Arc<PendingRedrive>,
    proved_at: u64,
}

type SpendsSpentElsewhere = BTreeMap<(SubwalletId, [u8; 32]), SpendSpentElsewhere>;

/// One action a pass scanned: the nullifier of the note it spent, its output
/// commitment, and the proved height of the batch that held it.
struct ScannedAction {
    nullifier: [u8; 32],
    cmx: [u8; 32],
    proved_at: u64,
}

fn spends_spent_elsewhere(
    saved_inputs: &BTreeMap<[u8; 32], Vec<SavedSpendInput>>,
    scanned_actions: &[ScannedAction],
) -> SpendsSpentElsewhere {
    let mut spent_elsewhere = SpendsSpentElsewhere::new();
    for action in scanned_actions {
        let Some(inputs) = saved_inputs.get(&action.nullifier) else {
            continue;
        };
        for input in inputs.iter().filter(|input| input.cmx != action.cmx) {
            spent_elsewhere
                .entry((input.id, input.record.activity_id))
                .and_modify(|spend| spend.proved_at = spend.proved_at.max(action.proved_at))
                .or_insert_with(|| SpendSpentElsewhere {
                    record: Arc::clone(&input.record),
                    proved_at: action.proved_at,
                });
        }
    }
    spent_elsewhere
}

fn saved_spend_inputs<S: ShieldedStore>(
    store: &S,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
) -> BTreeMap<[u8; 32], Vec<SavedSpendInput>> {
    let mut by_nullifier: BTreeMap<[u8; 32], Vec<SavedSpendInput>> = BTreeMap::new();
    for (id, _) in subwallets {
        let records = match store.pending_redrives(*id) {
            Ok(records) => records,
            Err(e) => {
                warn!(
                    wallet_id = %hex::encode(id.wallet_id),
                    account = id.account_index,
                    error = %e,
                    "the saved spends were not read; this pass tells none of them from a \
                     competing spend"
                );
                continue;
            }
        };
        for record in records {
            if record.nullifiers.is_empty() {
                continue;
            }
            let Ok(transition) = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes)
            else {
                continue;
            };
            let actions = shielded_actions(&transition);
            let record = Arc::new(record);
            for nullifier in &record.nullifiers {
                let Some(action) = actions.iter().find(|action| action.nullifier == *nullifier)
                else {
                    continue;
                };
                by_nullifier
                    .entry(*nullifier)
                    .or_default()
                    .push(SavedSpendInput {
                        id: *id,
                        cmx: action.cmx,
                        record: Arc::clone(&record),
                    });
            }
        }
    }
    by_nullifier
}

/// A different action spent a saved input. Retire the transition and fail its activity in both
/// store and host delta. Release remaining notes only after scan coverage reaches the competing
/// proof height and only for this activity's reservations. Earlier ranges can miss other spends
/// in that block. Log store failures; the anchor-expiry backstop handles leftovers.
fn fail_spends_spent_elsewhere<S: ShieldedStore>(
    store: &mut S,
    spent_elsewhere: &SpendsSpentElsewhere,
    covered_height: Option<u64>,
    changeset: &mut ShieldedChangeSet,
) {
    for ((id, activity_id), spend) in spent_elsewhere {
        if let Err(e) = store.clear_redrive(*id, activity_id) {
            warn!(
                activity_id = %hex::encode(activity_id),
                error = %e,
                "a spend whose input another transition spent kept its saved transition"
            );
        }
        let covered = covered_height.is_some_and(|covered| covered >= spend.proved_at);
        if covered {
            match store.stale_pending_spends(*id) {
                Ok(held) => {
                    for nullifier in spend.record.nullifiers.iter().filter(|nullifier| {
                        held.iter().any(|(held_nullifier, _, held_by, _)| {
                            held_nullifier == *nullifier && *held_by == Some(*activity_id)
                        })
                    }) {
                        if let Err(e) = store.clear_pending(*id, nullifier) {
                            warn!(
                                activity_id = %hex::encode(activity_id),
                                error = %e,
                                "a note of a spend whose input another transition spent was not \
                                 released"
                            );
                        }
                    }
                }
                Err(e) => warn!(
                    activity_id = %hex::encode(activity_id),
                    error = %e,
                    "the notes of a spend whose input another transition spent were not read; \
                     they stay reserved"
                ),
            }
        }
        match store.get_activity_by_entry_id(*id, activity_id) {
            Ok(Some(entry)) if entry.status == ShieldedActivityStatus::Pending => {
                let failed = with_status(&entry, ShieldedActivityStatus::Failed, None);
                if let Err(e) = store.save_activity(*id, &failed) {
                    warn!(
                        activity_id = %hex::encode(activity_id),
                        error = %e,
                        "the row of a spend whose input another transition spent was not saved \
                         as failed; the host is still told"
                    );
                }
                changeset.record_activity_entry(*id, failed);
            }
            Ok(_) => {}
            Err(e) => warn!(
                activity_id = %hex::encode(activity_id),
                error = %e,
                "the row of a spend whose input another transition spent was not read; it stays \
                 pending"
            ),
        }
        info!(
            wallet_id = %hex::encode(id.wallet_id),
            account = id.account_index,
            activity_id = %hex::encode(activity_id),
            notes_released = covered,
            "another transition spent an input of a pending shielded spend, which can never \
             execute; it is failed"
        );
    }
}

pub(crate) async fn balances_across<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
) -> Result<BTreeMap<SubwalletId, u64>, PlatformWalletError> {
    let store = store.read().await;
    let mut out: BTreeMap<SubwalletId, u64> = BTreeMap::new();
    for (id, _) in subwallets {
        let balance = store
            .spendable_balance(*id)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        out.insert(*id, balance);
    }
    Ok(out)
}

/// Resume checkpoint for one foreign-key transient scan.
///
/// [`scan_notes_for_foreign_key`] has no subwallet store to persist a sync
/// watermark into, so without a checkpoint every call restarts the
/// proof-verified note stream at position zero — and a syntactically valid but
/// UNFUNDED invitation key (attacker-controlled input) turns every retry into
/// a full-history rescan (#4313 review finding d19c5cf84a9f). The checkpoint
/// bounds the repeat: within one cache, tree positions below
/// `resume_position` are streamed and trial-decrypted at most once per key, so
/// an unfunded key costs one full-history scan per cache lifetime, after which
/// each retry only covers new tree growth plus the mutable buffer chunk.
///
/// Funds-safety: the commitment tree is append-only and every full chunk is
/// immutable, so nothing below `resume_position` can change after it was
/// scanned; only the final (partial) buffer chunk can still receive notes, and
/// `resume_position` is never advanced past a partial chunk's `start_index` —
/// the same resume rule the subwallet sync applies (see
/// `ShieldedChunkBatch::is_partial`). A resumed scan therefore can never miss
/// a note a from-zero scan would have found. Deliberately in-memory only (no
/// persistence): a fresh process re-pays one full scan, which keeps this a
/// pure work bound with no stored state to invalidate.
///
/// Memory is bounded on BOTH axes (#4313 review finding d6b7be21f4a4). The
/// cache holds at most [`FOREIGN_SCAN_CHECKPOINT_CAP`] entries, and each
/// entry retains at most [`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] notes —
/// [`ForeignScanCheckpointCache::save`] bounds an over-budget checkpoint to
/// the budget's highest-value notes while its `resume_position` advances
/// normally (see [`bound_retained_notes`] for why that cannot change a
/// claim's outcome, and #4313 review finding df7d9c0f41ab for why refusing
/// the save whole stalled budget-exhausted retries forever). The notes
/// ride an `Arc<[ShieldedNote]>` so [`ForeignScanCheckpointCache::load`]
/// hands back a shared handle instead of deep-copying the vector — the old
/// `Vec` clone transiently doubled an entry's memory while the cached
/// original stayed live.
#[derive(Clone)]
struct ForeignScanCheckpoint {
    /// First tree position the next scan must cover; every position strictly
    /// below it has already been streamed and trial-decrypted for this key.
    /// Always a full-chunk boundary (and re-aligned down on use).
    resume_position: u64,
    /// Notes that decrypted under the key at positions strictly below
    /// `resume_position` — bounded to the
    /// [`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] highest-value ones when more
    /// decrypted than the budget (see [`bound_retained_notes`]). Positions
    /// at/above `resume_position` are re-derived on resume, so buffer-chunk
    /// notes are never carried here (no duplicates on rescan). Shared (never
    /// mutated in place): `load` clones the handle, not the notes.
    notes: Arc<[ShieldedNote]>,
}

/// Bounded, most-recently-used-last checkpoint list keyed by
/// [`foreign_scan_checkpoint_key`]. A `Vec` with linear search: the cap is
/// tiny, and eviction order (front = least recently used) falls out for free.
type ForeignScanCheckpoints = Vec<([u8; 32], ForeignScanCheckpoint)>;

/// Coordinator-owned cache of [`ForeignScanCheckpoint`]s.
///
/// Owned by `NetworkShieldedCoordinator` — NOT process-global — so a
/// checkpoint can never leak across chains (#4313 review findings
/// 6118148e4547 / cr-4d2aa8ce): each coordinator is pinned to one network AND
/// one on-disk tree store, so two devnets that both answer to
/// `Network::Devnet` still get distinct caches, and a resume position
/// computed against one chain's tree can never skip a funded note at an
/// earlier position on another chain's tree. Dropping the coordinator drops
/// its cache — no allocation-address aliasing is possible.
///
/// Concurrency: entries are read with [`load`](Self::load) (clone, NOT
/// remove) and written with [`save`](Self::save), which only advances a
/// key's `resume_position` monotonically. A caller cancelled between the two
/// therefore leaves the previous checkpoint intact instead of destroying it
/// (#4313 review finding cr-4808dde4: the old take-then-put-back scheme lost
/// the entry if the taker's future was dropped mid-scan). Same-key callers
/// are additionally serialized end-to-end by the claim-lifecycle guard
/// (`operations::ForeignClaimGuards`); the internal mutex is sync-only and
/// never held across an await.
#[derive(Default)]
pub struct ForeignScanCheckpointCache {
    entries: Mutex<ForeignScanCheckpoints>,
}

/// At most this many foreign keys keep a checkpoint. One claim flow touches
/// one key, so this covers concurrent/retried claims while capping what
/// hostile key churn can pin in memory (churn also cannot force rescans of
/// OTHER keys — an evicted key merely re-pays its own full scan).
const FOREIGN_SCAN_CHECKPOINT_CAP: usize = 8;

/// At most this many notes retained per checkpoint (#4313 review finding
/// d6b7be21f4a4). A WELL-FORMED one-time invitation key funds 1–2 notes, but
/// nothing enforces that on chain: the invitation's Orchard address is
/// published to the invitee, so an untrusted inviter can fund it with
/// arbitrarily many small notes, and without this bound every one of them —
/// each ~200 bytes of decrypted, serialized note — would be retained across
/// budgeted retries. 16 gives legitimate multi-note funding an order of
/// magnitude of headroom while capping the whole cache at
/// [`FOREIGN_SCAN_CHECKPOINT_CAP`] × 16 notes (a few tens of KB).
///
/// Exceeding it retains the budget's HIGHEST-VALUE notes and still advances
/// the resume position — see [`ForeignScanCheckpointCache::save`] and
/// [`bound_retained_notes`] for why dropping only the lowest-value notes
/// cannot fail a genuinely funded claim (one bundle spends at most the
/// structural action cap's worth of notes, which this budget covers, and
/// selection is largest-value-first). Refusing the over-budget save whole
/// (this constant's original enforcement) froze the resume position: every
/// budget-exhausted retry rescanned the same window and a funding note
/// beyond it became permanently unreachable (#4313 review finding
/// df7d9c0f41ab). Correctness never depends on a checkpoint existing — a
/// missing entry merely costs a rescan the per-attempt
/// [`FOREIGN_SCAN_BATCH_BUDGET`] keeps bounded.
const FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET: usize = 16;

impl ForeignScanCheckpointCache {
    /// Clone the checkpoint for `key`, if present, marking it most recently
    /// used. The entry stays in the cache — see the type-level concurrency
    /// note — and the clone is CHEAP: the notes are an `Arc<[ShieldedNote]>`,
    /// so the caller shares the cached allocation instead of deep-copying it
    /// (the old `Vec` clone transiently doubled the entry's memory, #4313
    /// review finding d6b7be21f4a4).
    fn load(&self, key: &[u8; 32]) -> Option<ForeignScanCheckpoint> {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.iter().position(|(k, _)| k == key).map(|i| {
            let entry = map.remove(i);
            let checkpoint = entry.1.clone();
            map.push(entry);
            checkpoint
        })
    }

    /// Insert/replace the checkpoint for `key` as most recently used,
    /// evicting the least recently used entry beyond
    /// [`FOREIGN_SCAN_CHECKPOINT_CAP`]. Monotonic: an existing entry is only
    /// replaced by one whose `resume_position` is at least as far along, so
    /// no writer can rewind another's progress.
    ///
    /// Bounded: a checkpoint retaining more than
    /// [`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] notes keeps only the budget's
    /// HIGHEST-VALUE notes (via [`bound_retained_notes`]) — and its
    /// `resume_position` still advances, so budget-exhausted retries always
    /// make progress. Refusing the save whole (the previous repair of
    /// finding d6b7be21f4a4) capped memory but froze the position: with an
    /// over-budget note set below the resume point, EVERY save was refused,
    /// each retry reloaded the same old checkpoint and rescanned the same
    /// window, and a funding note beyond that window became permanently
    /// unreachable (#4313 review finding df7d9c0f41ab). See
    /// [`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] for why dropping only the
    /// lowest-value notes cannot change a claim's outcome.
    fn save(&self, key: [u8; 32], checkpoint: ForeignScanCheckpoint) {
        let checkpoint = bound_retained_notes(checkpoint);
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(i) = map.iter().position(|(k, _)| k == &key) {
            if map[i].1.resume_position > checkpoint.resume_position {
                return;
            }
            map.remove(i);
        }
        while map.len() >= FOREIGN_SCAN_CHECKPOINT_CAP {
            map.remove(0);
        }
        map.push((key, checkpoint));
    }
}

/// Bound a checkpoint's retained notes to the
/// [`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] HIGHEST-VALUE ones, keeping the
/// resume position intact. A within-budget checkpoint passes through
/// untouched (sharing its allocation — the common path allocates nothing).
///
/// Dropping only the lowest-value notes is CLAIM-LOSSLESS: note selection is
/// largest-value-first (`note_selection::select_notes`), and one claim spends
/// its notes inside a single transition whose action count is structurally
/// capped at `max_shielded_transition_actions` — which the budget covers
/// (pinned by `checkpoint_note_budget_covers_a_full_claim_bundle`), and each
/// action spends at most one note. The k highest-value notes therefore
/// dominate every subset a bundle could spend: any denomination coverable
/// from the full set is coverable from the retained set, so — unlike the
/// blind truncation the d6b7be21f4a4 round rejected — this bound can never
/// fail a genuinely funded claim. Value the dropped dust represented is
/// value no single bundle could have spent anyway.
///
/// Ties break toward the LOWER position, making the retained set a
/// deterministic function of the full set under a total order — so bounding
/// is merge-exact across passes: re-bounding a previously bounded set plus
/// new finds yields exactly what bounding the full set once would have.
fn bound_retained_notes(checkpoint: ForeignScanCheckpoint) -> ForeignScanCheckpoint {
    if checkpoint.notes.len() <= FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET {
        return checkpoint;
    }
    let mut notes: Vec<ShieldedNote> = checkpoint.notes.iter().cloned().collect();
    notes.sort_by(|a, b| b.value.cmp(&a.value).then(a.position.cmp(&b.position)));
    notes.truncate(FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET);
    // Back to position order: carried notes are position-filtered against the
    // aligned resume start on load, and the scan's returned set stays in
    // discovery order.
    notes.sort_by_key(|n| n.position);
    ForeignScanCheckpoint {
        resume_position: checkpoint.resume_position,
        notes: notes.into(),
    }
}

/// Deterministic checkpoint key for a foreign one-time key. Domain-separated
/// from `one_time_claim_record_key` (operations.rs) so the two keyspaces can
/// never alias, and hashed so the raw FVK bytes are not retained in the map.
fn foreign_scan_checkpoint_key(fvk: &grovedb_commitment_tree::FullViewingKey) -> [u8; 32] {
    use dashcore::hashes::sha256;

    let mut preimage = Vec::with_capacity(96 + 44);
    preimage.extend_from_slice(b"platform-wallet:foreign-scan-checkpoint:v1");
    preimage.extend_from_slice(&fvk.to_bytes());
    sha256::Hash::hash(&preimage).to_byte_array()
}

/// Build the checkpoint to persist after covering the tree through
/// `scanned_through`: only notes on immutable, fully-consumed chunks
/// (position strictly below the resume point) are carried — notes inside the
/// mutable buffer chunk are re-derived on the next pass.
///
/// `carried` is the note slice inherited from the loaded checkpoint (every
/// position strictly below the pass's aligned start, hence below
/// `scanned_through`); `new_found` is what THIS pass decrypted. When the pass
/// found nothing on an immutable chunk the carried `Arc` is reused as-is —
/// no allocation, and the cache keeps sharing the same slice the scan read.
fn foreign_scan_checkpoint_below(
    scanned_through: u64,
    carried: &Arc<[ShieldedNote]>,
    new_found: &[ShieldedNote],
) -> ForeignScanCheckpoint {
    let mut new_below = new_found
        .iter()
        .filter(|n| n.position < scanned_through)
        .peekable();
    let notes: Arc<[ShieldedNote]> = if new_below.peek().is_none() {
        Arc::clone(carried)
    } else {
        carried.iter().chain(new_below).cloned().collect()
    };
    ForeignScanCheckpoint {
        resume_position: scanned_through,
        notes,
    }
}

/// Transiently scan the shielded-note set for a FOREIGN Orchard key (the
/// L2-invitation *claim* path).
///
/// Streams the on-chain encrypted notes with `ivk` as the driver key and
/// collects every note that decrypts under it into a store [`ShieldedNote`]
/// (position, cmx, per-`fvk` nullifier, value, and the 115-byte serialized
/// note). Unlike the regular sync path this touches NO store: the notes belong
/// to a one-time invitation spending key that is not tracked in any subwallet,
/// so they are re-derived from the network on demand and never persisted here.
///
/// The scan stops early as soon as the accumulated value reaches
/// `stop_at_value` — a one-time invitation key holds exactly its funding, so
/// there is no reason to keep streaming past the note(s) that fund it. If the
/// key's value never reaches `stop_at_value`, the tree is scanned to the tip
/// and whatever was found is returned; the caller's note selection then
/// surfaces the typed insufficient-value error.
///
/// Note: shielded notes are indexed by tree POSITION and this tree exposes no
/// height→position oracle (a chunk's `block_height` is the proof-tip height, not
/// a per-note inclusion height — see [`ShieldedChunkBatch`]), so a caller's
/// birth-height hint cannot seed the scan start. The rescan bound is instead a
/// coordinator-owned [`ForeignScanCheckpoint`] (in `checkpoints` — see
/// [`ForeignScanCheckpointCache`] for the chain-isolation and
/// cancellation-safety contract): the first scan for a key covers the
/// full history from position 0 (never risking a missed note), and every later
/// scan for the SAME key resumes past the immutable chunks it already covered —
/// so a valid-but-unfunded invitation key costs bounded work per attempt,
/// never a restart (#4313 review finding d19c5cf84a9f).
/// Progress is checkpointed even when the stream errors mid-scan, so an
/// interrupted retry resumes rather than restarting. Same-key calls are
/// serialized by the caller's per-FVK claim guard, so two scans never
/// interleave on one key.
///
/// Each ATTEMPT is additionally budgeted at [`FOREIGN_SCAN_BATCH_BUDGET`]
/// stream batches (#4306): exhausting the budget before the value is covered
/// checkpoints the position reached and returns the retryable
/// [`PlatformWalletError::ShieldedForeignScanBudgetExhausted`] instead of
/// scanning on — hosts render it as "still searching, retry", never as an
/// invalid or unfunded invitation.
///
/// Retained MEMORY is bounded independently of the work bound
/// ([`FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`], #4313 review finding
/// d6b7be21f4a4): an inviter who floods the published invitation address
/// with many small notes cannot pin them all in the checkpoint — the
/// checkpoint keeps the budget's highest-value notes (a set that dominates
/// anything one claim bundle could spend — see [`bound_retained_notes`])
/// while resume progress still compounds across retries (#4313 review
/// finding df7d9c0f41ab).
///
/// [`ShieldedChunkBatch`]: dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch
pub(crate) async fn scan_notes_for_foreign_key(
    sdk: &Arc<dash_sdk::Sdk>,
    checkpoints: &ForeignScanCheckpointCache,
    fvk: &grovedb_commitment_tree::FullViewingKey,
    ivk: &grovedb_commitment_tree::IncomingViewingKey,
    stop_at_value: u64,
) -> Result<Vec<ShieldedNote>, PlatformWalletError> {
    use grovedb_commitment_tree::PreparedIncomingViewingKey;

    let checkpoint_key = foreign_scan_checkpoint_key(fvk);
    let (carried, resume_position) = match checkpoints.load(&checkpoint_key) {
        Some(cp) => (cp.notes, cp.resume_position),
        None => (Arc::from(Vec::new()), 0),
    };

    // The stream start must sit on an on-chain MMR chunk boundary; align DOWN
    // so a resume can only over-scan, never skip. Checkpointed notes at/above
    // the aligned start would be re-found by the rescan below — drop them so
    // they cannot duplicate (defensive: persisted resume positions are already
    // chunk-aligned and their notes strictly below, so the filtered copy is
    // only ever materialized on that impossible path; the ordinary path keeps
    // sharing the cache's own allocation).
    let aligned_start = (resume_position / CHUNK_SIZE) * CHUNK_SIZE;
    let carried: Arc<[ShieldedNote]> = if carried.iter().any(|n| n.position >= aligned_start) {
        carried
            .iter()
            .filter(|n| n.position < aligned_start)
            .cloned()
            .collect()
    } else {
        carried
    };
    let total: u64 = carried
        .iter()
        .fold(0u64, |acc, n| acc.saturating_add(n.value));

    if aligned_start > 0 {
        debug!(
            aligned_start,
            checkpointed_notes = carried.len(),
            checkpointed_value = total,
            "Foreign-key scan resuming from coordinator-owned checkpoint"
        );
    }

    // Checkpointed notes already cover the requested value: no network work.
    // Safe because note contents at a scanned position are immutable
    // (append-only tree) and spent-ness is not decided here — the caller's
    // selection/preflight re-verifies nullifier status against the chain,
    // exactly as it does for freshly scanned notes.
    if total >= stop_at_value && !carried.is_empty() {
        checkpoints.save(
            checkpoint_key,
            foreign_scan_checkpoint_below(aligned_start, &carried, &[]),
        );
        return Ok(carried.to_vec());
    }

    let prepared = PreparedIncomingViewingKey::new(ivk);
    let stream = sync_shielded_notes_stream(sdk, &prepared, aligned_start, None);
    scan_foreign_stream_with_budget(
        stream,
        checkpoints,
        checkpoint_key,
        fvk,
        stop_at_value,
        aligned_start,
        carried,
        total,
        FOREIGN_SCAN_BATCH_BUDGET,
    )
    .await
}

/// The budgeted consumption loop of [`scan_notes_for_foreign_key`], generic
/// over the batch stream so the budget/checkpoint behavior is unit-testable
/// without a network (`sync_shielded_notes_stream` is the sole production
/// stream).
///
/// Consumes at most `batch_budget` batches per call. Exhausting the budget
/// before the value is covered checkpoints `scanned_through` and returns the
/// RETRYABLE [`PlatformWalletError::ShieldedForeignScanBudgetExhausted`] — the
/// next attempt resumes from the checkpoint, so attempts compound (see
/// [`FOREIGN_SCAN_BATCH_BUDGET`] for the #4306 threat model). A partial
/// (buffer) batch is end-of-stream, so it never trips the budget — an
/// exhausted-tree scan returns `Ok` with whatever was found, exactly as
/// before.
///
/// `carried` is the (shared, read-only) note slice from the loaded
/// checkpoint; this pass's own finds accumulate in a separate vector and the
/// two are only combined when a checkpoint is saved or the scan completes.
/// Every save is subject to the retained-note budget — see
/// [`ForeignScanCheckpointCache::save`]: an over-budget save is bounded to
/// the highest-value notes with its position intact, so retries always
/// resume past the window this attempt covered.
#[allow(clippy::too_many_arguments)]
async fn scan_foreign_stream_with_budget<St, E>(
    stream: St,
    checkpoints: &ForeignScanCheckpointCache,
    checkpoint_key: [u8; 32],
    fvk: &grovedb_commitment_tree::FullViewingKey,
    stop_at_value: u64,
    aligned_start: u64,
    carried: Arc<[ShieldedNote]>,
    mut total: u64,
    batch_budget: u64,
) -> Result<Vec<ShieldedNote>, PlatformWalletError>
where
    St: futures::Stream<
        Item = Result<dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch, E>,
    >,
    E: std::fmt::Display,
{
    futures::pin_mut!(stream);

    // How far this pass has FULLY covered the tree: advanced past the end of
    // every immutable full chunk consumed, held AT a partial (buffer) chunk's
    // `start_index` because that chunk may still receive notes.
    let mut scanned_through = aligned_start;
    let mut batches_consumed: u64 = 0;
    let mut new_found: Vec<ShieldedNote> = Vec::new();
    while let Some(batch) = stream.next().await {
        let batch = match batch {
            Ok(batch) => batch,
            Err(e) => {
                // Persist partial progress: the retry that follows this error
                // resumes here instead of re-paying the whole scan.
                checkpoints.save(
                    checkpoint_key,
                    foreign_scan_checkpoint_below(scanned_through, &carried, &new_found),
                );
                return Err(PlatformWalletError::ShieldedSyncFailed(e.to_string()));
            }
        };
        let batch_is_partial = batch.is_partial;
        scanned_through = if batch_is_partial {
            batch.start_index
        } else {
            batch.start_index + batch.notes.len() as u64
        };
        for dn in batch.decrypted {
            let value = dn.note.value().inner();
            let nullifier = dn.note.nullifier(fvk).to_bytes();
            new_found.push(ShieldedNote {
                position: dn.position,
                cmx: dn.cmx,
                nullifier,
                block_height: batch.block_height,
                is_spent: false,
                value,
                note_data: serialize_note(&dn.note),
            });
            total = total.saturating_add(value);
        }
        // A one-time key holds exactly its funding — stop once it's covered.
        if total >= stop_at_value {
            break;
        }
        // Per-attempt work bound (#4306). Checked AFTER the value test so a
        // budget's final batch covering the value still completes normally,
        // and never on a partial batch — that is end-of-stream, where the
        // ordinary exhausted-tree return below is the right outcome.
        batches_consumed += 1;
        if !batch_is_partial && batches_consumed >= batch_budget {
            checkpoints.save(
                checkpoint_key,
                foreign_scan_checkpoint_below(scanned_through, &carried, &new_found),
            );
            return Err(PlatformWalletError::ShieldedForeignScanBudgetExhausted {
                scanned_through,
            });
        }
    }

    checkpoints.save(
        checkpoint_key,
        foreign_scan_checkpoint_below(scanned_through, &carried, &new_found),
    );
    let mut found = carried.to_vec();
    found.append(&mut new_found);
    Ok(found)
}

/// One decrypted note discovered during a sync pass.
#[derive(Clone)]
struct DiscoveredNote {
    position: u64,
    cmx: [u8; 32],
    note: OrchardNote,
    block_height: u64,
}

/// One outgoing (sent) note recovered via OVK during a sync pass.
#[derive(Clone)]
struct RecoveredOutgoing {
    note: OrchardNote,
    recipient: PaymentAddress,
    memo: [u8; dash_sdk::platform::shielded::DASH_MEMO_SIZE],
    block_height: u64,
}

#[allow(dead_code)]
fn _unused_payment_address(_pa: PaymentAddress) {}

pub(super) fn serialize_note(note: &grovedb_commitment_tree::Note) -> Vec<u8> {
    let mut data = Vec::with_capacity(115);
    data.extend_from_slice(&note.recipient().to_raw_address_bytes());
    data.extend_from_slice(&note.value().inner().to_le_bytes());
    data.extend_from_slice(&note.rho().to_bytes());
    data.extend_from_slice(note.rseed().as_bytes());
    data
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod ovk_recovery_tests;

/// Budget/checkpoint behavior of the foreign-key claim scan (#4306):
/// per-attempt bound, retryable pause, resume-not-restart.
#[cfg(test)]
mod foreign_scan_budget_tests;

#[cfg(test)]
mod shield_decrypt_tests;

#[cfg(test)]
mod ovk_builder_roundtrip_tests;

#[cfg(test)]
mod memo_roundtrip_tests;

#[cfg(test)]
mod cancel_tests;

#[cfg(test)]
mod concurrent_sync_tests;

#[cfg(test)]
mod range_gap_tests;

#[cfg(test)]
mod lock_contention_tests;
#[cfg(test)]
mod spent_elsewhere_tests;
