//! Projection of upstream `WalletEvent`s into `CoreChangeSet` and `AssetLockChangeSet`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use dashcore::blockdata::transaction::{txout::TxOut, OutPoint};
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Address, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, AddressState};
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::managed_account::transaction_record::{InputDetail, OutputRole, TransactionRecord};
use key_wallet::transaction_checking::transaction_router::AccountTypeToCheck;
use key_wallet::transaction_checking::{DerivedAddressInfo, TransactionContext};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Utxo;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::changeset::{
    coalesce_account_records, fold_same_txid_records, AssetLockChangeSet, CoreChangeSet,
    HighestUsedIndexes, SweepBatch, UtxoCreditVerdict,
};
use crate::changeset::merge::merge_max_opt;
use crate::wallet::asset_lock::sync::reconstruction;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Rebuild, enrich, or remove tracked asset locks implied by `event`.
///
/// Uses the lock-free `is_reconstruction_candidate` pre-filter so plain payment
/// traffic never contends on the manager write lock.
pub(super) async fn reconstruct_asset_locks_for_event(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> AssetLockChangeSet {
    let (wallet_id, candidates): (WalletId, Vec<&TransactionRecord>) = match event {
        WalletEvent::TransactionDetected {
            wallet_id, record, ..
        } => (
            *wallet_id,
            std::iter::once(&**record)
                .filter(|r| reconstruction::is_reconstruction_candidate(r))
                .collect(),
        ),
        WalletEvent::BlockProcessed {
            wallet_id,
            inserted,
            updated,
            ..
        } => (
            *wallet_id,
            inserted
                .iter()
                .chain(updated.iter())
                .filter(|r| reconstruction::is_reconstruction_candidate(r))
                .collect(),
        ),
        WalletEvent::ChainLockProcessed {
            wallet_id,
            chain_lock,
            locked_transactions,
        } => {
            return reconstruction::enrich_tracked_asset_locks_from_chain_lock(
                wallet_manager,
                wallet_id,
                chain_lock.block_height,
                locked_transactions,
            )
            .await;
        }
        WalletEvent::TransactionsSwept {
            wallet_id, txids, ..
        } => {
            return reconstruction::remove_tracked_asset_locks_for_swept(
                wallet_manager,
                wallet_id,
                txids,
            )
            .await;
        }
        _ => return AssetLockChangeSet::default(),
    };
    if candidates.is_empty() {
        return AssetLockChangeSet::default();
    }
    reconstruction::reconstruct_tracked_asset_locks(wallet_manager, &wallet_id, &candidates).await
}

/// Project an InstantSend lock into a [`CoreChangeSet`].
///
/// Drops the lock completely if any non-contact account already holds the
/// transaction as chain-locked; otherwise emits the lock plus the manager's
/// current owned slices and verdicts (so unconfirmed rows advance to
/// `InstantSend` while mined slices keep their block).
async fn instant_lock_changeset(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &Txid,
    instant_lock: &InstantLock,
) -> CoreChangeSet {
    let mut cs = CoreChangeSet::default();
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        cs.instant_locks_for_non_final_records
            .insert(*txid, instant_lock.clone());
        return cs;
    };
    let chain_locked = info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter(|account| !account.managed_account_type().is_contact_owned())
        .any(|account| {
            account.transaction_is_finalized(txid)
                || account.transactions().get(txid).is_some_and(|record| {
                    matches!(record.context, TransactionContext::InChainLockedBlock(_))
                })
        });
    if chain_locked {
        return cs;
    }
    cs.instant_locks_for_non_final_records
        .insert(*txid, instant_lock.clone());
    let (slices, verdicts) = slices_and_verdicts_for_txid(info, txid);
    cs.account_records = slices
        .into_iter()
        .filter(|r| !is_contact_watch_only(r))
        .collect();
    cs.records = cs.account_records.clone();
    fold_same_txid_records(&mut cs.records);
    cs.utxo_credit_verdicts = verdicts;
    cs
}

fn newly_locked(locked_outpoints: &[OutPoint]) -> BTreeMap<OutPoint, bool> {
    locked_outpoints.iter().map(|op| (*op, true)).collect()
}

/// Project an upstream [`WalletEvent`] into a [`CoreChangeSet`] for atomic persistence.
pub(super) async fn build_core_changeset(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> CoreChangeSet {
    match event {
        WalletEvent::TransactionDetected {
            wallet_id,
            record,
            addresses_derived,
            locked_outpoints,
            ..
        } => {
            // Rebuild from the manager's current snapshot of all matched accounts
            // under one guard (so multi-account mempool folds converge regardless
            // of drain boundaries, and verdicts judge the current record context).
            // `None` = unknown wallet -> fall back to the event's record;
            // `Some([])` = pruned at chain-lock -> emit no stale row.
            let (slices, utxo_credit_verdicts) =
                match wallet_slices_and_verdicts_for_txid(wallet_manager, wallet_id, &record.txid)
                    .await
                {
                    Some(read) => read,
                    None => (vec![(**record).clone()], BTreeMap::new()),
                };
            let owned: Vec<TransactionRecord> = slices
                .iter()
                .filter(|r| !is_contact_watch_only(r))
                .cloned()
                .collect();
            let (addresses_marked_used, account_highest_used) =
                collect_usage_deltas(wallet_manager, wallet_id, vec![&**record]).await;
            let mut folded = owned.clone();
            fold_same_txid_records(&mut folded);
            CoreChangeSet {
                // Owned slices only for new UTXOs; all slices for spends so a contact
                // spending a stale pre-fix TXO still clears it.
                new_utxos: owned.iter().flat_map(derive_new_utxos).collect(),
                spent_utxos: slices.iter().flat_map(derive_spent_utxos).collect(),
                records: folded,
                account_records: owned,
                addresses_derived: addresses_derived.clone(),
                addresses_marked_used,
                account_highest_used,
                utxo_credit_verdicts,
                outpoint_locks: newly_locked(locked_outpoints),
                ..CoreChangeSet::default()
            }
        }
        WalletEvent::TransactionInstantLocked {
            wallet_id,
            txid,
            instant_lock,
            ..
        } => instant_lock_changeset(wallet_manager, wallet_id, txid, instant_lock).await,
        WalletEvent::BlockProcessed {
            wallet_id,
            height,
            inserted,
            updated,
            matured,
            addresses_derived,
            locked_outpoints,
            ..
        } => {
            let mut cs = CoreChangeSet {
                outpoint_locks: newly_locked(locked_outpoints),
                ..CoreChangeSet::default()
            };
            for r in inserted {
                cs.new_utxos.extend(derive_new_utxos(r));
                cs.spent_utxos.extend(derive_spent_utxos(r));
            }
            cs.account_records.extend(
                inserted
                    .iter()
                    .chain(updated.iter())
                    .chain(matured.iter())
                    .filter(|r| !is_contact_watch_only(r))
                    .cloned(),
            );
            coalesce_account_records(&mut cs.account_records);
            (cs.records, cs.utxo_credit_verdicts) = with_held_sibling_slices_and_verdicts(
                wallet_manager,
                wallet_id,
                &cs.account_records,
            )
            .await;
            fold_same_txid_records(&mut cs.records);
            cs.last_processed_height = Some(*height);
            cs.addresses_derived = addresses_derived.clone();
            let all_records: Vec<&TransactionRecord> = inserted
                .iter()
                .chain(updated.iter())
                .chain(matured.iter())
                .collect();
            let (addresses_marked_used, account_highest_used) =
                collect_usage_deltas(wallet_manager, wallet_id, all_records).await;
            cs.addresses_marked_used = addresses_marked_used;
            cs.account_highest_used = account_highest_used;
            cs
        }
        WalletEvent::TransactionsSwept {
            txids,
            superseded_by,
            winner_block,
            released_outpoints,
            ..
        } => {
            let winner_mined_height = winner_block.as_ref().map(|b| b.height());
            tracing::debug!(
                swept = txids.len(),
                released = released_outpoints.len(),
                superseded_by = %superseded_by,
                winner_mined_height = ?winner_mined_height,
                "Mirroring swept transactions to the persister"
            );
            CoreChangeSet {
                sweeps: vec![SweepBatch {
                    txids: txids.clone(),
                    superseded_by: *superseded_by,
                    winner_mined_height,
                    released_outpoints: released_outpoints.clone(),
                }],
                ..CoreChangeSet::default()
            }
        }
        WalletEvent::ChainTruncated {
            height,
            txids,
            unconfirmed_txids,
            restored_outpoints,
            ..
        } => {
            // TODO(#5380): mirror truncation to the persister once CoreChangeSet can express it.
            tracing::warn!(
                height,
                removed = txids.len(),
                unconfirmed = unconfirmed_txids.len(),
                restored = restored_outpoints.len(),
                "Chain truncation is not mirrored to the persister; stored wallet state keeps the replaced branch"
            );
            CoreChangeSet::default()
        }
        WalletEvent::SyncHeightAdvanced { wallet_id, height } => {
            let current = {
                let wm = wallet_manager.read().await;
                wm.get_wallet_info(wallet_id)
                    .map(|info| info.core_wallet.synced_height())
            };
            match current {
                Some(current) if *height > current => {
                    tracing::debug!(
                        wallet_id = %hex::encode(wallet_id),
                        event_height = *height,
                        current,
                        "wallet-event adapter: dropping a sync-height advance queued before a rewind"
                    );
                    CoreChangeSet::default()
                }
                _ => CoreChangeSet {
                    synced_height: Some(*height),
                    ..CoreChangeSet::default()
                },
            }
        }
        WalletEvent::ChainLockProcessed { chain_lock, .. } => CoreChangeSet {
            last_applied_chain_lock: Some(chain_lock.clone()),
            ..CoreChangeSet::default()
        },
    }
}

/// Rebuild marked-used address deltas and post-batch highest-used watermarks.
async fn collect_usage_deltas(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    records: Vec<&TransactionRecord>,
) -> (
    Vec<DerivedAddressInfo>,
    BTreeMap<AccountType, HighestUsedIndexes>,
) {
    if records.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        return (Vec::new(), BTreeMap::new());
    };
    collect_usage_deltas_from_accounts(&info.core_wallet.accounts, &records)
}

/// Judge owned outputs of `records` against `core_wallet`'s live UTXO set and
/// `observed_spent_outpoints` map (same snapshot as the records).
///
/// - Present in `funds.utxos` -> credited (no verdict)
/// - Absent and in `observed_spent_outpoints` -> `ObservedSpent { height }`
/// - Absent, unconfirmed (`Mempool`), and an input is observed spent -> `Doomed`
/// - Absent otherwise -> `Uncredited`
pub(super) fn utxo_credit_verdicts_from_wallet(
    core_wallet: &ManagedWalletInfo,
    records: &[&TransactionRecord],
) -> BTreeMap<OutPoint, UtxoCreditVerdict> {
    let mut verdicts = BTreeMap::new();
    let observed = core_wallet.observed_spent_outpoints();
    let accounts = core_wallet.accounts.all_accounts();
    for record in records {
        if is_contact_watch_only(record) {
            continue;
        }
        let Some(funds) = accounts
            .iter()
            .find(|a| a.managed_account_type().to_account_type() == record.account_type)
            .and_then(|a| a.as_funds())
        else {
            continue;
        };
        let doomed = matches!(record.context, TransactionContext::Mempool)
            && record
                .transaction
                .input
                .iter()
                .any(|input| observed.contains_key(&input.previous_output));
        for detail in &record.output_details {
            if !matches!(detail.role, OutputRole::Received | OutputRole::Change) {
                continue;
            }
            let outpoint = OutPoint {
                txid: record.txid,
                vout: detail.index,
            };
            if funds.utxos.contains_key(&outpoint) {
                continue;
            }
            let verdict = if let Some(&height) = observed.get(&outpoint) {
                UtxoCreditVerdict::ObservedSpent { height }
            } else if doomed {
                UtxoCreditVerdict::Doomed
            } else {
                UtxoCreditVerdict::Uncredited
            };
            verdicts.insert(outpoint, verdict);
        }
    }
    verdicts
}

/// Synchronous core of [`collect_usage_deltas`]: combines `input_details` /
/// owned `output_details` (surviving post-spend UTXO removal) with a read-only
/// `check_transaction` replay (for special-tx payload matches), then resolves
/// candidates against monitored pools and snapshots per-account `highest_used`.
pub(super) fn collect_usage_deltas_from_accounts(
    accounts: &ManagedAccountCollection,
    records: &[&TransactionRecord],
) -> (
    Vec<DerivedAddressInfo>,
    BTreeMap<AccountType, HighestUsedIndexes>,
) {
    let account_refs = accounts.all_accounts();
    let pools_by_account: Vec<(AccountType, Vec<&AddressPool>)> = account_refs
        .iter()
        .map(|a| {
            (
                a.managed_account_type().to_account_type(),
                a.managed_account_type().address_pools(),
            )
        })
        .collect();

    let mut marked_used: Vec<DerivedAddressInfo> = Vec::new();
    let mut seen: HashSet<(AccountType, AddressPoolType, u32)> = HashSet::new();
    let mut touched: HashSet<AccountType> = HashSet::new();
    let mut checked: Vec<(Txid, AccountTypeToCheck)> = Vec::new();

    for record in records {
        let mut candidates: Vec<Address> = record
            .input_details
            .iter()
            .map(|detail| detail.address.clone())
            .collect();
        candidates.extend(record.output_details.iter().filter_map(|detail| {
            matches!(detail.role, OutputRole::Received | OutputRole::Change)
                .then(|| detail.address.clone())
                .flatten()
        }));

        if let Ok(type_to_check) = AccountTypeToCheck::try_from(record.account_type) {
            if !checked.contains(&(record.txid, type_to_check)) {
                checked.push((record.txid, type_to_check));
                let result = accounts.check_transaction(&record.transaction, &[type_to_check]);
                for account_match in result.affected_accounts {
                    candidates.extend(
                        account_match
                            .account_type_match
                            .all_involved_addresses()
                            .into_iter()
                            .map(|involved| involved.address),
                    );
                }
            }
        }

        for address in candidates {
            for (owner_type, pools) in &pools_by_account {
                for pool in pools {
                    let Some(pool_info) = pool.address_info(&address) else {
                        continue;
                    };
                    touched.insert(*owner_type);
                    if seen.insert((*owner_type, pool.pool_type(), pool_info.index)) {
                        let mut info = pool_info.clone();
                        info.state = AddressState::Used;
                        marked_used.push(DerivedAddressInfo {
                            account_type: *owner_type,
                            pool_type: pool.pool_type(),
                            info,
                        });
                    }
                }
            }
        }
    }

    let mut highest_used: BTreeMap<AccountType, HighestUsedIndexes> = BTreeMap::new();
    for (owner_type, pools) in &pools_by_account {
        if !touched.contains(owner_type) {
            continue;
        }
        let mut snapshot = HighestUsedIndexes::default();
        for pool in pools {
            let slot = if pool.is_internal() {
                &mut snapshot.internal
            } else {
                &mut snapshot.external
            };
            merge_max_opt(slot, pool.highest_used());
        }
        highest_used
            .entry(*owner_type)
            .or_default()
            .merge_max(snapshot);
    }

    (marked_used, highest_used)
}

/// All account slices the manager currently holds for `txid` plus their credit
/// verdicts, read under one read guard.
pub(super) async fn wallet_slices_and_verdicts_for_txid(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &Txid,
) -> Option<(
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
)> {
    let guard = wallet_manager.read().await;
    let info = guard.get_wallet_info(wallet_id)?;
    Some(slices_and_verdicts_for_txid(info, txid))
}

/// Augment `slices` with held non-contact sibling slices from accounts not
/// already present in `slices` (e.g. a no-change asset-lock funding slice when
/// the block only re-emitted the keys-account marker), and compute verdicts
/// under the same guard.
async fn with_held_sibling_slices_and_verdicts(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    slices: &[TransactionRecord],
) -> (
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
) {
    let mut complete = slices.to_vec();
    if slices.is_empty() {
        return (complete, BTreeMap::new());
    }
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        return (complete, BTreeMap::new());
    };
    let carried: HashSet<(Txid, AccountType)> =
        slices.iter().map(|r| (r.txid, r.account_type)).collect();
    let txids: BTreeSet<Txid> = slices.iter().map(|r| r.txid).collect();
    for account in info.core_wallet.accounts.all_accounts() {
        for txid in &txids {
            if let Some(record) = account.transactions().get(txid) {
                if !is_contact_watch_only(record)
                    && !carried.contains(&(record.txid, record.account_type))
                {
                    complete.push(record.clone());
                }
            }
        }
    }
    let refs: Vec<&TransactionRecord> = complete.iter().collect();
    let verdicts = utxo_credit_verdicts_from_wallet(&info.core_wallet, &refs);
    (complete, verdicts)
}

fn slices_and_verdicts_for_txid(
    info: &PlatformWalletInfo,
    txid: &Txid,
) -> (
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
) {
    let slices: Vec<TransactionRecord> = info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|account| account.transactions().get(txid).cloned())
        .collect();
    let owned: Vec<&TransactionRecord> = slices
        .iter()
        .filter(|r| !is_contact_watch_only(r))
        .collect();
    let verdicts = utxo_credit_verdicts_from_wallet(&info.core_wallet, &owned);
    (slices, verdicts)
}

/// Whether `record` belongs to a contact's watch-only chain (excluded from
/// wallet-level transaction rows and new UTXOs; usage deltas and spent-UTXO
/// cleanup still run).
pub(super) fn is_contact_watch_only(record: &TransactionRecord) -> bool {
    record.account_type.is_contact_owned()
}

/// Derive wallet-owned UTXOs created by `record`'s `Received`/`Change` outputs.
fn derive_new_utxos(record: &TransactionRecord) -> Vec<Utxo> {
    if is_contact_watch_only(record) {
        return Vec::new();
    }
    let height = record.context.block_info().map(|b| b.height()).unwrap_or(0);
    let is_confirmed = matches!(
        record.context,
        TransactionContext::InBlock(_) | TransactionContext::InChainLockedBlock(_)
    );
    let is_instant = matches!(record.context, TransactionContext::InstantSend(_));
    let is_coinbase = record.transaction.is_coin_base();
    let owns_any_input = !record.input_details.is_empty();

    record
        .output_details
        .iter()
        .filter_map(|detail| {
            if !matches!(detail.role, OutputRole::Received | OutputRole::Change) {
                return None;
            }
            let txout = record
                .transaction
                .output
                .get(detail.index as usize)?
                .clone();
            let address = detail.address.clone()?;
            let is_trusted = matches!(detail.role, OutputRole::Change) && owns_any_input;
            Some(Utxo {
                outpoint: OutPoint {
                    txid: record.txid,
                    vout: detail.index,
                },
                txout,
                address,
                height,
                is_coinbase,
                is_confirmed,
                is_instantlocked: is_instant,
                is_locked: false,
                is_trusted,
            })
        })
        .collect()
}

/// Derive wallet-owned UTXOs spent by `record`'s `input_details`, reconstructing
/// each locking script from `detail.address.script_pubkey()`.
pub(super) fn derive_spent_utxos(record: &TransactionRecord) -> Vec<Utxo> {
    record
        .input_details
        .iter()
        .filter_map(|detail| {
            let outpoint = spent_outpoint(record, detail)?;
            Some(Utxo {
                outpoint,
                txout: TxOut {
                    value: detail.value,
                    script_pubkey: detail.address.script_pubkey(),
                },
                address: detail.address.clone(),
                height: 0,
                is_coinbase: false,
                is_confirmed: false,
                is_instantlocked: false,
                is_locked: false,
                is_trusted: false,
            })
        })
        .collect()
}

fn spent_outpoint(record: &TransactionRecord, detail: &InputDetail) -> Option<OutPoint> {
    record
        .transaction
        .input
        .get(detail.index as usize)
        .map(|input| input.previous_output)
}

/// Every wallet-owned outpoint that `record` spends (shared with the spend fence).
pub(crate) fn spent_outpoints(record: &TransactionRecord) -> impl Iterator<Item = OutPoint> + '_ {
    record
        .input_details
        .iter()
        .filter_map(|detail| spent_outpoint(record, detail))
}
