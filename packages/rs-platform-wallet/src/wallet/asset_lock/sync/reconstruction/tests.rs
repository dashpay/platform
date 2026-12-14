use std::sync::Arc;
use std::time::Duration;

use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{BlockHash, Network, OutPoint, Transaction};
use dpp::prelude::AssetLockProof;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::transaction_router::TransactionType;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};

use super::*;
use crate::changeset::{Merge, PlatformWalletPersistence};
use crate::test_support::{funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::persister::WalletPersister;

fn manager_without_history(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> AssetLockManager<AlwaysRejectedBroadcaster> {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    AssetLockManager::new(
        sdk,
        Arc::clone(wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        ),
    )
}

/// Build a real asset-lock transaction through the production
/// builder so its credit output pays a genuine address from the
/// requested funding account's pool — exactly the shape a restore
/// scan re-derives. Returns the manager Arc, wallet id, and tx.
async fn wallet_with_built_asset_lock(
    funding_type: AssetLockFundingType,
    identity_index: u32,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Transaction,
) {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let manager = manager_without_history(&wallet_manager, wallet_id);
    let (tx, _path) = manager
        .build_asset_lock_transaction(1_000_000, 0, funding_type, identity_index, &signer)
        .await
        .expect("build asset lock");
    (wallet_manager, wallet_id, tx)
}

/// A lock funded EXCLUSIVELY from a BIP32 account at a NONZERO index
/// must recover that index. The pre-fix inference searched only BIP44
/// and CoinJoin, stored the fallback 0, and the pre-final proof wait
/// then queried an index holding no record — with
/// `NoPlatformPersistence` there is no fallback, so the wait parked
/// forever even after finality.
#[test]
fn funding_account_index_recovers_nonzero_bip32_index() {
    use std::collections::BTreeMap;

    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::{DerivationPath, ManagedAccountType};

    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;

    let mut ctx = TestWalletContext::new_random();
    let pool = || {
        AddressPool::new(
            DerivationPath::master(),
            AddressPoolType::Absent,
            20,
            Network::Testnet,
            &KeySource::NoKeySource,
        )
        .expect("address pool")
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
        record_for(
            &tx,
            AccountType::Standard {
                index: ChildIndex::new_const(7),
                standard_account_type: StandardAccountType::BIP32Account,
            },
            chainlocked_context(9),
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
        generation: std::sync::Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    assert_eq!(
        funding_account_index(&info, &txid),
        7,
        "the BIP32 sibling record identifies the true source index; \
             falling back to 0 parks the proof wait forever"
    );
}

fn chainlocked_context(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[7u8; 32]).expect("block hash"),
        1_650_000_000,
    ))
}

fn record_for(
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

/// The restore-scan shape end to end: a chain-locked funding-account
/// record for a registration asset lock reconstructs a
/// `RecoveredFromChain` entry with the credit-output amount, a
/// `ChainAssetLockProof` at the record's height, and a changeset row
/// for the persister.
#[tokio::test]
async fn registration_lock_reconstructs_from_chainlocked_record() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 4).await;
    let record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        chainlocked_context(1234),
    );
    assert!(is_reconstruction_candidate(&record));

    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;

    let out_point = OutPoint::new(tx.txid(), 0);
    let entry = cs.asset_locks.get(&out_point).expect("changeset entry");
    assert_eq!(entry.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(entry.amount_duffs, 1_000_000);
    assert_eq!(
        entry.funding_type,
        AssetLockFundingType::IdentityRegistration
    );
    // The destination identity index is NOT recoverable from chain
    // for singleton funding accounts (the build passed 4; the
    // credit-output address doesn't encode it) — reconstruction
    // reports 0. Only `IdentityTopUp` recovers the real index (from
    // the account key; covered below).
    assert_eq!(entry.identity_index, 0);
    match &entry.proof {
        Some(dpp::prelude::AssetLockProof::Chain(chain)) => {
            assert_eq!(chain.core_chain_locked_height, 1234);
            assert_eq!(chain.out_point, out_point);
        }
        other => panic!("expected a chain proof at the record height, got {other:?}"),
    }

    let wm = wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&out_point)
        .expect("in-memory tracked entry");
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
}

/// A lock the build pipeline is already tracking must never be
/// clobbered by a scan-record reconstruction (the live entry may
/// carry a fresher status and an IS proof).
#[tokio::test]
async fn live_tracked_lock_is_not_overwritten() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: tx.clone(),
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::Built,
                proof: None,
            },
        );
    }

    let record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        chainlocked_context(99),
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;

    assert!(
        Merge::is_empty(&cs),
        "an already-tracked outpoint must produce no changeset"
    );
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("live entry")
            .status,
        AssetLockStatus::Built,
        "the live-tracked status must survive the scan record"
    );
}

/// `IdentityTopUp` is the one family whose destination index IS
/// recoverable — the account key is the registration index.
#[tokio::test]
async fn topup_reconstruction_recovers_registration_index() {
    const TOPUP_INDEX: u32 = 7;
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityTopUp, TOPUP_INDEX).await;
    let record = record_for(
        &tx,
        AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(TOPUP_INDEX),
        },
        chainlocked_context(50),
    );

    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;

    let entry = cs
        .asset_locks
        .get(&OutPoint::new(tx.txid(), 0))
        .expect("changeset entry");
    assert_eq!(entry.funding_type, AssetLockFundingType::IdentityTopUp);
    assert_eq!(entry.identity_index, TOPUP_INDEX);
}

/// A record that hasn't reached chain finality (mempool detection,
/// e.g. a same-seed wallet on another device broadcasting) still
/// reconstructs — but with the live pipeline's own pre-finality
/// status, NOT `RecoveredFromChain` (whose invariant is "finality
/// known"). `Broadcast` keeps the resume path's defensive
/// re-broadcast for a tx that may still be evicted from mempools;
/// an IS-observed record likewise maps to `InstantSendLocked`.
#[tokio::test]
async fn unconfirmed_record_reconstructs_as_broadcast() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::AssetLockShieldedAddressTopUp, 0).await;
    let record = record_for(
        &tx,
        AccountType::AssetLockShieldedAddressTopUp,
        TransactionContext::Mempool,
    );

    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;

    let entry = cs
        .asset_locks
        .get(&OutPoint::new(tx.txid(), 0))
        .expect("changeset entry");
    assert_eq!(entry.status, AssetLockStatus::Broadcast);
    assert!(entry.proof.is_none(), "no finality context ⇒ no proof");
}

/// A finalized record must upgrade an already-tracked, still
/// unproven entry in place (attach the chain proof, advance to
/// `RecoveredFromChain` — nothing live is completing an entry that
/// is still proof-less when finality arrives) — the
/// insert-if-absent rule protects live entries from replacement but
/// must not strand them proof-less forever.
#[tokio::test]
async fn finalized_record_enriches_unproven_tracked_entry() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    // First sighting: mempool → tracked at Broadcast, no proof.
    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;
    assert_eq!(
        cs.asset_locks.get(&out_point).expect("tracked").status,
        AssetLockStatus::Broadcast
    );

    // Later sighting: the same tx in a chain-locked block.
    let final_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        chainlocked_context(910),
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&final_record]).await;

    let entry = cs
        .asset_locks
        .get(&out_point)
        .expect("upgraded changeset entry");
    assert_eq!(entry.status, AssetLockStatus::RecoveredFromChain);
    match &entry.proof {
        Some(dpp::prelude::AssetLockProof::Chain(chain)) => {
            assert_eq!(chain.core_chain_locked_height, 910);
            assert_eq!(chain.out_point, out_point);
        }
        other => panic!("expected the attached chain proof, got {other:?}"),
    }
    let wm = wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&out_point)
        .expect("in-memory entry");
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert!(lock.proof.is_some());
}

/// The chainlock-promotion hook must finish what a pre-finality
/// scan started: a lock reconstructed at `Broadcast` (the scan saw
/// the tx before any chainlock was applied) upgrades to
/// `RecoveredFromChain` + a chain proof at the chainlock's height
/// when the `ChainLockProcessed` promotion names its txid — without
/// a restart, without the record re-flowing through
/// `TransactionDetected`/`BlockProcessed`, and without reading the
/// record back at all (the promotion evicts it under the default
/// `keep-finalized-transactions=OFF` feature).
#[tokio::test]
async fn chain_lock_promotion_upgrades_pre_finality_reconstruction() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    // Restore-scan sighting before the chainlock: tracked at
    // Broadcast, no proof.
    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;
    assert_eq!(
        cs.asset_locks.get(&out_point).expect("tracked").status,
        AssetLockStatus::Broadcast
    );

    // The chainlock promotion names the txid under its funding
    // account. No record is available — eviction already happened.
    let locked_transactions: BTreeMap<AccountType, Vec<dashcore::Txid>> =
        BTreeMap::from([(AccountType::IdentityRegistration, vec![tx.txid()])]);

    let cs = enrich_tracked_asset_locks_from_chain_lock(
        &wallet_manager,
        &wallet_id,
        910,
        &locked_transactions,
    )
    .await;

    let entry = cs
        .asset_locks
        .get(&out_point)
        .expect("upgraded changeset entry");
    assert_eq!(entry.status, AssetLockStatus::RecoveredFromChain);
    match &entry.proof {
        Some(dpp::prelude::AssetLockProof::Chain(chain)) => {
            assert_eq!(chain.core_chain_locked_height, 910);
            assert_eq!(chain.out_point, out_point);
        }
        other => panic!("expected a chain proof at the chainlock height, got {other:?}"),
    }

    // A promotion that names no funding-family account is a no-op
    // (and must not take the wallet-manager write lock).
    let unrelated: BTreeMap<AccountType, Vec<dashcore::Txid>> = BTreeMap::from([(
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        vec![tx.txid()],
    )]);
    let cs =
        enrich_tracked_asset_locks_from_chain_lock(&wallet_manager, &wallet_id, 911, &unrelated)
            .await;
    assert!(Merge::is_empty(&cs));
}

/// Enrichment must not touch entries a live flow owns: a `Built`
/// entry (in-flight build) and a `Consumed` tombstone stay exactly
/// as they are even when a finalized record for their tx arrives.
#[tokio::test]
async fn enrichment_leaves_built_and_consumed_entries_alone() {
    for protected_status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        let (wallet_manager, wallet_id, tx) =
            wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
        let out_point = OutPoint::new(tx.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction: tx.clone(),
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 0,
                    amount: 1_000_000,
                    status: protected_status.clone(),
                    proof: None,
                },
            );
        }
        let record = record_for(
            &tx,
            AccountType::IdentityRegistration,
            chainlocked_context(910),
        );
        let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;
        assert!(
            Merge::is_empty(&cs),
            "{protected_status:?} must not be enriched"
        );
        let wm = wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("entry")
                .status,
            protected_status
        );
    }
}

/// The lock-free pre-filter must reject everything that can't
/// reconstruct: funding-family records without an asset-lock
/// payload, and asset-lock payloads filed under non-funding
/// accounts.
#[tokio::test]
async fn candidate_prefilter_rejects_non_funding_and_non_asset_lock() {
    let (_wm, _wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;

    // Asset-lock payload, but filed under a fund-bearing account —
    // that's the UTXO-debit side of the tx, not the credit side.
    let standard = record_for(
        &tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        chainlocked_context(10),
    );
    assert!(!is_reconstruction_candidate(&standard));

    // Funding account, but a plain payment transaction.
    let plain_tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let plain = record_for(
        &plain_tx,
        AccountType::IdentityRegistration,
        chainlocked_context(10),
    );
    assert!(!is_reconstruction_candidate(&plain));
}

/// Credit outputs paying scripts outside the funding account's pool
/// (someone else's asset lock that happened to be filed here, or a
/// multi-credit-output tx with foreign outputs) reconstruct
/// nothing.
#[tokio::test]
async fn foreign_credit_output_yields_nothing() {
    use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::{ScriptBuf, TxOut};

    let (wallet_manager, wallet_id, _tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let foreign_tx = Transaction {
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
    let record = record_for(
        &foreign_tx,
        AccountType::IdentityRegistration,
        chainlocked_context(10),
    );
    assert!(
        is_reconstruction_candidate(&record),
        "the cheap pre-filter can't check pool membership — only the locked pass can"
    );

    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;
    assert!(
        Merge::is_empty(&cs),
        "foreign credit outputs must not reconstruct locks"
    );
}

#[tokio::test]
async fn should_resume_from_the_credit_account_alone_without_indexed_history() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let lock = InstantLock {
        txid: tx.txid(),
        inputs: tx.input.iter().map(|input| input.previous_output).collect(),
        ..Default::default()
    };
    let record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::InstantSend(lock.clone()),
    );
    reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.core_wallet
            .accounts
            .identity_registration
            .as_mut()
            .unwrap()
            .transactions_mut()
            .insert(tx.txid(), record);
    }
    let manager = manager_without_history(&wallet_manager, wallet_id);
    let op = OutPoint::new(tx.txid(), 0);
    let (proof, _) = manager
        .resume_asset_lock(&op, Some(Duration::ZERO))
        .await
        .unwrap();
    assert!(
        matches!(proof, AssetLockProof::Instant(p) if p.instant_lock == lock && p.transaction == tx)
    );
}

/// A reconstructed chain-locked lock is explicitly resumable: the
/// attached proof feeds `resume_asset_lock` without another proof
/// wait — and the status stays `RecoveredFromChain` on the way out
/// (a resume proves nothing new about Platform-side consumption,
/// so it must not re-enter the pending window).
#[tokio::test]
async fn recovered_lock_resumes_from_attached_proof() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        chainlocked_context(77),
    );
    let _cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;

    let manager = manager_without_history(&wallet_manager, wallet_id);
    let out_point = OutPoint::new(tx.txid(), 0);
    let (proof, _path) = manager
        .resume_asset_lock(&out_point, Some(Duration::from_secs(1)))
        .await
        .expect("resume must consume the attached chain proof, not wait");
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.core_chain_locked_height, 77);
        }
        other => panic!("expected the reconstructed chain proof, got {other:?}"),
    }
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("entry")
            .status,
        AssetLockStatus::RecoveredFromChain,
        "a resume must not downgrade a recovered lock into the pending window"
    );
}

/// The benign race with a LIVE flow, end to end: a chainlock
/// promotion may reach a proof-less `Broadcast` entry while the
/// live pipeline's `wait_for_proof` is still running, transiently
/// classifying it `RecoveredFromChain`. The live pipeline's own
/// writers don't consult the entry — `wait_for_proof` resolves the
/// proof from records/events and the build pipeline then calls
/// `advance_asset_lock_status`, which overwrites status and proof
/// unconditionally — so the live flow always wins the race and the
/// transient recovery classification never sticks; consumption
/// still lands the `Consumed` terminal afterwards.
#[tokio::test]
async fn live_flow_advance_overwrites_chain_lock_recovery_classification() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    // The live lock, stranded at proof-less Broadcast long enough
    // for its block to chain-lock (IS lock never arrived).
    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let _ = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;

    // The chainlock promotion races in first.
    let locked_transactions: BTreeMap<AccountType, Vec<dashcore::Txid>> =
        BTreeMap::from([(AccountType::IdentityRegistration, vec![tx.txid()])]);
    let cs = enrich_tracked_asset_locks_from_chain_lock(
        &wallet_manager,
        &wallet_id,
        77,
        &locked_transactions,
    )
    .await;
    assert_eq!(
        cs.asset_locks.get(&out_point).expect("entry").status,
        AssetLockStatus::RecoveredFromChain
    );

    // The live flow's proof then arrives and its pipeline advances
    // the entry exactly as `build.rs` does — the recovery
    // classification is overwritten, not merged around.
    let manager = manager_without_history(&wallet_manager, wallet_id);
    let live_proof = dpp::prelude::AssetLockProof::Chain(chain_proof(78, out_point));
    manager
        .advance_asset_lock_status(&out_point, AssetLockStatus::ChainLocked, Some(live_proof))
        .await
        .expect("live advance");
    {
        let wm = wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("entry")
                .status,
            AssetLockStatus::ChainLocked,
            "the live pipeline's advance must overwrite the transient recovery classification"
        );
    }

    // And consumption still reaches its terminal.
    let _ = manager
        .consume_asset_lock(&out_point)
        .await
        .expect("consume");
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("entry")
            .status,
        AssetLockStatus::Consumed
    );
}
