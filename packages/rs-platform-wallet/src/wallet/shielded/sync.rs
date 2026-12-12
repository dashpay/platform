//! Multi-subwallet shielded note synchronization with scan-based spend detection.
//!
//! Fetches encrypted notes once per network pass, trial-decrypts against every registered
//! subwallet's IVK, appends commitments once to the shared tree (`marked = true` for witness
//! completeness across bind orderings), recovers sent history via OVK, and replays scanned
//! action nullifiers to mark spent notes and fail competing pending spends.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::{Arc, Mutex, MutexGuard};

use dash_sdk::platform::shielded::notes_sync::types::{ShieldedChunkBatch, ShieldedSyncConfig};
use dash_sdk::platform::shielded::{
    sync_shielded_notes_stream, try_decrypt_note, try_recover_outgoing_note, DASH_MEMO_SIZE,
};
use dash_sdk::Sdk;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;
use futures::{Stream, StreamExt};
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note as OrchardNote, PaymentAddress};
use tokio::sync::{RwLock, RwLockWriteGuard};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::activity::ShieldedActivityStatus;
use super::activity_recorder::with_status;
use super::coordinator::{ShieldedProgressCallback, ShieldedTreeProgressCallback};
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::{
    PendingRedrive, ShieldedNote, ShieldedOutgoingNote, ShieldedStore, SubwalletId,
};
use super::tips::is_shielded_identity_account;
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;

/// On-chain MMR chunk size (`1 << 11 = 2048`), matching `SHIELDED_NOTES_CHUNK_POWER` in Drive.
pub(super) const CHUNK_SIZE: u64 = 2048;

/// In-flight chunk fetches per note-sync stream; tests mock this many chunks.
const MAX_CONCURRENT_CHUNK_FETCHES: usize = 16;

/// Leaves appended per store write-lock hold to bound latency for concurrent spends.
const APPEND_SLICE: usize = 256;

fn store_err(e: impl Display) -> PlatformWalletError {
    PlatformWalletError::ShieldedStoreError(e.to_string())
}

fn tree_err(e: impl Display) -> PlatformWalletError {
    PlatformWalletError::ShieldedTreeUpdateFailed(e.to_string())
}

/// Result of one note-sync pass.
#[derive(Debug, Clone, Default)]
pub struct SyncNotesResult {
    pub new_notes_per_account: BTreeMap<u32, usize>,
    /// New positions scanned this pass (`>= already_have`, excluding chunk-boundary re-fetches).
    pub total_scanned: u64,
}

impl SyncNotesResult {
    pub fn total_new_notes(&self) -> usize {
        self.new_notes_per_account.values().sum()
    }
}

/// Summary of a full sync (notes + nullifiers + balances).
#[derive(Debug, Clone, Default)]
pub struct ShieldedSyncSummary {
    pub notes_result: SyncNotesResult,
    pub newly_spent_per_account: BTreeMap<u32, usize>,
    pub balances: BTreeMap<u32, u64>,
    /// True when short-circuited by [`super::CAUGHT_UP_COOLDOWN`] (local balances only).
    pub is_cooldown_skip: bool,
}

impl ShieldedSyncSummary {
    /// Sum of unspent balances across all accounts; rejects `u64` overflow.
    pub fn balance_total(&self) -> Result<u64, PlatformWalletError> {
        checked_balance_sum(self.balances.values())
    }

    /// Sum of unspent balances across ordinary (non-identity) accounts; rejects `u64` overflow.
    pub fn ordinary_balance_total(&self) -> Result<u64, PlatformWalletError> {
        checked_balance_sum(
            self.balances
                .iter()
                .filter(|(account, _)| !is_shielded_identity_account(**account))
                .map(|(_, balance)| balance),
        )
    }

    pub fn total_newly_spent(&self) -> usize {
        self.newly_spent_per_account.values().sum()
    }
}

fn checked_balance_sum<'a>(
    mut balances: impl Iterator<Item = &'a u64>,
) -> Result<u64, PlatformWalletError> {
    balances.try_fold(0u64, |total, balance| {
        total
            .checked_add(*balance)
            .ok_or_else(|| store_err("wallet-wide shielded balance exceeds u64"))
    })
}

/// Result of a multi-subwallet note-sync pass.
#[derive(Debug, Clone, Default)]
pub struct MultiSyncNotesResult {
    pub per_subwallet_new_notes: BTreeMap<SubwalletId, usize>,
    pub per_subwallet_newly_spent: BTreeMap<SubwalletId, usize>,
    pub total_scanned: u64,
    pub changeset: ShieldedChangeSet,
    /// Highest proved height where the contiguous scanned run reached `batch.total_count`.
    pub covered_height: Option<u64>,
}

impl MultiSyncNotesResult {
    pub fn total_new_notes(&self) -> usize {
        self.per_subwallet_new_notes.values().sum()
    }

    pub fn per_account_for(&self, wallet_id: WalletId) -> BTreeMap<u32, usize> {
        self.per_subwallet_new_notes
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect()
    }
}

/// Monotonic generation counters bumped under the store write guard by lifecycle mutations
/// (re-bind, restore, removal, Clear) so in-flight lock-free sync passes detect staleness.
#[derive(Debug, Default)]
pub(crate) struct StoreEpoch(Mutex<Generations>);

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
    fn lock(&self) -> MutexGuard<'_, Generations> {
        lock_unpoisoned(&self.0)
    }

    /// Snapshot current generations before reading the account registry and store.
    pub(crate) fn watch(&self) -> EpochWatch<'_> {
        EpochWatch {
            epoch: self,
            observed: self.lock().clone(),
        }
    }

    /// Invalidate in-flight passes scanning any subwallet of `wallet_id`.
    pub(crate) fn bump_wallet<S: ShieldedStore>(
        &self,
        _guard: &mut RwLockWriteGuard<'_, S>,
        wallet_id: WalletId,
    ) {
        *self.lock().wallets.entry(wallet_id).or_default() += 1;
    }

    /// Record that `ids`' store state was purged so committed passes skip queueing stale changesets.
    pub(crate) fn bump_purged<S: ShieldedStore>(
        &self,
        _guard: &mut RwLockWriteGuard<'_, S>,
        ids: impl IntoIterator<Item = SubwalletId>,
    ) {
        let mut g = self.lock();
        for id in ids {
            *g.purges.entry(id).or_default() += 1;
        }
    }

    /// Invalidate every in-flight pass (shared tree mutated/cleared).
    pub(crate) fn bump_all<S: ShieldedStore>(&self, _guard: &mut RwLockWriteGuard<'_, S>) {
        let mut g = self.lock();
        g.tree += 1;
        g.wallets.clear();
        g.purges.clear();
    }
}

/// Generations observed by a sync pass before snapshotting.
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
    Completed(MultiSyncNotesResult),
    /// Concurrent store/registry change invalidated the snapshot mid-download; caller retries.
    Superseded,
    /// `cancel` fired before the stream ended; tree appends kept, nothing published.
    Cancelled,
    /// Fetched ranges had an unread gap; tree appends up to the gap kept, nothing published.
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

enum AppendOutcome {
    Appended,
    Cancelled,
    Superseded,
}

/// Mutable state for one lock-free streaming sync pass.
struct SyncPassState {
    watermarks: BTreeMap<SubwalletId, u64>,
    already_have: u64,
    aligned_start: u64,
    tree_size: u64,
    total_target: u64,
    leaves_committed: u64,
    total_notes_scanned: u64,
    last_nonempty: Option<(u64, bool)>,
    scanned_to: u64,
    covered_height: Option<u64>,
    highest_batch_height: Option<u64>,
    decrypted_by_subwallet: BTreeMap<SubwalletId, Vec<DiscoveredNote>>,
    recovered_outgoing_by_subwallet: BTreeMap<SubwalletId, Vec<RecoveredOutgoing>>,
    scanned_actions: Vec<ScannedAction>,
}

impl SyncPassState {
    /// Snapshot per-subwallet watermarks and shared tree size under a short store read lock.
    async fn snapshot<S: ShieldedStore>(
        store: &RwLock<S>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, PlatformWalletError> {
        let Some(guard) = cancel.run_until_cancelled(store.read()).await else {
            debug!("Shielded note sync cancelled while waiting for the store lock");
            return Ok(None);
        };
        let mut watermarks = BTreeMap::new();
        let mut min_idx: Option<u64> = None;
        for (id, _) in subwallets {
            let idx = guard.last_synced_note_index(*id).map_err(store_err)?;
            watermarks.insert(*id, idx);
            min_idx = Some(min_idx.map_or(idx, |m| m.min(idx)));
        }
        let tree_size = guard.tree_size().map_err(store_err)?;
        let already_have = min_idx.unwrap_or(0);
        let aligned_start = (already_have / CHUNK_SIZE) * CHUNK_SIZE;
        info!(
            subwallets = subwallets.len(),
            already_have, aligned_start, tree_size, "Starting multi-subwallet shielded note sync"
        );
        Ok(Some(Self {
            watermarks,
            already_have,
            aligned_start,
            tree_size,
            total_target: tree_size,
            leaves_committed: tree_size,
            total_notes_scanned: 0,
            last_nonempty: None,
            scanned_to: aligned_start,
            covered_height: None,
            highest_batch_height: None,
            decrypted_by_subwallet: BTreeMap::new(),
            recovered_outgoing_by_subwallet: BTreeMap::new(),
            scanned_actions: Vec::new(),
        }))
    }

    /// Validate all notes in `batch`, record scanned actions, and collect commitments beyond `tree_size`.
    fn collect_batch_commitments(
        &mut self,
        batch: &ShieldedChunkBatch,
    ) -> Result<Vec<[u8; 32]>, PlatformWalletError> {
        let mut new_commitments = Vec::new();
        for (i, raw) in batch.notes.iter().enumerate() {
            let nullifier: [u8; 32] = raw.nullifier.as_slice().try_into().map_err(|_| {
                PlatformWalletError::ShieldedSyncFailed("Invalid nullifier length".into())
            })?;
            let cmx: [u8; 32] = raw.cmx.as_slice().try_into().map_err(|_| {
                PlatformWalletError::ShieldedSyncFailed("Invalid cmx length".into())
            })?;
            self.scanned_actions.push(ScannedAction {
                nullifier,
                cmx,
                proved_at: batch.block_height,
            });
            if batch.start_index + i as u64 >= self.tree_size {
                new_commitments.push(cmx);
            }
        }
        Ok(new_commitments)
    }

    /// Append commitments in `APPEND_SLICE`-sized store write-lock holds, re-validating epoch + size.
    async fn append_commitments<S: ShieldedStore>(
        &mut self,
        store: &RwLock<S>,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        new_commitments: &[[u8; 32]],
        cancel: &CancellationToken,
    ) -> Result<AppendOutcome, PlatformWalletError> {
        for slice in new_commitments.chunks(APPEND_SLICE) {
            let Some(mut guard) = cancel.run_until_cancelled(store.write()).await else {
                return Ok(AppendOutcome::Cancelled);
            };
            if !snapshot_still_current(&*guard, epoch, subwallets, self.leaves_committed)? {
                return Ok(AppendOutcome::Superseded);
            }
            for cmx in slice {
                guard.append_commitment(cmx, true).map_err(tree_err)?;
                self.leaves_committed += 1;
            }
        }
        Ok(AppendOutcome::Appended)
    }

    /// Trial-decrypt `batch` for all subwallets (driver comes pre-decrypted) and recover OVK sends.
    fn decrypt_batch(
        &mut self,
        batch: ShieldedChunkBatch,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
    ) {
        let bh = batch.block_height;
        let driver = self
            .decrypted_by_subwallet
            .entry(subwallets[0].0)
            .or_default();
        driver.extend(batch.decrypted.into_iter().map(|dn| DiscoveredNote {
            position: dn.position,
            cmx: dn.cmx,
            note: dn.note,
            block_height: bh,
        }));
        for (id, views) in subwallets.iter().skip(1) {
            for (i, raw) in batch.notes.iter().enumerate() {
                if let (Some((note, _)), Ok(cmx)) = (
                    try_decrypt_note(&views.prepared_ivk, raw),
                    <[u8; 32]>::try_from(raw.cmx.as_slice()),
                ) {
                    self.decrypted_by_subwallet
                        .entry(*id)
                        .or_default()
                        .push(DiscoveredNote {
                            position: batch.start_index + i as u64,
                            cmx,
                            note,
                            block_height: bh,
                        });
                }
            }
        }
        for (id, views) in subwallets {
            for raw in &batch.notes {
                if let Some((note, recipient, memo)) =
                    try_recover_outgoing_note(&views.outgoing_viewing_key, raw)
                {
                    self.recovered_outgoing_by_subwallet
                        .entry(*id)
                        .or_default()
                        .push(RecoveredOutgoing {
                            note,
                            recipient,
                            memo,
                            block_height: bh,
                        });
                }
            }
        }
    }

    /// Checkpoint tree, persist spend scan height + notes + outgoing notes, reconcile nullifiers,
    /// and advance watermarks atomically under one write-lock hold.
    async fn append_and_checkpoint<S: ShieldedStore>(
        &self,
        store: &RwLock<S>,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
    ) -> Result<NoteSyncOutcome, PlatformWalletError> {
        let mut guard = store.write().await;
        if !snapshot_still_current(&*guard, epoch, subwallets, self.leaves_committed)? {
            return Ok(superseded(self.leaves_committed));
        }
        checkpoint_tree_at(&mut *guard, self.leaves_committed)?;
        if let (Some(height), false) = (self.highest_batch_height, self.scanned_actions.is_empty())
        {
            guard.note_spend_scan_height(height).map_err(store_err)?;
        }
        // Snapshot saved spend inputs BEFORE `mark_spent` can clear redrive records.
        let spent_elsewhere = spends_spent_elsewhere(
            &saved_spend_inputs(&*guard, subwallets),
            &self.scanned_actions,
        );
        let mut changeset = ShieldedChangeSet::default();
        let per_subwallet_new_notes =
            self.persist_notes_and_outgoing(&mut *guard, subwallets, &mut changeset)?;
        let per_subwallet_newly_spent =
            self.reconcile_nullifiers(&mut *guard, subwallets, &spent_elsewhere, &mut changeset)?;
        self.publish_watermarks(&mut *guard, subwallets, &mut changeset)?;
        drop(guard);

        info!(
            new_notes_total = per_subwallet_new_notes.values().sum::<usize>(),
            new_index = self.scanned_to,
            "Multi-subwallet shielded sync finished"
        );
        Ok(NoteSyncOutcome::Completed(MultiSyncNotesResult {
            per_subwallet_new_notes,
            per_subwallet_newly_spent,
            total_scanned: (self.aligned_start + self.total_notes_scanned)
                .saturating_sub(self.already_have),
            changeset,
            covered_height: self.covered_height,
        }))
    }

    fn persist_notes_and_outgoing<S: ShieldedStore>(
        &self,
        store: &mut S,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        changeset: &mut ShieldedChangeSet,
    ) -> Result<BTreeMap<SubwalletId, usize>, PlatformWalletError> {
        let mut per_subwallet_new_notes: BTreeMap<SubwalletId, usize> = BTreeMap::new();
        for (id, discovered) in &self.decrypted_by_subwallet {
            let Some((_, views)) = subwallets.iter().find(|(s, _)| s == id) else {
                continue;
            };
            let watermark = self.watermarks.get(id).copied().unwrap_or(0);
            for d in discovered.iter().filter(|d| d.position >= watermark) {
                let nullifier = d.note.nullifier(&views.full_viewing_key).to_bytes();
                let value = d.note.value().inner();
                debug!(wallet_id = %hex::encode(id.wallet_id), account = id.account_index, position = d.position, value, "Note DECRYPTED");
                // Preserve `is_spent` if a concurrent spend confirmed it while downloading.
                let is_spent = store.is_note_spent(*id, &nullifier).map_err(store_err)?;
                let note = ShieldedNote {
                    note_data: serialize_note(&d.note),
                    position: d.position,
                    cmx: d.cmx,
                    nullifier,
                    block_height: d.block_height,
                    is_spent,
                    value,
                };
                store.save_note(*id, &note).map_err(store_err)?;
                changeset.record_note(*id, note);
                *per_subwallet_new_notes.entry(*id).or_default() += 1;
            }
        }

        let mut new_outgoing = 0usize;
        for (id, recovered) in &self.recovered_outgoing_by_subwallet {
            for r in recovered {
                let outgoing = ShieldedOutgoingNote {
                    cmx: ExtractedNoteCommitment::from(r.note.commitment()).to_bytes(),
                    recipient: r.recipient.to_raw_address_bytes().to_vec(),
                    value: r.note.value().inner(),
                    memo: r.memo.to_vec(),
                    block_height: r.block_height,
                };
                if store
                    .record_outgoing_note(*id, &outgoing)
                    .map_err(store_err)?
                {
                    debug!(wallet_id = %hex::encode(id.wallet_id), account = id.account_index, value = outgoing.value, "Outgoing note RECOVERED via OVK");
                    changeset.record_outgoing_note(*id, outgoing);
                    new_outgoing += 1;
                }
            }
        }
        if new_outgoing > 0 {
            info!(
                new_outgoing_total = new_outgoing,
                "OVK-recovered outgoing notes this pass"
            );
        }
        Ok(per_subwallet_new_notes)
    }

    fn reconcile_nullifiers<S: ShieldedStore>(
        &self,
        store: &mut S,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        spent_elsewhere: &SpendsSpentElsewhere,
        changeset: &mut ShieldedChangeSet,
    ) -> Result<BTreeMap<SubwalletId, usize>, PlatformWalletError> {
        let ids: Vec<SubwalletId> = subwallets.iter().map(|(id, _)| *id).collect();
        let newly_spent = apply_scanned_nullifier_spends(
            store,
            &ids,
            self.scanned_actions.iter().map(|a| &a.nullifier),
            changeset,
        )
        .map_err(store_err)?;
        fail_spends_spent_elsewhere(store, spent_elsewhere, self.covered_height, changeset);
        Ok(newly_spent)
    }

    fn publish_watermarks<S: ShieldedStore>(
        &self,
        store: &mut S,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        changeset: &mut ShieldedChangeSet,
    ) -> Result<(), PlatformWalletError> {
        for (id, _) in subwallets {
            let advanced = self
                .watermarks
                .get(id)
                .copied()
                .unwrap_or(0)
                .max(self.scanned_to);
            store
                .set_last_synced_note_index(*id, advanced)
                .map_err(store_err)?;
            changeset.record_synced_index(*id, advanced);
        }
        Ok(())
    }
}

/// Single-fetch, multi-IVK sync pass across all registered `subwallets`.
pub(super) async fn sync_notes_across<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_progress: Option<&ShieldedProgressCallback>,
    on_tree_progress: Option<&ShieldedTreeProgressCallback>,
    cancel: &CancellationToken,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    sync_notes_from_stream(
        store,
        epoch,
        subwallets,
        on_tree_progress,
        cancel,
        |aligned_start, tree_size| {
            let mut config = ShieldedSyncConfig {
                max_concurrent: MAX_CONCURRENT_CHUNK_FETCHES,
                ..Default::default()
            };
            if let Some(cb) = on_progress {
                // Clamp downloaded >= tree_size so Checked <= Downloaded <= Total during re-scans.
                let cb = cb.clone();
                config.on_chunk_completed = Some(Arc::new(move |downloaded: u64, height: u64| {
                    cb(downloaded.max(tree_size), height);
                }));
            }
            sync_shielded_notes_stream(
                sdk,
                &subwallets[0].1.prepared_ivk,
                aligned_start,
                Some(config),
            )
        },
    )
    .await
}

/// Streaming note-sync consumer generic over batch source (`subwallets[0]` is the stream driver).
pub(super) async fn sync_notes_from_stream<S, F, St>(
    store: &Arc<RwLock<S>>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_tree_progress: Option<&ShieldedTreeProgressCallback>,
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
    let Some(mut state) = SyncPassState::snapshot(store, subwallets, cancel).await? else {
        return Ok(NoteSyncOutcome::Cancelled);
    };

    let mut stopped_at_gap = false;
    let cancelled = 'scan: {
        let stream = open_stream(state.aligned_start, state.tree_size);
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
            state.total_target = state.total_target.max(batch.total_count);
            if batch.start_index > state.scanned_to && !batch.notes.is_empty() {
                info!(
                    scanned_to = state.scanned_to,
                    next_range = batch.start_index,
                    "Shielded note sync stopped at gap"
                );
                stopped_at_gap = true;
                break 'scan false;
            }
            state.total_notes_scanned += batch.notes.len() as u64;
            state.highest_batch_height = state.highest_batch_height.max(Some(batch.block_height));
            if batch.start_index <= state.scanned_to {
                let end = batch.start_index.saturating_add(batch.notes.len() as u64);
                state.scanned_to = state.scanned_to.max(end);
                if end >= batch.total_count {
                    state.covered_height = state.covered_height.max(Some(batch.block_height));
                }
            }
            if !batch.notes.is_empty() {
                state.last_nonempty = Some((batch.start_index, batch.is_partial));
            }

            let new_commitments = state.collect_batch_commitments(&batch)?;
            match state
                .append_commitments(store, epoch, subwallets, &new_commitments, cancel)
                .await?
            {
                AppendOutcome::Appended => {}
                AppendOutcome::Cancelled => break 'scan true,
                AppendOutcome::Superseded => return Ok(superseded(state.leaves_committed)),
            }
            if let Some(cb) = on_tree_progress {
                cb(state.leaves_committed, state.total_target);
            }
            state.decrypt_batch(batch, subwallets);
        }
    };

    let next_start_index = match state.last_nonempty {
        Some((s, true)) => s,
        _ => state.aligned_start + state.total_notes_scanned,
    };
    info!(
        total_scanned = state.total_notes_scanned,
        decrypted_for_driver = state
            .decrypted_by_subwallet
            .get(&subwallets[0].0)
            .map_or(0, Vec::len),
        next_start_index,
        cancelled,
        stopped_at_gap,
        "SDK stream consumed"
    );

    if cancelled || stopped_at_gap {
        let outcome = if cancelled {
            NoteSyncOutcome::Cancelled
        } else {
            NoteSyncOutcome::StoppedAtGap
        };
        return finish_unpublished(store, epoch, subwallets, &state, outcome);
    }
    state.append_and_checkpoint(store, epoch, subwallets).await
}

fn snapshot_still_current<S: ShieldedStore>(
    store: &S,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    expected_tree_size: u64,
) -> Result<bool, PlatformWalletError> {
    Ok(epoch.still_current(subwallets)
        && store.tree_size().map_err(store_err)? == expected_tree_size)
}

fn superseded(leaves_committed: u64) -> NoteSyncOutcome {
    info!(
        leaves_committed,
        "Shielded note sync superseded by a concurrent store change; abandoning this pass"
    );
    NoteSyncOutcome::Superseded
}

/// End a cancelled or gap-stopped pass: opportunistically checkpoint appended leaves without waiting.
fn finish_unpublished<S: ShieldedStore>(
    store: &RwLock<S>,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    state: &SyncPassState,
    outcome: NoteSyncOutcome,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    let mut checkpointed = false;
    if state.leaves_committed > state.tree_size {
        if let Ok(mut guard) = store.try_write() {
            if snapshot_still_current(&*guard, epoch, subwallets, state.leaves_committed)? {
                checkpoint_tree_at(&mut *guard, state.leaves_committed)?;
                checkpointed = true;
            }
        }
    }
    info!(
        total_scanned = state.total_notes_scanned,
        leaves_committed = state.leaves_committed,
        checkpointed,
        ?outcome,
        "Shielded note sync stopped; tree progress kept, nothing published"
    );
    Ok(outcome)
}

/// Checkpoint the tree at its monotonic post-append leaf count (no-op if empty; hard-fails on u32 overflow).
fn checkpoint_tree_at<S: ShieldedStore>(
    store: &mut S,
    leaves_committed: u64,
) -> Result<(), PlatformWalletError> {
    if leaves_committed == 0 {
        return Ok(());
    }
    let id: u32 = leaves_committed.try_into().map_err(|_| {
        tree_err(format!(
            "commitment tree size {leaves_committed} exceeds u32 checkpoint-id range"
        ))
    })?;
    store.checkpoint_tree(id).map_err(tree_err)
}

/// Replay scanned action nullifiers against each subwallet's notes (must run after saving receipts).
fn apply_scanned_nullifier_spends<'a, S: ShieldedStore>(
    store: &mut S,
    subwallet_ids: &[SubwalletId],
    scanned_nullifiers: impl Iterator<Item = &'a [u8; 32]> + Clone,
    changeset: &mut ShieldedChangeSet,
) -> Result<BTreeMap<SubwalletId, usize>, S::Error> {
    let mut newly_spent = BTreeMap::new();
    if scanned_nullifiers.clone().next().is_none() {
        return Ok(newly_spent);
    }
    for id in subwallet_ids {
        let mut count = 0usize;
        for nf in scanned_nullifiers.clone() {
            if store.mark_spent(*id, nf)? {
                changeset.record_nullifier_spent(*id, *nf);
                count += 1;
            }
        }
        if count > 0 {
            newly_spent.insert(*id, count);
            info!(wallet_id = %hex::encode(id.wallet_id), account = id.account_index, spent_count = count, "Notes newly detected as spent (scan-based)");
        }
    }
    Ok(newly_spent)
}

struct SavedSpendInput {
    id: SubwalletId,
    cmx: [u8; 32],
    record: Arc<PendingRedrive>,
}

struct SpendSpentElsewhere {
    record: Arc<PendingRedrive>,
    proved_at: u64,
}

type SpendsSpentElsewhere = BTreeMap<(SubwalletId, [u8; 32]), SpendSpentElsewhere>;

struct ScannedAction {
    nullifier: [u8; 32],
    cmx: [u8; 32],
    proved_at: u64,
}

/// Saved spends where a scanned action with a different `cmx` spent one of their input nullifiers.
fn spends_spent_elsewhere(
    saved_inputs: &BTreeMap<[u8; 32], Vec<SavedSpendInput>>,
    scanned_actions: &[ScannedAction],
) -> SpendsSpentElsewhere {
    let mut out = SpendsSpentElsewhere::new();
    for action in scanned_actions {
        let Some(inputs) = saved_inputs.get(&action.nullifier) else {
            continue;
        };
        for input in inputs.iter().filter(|input| input.cmx != action.cmx) {
            out.entry((input.id, input.record.activity_id))
                .and_modify(|spend| spend.proved_at = spend.proved_at.max(action.proved_at))
                .or_insert_with(|| SpendSpentElsewhere {
                    record: Arc::clone(&input.record),
                    proved_at: action.proved_at,
                });
        }
    }
    out
}

fn saved_spend_inputs<S: ShieldedStore>(
    store: &S,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
) -> BTreeMap<[u8; 32], Vec<SavedSpendInput>> {
    let mut by_nf: BTreeMap<[u8; 32], Vec<SavedSpendInput>> = BTreeMap::new();
    for (id, _) in subwallets {
        let records = match store.pending_redrives(*id) {
            Ok(records) => records,
            Err(e) => {
                warn!(wallet_id = %hex::encode(id.wallet_id), account = id.account_index, error = %e, "saved spends were not read; skipping competing-spend detection");
                continue;
            }
        };
        for record in records.into_iter().filter(|r| !r.nullifiers.is_empty()) {
            let Ok(transition) = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes)
            else {
                continue;
            };
            let actions = shielded_actions(&transition);
            let record = Arc::new(record);
            for nf in &record.nullifiers {
                if let Some(action) = actions.iter().find(|a| a.nullifier == *nf) {
                    by_nf.entry(*nf).or_default().push(SavedSpendInput {
                        id: *id,
                        cmx: action.cmx,
                        record: Arc::clone(&record),
                    });
                }
            }
        }
    }
    by_nf
}

/// Drop redrive, mark pending activity Failed, and (once `covered_height >= proved_at`) release
/// still-reserved notes for spends invalidated by a competing transition.
fn fail_spends_spent_elsewhere<S: ShieldedStore>(
    store: &mut S,
    spent_elsewhere: &SpendsSpentElsewhere,
    covered_height: Option<u64>,
    changeset: &mut ShieldedChangeSet,
) {
    for ((id, activity_id), spend) in spent_elsewhere {
        if let Err(e) = store.clear_redrive(*id, activity_id) {
            warn!(activity_id = %hex::encode(activity_id), error = %e, "failed to clear redrive for invalidated spend");
        }
        let covered = covered_height.is_some_and(|h| h >= spend.proved_at);
        if covered {
            match store.stale_pending_spends(*id) {
                Ok(held) => {
                    for nf in spend.record.nullifiers.iter().filter(|nf| {
                        held.iter()
                            .any(|(h_nf, _, by, _)| h_nf == *nf && *by == Some(*activity_id))
                    }) {
                        if let Err(e) = store.clear_pending(*id, nf) {
                            warn!(activity_id = %hex::encode(activity_id), error = %e, "failed to release reserved note");
                        }
                    }
                }
                Err(e) => {
                    warn!(activity_id = %hex::encode(activity_id), error = %e, "failed to read reserved notes")
                }
            }
        }
        match store.get_activity_by_entry_id(*id, activity_id) {
            Ok(Some(entry)) if entry.status == ShieldedActivityStatus::Pending => {
                let failed = with_status(&entry, ShieldedActivityStatus::Failed, None);
                if let Err(e) = store.save_activity(*id, &failed) {
                    warn!(activity_id = %hex::encode(activity_id), error = %e, "failed to save failed activity row");
                }
                changeset.record_activity_entry(*id, failed);
            }
            Ok(_) => {}
            Err(e) => {
                warn!(activity_id = %hex::encode(activity_id), error = %e, "failed to read activity row")
            }
        }
        info!(
            wallet_id = %hex::encode(id.wallet_id),
            account = id.account_index,
            activity_id = %hex::encode(activity_id),
            notes_released = covered,
            "pending shielded spend failed: input spent by competing transition"
        );
    }
}

/// Pure unspent-balance snapshot across `subwallets` (no network sync).
pub(crate) async fn balances_across<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
) -> Result<BTreeMap<SubwalletId, u64>, PlatformWalletError> {
    let store = store.read().await;
    subwallets
        .iter()
        .map(|(id, _)| Ok((*id, store.spendable_balance(*id).map_err(store_err)?)))
        .collect()
}

#[derive(Clone)]
struct DiscoveredNote {
    position: u64,
    cmx: [u8; 32],
    note: OrchardNote,
    block_height: u64,
}

#[derive(Clone)]
struct RecoveredOutgoing {
    note: OrchardNote,
    recipient: PaymentAddress,
    memo: [u8; DASH_MEMO_SIZE],
    block_height: u64,
}

/// Serialize an Orchard note as `recipient(43) || value(8 LE) || rho(32) || rseed(32)` (115 bytes).
pub(super) fn serialize_note(note: &OrchardNote) -> Vec<u8> {
    let mut data = Vec::with_capacity(115);
    data.extend_from_slice(&note.recipient().to_raw_address_bytes());
    data.extend_from_slice(&note.value().inner().to_le_bytes());
    data.extend_from_slice(&note.rho().to_bytes());
    data.extend_from_slice(note.rseed().as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use tokio::sync::RwLock;

    use super::super::test_kit::{note, test_keys};
    use super::{apply_scanned_nullifier_spends, balances_across, ShieldedSyncSummary};
    use crate::changeset::ShieldedChangeSet;
    use crate::error::PlatformWalletError as E;
    use crate::wallet::shielded::shielded_identity_account_index;
    use crate::wallet::shielded::store::{
        InMemoryShieldedStore, ShieldedNote, ShieldedStore, SubwalletId,
    };

    fn sub(account: u32) -> SubwalletId {
        SubwalletId::new([0xCC; 32], account)
    }

    fn received_note(nullifier: [u8; 32], position: u64, value: u64) -> ShieldedNote {
        ShieldedNote {
            cmx: [0x11; 32],
            nullifier,
            block_height: 10,
            ..note(position, value, 0x11)
        }
    }

    #[test]
    fn should_check_wallet_wide_and_ordinary_balance_totals_and_overflow() {
        let id_acct = shielded_identity_account_index(0).unwrap();
        let def = ShieldedSyncSummary::default();
        assert_eq!(
            (
                def.balance_total().unwrap(),
                def.ordinary_balance_total().unwrap()
            ),
            (0, 0)
        );

        let mut summary = ShieldedSyncSummary {
            balances: BTreeMap::from([(0, 100), (1, 50), (id_acct, 900)]),
            ..ShieldedSyncSummary::default()
        };
        assert_eq!(
            (
                summary.ordinary_balance_total().unwrap(),
                summary.balance_total().unwrap()
            ),
            (150, 1_050)
        );

        summary.balances = BTreeMap::from([(0, u64::MAX - 1), (1, 1)]);
        assert_eq!(summary.balance_total().unwrap(), u64::MAX);
        summary.balances.insert(2, 1);
        assert!(
            matches!(summary.balance_total(), Err(E::ShieldedStoreError(m)) if m.contains("wallet-wide shielded balance exceeds u64"))
        );

        summary.balances = BTreeMap::from([(0, u64::MAX - 1), (id_acct, u64::MAX)]);
        assert_eq!(summary.ordinary_balance_total().unwrap(), u64::MAX - 1);
        summary.balances.insert(1, 2);
        assert!(
            matches!(summary.ordinary_balance_total(), Err(E::ShieldedStoreError(m)) if m.contains("wallet-wide shielded balance exceeds u64"))
        );
    }

    #[tokio::test]
    async fn should_propagate_account_balance_overflow_from_sync_read() {
        let mut store = InMemoryShieldedStore::new();
        store
            .save_note(sub(0), &received_note([1; 32], 0, u64::MAX))
            .unwrap();
        store
            .save_note(sub(0), &received_note([2; 32], 1, 1))
            .unwrap();
        let store = Arc::new(RwLock::new(store));
        let keys = test_keys(0x42, 0).viewing_keys();
        assert!(matches!(
            balances_across(&store, &[(sub(0), keys)]).await,
            Err(E::ShieldedStoreError(m)) if m.contains("exceeds u64")
        ));
    }

    #[test]
    fn scan_spend_detection_marks_owned_notes_idempotently_and_scopes_by_subwallet() {
        let mut store = InMemoryShieldedStore::new();
        let (a, b, nf_a, nf_b) = (sub(0), sub(1), [0xAB; 32], [0xB0; 32]);
        store.save_note(a, &received_note(nf_a, 5, 1_000)).unwrap();
        store.save_note(b, &received_note(nf_b, 6, 1_000)).unwrap();

        let mut cs = ShieldedChangeSet::default();
        assert!(apply_scanned_nullifier_spends(
            &mut store,
            &[a, b],
            [[1; 32], [2; 32]].iter(),
            &mut cs
        )
        .unwrap()
        .is_empty());
        assert!(cs.nullifiers_spent.is_empty());
        assert_eq!(
            (
                store.get_unspent_notes(a).unwrap().len(),
                store.get_unspent_notes(b).unwrap().len()
            ),
            (1, 1)
        );

        let scanned = [[0x01; 32], nf_a, [0x02; 32]];
        let newly =
            apply_scanned_nullifier_spends(&mut store, &[a, b], scanned.iter(), &mut cs).unwrap();
        assert_eq!(
            (newly.get(&a).copied(), newly.contains_key(&b)),
            (Some(1), false)
        );
        assert!(
            store.get_unspent_notes(a).unwrap().is_empty()
                && store.get_all_notes(a).unwrap()[0].is_spent
        );
        assert_eq!(store.get_unspent_notes(b).unwrap().len(), 1);
        assert_eq!(cs.nullifiers_spent.get(&a).unwrap().as_slice(), &[nf_a]);

        let mut cs2 = ShieldedChangeSet::default();
        assert!(
            apply_scanned_nullifier_spends(&mut store, &[a], scanned.iter(), &mut cs2)
                .unwrap()
                .is_empty()
        );
        assert!(cs2.nullifiers_spent.is_empty());
    }
}

#[cfg(test)]
mod cancel_tests;
#[cfg(test)]
mod concurrent_sync_tests;
#[cfg(test)]
mod lock_contention_tests;
#[cfg(test)]
mod memo_roundtrip_tests;
#[cfg(test)]
mod ovk_builder_roundtrip_tests;
#[cfg(test)]
mod ovk_recovery_tests;
#[cfg(test)]
mod range_gap_tests;
#[cfg(test)]
mod shield_decrypt_tests;
#[cfg(test)]
mod spent_elsewhere_tests;
