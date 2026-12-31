//! Shielded note synchronization with scan-based spend detection.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use dash_sdk::platform::shielded::{
    sync_shielded_notes_stream, try_decrypt_note, try_decrypt_note_with_memo,
    try_recover_outgoing_note, DASH_MEMO_SIZE,
};
use dash_sdk::query_types::ShieldedEncryptedNote;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;
use futures::{Stream, StreamExt};
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note as OrchardNote, PaymentAddress};
use tokio::sync::{RwLock, RwLockWriteGuard};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::activity::{non_zero_memo, ShieldedActivityEntry, ShieldedActivityStatus};
use super::activity_recorder::with_status;
use super::keys::AccountViewingKeys;
use super::operations::{pays_for_key_exchange, shielded_actions};
use super::store::{PendingRedrive, ShieldedStore, SubwalletId};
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
    pub fn balance_total(&self) -> WalletResult<u64> {
        checked_balance_sum(self.balances.values())
    }

    /// Sum of unspent balances across the ordinary accounts, the ones a send from the wallet's
    /// ordinary accounts can spend. Identity accounts ([`is_shielded_identity_account`]) are bound
    /// and scanned with the wallet but are left out. Rejects an unrepresentable total as
    /// [`Self::balance_total`] does.
    pub fn ordinary_balance_total(&self) -> WalletResult<u64> {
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

fn checked_balance_sum<'a>(mut balances: impl Iterator<Item = &'a u64>) -> WalletResult<u64> {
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
    /// Each subwallet's watermark when this pass started, or the position after the last note
    /// the store held then if that is greater (a restart rewinds the watermark, not the notes):
    /// the notes it found at or past that position are new since the last completed pass.
    pub(crate) start_watermarks: BTreeMap<SubwalletId, u64>,
    /// When the pass committed the notes it found (ms since the Unix
    /// epoch): the moment a sync saw them.
    pub(crate) committed_at_ms: u64,
    /// The memos of the notes this pass saved, by subwallet and note commitment, leaving out the
    /// empty ones. The store keeps no memo of a received note, so the activity derived at the end
    /// of the pass reads a receipt's memo from here.
    pub received_memos: BTreeMap<SubwalletId, BTreeMap<[u8; 32], Vec<u8>>>,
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
    /// Bumped only once a purge removed the store state, unlike `purges`,
    /// which fences delivery before the purge's outcome is known.
    removed: BTreeMap<SubwalletId, u64>,
    removed_wallets: BTreeMap<WalletId, u64>,
    /// Bumped when the user releases a shielded transfer of the account (`transfer_hold`).
    releases: BTreeMap<SubwalletId, u64>,
}

impl Generations {
    fn wallet(&self, wallet_id: &WalletId) -> u64 {
        self.wallets.get(wallet_id).copied().unwrap_or(0)
    }

    fn purges(&self, id: &SubwalletId) -> u64 {
        self.purges.get(id).copied().unwrap_or(0)
    }

    fn releases(&self, id: &SubwalletId) -> u64 {
        self.releases.get(id).copied().unwrap_or(0)
    }

    fn removed(&self, id: &SubwalletId) -> (u64, u64) {
        (
            self.removed.get(id).copied().unwrap_or(0),
            self.removed_wallets
                .get(&id.wallet_id)
                .copied()
                .unwrap_or(0),
        )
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

    /// Record that the user released a shielded transfer of `id`: a pass that watches since before
    /// starts no further sending for the account ([`EpochWatch::may_send_again`]). Call it after
    /// the release is saved, under the guard it was saved under.
    pub(crate) fn bump_released<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
        id: SubwalletId,
    ) {
        *self.lock().releases.entry(id).or_default() += 1;
    }

    /// Record that a purge removed the store state of `ids`. Call it only
    /// after the purge returned Ok.
    pub(crate) fn bump_removed<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
        ids: impl IntoIterator<Item = SubwalletId>,
    ) {
        let mut generations = self.lock();
        for id in ids {
            *generations.removed.entry(id).or_default() += 1;
        }
    }

    /// [`Self::bump_removed`] for every subwallet of `wallet_id`, registered
    /// or not: a wallet purge removes them all.
    pub(crate) fn bump_removed_wallet<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
        wallet_id: WalletId,
    ) {
        *self.lock().removed_wallets.entry(wallet_id).or_default() += 1;
    }

    pub(crate) fn bump_all<S: ShieldedStore>(
        &self,
        _store_write_guard: &mut RwLockWriteGuard<'_, S>,
    ) {
        let mut generations = self.lock();
        generations.tree += 1;
        generations.wallets.clear();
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
        self.tree_kept() && self.not_purged(id)
    }

    /// Which tree the watch observed. It changes whenever the tree is emptied.
    pub(super) fn tree_generation(&self) -> u64 {
        self.observed.tree
    }

    pub(super) fn tree_kept(&self) -> bool {
        self.epoch.lock().tree == self.observed.tree
    }

    pub(super) fn not_purged(&self, id: &SubwalletId) -> bool {
        self.epoch.lock().purges(id) == self.observed.purges(id)
    }

    /// Whether a pass may still send a saved spend of `id` again: since this watch was taken the
    /// account was not removed or re-keyed, and the user released no transfer of it. Reads no
    /// store, so it is asked right before each sending.
    pub(super) fn may_send_again(&self, id: &SubwalletId) -> bool {
        self.not_purged(id) && self.epoch.lock().releases(id) == self.observed.releases(id)
    }

    /// Whether a purge removed `id`'s store state since this watch was
    /// taken ([`StoreEpoch::bump_removed`]). Not the delivery fence
    /// [`Self::state_kept`], which also trips on a purge that failed.
    pub(super) fn state_removed(&self, id: &SubwalletId) -> bool {
        self.epoch.lock().removed(id) != self.observed.removed(id)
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
/// # Where the scan starts
///
/// At the lowest scan position of `subwallets`, or at the end of the tree when the tree is behind
/// it, rounded down to a chunk. The tree takes each commitment at its own position only: one it
/// already holds is skipped, and a scan that started past the tree's end would append what it
/// fetched at the wrong positions, which no later pass corrects.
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
) -> WalletResult<NoteSyncOutcome> {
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
) -> WalletResult<NoteSyncOutcome>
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

    let (watermarks, sighting_starts, already_have, tree_size) = {
        let Some(store) = cancel.run_until_cancelled(store.read()).await else {
            debug!("Shielded note sync cancelled while waiting for the store lock");
            return Ok(NoteSyncOutcome::Cancelled);
        };
        let mut watermarks: BTreeMap<SubwalletId, u64> = BTreeMap::new();
        let mut sighting_starts: BTreeMap<SubwalletId, u64> = BTreeMap::new();
        let mut min_idx: Option<u64> = None;
        for (id, _) in subwallets {
            let idx = store
                .last_synced_note_index(*id)
                .map_err(PlatformWalletError::shielded_store)?;
            watermarks.insert(*id, idx);
            // The notes this pass finds that the store does not hold lie past every note it
            // holds. A restart rewinds the watermark to 0 and the pass reads the held notes
            // again, so the watermark alone would call them new.
            let held_end = store
                .held_notes_end(*id)
                .map_err(PlatformWalletError::shielded_store)?;
            sighting_starts.insert(*id, idx.max(held_end));
            min_idx = Some(min_idx.map_or(idx, |m| m.min(idx)));
        }
        let tree_size = store
            .tree_size()
            .map_err(PlatformWalletError::shielded_store)?;
        (watermarks, sighting_starts, min_idx.unwrap_or(0), tree_size)
    };
    // A commitment is appended as the tree's next leaf, so the scan must reach the tree's end
    // before it reads anything new: it never starts past `tree_size`. A restored
    // position is held to the tree's size already; this holds for any other. Positions the tree
    // holds are skipped below, and each subwallet still saves no note below its own scan position.
    let scan_from = already_have.min(tree_size);
    let aligned_start = (scan_from / CHUNK_SIZE) * CHUNK_SIZE;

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
                let memo = dn
                    .position
                    .checked_sub(batch.start_index)
                    .and_then(|offset| batch.notes.get(usize::try_from(offset).ok()?))
                    .map_or([0; DASH_MEMO_SIZE], |raw| {
                        received_memo(&subwallets[0].1, raw)
                    });
                decrypted_by_subwallet
                    .entry(*driver_id)
                    .or_default()
                    .push(DiscoveredNote {
                        position: dn.position,
                        cmx: dn.cmx,
                        note: dn.note,
                        block_height: batch.block_height,
                        memo,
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
                                memo: received_memo(views, raw_note),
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
            .map_err(PlatformWalletError::shielded_store)?;
    }

    let saved_inputs = saved_spend_inputs(&*store, subwallets);
    // Before the notes' spend drops the records of these payments
    let settled = key_exchange_payments_settled(
        &*store,
        subwallets,
        &decrypted_by_subwallet,
        &saved_inputs,
        &scanned_actions,
    )
    .map_err(PlatformWalletError::shielded_store)?;
    for (wallet_id, height) in settled {
        store
            .note_key_exchange_settled(wallet_id, height)
            .map_err(PlatformWalletError::shielded_store)?;
    }
    let spent_elsewhere = spends_spent_elsewhere(&saved_inputs, &scanned_actions);
    let executed = spends_executed(&saved_inputs, &scanned_actions);

    let mut per_subwallet_new_notes: BTreeMap<SubwalletId, usize> = BTreeMap::new();
    let mut received_memos: BTreeMap<SubwalletId, BTreeMap<[u8; 32], Vec<u8>>> = BTreeMap::new();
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
                .map_err(PlatformWalletError::shielded_store)?;
            let held = store
                .get_note(*id, &nullifier)
                .map_err(PlatformWalletError::shielded_store)?;
            let shielded_note = super::store::ShieldedNote {
                note_data,
                position: d.position,
                cmx: d.cmx,
                nullifier,
                // Activity groups notes by height. A repeated scan proves them all at today's, and
                // would hide a recovered note among the ones that already have an entry.
                block_height: held
                    .as_ref()
                    .map_or(d.block_height, |note| note.block_height),
                is_spent,
                value,
            };
            store
                .save_note(*id, &shielded_note)
                .map_err(PlatformWalletError::shielded_store)?;
            if let Some(memo) = non_zero_memo(&d.memo) {
                received_memos.entry(*id).or_default().insert(d.cmx, memo);
            }
            changeset.record_note(*id, shielded_note);
            if held.is_none() {
                *per_subwallet_new_notes.entry(*id).or_default() += 1;
            }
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
                .map_err(PlatformWalletError::shielded_store)?;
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

    // Before the notes' spend, which would delete these records undecided.
    clear_executed_spends(&mut *store, &executed);
    let subwallet_ids: Vec<SubwalletId> = subwallets.iter().map(|(id, _)| *id).collect();
    let newly_spent_per_subwallet = apply_scanned_nullifier_spends(
        &mut *store,
        &subwallet_ids,
        scanned_actions.iter().map(|action| &action.nullifier),
        &mut changeset,
    )
    .map_err(PlatformWalletError::shielded_store)?;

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
            .map_err(PlatformWalletError::shielded_store)?;
        changeset.record_synced_index(*id, advanced);
    }
    let committed_at_ms = ShieldedActivityEntry::now_ms();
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
        start_watermarks: sighting_starts,
        committed_at_ms,
        received_memos,
    }))
}

fn snapshot_still_current<S: ShieldedStore>(
    store: &S,
    epoch: &EpochWatch<'_>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    expected_tree_size: u64,
) -> WalletResult<bool> {
    if !epoch.still_current(subwallets) {
        return Ok(false);
    }
    let tree_size = store
        .tree_size()
        .map_err(PlatformWalletError::shielded_store)?;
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
) -> WalletResult<NoteSyncOutcome> {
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

/// Checkpoint the tree at its true post-append leaf count, a no-op for an empty tree. The tree only
/// ever grows, so this id is strictly monotonic and collision-free across consecutive syncs —
/// unlike `result.next_start_index` (rewinds to the last partial chunk's start) or `aligned_start +
/// total_notes_scanned` (can repeat when a lagging subwallet rewinds the fetch). shardtree's
/// `checkpoint(id)` silently dedups duplicate ids; a non-monotonic id pins depth-0 at the first
/// checkpoint while later appends extend the tree past it, so the depth-0 witness then reflects a
/// state Platform never recorded.
fn checkpoint_tree_at<S: ShieldedStore>(store: &mut S, leaves_committed: u64) -> WalletResult<()> {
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
    /// Whether it pays for a key exchange, or for a request under one.
    for_key_exchange: bool,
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

/// The saved spends whose own transition a pass read executing: an action
/// spending one of their notes with the output commitment their own
/// transition gives it. Seeing a note spent alone proves nothing about which
/// transition spent it.
fn spends_executed(
    saved_inputs: &BTreeMap<[u8; 32], Vec<SavedSpendInput>>,
    scanned_actions: &[ScannedAction],
) -> BTreeSet<(SubwalletId, [u8; 32])> {
    scanned_actions
        .iter()
        .filter_map(|action| Some((action, saved_inputs.get(&action.nullifier)?)))
        .flat_map(|(action, inputs)| {
            inputs
                .iter()
                .filter(move |input| input.cmx == action.cmx)
                .map(|input| (input.id, input.record.activity_id))
        })
        .collect()
}

/// Resolve each saved spend whose own transition executed
/// ([`spends_executed`]) as executed, before its notes are marked spent: its
/// record is deleted and a tip staged with it confirmed in one write
/// ([`ShieldedStore::clear_redrive`]). The notes' spend would delete the
/// record without deciding the tip. A failure is logged: the notes' spend
/// then deletes the record, and the tip reads as possibly paid.
fn clear_executed_spends<S: ShieldedStore>(
    store: &mut S,
    executed: &BTreeSet<(SubwalletId, [u8; 32])>,
) {
    for (id, activity_id) in executed {
        if let Err(e) = store.clear_redrive(*id, activity_id) {
            warn!(
                activity_id = %hex::encode(activity_id),
                error = %e,
                "a spend seen executed was not resolved with its tip; the tip reads as possibly paid"
            );
        }
    }
}

/// The highest block, for each wallet, in which a pass read a note of its spent, held already or
/// `discovered` in the same pass, by a payment that may be for a key exchange or for a contact request
/// under one ([`ShieldedStore::note_key_exchange_settled`]).
///
/// What a saved spend pays for is known where its own transition spent the note, as the action's output
/// tells. Any other spend may have paid for either: another device of the wallet's phrase makes such
/// payments too, also with a note a saved spend was to take.
fn key_exchange_payments_settled<S: ShieldedStore>(
    store: &S,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    discovered: &BTreeMap<SubwalletId, Vec<DiscoveredNote>>,
    saved_inputs: &BTreeMap<[u8; 32], Vec<SavedSpendInput>>,
    scanned_actions: &[ScannedAction],
) -> Result<BTreeMap<WalletId, u64>, S::Error> {
    let mut settled = BTreeMap::new();
    for (id, views) in subwallets {
        let new: BTreeSet<[u8; 32]> = discovered
            .get(id)
            .into_iter()
            .flatten()
            .map(|new| new.note.nullifier(&views.full_viewing_key).to_bytes())
            .collect();
        for action in scanned_actions {
            let nullifier = &action.nullifier;
            let mut saved = saved_inputs
                .get(nullifier)
                .into_iter()
                .flatten()
                .filter(|input| input.id == *id)
                .peekable();
            let counts = if saved.peek().is_some() {
                saved
                    .find(|input| input.cmx == action.cmx)
                    .is_none_or(|own| own.for_key_exchange)
            } else {
                store
                    .get_note(*id, nullifier)?
                    .map_or(new.contains(nullifier), |note| !note.is_spent)
            };
            if counts {
                let latest = settled.entry(id.wallet_id).or_insert(0);
                *latest = action.proved_at.max(*latest);
            }
        }
    }
    Ok(settled)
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
            let for_key_exchange = pays_for_key_exchange(&transition);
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
                        for_key_exchange,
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
        if let Err(e) = store.clear_unexecuted_redrive(*id, activity_id) {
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
            // A row the user's release left unknown is settled by this proof as a pending one is.
            // One with a height was seen on chain, and keeps what it says.
            Ok(Some(entry))
                if entry.status == ShieldedActivityStatus::Pending
                    || (entry.status == ShieldedActivityStatus::Unknown
                        && entry.block_height.is_none()) =>
            {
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
) -> WalletResult<BTreeMap<SubwalletId, u64>> {
    let store = store.read().await;
    let mut out: BTreeMap<SubwalletId, u64> = BTreeMap::new();
    for (id, _) in subwallets {
        let balance = store
            .spendable_balance(*id)
            .map_err(PlatformWalletError::shielded_store)?;
        out.insert(*id, balance);
    }
    Ok(out)
}

/// One decrypted note discovered during a sync pass.
#[derive(Clone)]
struct DiscoveredNote {
    position: u64,
    cmx: [u8; 32],
    note: OrchardNote,
    block_height: u64,
    /// The note's memo, all zero when it carries none.
    memo: [u8; DASH_MEMO_SIZE],
}

/// The memo of a note `views` already decrypted, read with the full decryption the compact
/// trial decryption leaves out. All zero when the full ciphertext does not decrypt.
fn received_memo(views: &AccountViewingKeys, raw: &ShieldedEncryptedNote) -> [u8; DASH_MEMO_SIZE] {
    try_decrypt_note_with_memo(&views.prepared_ivk, raw)
        .map_or([0; DASH_MEMO_SIZE], |(_, _, memo)| memo)
}

/// One outgoing (sent) note recovered via OVK during a sync pass.
#[derive(Clone)]
struct RecoveredOutgoing {
    note: OrchardNote,
    recipient: PaymentAddress,
    memo: [u8; DASH_MEMO_SIZE],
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
