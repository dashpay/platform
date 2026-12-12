//! Shielded note synchronization with scan-based spend detection.

use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use dash_sdk::platform::shielded::{
    sync_shielded_notes_stream, try_decrypt_note, try_recover_outgoing_note,
};
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;
use futures::{Stream, StreamExt};
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note as OrchardNote, PaymentAddress};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::activity::ShieldedActivityStatus;
use super::activity_recorder::with_status;
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::{PendingRedrive, ShieldedStore, SubwalletId};
use super::tips::is_shielded_identity_account;
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;

/// On-chain MMR chunk size for the shielded notes tree — must stay
/// in lock-step with `SHIELDED_NOTES_CHUNK_POWER` in
/// `rs-drive/src/drive/shielded/paths.rs` (`1 << 11 = 2048`).
/// `start_index` aligns to this regardless of how many chunks one
/// query spans; multi-chunk fetches still have to begin on a chunk
/// boundary because that's what the server-side range proof
/// bisects against. Hardcoded rather than imported because
/// `rs-platform-wallet` doesn't depend on `drive` directly — bump
/// here and there together if the chunk power ever changes.
pub(super) const CHUNK_SIZE: u64 = 2048;

const MAX_CONCURRENT_CHUNK_FETCHES: usize = 16;

/// Result of one note-sync pass.
#[derive(Debug, Clone, Default)]
pub struct SyncNotesResult {
    /// Per-account count of new notes discovered in this pass.
    pub new_notes_per_account: BTreeMap<u32, usize>,
    /// Number of **new** positions scanned this pass — i.e.
    /// commitments at positions `>= already_have` that the SDK
    /// returned. Re-scanned positions (the partial-chunk
    /// re-fetch that Platform's chunked sync semantics force on
    /// every pass while the buffer chunk is mutable) are
    /// excluded so the cumulative counter the host displays
    /// reflects "new work seen", not wire-level fetch volume.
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
    /// True when the pass was short-circuited by the
    /// caught-up cooldown (see [`super::CAUGHT_UP_COOLDOWN`]) —
    /// no SDK fetch, no trial-decrypt, no nullifier scan. The
    /// `balances` field is still populated from local state so
    /// hosts can keep balance displays current, but counters /
    /// last-sync timestamps should treat this as a no-op
    /// distinct from a genuine "ran and found nothing" pass.
    /// `false` for any pass that actually walked Platform.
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
///
/// Produced by [`sync_notes_across`] and consumed by the
/// coordinator's [`NetworkShieldedCoordinator::sync`] flow.
///
/// `total_scanned` is a property of the **network fetch**, not of
/// any individual subwallet — every subwallet on the network
/// sees the same set of new positions in the same order, so
/// surfacing per-subwallet `total_scanned` would just duplicate
/// the same number `N` times.
///
/// [`NetworkShieldedCoordinator::sync`]:
///     super::coordinator::NetworkShieldedCoordinator::sync
#[derive(Debug, Clone, Default)]
pub struct MultiSyncNotesResult {
    /// Per-subwallet count of new notes discovered in this pass.
    pub per_subwallet_new_notes: BTreeMap<SubwalletId, usize>,
    /// Per-subwallet count of notes newly detected as spent in this
    /// pass via scan-based nullifier matching (each scanned action's
    /// `nullifier` replayed against the per-subwallet store). Replaces
    /// the count the removed dedicated nullifier-sync pass produced.
    pub per_subwallet_newly_spent: BTreeMap<SubwalletId, usize>,
    /// Wire-level scan volume this pass — encrypted notes pulled from
    /// Platform (decrypted + skipped), computed as `(aligned_start +
    /// total_notes_scanned).saturating_sub(already_have)`. This is the
    /// host-visible "Scanned" counter and is deliberately NOT the count
    /// of newly-appended tree positions (the tree_size append gate makes
    /// the two diverge on re-fetch). See
    /// [`SyncNotesResult::total_scanned`] for the rationale.
    pub total_scanned: u64,
    /// Accumulated persistence changeset spanning every touched
    /// subwallet. The caller decides whether to queue it on the
    /// shared `WalletPersister`.
    pub changeset: ShieldedChangeSet,
    /// The highest proved height this pass's scan covers: every action
    /// appended at or below it, and so every nullifier spent there, was
    /// scanned, by this pass or an earlier one, and replayed against the
    /// notes. It is the height of a batch in the run scanned without a gap
    /// from the pass's start whose proof, and every proof read before it,
    /// shows the commitment tree ending within that run (the batch's
    /// `total_count` is the highest seen). `None` when no batch shows that:
    /// a proof of a longer tree than the run reached.
    pub covered_height: Option<u64>,
}

/// How a pass of the note scan ended ([`sync_notes_across`]).
#[derive(Debug)]
pub(super) enum NoteScan {
    /// It read the pool to its end, or was cancelled, in which case the
    /// result is empty.
    Finished(MultiSyncNotesResult),
    /// It met a gap between two fetched ranges and published nothing. The
    /// commitments it read up to the gap stay appended to the local tree.
    /// The pool holds notes this pass did not read, so the pass is not a
    /// completed one and the next must not be skipped as caught up. See the
    /// gap note on [`sync_notes_across`].
    StoppedAtGap,
}

impl NoteScan {
    #[cfg(test)]
    pub(super) fn finished(self) -> MultiSyncNotesResult {
        match self {
            NoteScan::Finished(result) => result,
            NoteScan::StoppedAtGap => panic!("the pass stopped at a gap"),
        }
    }
}

impl MultiSyncNotesResult {
    /// Total new notes across every subwallet.
    pub fn total_new_notes(&self) -> usize {
        self.per_subwallet_new_notes.values().sum()
    }

    /// Split out the per-account map for `wallet_id`. Useful for
    /// callers that want to feed a single wallet's slice back into
    /// the legacy per-wallet [`SyncNotesResult`] shape.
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

/// Single-fetch, multi-IVK trial-decrypt across an arbitrary set
/// of registered subwallets — the Phase 2b primitive that
/// collapses N per-wallet SDK calls into one.
pub(super) async fn sync_notes_across<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_progress: Option<&super::coordinator::ShieldedProgressCallback>,
    on_tree_progress: Option<&super::coordinator::ShieldedTreeProgressCallback>,
    cancel: &CancellationToken,
) -> Result<NoteScan, PlatformWalletError> {
    if subwallets.is_empty() {
        return Ok(NoteScan::Finished(MultiSyncNotesResult::default()));
    }

    let driver_ivk = subwallets[0].1.prepared_ivk.clone();

    let make_stream = |aligned_start: u64, tree_size: u64| {
        let mut sync_config = dash_sdk::platform::shielded::notes_sync::types::ShieldedSyncConfig {
            max_concurrent: MAX_CONCURRENT_CHUNK_FETCHES,
            ..Default::default()
        };
        if let Some(cb) = on_progress {
            // Clamp the SDK's "downloaded" value up to the pre-stream tree leaf
            // count before forwarding it to the host. The SDK reports downloaded
            // as `aligned_start + scanned`, where `aligned_start` is the rewound
            // MIN watermark across subwallets and can sit far below `tree_size`
            // (a second subwallet binding at watermark 0 collapses it to 0; a
            // partial-chunk-tail resume rewinds it below the tail). The "checked"
            // signal is the absolute tree size, so over the gate-skipped re-scan
            // region (`global_pos < tree_size`, no new appends) the unclamped
            // download value reads *below* checked and breaks the advertised
            // `Checked ≤ Downloaded ≤ total` invariant. Everything already in the
            // tree was necessarily downloaded on a prior pass, so counting it as
            // downloaded is accurate; the clamp is a no-op once the stream
            // advances past `tree_size`, and the cold-sync case (tree_size == 0)
            // is entirely unaffected.
            let cb = cb.clone();
            let tree_baseline = tree_size;
            sync_config.on_chunk_completed = Some(Arc::new(move |downloaded: u64, height: u64| {
                cb(downloaded.max(tree_baseline), height);
            }));
        }
        sync_shielded_notes_stream(sdk, &driver_ivk, aligned_start, Some(sync_config))
    };

    sync_notes_from_stream(store, subwallets, on_tree_progress, cancel, make_stream).await
}

pub(super) async fn sync_notes_from_stream<S, St, F>(
    store: &Arc<RwLock<S>>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    on_tree_progress: Option<&super::coordinator::ShieldedTreeProgressCallback>,
    cancel: &CancellationToken,
    make_stream: F,
) -> Result<NoteScan, PlatformWalletError>
where
    S: ShieldedStore,
    St: Stream<Item = Result<ShieldedChunkBatch, dash_sdk::Error>>,
    F: FnOnce(u64, u64) -> St,
{
    if subwallets.is_empty() {
        return Ok(NoteScan::Finished(MultiSyncNotesResult::default()));
    }

    if cancel.is_cancelled() {
        debug!("Shielded note sync cancelled before the scan started");
        return Ok(NoteScan::Finished(MultiSyncNotesResult::default()));
    }

    // Keep the snapshot and streamed consume under one write guard so another
    // sync cannot append between them and leave this pass using stale gates.
    // This is the only writer during a pass, so holding it across
    // `stream.next().await` is safe: the stream's producer side is the
    // SDK's network fetch loop, which never touches the store, so there
    // is no lock-ordering deadlock. Backpressure is pull-based — a slow
    // append simply polls the stream less often, capping in-flight
    // network fetches at `max_concurrent`.
    //
    // The wait for the guard observes the token too: a pass queued behind
    // another writer (a spend flow, a concurrent scan in tests) has made
    // no mutation yet, so a stop that lands here returns at once instead
    // of after the unrelated holder is done.
    let Some(mut store) = cancel.run_until_cancelled(store.write()).await else {
        debug!("Shielded note sync cancelled while waiting for the store lock");
        return Ok(NoteScan::Finished(MultiSyncNotesResult::default()));
    };

    let (watermarks, already_have, tree_size) = {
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

    let (driver_id, _) = &subwallets[0];

    let mut decrypted_by_subwallet: BTreeMap<SubwalletId, Vec<DiscoveredNote>> = BTreeMap::new();

    let mut recovered_outgoing_by_subwallet: BTreeMap<SubwalletId, Vec<RecoveredOutgoing>> =
        BTreeMap::new();

    let mut appended = 0u32;
    let mut leaves_committed: u64 = tree_size;
    let mut total_notes_scanned: u64 = 0;
    let mut last_nonempty: Option<(u64, bool)> = None;

    // Scan-based spend detection (replaces the dedicated
    // nullifier-sync pass). EVERY scanned action carries the
    // `nullifier` of the note it SPENT (in Orchard the output note's
    // rho == the input note's nullifier), so the union of every
    // batch's note nullifiers is exactly the set of nullifiers that
    // went on-chain across the scanned range. We accumulate them
    // here and, after this pass's freshly-decrypted receipts are
    // persisted below, replay them against each subwallet via
    // `store.mark_spent` (a no-op for nullifiers the wallet doesn't
    // own). Receipt-before-spend ordering holds: a note must be
    // received (and stored, with its nullifier indexed) before its
    // spend can match, and tree/block order always places receipt
    // ahead of spend — within this pass the receipt save runs first,
    // and across passes the receipt was persisted on an earlier pass,
    // so `mark_spent`'s by-nullifier lookup still resolves.
    let mut scanned_nullifiers: Vec<[u8; 32]> = Vec::new();

    let saved_inputs = saved_spend_inputs(&*store, subwallets);
    let mut spent_elsewhere: SpendsSpentElsewhere = BTreeMap::new();

    let mut scanned_to = aligned_start;
    let mut covered_height: Option<u64> = None;
    let mut highest_batch_height: Option<u64> = None;
    let mut stopped_at_gap = false;
    let cancelled = {
        let stream = make_stream(aligned_start, tree_size);
        futures::pin_mut!(stream);

        loop {
            let item = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    debug!(
                        total_scanned = total_notes_scanned,
                        "Shielded note sync cancelled; committing tree progress only"
                    );
                    break true;
                }
                next = stream.next() => match next {
                    Some(item) => item,
                    None => break false,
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
                break false;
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

            for (i, raw_note) in batch.notes.iter().enumerate() {
                let nf_bytes =
                    <[u8; 32]>::try_from(raw_note.nullifier.as_slice()).map_err(|_| {
                        PlatformWalletError::ShieldedSyncFailed("Invalid nullifier length".into())
                    })?;
                scanned_nullifiers.push(nf_bytes);
                if let Some(inputs) = saved_inputs.get(&nf_bytes) {
                    let cmx = <[u8; 32]>::try_from(raw_note.cmx.as_slice()).map_err(|_| {
                        PlatformWalletError::ShieldedSyncFailed("Invalid cmx length".into())
                    })?;
                    for input in inputs.iter().filter(|input| input.cmx != cmx) {
                        spent_elsewhere
                            .entry((input.id, input.record.activity_id))
                            .and_modify(|spend| {
                                spend.proved_at = spend.proved_at.max(batch.block_height);
                            })
                            .or_insert_with(|| SpendSpentElsewhere {
                                record: Arc::clone(&input.record),
                                proved_at: batch.block_height,
                            });
                    }
                }
                let global_pos = batch.start_index + i as u64;
                if global_pos < tree_size {
                    continue;
                }
                let cmx_bytes: [u8; 32] = raw_note.cmx.as_slice().try_into().map_err(|_| {
                    PlatformWalletError::ShieldedSyncFailed("Invalid cmx length".into())
                })?;
                store
                    .append_commitment(&cmx_bytes, true)
                    .map_err(|e| PlatformWalletError::ShieldedTreeUpdateFailed(e.to_string()))?;
                appended += 1;
                leaves_committed += 1;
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
        "SDK stream consumed"
    );

    if appended > 0 {
        let new_tree_size = store
            .tree_size()
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        let checkpoint_id: u32 = new_tree_size.try_into().map_err(|_| {
            PlatformWalletError::ShieldedTreeUpdateFailed(format!(
                "commitment tree size {new_tree_size} exceeds u32 checkpoint-id range"
            ))
        })?;
        store
            .checkpoint_tree(checkpoint_id)
            .map_err(|e| PlatformWalletError::ShieldedTreeUpdateFailed(e.to_string()))?;
    }

    // A cancelled pass, and one that stopped at a gap, ends here: the
    // appended leaves are checkpointed (the next pass skips them), and
    // nothing the prefix decrypted is saved, replayed, watermarked or handed
    // to the caller. See the cancellation and gap notes on
    // `sync_notes_across` for why a consumed prefix must not reach the
    // ledger.
    if cancelled || stopped_at_gap {
        drop(store);
        info!(
            total_scanned = total_notes_scanned,
            appended,
            stopped_at_gap,
            "Shielded note sync stopped; tree progress kept, nothing published"
        );
        return Ok(if stopped_at_gap {
            NoteScan::StoppedAtGap
        } else {
            NoteScan::Finished(MultiSyncNotesResult::default())
        });
    }

    if let (Some(height), false) = (highest_batch_height, scanned_nullifiers.is_empty()) {
        store
            .note_spend_scan_height(height)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
    }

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
            let nullifier = d.note.nullifier(&views.full_viewing_key);
            let value = d.note.value().inner();
            debug!(
                wallet_id = %hex::encode(id.wallet_id),
                account = id.account_index,
                position = d.position,
                value,
                "Note DECRYPTED"
            );
            let note_data = serialize_note(&d.note);
            let shielded_note = super::store::ShieldedNote {
                note_data,
                position: d.position,
                cmx: d.cmx,
                nullifier: nullifier.to_bytes(),
                block_height: d.block_height,
                is_spent: false,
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
        &scanned_nullifiers,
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
        let prior = watermarks.get(id).copied().unwrap_or(0);
        let advanced = prior.max(new_index);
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
    Ok(NoteScan::Finished(MultiSyncNotesResult {
        per_subwallet_new_notes,
        per_subwallet_newly_spent: newly_spent_per_subwallet,
        total_scanned: scanned_volume,
        changeset,
        covered_height,
    }))
}

/// Scan-based spend detection: replay the set of nullifiers seen on
/// scanned actions against each subwallet's note store, marking any
/// owned note whose nullifier appears as spent.
fn apply_scanned_nullifier_spends<S: ShieldedStore>(
    store: &mut S,
    subwallet_ids: &[SubwalletId],
    scanned_nullifiers: &[[u8; 32]],
    changeset: &mut ShieldedChangeSet,
) -> Result<BTreeMap<SubwalletId, usize>, S::Error> {
    let mut newly_spent_per_subwallet: BTreeMap<SubwalletId, usize> = BTreeMap::new();
    if scanned_nullifiers.is_empty() {
        return Ok(newly_spent_per_subwallet);
    }
    for id in subwallet_ids {
        let mut spent_count = 0usize;
        for nf in scanned_nullifiers {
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

/// Settle the saved spends an action other than their own took an input of
/// ([`SavedSpendInput`]). Each can never execute:
///
/// - Its saved transition goes: the spent mark dropped it with the note it
///   spent, and one whose note the store does not hold is dropped here, so
///   it is never sent again.
/// - Its pending row reads failed, in the store and on `changeset` for the
///   host.
/// - The notes it still holds are released once `covered_height`, what the
///   pass's scan covers, reaches the height that proved the other action.
///   The transition that action belongs to executed at or below that height,
///   and may have spent those notes too, in actions of a range proved before
///   it executed. Covered through that height, the scan read every one of
///   its actions and marked the notes they spent. Short of that the notes
///   stay reserved for the session, and are released when the spend's anchor
///   expires, as before: with the saved transition gone, no later pass
///   releases them sooner. A note is released only while its reservation
///   still carries the spend's activity id, so another attempt's hold on it
///   stays.
///
/// A store call that fails is logged and the rest goes on: what is left (a
/// record or a reservation) resolves as it did before, at the anchor's
/// expiry.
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

/// Serialize an Orchard note to bytes for storage.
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
mod spent_elsewhere_tests;
