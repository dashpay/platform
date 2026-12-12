//! Pruned-anchor release for stranded spend reservations and expired private payments.
//!
//! Fund safety rests on two invariants:
//! 1. Both the armed-reservation/journal snapshot and Platform's recorded anchor
//!    set (proved at height `H`) are fetched **before** the pass's note scan, and
//!    release runs only when the scan covers `>= H` and the anchor is proved
//!    recorded at `<= H` and absent from the set at `H`.
//! 2. Each release performs a check-and-clear under one store write guard so
//!    concurrently resolved or re-armed reservations are untouched, and fails
//!    the linked activity row under the same guard.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::pin::pin;
use std::sync::{Arc, Mutex};

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dash_sdk::query_types::{ShieldedAnchors, ShieldedNotesCount};
use dash_sdk::Sdk;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use super::activity::{ShieldedActivityEntry, ShieldedActivityStatus};
use super::activity_recorder::{changeset_for_entry, with_status};
use super::anchor_cache::RecordedAnchorCache;
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::operations::queue_shielded_changeset;
use super::store::{PrivatePaymentRecord, ShieldedStore, StalePendingSpend, SubwalletId};
use super::token_pool::{is_token_pool_spend, mark_fee_anchor_pruned, TokenPoolConnection};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

/// Evidence from a sync pass that an anchor was pruned before the note scan.
#[derive(Clone, Copy)]
pub(crate) struct PrunedAnchorEvidence<'a> {
    pub(crate) recorded: &'a HashSet<[u8; 32]>,
    pub(crate) height: u64,
    pub(crate) scan_covered_height: Option<u64>,
    pub(crate) heightless: Option<&'a HeightlessAnchorEvidence>,
}

impl PrunedAnchorEvidence<'_> {
    /// True iff `anchor` was recorded at `<= self.height`, is absent from the
    /// recorded set at `self.height`, and the note scan covers `self.height`.
    pub(crate) fn proves_pruned(&self, anchor: &[u8; 32], anchor_height: Option<u64>) -> bool {
        let recorded_by_the_set = match anchor_height {
            Some(read) => read <= self.height,
            None => self
                .heightless
                .is_some_and(|heightless| heightless.recorded_by(anchor, self.height)),
        };
        recorded_by_the_set
            && !self.recorded.contains(anchor)
            && self
                .scan_covered_height
                .is_some_and(|covered| covered >= self.height)
    }
}

/// Tree-size bounds proving a legacy height-less anchor was recorded by a height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeightlessAnchorEvidence {
    /// Largest commitment tree the store has held.
    pub(crate) tree_bound: u64,
    /// Pool leaf count proved at [`Self::pool_height`].
    pub(crate) pool_leaves: u64,
    /// Height [`Self::pool_leaves`] was proved at.
    pub(crate) pool_height: u64,
    /// Per height-less anchor, `max(spent_note.position) + 1`.
    pub(crate) anchor_floors: BTreeMap<[u8; 32], u64>,
}

impl HeightlessAnchorEvidence {
    /// Whether Platform recorded `anchor` at or below `height`.
    pub(crate) fn recorded_by(&self, anchor: &[u8; 32], height: u64) -> bool {
        let floor = self.anchor_floors.get(anchor).copied().unwrap_or(0);
        self.pool_height <= height && self.pool_leaves >= self.tree_bound.max(floor)
    }
}

/// Pre-scan snapshot and proved anchor set used by post-scan release passes.
pub(crate) struct PreScanEvidence {
    pub(crate) stale: Vec<(SubwalletId, StalePendingSpend)>,
    pub(crate) journal: Vec<(WalletId, PrivatePaymentRecord)>,
    pub(crate) recorded: HashSet<[u8; 32]>,
    pub(crate) recorded_height: u64,
    pub(crate) heightless: Option<HeightlessAnchorEvidence>,
}

/// Bounds on the trees behind any height-less anchors in `stale` or `journal`.
pub(crate) fn heightless_tree_bounds<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> Option<(u64, BTreeMap<[u8; 32], u64>)> {
    let has_heightless = stale.iter().any(|(_, (_, _, _, h))| h.is_none())
        || journal.iter().any(|(_, r)| r.anchor_height.is_none());
    if !has_heightless {
        return None;
    }
    let tree_bound = store.legacy_anchor_tree_bound()?;
    Some((tree_bound, heightless_anchor_floors(store, stale, journal)))
}

fn heightless_anchor_floors<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> BTreeMap<[u8; 32], u64> {
    let spends = stale
        .iter()
        .filter(|(_, (_, _, _, h))| h.is_none())
        .map(|(id, (nf, anchor, _, _))| (*id, *anchor, std::slice::from_ref(nf)))
        .chain(
            journal
                .iter()
                .filter(|(_, r)| r.anchor_height.is_none())
                .map(|(wallet_id, r)| {
                    (
                        SubwalletId::new(*wallet_id, r.account_index),
                        r.anchor,
                        r.nullifiers.as_slice(),
                    )
                }),
        );
    let mut positions: BTreeMap<SubwalletId, BTreeMap<[u8; 32], u64>> = BTreeMap::new();
    let mut floors: BTreeMap<[u8; 32], u64> = BTreeMap::new();
    for (id, anchor, nullifiers) in spends {
        let notes = positions
            .entry(id)
            .or_insert_with(|| match store.get_all_notes(id) {
                Ok(notes) => notes
                    .into_iter()
                    .map(|n| (n.nullifier, n.position))
                    .collect(),
                Err(error) => {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "shielded reservation release: notes unreadable; raising no tree floor");
                    BTreeMap::new()
                }
            });
        for position in nullifiers.iter().filter_map(|nf| notes.get(nf)) {
            let floor = floors.entry(anchor).or_insert(0);
            *floor = (*floor).max(position.saturating_add(1));
        }
    }
    floors
}

/// Snapshot private payment journal records across unique `wallet_ids` in order.
pub(crate) fn private_payment_journal_snapshot<S: ShieldedStore>(
    store: &S,
    wallet_ids: impl IntoIterator<Item = WalletId>,
) -> Vec<(WalletId, PrivatePaymentRecord)> {
    let wallets: BTreeSet<WalletId> = wallet_ids.into_iter().collect();
    let mut journal = Vec::new();
    for wallet_id in wallets {
        match store.private_payment_journal(wallet_id) {
            Ok(records) => journal.extend(records.into_iter().map(|r| (wallet_id, r))),
            Err(error) => tracing::warn!(
                wallet = %hex::encode(wallet_id),
                %error,
                "private payment expiry: journal unreadable; skipping wallet"
            ),
        }
    }
    journal
}

fn unchanged<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    record: &PrivatePaymentRecord,
) -> bool {
    store
        .private_payment_journal(wallet_id)
        .is_ok_and(|records| records.contains(record))
}

/// Mark the activity row `entry_id` failed under the store guard that cleared
/// its reservation. Skips token pool spends (settled by the token sweep) and
/// height-confirmed rows (chain truth).
fn fail_released_spend_row<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> Option<ShieldedActivityEntry> {
    let entry = match store.get_activity_by_entry_id(id, entry_id) {
        Ok(entry) => entry?,
        Err(error) => {
            tracing::warn!(entry = %hex::encode(entry_id), %error, "release: activity row unreadable");
            return None;
        }
    };
    if is_token_pool_spend(&entry.kind)
        || (entry.status == ShieldedActivityStatus::Confirmed && entry.block_height.is_some())
    {
        return None;
    }
    let failed = with_status(&entry, ShieldedActivityStatus::Failed, None);
    if let Err(error) = store.save_activity(id, &failed) {
        tracing::warn!(entry = %hex::encode(entry_id), %error, "release: failed row not saved locally");
    }
    Some(failed)
}

/// Pre-scan snapshot of armed reservations and journal records plus Platform's
/// current recorded anchor set (also warming `anchor_cache`). Returns `None`
/// when nothing is armed or the RPC fails.
pub(crate) async fn prefetch_stranded_release(
    sdk: &Sdk,
    store: &RwLock<FileBackedShieldedStore>,
    anchor_cache: &RecordedAnchorCache,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
) -> Option<PreScanEvidence> {
    let (stale, journal, tree_bounds, tree_size) = {
        let guard = store.read().await;
        let mut stale = Vec::new();
        for (id, _) in subwallets {
            match guard.stale_pending_spends(*id) {
                Ok(entries) => stale.extend(entries.into_iter().map(|e| (*id, e))),
                Err(error) => {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "release: stale_pending_spends failed")
                }
            }
        }
        let journal = private_payment_journal_snapshot(
            &*guard,
            subwallets.iter().map(|(id, _)| id.wallet_id),
        );
        if stale.is_empty() && journal.is_empty() {
            return None;
        }
        let tree_bounds = heightless_tree_bounds(&*guard, &stale, &journal);
        (stale, journal, tree_bounds, guard.tree_size().ok())
    };

    let heightless = match tree_bounds {
        Some((tree_bound, anchor_floors)) => {
            match ShieldedNotesCount::fetch_current_with_metadata(sdk).await {
                Ok((ShieldedNotesCount(pool_leaves), metadata)) => Some(HeightlessAnchorEvidence {
                    tree_bound,
                    pool_leaves,
                    pool_height: metadata.height,
                    anchor_floors,
                }),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "shielded reservation release: failed to fetch pool leaf count"
                    );
                    None
                }
            }
        }
        None => None,
    };

    let fetch_started = anchor_cache.stamp();
    match ShieldedAnchors::fetch_current_with_metadata(sdk).await {
        Ok((ShieldedAnchors(anchors), metadata)) => {
            let recorded: HashSet<[u8; 32]> = anchors.into_iter().collect();
            if let Some(tree_size) = tree_size {
                anchor_cache.insert(
                    Arc::new(recorded.clone()),
                    fetch_started,
                    tree_size,
                    metadata.height,
                );
            }
            Some(PreScanEvidence {
                stale,
                journal,
                recorded,
                recorded_height: metadata.height,
                heightless,
            })
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "shielded reservation release: failed to fetch recorded anchor set; skipping pass"
            );
            None
        }
    }
}

/// Release pre-scan reservations whose anchor is proven pruned by `evidence`,
/// failing their linked activity rows atomically under the same write guard.
/// Records `evidence.height` for height-less anchors observed in the set.
pub(crate) async fn release_stranded_spends(
    store: &RwLock<FileBackedShieldedStore>,
    persisters: &BTreeMap<WalletId, WalletPersister>,
    snapshot: Vec<(SubwalletId, StalePendingSpend)>,
    evidence: PrunedAnchorEvidence<'_>,
) {
    let mut flipped = HashSet::new();
    let mut seen_recorded = BTreeSet::new();
    for (id, (nullifier, anchor, activity_id, anchor_height)) in snapshot {
        if anchor_height.is_none() && evidence.recorded.contains(&anchor) {
            seen_recorded.insert((id, anchor));
        }
        if !evidence.proves_pruned(&anchor, anchor_height) {
            continue;
        }
        let failed_row = {
            let mut guard = store.write().await;
            let still_same = match guard.stale_pending_spends(id) {
                Ok(current) => current.iter().any(|(n, a, act, h)| {
                    *n == nullifier && *a == anchor && *act == activity_id && *h == anchor_height
                }),
                Err(error) => {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "release: stale_pending_spends failed");
                    continue;
                }
            };
            if !still_same {
                tracing::debug!(wallet = %hex::encode(id.wallet_id), account = id.account_index, "release: resolved or re-armed; skipping");
                continue;
            }
            if let Some(entry_id) = activity_id {
                if let Err(error) =
                    guard.with_token_pool_conn(|conn| mark_fee_anchor_pruned(conn, id, &entry_id))
                {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "release: failed to mark token hold; keeping record");
                    continue;
                }
            }
            match guard.clear_pending(id, &nullifier) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "release: clear_pending failed");
                    continue;
                }
            }
            activity_id
                .filter(|entry_id| flipped.insert(*entry_id))
                .and_then(|entry_id| fail_released_spend_row(&mut *guard, id, &entry_id))
        };
        tracing::info!(
            wallet = %hex::encode(id.wallet_id),
            account = id.account_index,
            nullifier = %hex::encode(nullifier),
            anchor = %hex::encode(anchor),
            "shielded reservation released: pruned anchor proves spend cannot execute"
        );
        if let Some(failed) = failed_row {
            queue_shielded_changeset(
                persisters.get(&id.wallet_id),
                id.wallet_id,
                changeset_for_entry(id, failed),
            );
        }
    }
    if !seen_recorded.is_empty() {
        let mut guard = store.write().await;
        for (id, anchor) in seen_recorded {
            if let Err(error) = guard.note_anchor_recorded(id, &anchor, evidence.height) {
                tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "release: failed to record anchor height");
            }
        }
    }
}

/// Discharge private payment journal records proven expired: anchor pruned at
/// `evidence.height`, record unchanged, and entry absent from DashPay's private
/// contact request store proved at `>= evidence.height`.
pub(crate) async fn discharge_expired_private_payments(
    sdk: &Sdk,
    store: &RwLock<FileBackedShieldedStore>,
    persisters: &BTreeMap<WalletId, WalletPersister>,
    landed_private_payments: &Mutex<BTreeSet<(WalletId, [u8; 32])>>,
    journal: &[(WalletId, PrivatePaymentRecord)],
    evidence: PrunedAnchorEvidence<'_>,
) {
    let landed: BTreeSet<(WalletId, [u8; 32])> = {
        let mut guard = lock_unpoisoned(landed_private_payments);
        guard.retain(|(wallet_id, commitment)| {
            journal
                .iter()
                .any(|(owner, record)| owner == wallet_id && record.commitment == *commitment)
        });
        guard.clone()
    };
    let pruned: Vec<&(WalletId, PrivatePaymentRecord)> = journal
        .iter()
        .filter(|(wallet_id, record)| !landed.contains(&(*wallet_id, record.commitment)))
        .filter(|(_, record)| evidence.proves_pruned(&record.anchor, record.anchor_height))
        .collect();
    if pruned.is_empty() {
        return;
    }
    let candidates: Vec<(WalletId, PrivatePaymentRecord)> = {
        let guard = store.read().await;
        pruned
            .into_iter()
            .filter(|(wallet_id, record)| unchanged(&*guard, *wallet_id, record))
            .cloned()
            .collect()
    };
    if candidates.is_empty() {
        return;
    }
    let commitments: BTreeMap<[u8; 32], Option<[u8; 32]>> = candidates
        .iter()
        .map(|(_, record)| (record.commitment, record.entry_hash))
        .collect();
    let start = candidates
        .iter()
        .map(|(_, record)| record.store_position)
        .try_fold(u64::MAX, |lowest, pos| pos.map(|p| lowest.min(p)))
        .unwrap_or(0);
    let held = match private_contact_requests_held(sdk, &commitments, start, evidence.height).await
    {
        Ok(held) => held,
        Err(error) => {
            tracing::warn!(
                %error,
                "private payment expiry: private contact request store unreadable at anchor height"
            );
            return;
        }
    };
    lock_unpoisoned(landed_private_payments).extend(
        candidates
            .iter()
            .filter(|(_, record)| held.contains(&record.commitment))
            .map(|(wallet_id, record)| (*wallet_id, record.commitment)),
    );
    let mut guard = store.write().await;
    for (wallet_id, record) in candidates {
        if held.contains(&record.commitment) || !unchanged(&*guard, wallet_id, &record) {
            continue;
        }
        match guard.discharge_private_payment(wallet_id, &record.commitment) {
            Ok(_) => {
                tracing::info!(
                    wallet_id = %hex::encode(wallet_id),
                    commitment = %hex::encode(record.commitment),
                    "expired private payment discharged: anchor pruned and entry absent"
                );
                if let Some(persister) = persisters.get(&wallet_id) {
                    persister.note_discharged_private_entries([record.commitment]);
                }
            }
            Err(error) => tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                %error,
                "failed to discharge expired private payment; retried next pass"
            ),
        }
    }
}

/// Return which candidate commitments exist in DashPay's private contact request
/// store from `start` through the end, requiring every page to be proved at `>= floor`.
pub(crate) async fn private_contact_requests_held(
    sdk: &Sdk,
    candidates: &BTreeMap<[u8; 32], Option<[u8; 32]>>,
    start: u64,
    floor: u64,
) -> Result<HashSet<[u8; 32]>, PlatformWalletError> {
    let contract_id = dashpay_contract()?.id();
    let mut pages = pin!(sdk.private_document_pages_with_heights(
        contract_id,
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        start,
        MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
    ));
    let mut held = HashSet::new();
    let mut read = false;
    while let Some(page) = pages.next().await {
        let (page, heights) = page?;
        let height = heights.min;
        if height < floor {
            return Err(PlatformWalletError::ShieldedSyncFailed(format!(
                "the private contact request store's page from position {} is proved at \
                 height {height}, below {floor}",
                page.start_position
            )));
        }
        read = true;
        for entry in page.entries.entries {
            let Some(commitment) = entry
                .data
                .get(..32)
                .and_then(|c| <[u8; 32]>::try_from(c).ok())
            else {
                continue;
            };
            let matches = candidates.get(&commitment).is_some_and(|hash| match hash {
                Some(hash) => <[u8; 32]>::from(Sha256::digest(&entry.data)) == *hash,
                None => true,
            });
            if matches {
                held.insert(commitment);
            }
        }
    }
    if !read {
        return Err(PlatformWalletError::ShieldedSyncFailed(
            "the private contact request store returned no page".to_string(),
        ));
    }
    Ok(held)
}

#[cfg(test)]
mod tests {
    use dash_sdk::query_types::NoParamQuery;
    use dashcore::Network;
    use tempfile::tempdir;

    use super::*;
    use crate::wallet::shielded::store::{InMemoryShieldedStore, PrivateContactPayment};
    use crate::wallet::shielded::test_kit::{
        note, open_file_store, redrive, TestShieldedEnv, TEST_SEED,
    };

    async fn stale_of(
        store: &RwLock<FileBackedShieldedStore>,
        id: SubwalletId,
    ) -> Vec<StalePendingSpend> {
        store.read().await.stale_pending_spends(id).unwrap()
    }

    async fn run_release(
        store: &RwLock<FileBackedShieldedStore>,
        id: SubwalletId,
        recorded: &HashSet<[u8; 32]>,
        height: u64,
        covered: Option<u64>,
        heightless: Option<&HeightlessAnchorEvidence>,
    ) {
        let snap: Vec<_> = stale_of(store, id)
            .await
            .into_iter()
            .map(|e| (id, e))
            .collect();
        let evidence = PrunedAnchorEvidence {
            recorded,
            height,
            scan_covered_height: covered,
            heightless,
        };
        release_stranded_spends(store, &BTreeMap::new(), snap, evidence).await;
    }

    #[tokio::test]
    async fn release_stranded_spends_no_op_and_releases_pruned_retaining_recorded() {
        let env = TestShieldedEnv::new();
        let (store, cache, id) = (
            env.coordinator.store(),
            env.coordinator.anchor_cache(),
            env.subwallet_id,
        );
        let subs = vec![(id, env.keys.viewing_keys())];
        assert!(prefetch_stranded_release(&env.sdk, store, cache, &subs)
            .await
            .is_none());

        let (p_nf, p_anc, p_act) = ([0xAA; 32], [0xAB; 32], [0xAC; 32]);
        let (l_nf, l_anc, l_act) = ([0xBA; 32], [0xBB; 32], [0xBC; 32]);
        {
            let mut guard = store.write().await;
            for (nf, anc, act) in [(p_nf, p_anc, p_act), (l_nf, l_anc, l_act)] {
                guard.mark_pending(id, &nf).unwrap();
                guard
                    .set_pending_spend(id, &nf, anc, act, Some(10))
                    .unwrap();
            }
        }
        run_release(store, id, &HashSet::from([l_anc]), 10, Some(10), None).await;
        let rem = stale_of(store, id).await;
        assert_eq!((rem.len(), rem[0].0), (1, l_nf));
    }

    #[tokio::test]
    async fn should_release_a_heightless_reservation_only_after_a_set_held_its_anchor() {
        let env = TestShieldedEnv::new();
        let (store, id) = (env.coordinator.store(), env.subwallet_id);
        let (nf, anc, act) = ([0x51; 32], [0x52; 32], [0x53; 32]);
        {
            let mut guard = store.write().await;
            guard.mark_pending(id, &nf).unwrap();
            guard.set_pending_spend(id, &nf, anc, act, None).unwrap();
            let r = redrive(act, anc, vec![nf], vec![0xDE, 0xAD]);
            guard.arm_redrive(id, r).unwrap();
        }

        run_release(store, id, &HashSet::new(), 10, Some(10), None).await;
        assert_eq!(stale_of(store, id).await, vec![(nf, anc, Some(act), None)]);
        run_release(store, id, &HashSet::from([anc]), 20, Some(20), None).await;
        assert_eq!(
            stale_of(store, id).await,
            vec![(nf, anc, Some(act), Some(20))]
        );
        let reopened = FileBackedShieldedStore::open_file_view(&env.db_path, 100).unwrap();
        assert_eq!(
            reopened.pending_redrives(id).unwrap()[0].anchor_height,
            Some(20)
        );
        drop(reopened);

        run_release(store, id, &HashSet::new(), 30, Some(30), None).await;
        assert!(stale_of(store, id).await.is_empty());
    }

    #[tokio::test]
    async fn should_release_a_reopened_heightless_reservation_only_once_the_pool_reached_its_tree()
    {
        const TREE: u64 = 4;
        const H: u64 = 10;
        let dir = tempdir().unwrap();
        let id = SubwalletId::new([0x11; 32], 0);
        let (nf, anc, act) = ([0x61; 32], [0x62; 32], [0x63; 32]);
        {
            let mut store = open_file_store(dir.path());
            for leaf in 0..TREE {
                store
                    .append_commitment(&[leaf as u8 + 1; 32], true)
                    .unwrap();
            }
            store.mark_pending(id, &nf).unwrap();
            let r = redrive(act, anc, vec![nf], vec![0xDE, 0xAD]);
            store.arm_redrive(id, r).unwrap();
        }
        let store = RwLock::new(open_file_store(dir.path()));
        assert_eq!(stale_of(&store, id).await, vec![(nf, anc, Some(act), None)]);
        let recorded = HashSet::new();
        for (set_h, cov, pool, released, case) in [
            (H - 1, H - 1, Some((TREE - 1, H - 1)), false, "block behind"),
            (H, H, None, false, "no pool count"),
            (H, H, Some((TREE - 1, H)), false, "pool short of tree"),
            (H, H, Some((TREE, H + 1)), false, "pool proved above set"),
            (H, H - 1, Some((TREE, H)), false, "scan below set"),
            (H, H, Some((TREE, H - 1)), true, "proven"),
        ] {
            let heightless = {
                let guard = store.read().await;
                let snap: Vec<_> = guard
                    .stale_pending_spends(id)
                    .unwrap()
                    .into_iter()
                    .map(|e| (id, e))
                    .collect();
                let (tree_bound, anchor_floors) =
                    heightless_tree_bounds(&*guard, &snap, &[]).expect("bounded");
                assert_eq!(tree_bound, TREE);
                pool.map(|(pool_leaves, pool_height)| HeightlessAnchorEvidence {
                    tree_bound,
                    pool_leaves,
                    pool_height,
                    anchor_floors,
                })
            };
            run_release(&store, id, &recorded, set_h, Some(cov), heightless.as_ref()).await;
            assert_eq!(stale_of(&store, id).await.is_empty(), released, "{case}");
        }
    }

    #[test]
    fn should_bound_a_heightless_anchor_s_tree_by_the_notes_spent_on_it() {
        let (anchor, other, dated) = ([0x51; 32], [0x52; 32], [0x53; 32]);
        let wallet_id = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let mut store = InMemoryShieldedStore::new();
        for (pos, nf) in [(3, 0x61), (8, 0x62), (20, 0x63)] {
            let mut n = note(pos, 1, nf);
            n.nullifier = [nf; 32];
            store.save_note(id, &n).unwrap();
        }
        let stale = vec![
            (id, ([0x61; 32], anchor, None, None)),
            (id, ([0x64; 32], other, None, None)),
            (id, ([0x63; 32], dated, None, Some(5))),
        ];
        let journal = vec![(
            wallet_id,
            PrivatePaymentRecord {
                account_index: 0,
                activity_id: [0x71; 32],
                anchor,
                anchor_height: None,
                commitment: [0x72; 32],
                payment: PrivateContactPayment {
                    sender: [1; 32],
                    recipient: [2; 32],
                    account_reference: 0,
                },
                nullifiers: vec![[0x62; 32], [0x65; 32]],
                entry_hash: None,
                store_position: None,
            },
        )];
        let floors = heightless_anchor_floors(&store, &stale, &journal);
        assert_eq!(floors, BTreeMap::from([(anchor, 9)]));
        let ev = |pool_leaves| HeightlessAnchorEvidence {
            tree_bound: 6,
            pool_leaves,
            pool_height: 10,
            anchor_floors: floors.clone(),
        };
        assert!(!ev(8).recorded_by(&anchor, 10) && ev(9).recorded_by(&anchor, 10));
        assert!(!ev(5).recorded_by(&other, 10) && ev(6).recorded_by(&other, 10));
        assert!(!ev(9).recorded_by(&anchor, 9));
    }

    #[tokio::test]
    async fn should_populate_the_spend_cache_from_the_stranded_release_fetch() {
        let anchor = [0x5Bu8; 32];
        let mut sdk = Sdk::new_mock();
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
            .await
            .unwrap();
        let env = TestShieldedEnv::with_sdk(Arc::new(sdk), Network::Testnet, &TEST_SEED);
        let (store, cache, id) = (
            env.coordinator.store(),
            env.coordinator.anchor_cache(),
            env.subwallet_id,
        );
        {
            let mut guard = store.write().await;
            guard.mark_pending(id, &[0xAA; 32]).unwrap();
            guard
                .set_pending_spend(id, &[0xAA; 32], [0xAB; 32], [0xAC; 32], Some(0))
                .unwrap();
        }
        let tree_size = store.read().await.tree_size().unwrap();
        let subs = vec![(id, env.keys.viewing_keys())];
        cache.insert(
            Arc::new(HashSet::from([[0xAB; 32]])),
            cache.stamp(),
            tree_size,
            100,
        );

        let ev = prefetch_stranded_release(&env.sdk, store, cache, &subs)
            .await
            .expect("armed reservation triggers fetch");
        assert_eq!(ev.stale.len(), 1);
        assert!(ev.recorded.contains(&anchor) && !ev.recorded.contains(&[0xAB; 32]));
        let cached = cache.get(tree_size).unwrap();
        assert!(*cached.0 == ev.recorded && cached.1 == ev.recorded_height);

        let pe = PrunedAnchorEvidence {
            recorded: &ev.recorded,
            height: ev.recorded_height,
            scan_covered_height: Some(ev.recorded_height),
            heightless: ev.heightless.as_ref(),
        };
        release_stranded_spends(store, &BTreeMap::new(), ev.stale, pe).await;
        assert!(stale_of(store, id).await.is_empty());
    }
}
