use crate::test_support::prelude::*;

use dashcore::{BlockHash, OutPoint, Transaction};
use key_wallet::{
    managed_account::transaction_record::{TransactionDirection, TransactionRecord},
    transaction_checking::transaction_router::TransactionType,
    wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
};
use tokio::sync::{Notify, RwLock};

use super::*;
use crate::{
    changeset::Merge,
    test_support::{AlwaysRejectedBroadcaster, NoopTestPersister},
    wallet::asset_lock::{manager::AssetLockManager, orchestration::hold_resumable_lock},
    PaymentDelivery,
};
use key_wallet_manager::WalletId;

async fn wallet_with_built_asset_lock(
    funding_type: AssetLockFundingType,
    identity_index: u32,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Transaction,
) {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (tx, _path) = manager
        .build_asset_lock_transaction(1_000_000, 0, funding_type, identity_index, &signer)
        .await
        .unwrap();
    (wallet_manager, wallet_id, tx)
}

#[test]
fn funding_account_index_recovers_nonzero_bip32_index() {
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::{DerivationPath, ManagedAccountType};

    let mut ctx = TestWalletContext::new_random();
    let pool = || {
        AddressPool::new(
            DerivationPath::master(),
            AddressPoolType::Absent,
            20,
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

    let info = PlatformWalletInfo::fixture(ctx.managed_wallet);
    assert_eq!(funding_account_index(&info, &txid), 7);
}

fn chainlocked_context(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[7u8; 32]).unwrap(),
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
    let entry = cs.asset_locks.get(&out_point).unwrap();
    assert_eq!(entry.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(entry.amount_duffs, 1_000_000);
    assert_eq!(
        entry.funding_type,
        AssetLockFundingType::IdentityRegistration
    );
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
        .info(&wallet_id)
        .tracked_asset_locks
        .get(&out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
}

#[tokio::test]
async fn live_tracked_lock_is_not_overwritten() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                operation_id: None,
                shielded_recipient: None,
                minimum_recipient_credits: None,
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

    assert!(Merge::is_empty(&cs));
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::Built
    );
}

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

    let entry = cs.asset_locks.get(&OutPoint::new(tx.txid(), 0)).unwrap();
    assert_eq!(entry.funding_type, AssetLockFundingType::IdentityTopUp);
    assert_eq!(entry.identity_index, TOPUP_INDEX);
}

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

    let entry = cs.asset_locks.get(&OutPoint::new(tx.txid(), 0)).unwrap();
    assert_eq!(entry.status, AssetLockStatus::Broadcast);
    assert!(entry.proof.is_none());
}

#[tokio::test]
async fn finalized_record_enriches_unproven_tracked_entry() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;
    assert_eq!(
        cs.asset_locks.get(&out_point).unwrap().status,
        AssetLockStatus::Broadcast
    );

    let final_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        chainlocked_context(910),
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&final_record]).await;

    let entry = cs.asset_locks.get(&out_point).unwrap();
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
        .info(&wallet_id)
        .tracked_asset_locks
        .get(&out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert!(lock.proof.is_some());
}

#[tokio::test]
async fn chain_lock_promotion_upgrades_pre_finality_reconstruction() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;
    assert_eq!(
        cs.asset_locks.get(&out_point).unwrap().status,
        AssetLockStatus::Broadcast
    );

    let locked_transactions: BTreeMap<AccountType, Vec<dashcore::Txid>> =
        BTreeMap::from([(AccountType::IdentityRegistration, vec![tx.txid()])]);

    let cs = enrich_tracked_asset_locks_from_chain_lock(
        &wallet_manager,
        &wallet_id,
        910,
        &locked_transactions,
    )
    .await;

    let entry = cs.asset_locks.get(&out_point).unwrap();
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
    let unrelated: BTreeMap<AccountType, Vec<dashcore::Txid>> =
        BTreeMap::from([(fixtures::BIP44, vec![tx.txid()])]);
    let cs =
        enrich_tracked_asset_locks_from_chain_lock(&wallet_manager, &wallet_id, 911, &unrelated)
            .await;
    assert!(Merge::is_empty(&cs));
}

#[tokio::test]
async fn enrichment_leaves_built_and_consumed_entries_alone() {
    for protected_status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        let (wallet_manager, wallet_id, tx) =
            wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
        let out_point = OutPoint::new(tx.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm.info_mut(&wallet_id);
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    identity_recipient: None,
                    operation_id: None,
                    shielded_recipient: None,
                    minimum_recipient_credits: None,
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
            wm.info(&wallet_id)
                .tracked_asset_locks
                .get(&out_point)
                .unwrap()
                .status,
            protected_status
        );
    }
}

#[tokio::test]
async fn candidate_prefilter_rejects_non_funding_and_non_asset_lock() {
    let (_wm, _wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;

    let standard = record_for(&tx, fixtures::BIP44, chainlocked_context(10));
    assert!(!is_reconstruction_candidate(&standard));

    let plain_tx = fixtures::transaction(2, vec![], vec![]);
    let plain = record_for(
        &plain_tx,
        AccountType::IdentityRegistration,
        chainlocked_context(10),
    );
    assert!(!is_reconstruction_candidate(&plain));
}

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
    assert!(is_reconstruction_candidate(&record));

    let cs = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record]).await;
    assert!(Merge::is_empty(&cs));
}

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

    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        ),
        crate::test_support::wallet_generation(&wallet_manager, &wallet_id),
    );
    let out_point = OutPoint::new(tx.txid(), 0);
    let (proof, _path) = manager
        .resume_asset_lock(&out_point, Some(Duration::from_secs(1)))
        .await
        .unwrap();
    match proof {
        dpp::prelude::AssetLockProof::Chain(chain) => {
            assert_eq!(chain.core_chain_locked_height, 77);
        }
        other => panic!("expected the reconstructed chain proof, got {other:?}"),
    }
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::RecoveredFromChain
    );
}

/// The row keeps `RecoveredFromChain` and the ChainLock's own proof. A submission that then fails
/// before it reaches Platform is reported as maybe sent, where a pending lock would be reported as
/// held. The lock stays tracked: an explicit resume takes it, and a completed spend consumes it.
#[tokio::test]
async fn should_keep_the_chain_lock_recovery_classification_when_a_live_flow_attaches_its_proof() {
    let (wallet_manager, wallet_id, tx) =
        wallet_with_built_asset_lock(AssetLockFundingType::IdentityRegistration, 0).await;
    let out_point = OutPoint::new(tx.txid(), 0);

    let mempool_record = record_for(
        &tx,
        AccountType::IdentityRegistration,
        TransactionContext::Mempool,
    );
    let _ = reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&mempool_record]).await;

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
        cs.asset_locks.get(&out_point).unwrap().status,
        AssetLockStatus::RecoveredFromChain
    );

    let sdk = Arc::new(mock_testnet());
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        ),
        crate::test_support::wallet_generation(&wallet_manager, &wallet_id),
    );
    let live_proof = dpp::prelude::AssetLockProof::Chain(chain_proof(78, out_point));
    manager
        .attach_asset_lock_proof(&out_point, live_proof)
        .await
        .unwrap();
    {
        let wm = wallet_manager.read().await;
        let row = &wm.info(&wallet_id).tracked_asset_locks[&out_point];
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(
            row.proof,
            Some(dpp::prelude::AssetLockProof::Chain(chain_proof(
                77, out_point
            )))
        );
    }

    let unsent = || PlatformWalletError::from(signer_key_unavailable());
    assert_eq!(
        hold_resumable_lock(unsent(), Some(out_point)).held_asset_lock(),
        Some(out_point),
        "a pending lock is reported as held"
    );
    let reported = manager.funded_lock_error(unsent(), Some(out_point)).await;
    assert_eq!(reported.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(reported.held_asset_lock(), None);
    let (proof, _path) = manager
        .resume_asset_lock(&out_point, Some(Duration::from_secs(1)))
        .await
        .expect("an explicit resume takes the lock");
    assert_eq!(
        proof,
        dpp::prelude::AssetLockProof::Chain(chain_proof(77, out_point))
    );

    let _ = manager.consume_asset_lock(&out_point).await.unwrap();
    let wm = wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap()
            .status,
        AssetLockStatus::Consumed
    );
}

/// The signer has no key for the submission, so nothing is sent to Platform.
fn signer_key_unavailable() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
        "{}no key",
        crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
    )))
}
