//! Rebuild tracked asset locks from on-chain history and propagate sweep /
//! ChainLock promotion updates.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{OutPoint, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet_manager::{WalletId, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::wallet::asset_lock::funding_account::funding_family;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Lock-free pre-filter: true when `record` is an asset-lock tx filed under
/// one of this wallet's funding accounts.
pub(crate) fn is_reconstruction_candidate(record: &TransactionRecord) -> bool {
    funding_family(&record.account_type).is_some()
        && matches!(
            record.transaction.special_transaction_payload,
            Some(TransactionPayload::AssetLockPayloadType(_))
        )
}

fn recovered_status(
    record: &TransactionRecord,
    out_point: OutPoint,
) -> (AssetLockStatus, Option<AssetLockProof>) {
    match &record.context {
        TransactionContext::InChainLockedBlock(_) => match record.height() {
            Some(height) => (
                AssetLockStatus::RecoveredFromChain,
                Some(AssetLockProof::Chain(chain_proof(height, out_point))),
            ),
            None => (AssetLockStatus::Broadcast, None),
        },
        TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
        TransactionContext::Mempool | TransactionContext::InBlock(_) => {
            (AssetLockStatus::Broadcast, None)
        }
    }
}

fn chain_proof(core_chain_locked_height: u32, out_point: OutPoint) -> ChainAssetLockProof {
    ChainAssetLockProof {
        core_chain_locked_height,
        out_point,
    }
}

/// Infer the funding account index across BIP44, BIP32, and CoinJoin (fallback 0).
fn funding_account_index(info: &PlatformWalletInfo, txid: &Txid) -> u32 {
    let accounts = &info.core_wallet.accounts;
    accounts
        .standard_bip44_accounts
        .iter()
        .chain(accounts.standard_bip32_accounts.iter())
        .chain(accounts.coinjoin_accounts.iter())
        .find(|(_, account)| account.transactions().contains_key(txid))
        .map(|(index, _)| index.get())
        .unwrap_or(0)
}

fn reconstruct_candidates(
    info: &PlatformWalletInfo,
    record: &TransactionRecord,
) -> Vec<TrackedAssetLock> {
    let Some((funding_type, identity_index)) = funding_family(&record.account_type) else {
        return Vec::new();
    };
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &record.transaction.special_transaction_payload
    else {
        return Vec::new();
    };

    let accounts = &info.core_wallet.accounts;
    let funding_account = match funding_type {
        AssetLockFundingType::IdentityRegistration => accounts.identity_registration.as_ref(),
        AssetLockFundingType::IdentityTopUp => accounts.identity_topup.get(&identity_index),
        AssetLockFundingType::IdentityTopUpNotBound => accounts.identity_topup_not_bound.as_ref(),
        AssetLockFundingType::IdentityInvitation => accounts.identity_invitation.as_ref(),
        AssetLockFundingType::AssetLockAddressTopUp => accounts.asset_lock_address_topup.as_ref(),
        AssetLockFundingType::AssetLockShieldedAddressTopUp => {
            accounts.asset_lock_shielded_address_topup.as_ref()
        }
    };
    let Some(funding_account) = funding_account else {
        return Vec::new();
    };

    let account_index = funding_account_index(info, &record.txid);
    payload
        .credit_outputs
        .iter()
        .enumerate()
        .filter(|(_, credit_output)| {
            funding_account.contains_script_pub_key(&credit_output.script_pubkey)
        })
        .filter_map(|(vout, credit_output)| {
            let out_point = OutPoint::new(record.txid, vout as u32);
            if info.tracked_asset_locks.contains_key(&out_point) {
                return None;
            }
            let (status, proof) = recovered_status(record, out_point);
            Some(TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: record.transaction.clone(),
                account_index,
                funding_type,
                identity_index: identity_index.get(),
                amount: credit_output.value,
                status,
                proof,
            })
        })
        .collect()
}

/// Upgrade a proof-less `Broadcast`/`InstantSendLocked` entry to
/// `RecoveredFromChain` + chain proof when finality arrives.
fn try_upgrade_unproven(
    entry: &mut TrackedAssetLock,
    out_point: OutPoint,
    height: u32,
    cs: &mut AssetLockChangeSet,
) {
    let upgradable = entry.proof.is_none()
        && matches!(
            entry.status,
            AssetLockStatus::Broadcast | AssetLockStatus::InstantSendLocked
        );
    if !upgradable {
        return;
    }
    tracing::info!(
        outpoint = %out_point,
        height,
        prior_status = ?entry.status,
        "attaching chain proof to tracked asset lock from finalized scan/chainlock"
    );
    entry.status = AssetLockStatus::RecoveredFromChain;
    entry.proof = Some(AssetLockProof::Chain(chain_proof(height, out_point)));
    cs.asset_locks.insert(out_point, (&*entry).into());
}

fn enrich_from_record(
    info: &mut PlatformWalletInfo,
    record: &TransactionRecord,
    cs: &mut AssetLockChangeSet,
) {
    let TransactionContext::InChainLockedBlock(_) = &record.context else {
        return;
    };
    let Some(height) = record.height() else {
        return;
    };
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &record.transaction.special_transaction_payload
    else {
        return;
    };
    for vout in 0..payload.credit_outputs.len() {
        let out_point = OutPoint::new(record.txid, vout as u32);
        if let Some(entry) = info.tracked_asset_locks.get_mut(&out_point) {
            try_upgrade_unproven(entry, out_point, height, cs);
        }
    }
}

/// Insert missing tracked locks and enrich unproven entries from scan records.
pub(crate) async fn reconstruct_tracked_asset_locks(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    records: &[&TransactionRecord],
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    if records.is_empty() {
        return cs;
    }
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    for record in records {
        for lock in reconstruct_candidates(info, record) {
            tracing::info!(
                outpoint = %lock.out_point,
                funding_type = ?lock.funding_type,
                amount = lock.amount,
                status = ?lock.status,
                "reconstructed tracked asset lock from on-chain record"
            );
            cs.asset_locks.insert(lock.out_point, (&lock).into());
            info.tracked_asset_locks.insert(lock.out_point, lock);
        }
        enrich_from_record(info, record, &mut cs);
    }
    cs
}

/// Drop every tracked entry whose funding transaction was swept (beaten to an input).
pub(crate) async fn remove_tracked_asset_locks_for_swept(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    swept: &[Txid],
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    if swept.is_empty() {
        return cs;
    }
    let swept: HashSet<Txid> = swept.iter().copied().collect();
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    let dead: Vec<OutPoint> = info
        .tracked_asset_locks
        .keys()
        .filter(|out_point| swept.contains(&out_point.txid))
        .copied()
        .collect();
    for out_point in dead {
        info.tracked_asset_locks.remove(&out_point);
        cs.removed.insert(out_point);
        tracing::info!(outpoint = %out_point, "dropped swept tracked asset lock");
    }
    cs
}

/// Upgrade proof-less `Broadcast`/`InstantSendLocked` entries whose funding tx
/// was just promoted by a `ChainLockProcessed` event (record-free, surviving
/// default `keep-finalized-transactions=OFF` eviction).
pub(crate) async fn enrich_tracked_asset_locks_from_chain_lock(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    chain_lock_height: u32,
    locked_transactions: &BTreeMap<AccountType, Vec<Txid>>,
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    let funding_txids: BTreeSet<Txid> = locked_transactions
        .iter()
        .filter(|(account_type, _)| funding_family(account_type).is_some())
        .flat_map(|(_, txids)| txids.iter().copied())
        .collect();
    if funding_txids.is_empty() {
        return cs;
    }
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    for (out_point, entry) in info.tracked_asset_locks.iter_mut() {
        if funding_txids.contains(&out_point.txid) {
            try_upgrade_unproven(entry, *out_point, chain_lock_height, &mut cs);
        }
    }
    cs
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::{Network, ScriptBuf, Transaction, TxOut};
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
    use key_wallet::managed_account::transaction_record::TransactionDirection;
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::{DerivationPath, ManagedAccountType};

    use super::super::super::test_harness::{
        bip44_account_type, block_hash, chain_locked_context, tracked_lock, AssetLockHarness,
    };
    use super::*;
    use crate::changeset::Merge;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;

    fn asset_lock_record(
        tx: &Transaction,
        account_type: AccountType,
        context: TransactionContext,
    ) -> TransactionRecord {
        TransactionRecord::new(
            tx.clone(),
            account_type,
            context,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            vec![],
            vec![],
            0,
        )
    }

    async fn built_lock_harness(
        funding_type: AssetLockFundingType,
        identity_index: u32,
    ) -> (AssetLockHarness<ScriptedBroadcaster>, Transaction, OutPoint) {
        let (h, _) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::rejecting("no")))
                .await;
        let (tx, _) = h
            .manager
            .build_asset_lock_transaction(1_000_000, 0, funding_type, identity_index, &h.signer)
            .await
            .expect("build asset lock");
        let op = OutPoint::new(tx.txid(), 0);
        (h, tx, op)
    }

    #[test]
    fn funding_account_index_recovers_nonzero_bip32_index() {
        let mut ctx = TestWalletContext::new_random();
        let pool = || {
            AddressPool::new(
                DerivationPath::master(),
                AddressPoolType::Absent,
                5,
                Network::Testnet,
                &KeySource::NoKeySource,
            )
            .unwrap()
        };
        let mut account = ManagedCoreFundsAccount::new(
            ManagedAccountType::Standard {
                index: ChildIndex::new_const(7),
                standard_account_type: StandardAccountType::BIP32Account,
                external_addresses: pool(),
                internal_addresses: pool(),
            },
            Network::Testnet,
        );
        let tx = Transaction::dummy(&ctx.receive_address, 0..1, &[5_000]);
        let txid = tx.txid();
        account.transactions_mut().insert(
            txid,
            asset_lock_record(
                &tx,
                AccountType::Standard {
                    index: ChildIndex::new_const(7),
                    standard_account_type: StandardAccountType::BIP32Account,
                },
                chain_locked_context(9, block_hash(7)),
            ),
        );
        ctx.managed_wallet
            .accounts
            .standard_bip32_accounts
            .insert(ChildIndex::new_const(7), account);
        let info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: ctx.managed_wallet,
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        assert_eq!(funding_account_index(&info, &txid), 7);
    }

    #[tokio::test]
    async fn reconstruction_covers_registration_topup_unconfirmed_foreign_and_prefilter() {
        // 1. Registration lock reconstructs as RecoveredFromChain with proof & identity_index 0.
        let (h, tx, op) = built_lock_harness(AssetLockFundingType::IdentityRegistration, 4).await;
        let rec = asset_lock_record(
            &tx,
            AccountType::IdentityRegistration,
            chain_locked_context(1234, block_hash(7)),
        );
        assert!(is_reconstruction_candidate(&rec));
        let cs = reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&rec]).await;
        let entry = &cs.asset_locks[&op];
        assert_eq!(entry.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(entry.amount_duffs, 1_000_000);
        assert_eq!(entry.identity_index, 0);
        assert_eq!(
            entry.proof,
            Some(AssetLockProof::Chain(chain_proof(1234, op)))
        );

        // Pre-filter rejects standard account and plain txs; foreign credit outputs yield nothing.
        assert!(!is_reconstruction_candidate(&asset_lock_record(
            &tx,
            bip44_account_type(0),
            chain_locked_context(10, block_hash(1)),
        )));
        let plain = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        assert!(!is_reconstruction_candidate(&asset_lock_record(
            &plain,
            AccountType::IdentityRegistration,
            chain_locked_context(10, block_hash(1)),
        )));
        let foreign = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload {
                    version: 1,
                    credit_outputs: vec![TxOut {
                        value: 5_000,
                        script_pubkey: ScriptBuf::from(vec![0x76, 0xa9, 0x14, 0xab, 0x88, 0xac]),
                    }],
                },
            )),
        };
        let foreign_rec = asset_lock_record(
            &foreign,
            AccountType::IdentityRegistration,
            chain_locked_context(10, block_hash(1)),
        );
        assert!(is_reconstruction_candidate(&foreign_rec));
        assert!(Merge::is_empty(
            &reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&foreign_rec])
                .await
        ));

        // 2. IdentityTopUp recovers exact registration_index.
        let (h, tx, op) = built_lock_harness(AssetLockFundingType::IdentityTopUp, 7).await;
        let rec = asset_lock_record(
            &tx,
            AccountType::IdentityTopUp {
                registration_index: ChildIndex::new_const(7),
            },
            chain_locked_context(50, block_hash(1)),
        );
        let cs = reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&rec]).await;
        assert_eq!(cs.asset_locks[&op].identity_index, 7);

        // 3. Mempool record reconstructs as Broadcast (no proof), then enriches on finalized record.
        let (h, tx, op) =
            built_lock_harness(AssetLockFundingType::AssetLockShieldedAddressTopUp, 0).await;
        let mem = asset_lock_record(
            &tx,
            AccountType::AssetLockShieldedAddressTopUp,
            TransactionContext::Mempool,
        );
        let cs = reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&mem]).await;
        assert_eq!(cs.asset_locks[&op].status, AssetLockStatus::Broadcast);
        assert!(cs.asset_locks[&op].proof.is_none());

        let fin = asset_lock_record(
            &tx,
            AccountType::AssetLockShieldedAddressTopUp,
            chain_locked_context(910, block_hash(2)),
        );
        let cs = reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&fin]).await;
        assert_eq!(
            cs.asset_locks[&op].status,
            AssetLockStatus::RecoveredFromChain
        );
        assert_eq!(
            cs.asset_locks[&op].proof,
            Some(AssetLockProof::Chain(chain_proof(910, op)))
        );
    }

    #[tokio::test]
    async fn enrichment_protects_built_consumed_and_handles_chain_lock_promotion_and_live_override()
    {
        // 1. Built and Consumed are never overwritten or enriched.
        for protected in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
            let (h, tx, op) =
                built_lock_harness(AssetLockFundingType::IdentityRegistration, 0).await;
            h.insert_tracked(tracked_lock(
                op,
                tx.clone(),
                AssetLockFundingType::IdentityRegistration,
                protected.clone(),
                None,
            ))
            .await;
            let rec = asset_lock_record(
                &tx,
                AccountType::IdentityRegistration,
                chain_locked_context(910, block_hash(3)),
            );
            assert!(Merge::is_empty(
                &reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&rec]).await
            ));
            assert_eq!(h.tracked(&op).await.unwrap().status, protected);
        }

        // 2. ChainLock promotion upgrades pre-finality reconstruction; ignores non-funding accounts;
        //    resume preserves RecoveredFromChain; live advance overwrites it and consumes cleanly.
        let (h, tx, op) = built_lock_harness(AssetLockFundingType::IdentityRegistration, 0).await;
        let mem = asset_lock_record(
            &tx,
            AccountType::IdentityRegistration,
            TransactionContext::Mempool,
        );
        reconstruct_tracked_asset_locks(&h.wallet_manager, &h.wallet_id, &[&mem]).await;

        let unrelated = BTreeMap::from([(bip44_account_type(0), vec![tx.txid()])]);
        assert!(Merge::is_empty(
            &enrich_tracked_asset_locks_from_chain_lock(
                &h.wallet_manager,
                &h.wallet_id,
                911,
                &unrelated
            )
            .await
        ));

        let promoted = BTreeMap::from([(AccountType::IdentityRegistration, vec![tx.txid()])]);
        let cs = enrich_tracked_asset_locks_from_chain_lock(
            &h.wallet_manager,
            &h.wallet_id,
            910,
            &promoted,
        )
        .await;
        assert_eq!(
            cs.asset_locks[&op].status,
            AssetLockStatus::RecoveredFromChain
        );

        // Resume uses attached proof and keeps RecoveredFromChain.
        let (proof, _) = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .expect("resumes from attached proof");
        assert_eq!(proof, AssetLockProof::Chain(chain_proof(910, op)));
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::RecoveredFromChain
        );

        // Live flow advance overwrites RecoveredFromChain -> ChainLocked -> Consumed.
        h.manager
            .advance_asset_lock_status(
                &op,
                AssetLockStatus::ChainLocked,
                Some(AssetLockProof::Chain(chain_proof(911, op))),
            )
            .await
            .unwrap();
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::ChainLocked
        );
        h.manager.consume_asset_lock(&op).await.unwrap();
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::Consumed
        );
    }
}
