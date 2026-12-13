//! Reopen a wallet whose identity and funding snapshots still assert
//! InstantSend finality from before the verified column existed.
use std::collections::BTreeMap;
use std::time::Duration;

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::transaction::special_transaction::TransactionPayload;
use dashcore::{BlockHash, ScriptBuf, Transaction, TxIn};
use dpp::identity::state_transition::asset_lock_proof::instant::InstantAssetLockProof;
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::{AssetLockProof, Identifier};
use key_wallet::account::StandardAccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, IdentityChangeSet, IdentityEntry,
};
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::identity::{ManagedIdentity, PaymentEntry, PaymentStatus};
use platform_wallet::PlatformWalletError;

use super::*;

fn transaction(byte: u8) -> Transaction {
    Transaction {
        version: 3,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from_byte_array([byte; 32]), 0),
            ..Default::default()
        }],
        output: vec![TxOut {
            value: 50_000,
            script_pubkey: ScriptBuf::new_op_return(&[]),
        }],
        special_transaction_payload: None,
    }
}

fn lock_for(tx: &Transaction) -> InstantLock {
    InstantLock {
        txid: tx.txid(),
        inputs: vec![tx.input[0].previous_output],
        ..Default::default()
    }
}

fn record(tx: Transaction, context: TransactionContext) -> TransactionRecord {
    let kind = if tx.special_transaction_payload.is_some() {
        TransactionType::AssetLock
    } else {
        TransactionType::Standard
    };
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        context,
        kind,
        TransactionDirection::Outgoing,
        vec![],
        vec![],
        0,
    )
}

// Keep every persisted blob and lock but remove V026's evidence column.
fn rewind_to_v025(store: &SqlitePersister) {
    store
        .lock_conn_for_test()
        .execute_batch(
            "ALTER TABLE core_instant_locks DROP COLUMN verified;
         DELETE FROM refinery_schema_history WHERE version = 26;",
        )
        .unwrap();
}

fn lock_change(key: Txid, lock: InstantLock) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            instant_locks_for_non_final_records: BTreeMap::from([(key, lock)]),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn should_reopen_only_unconfirmed_sent_payments_on_upgrade() {
    let (store, _tmp, path) = common::fresh_persister();
    let w = common::wid(77);
    common::ensure_wallet_meta(&store, &w);
    let id = Identifier::from([23; 32]);
    let managed = ManagedIdentity::new(
        Identity::V0(IdentityV0 {
            id,
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 1,
        }),
        0,
    );
    let mut entry = IdentityEntry::from_managed(&managed);
    entry.wallet_id = Some(w);
    let contact = Identifier::from([24; 32]);
    let mut core = CoreChangeSet::default();
    let mut expected = BTreeMap::new();
    for byte in 1..=4 {
        let tx = transaction(byte);
        let lock = lock_for(&tx);
        let context = if byte == 2 {
            TransactionContext::InBlock(BlockInfo::new(10, BlockHash::all_zeros(), 100))
        } else {
            TransactionContext::InstantSend(lock.clone())
        };
        let mut payment = PaymentEntry::new_sent(contact, 50_000, Some("lunch".into()));
        payment.status = PaymentStatus::Confirmed;
        if byte == 3 {
            payment.status = PaymentStatus::Failed;
        } else if byte == 4 {
            payment = PaymentEntry::new_received(contact, 50_000, None);
        }
        let key = tx.txid().to_string();
        entry.dashpay_payments.insert(key.clone(), payment.clone());
        if byte == 1 {
            payment.status = PaymentStatus::Pending;
        }
        expected.insert(key, payment);
        core.instant_locks_for_non_final_records
            .insert(tx.txid(), lock);
        core.records.push(record(tx, context));
    }
    store
        .store(
            w,
            PlatformWalletChangeSet {
                core: Some(core),
                identities: Some(IdentityChangeSet {
                    identities: BTreeMap::from([(id, entry)]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    rewind_to_v025(&store);
    drop(store);
    let store = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let payments = || {
        store.load().unwrap().wallets[&w]
            .identity_manager
            .wallet_identities[&w][&0]
            .dashpay()
            .payments
            .clone()
    };
    assert_eq!(payments(), expected);
    let tx = transaction(1);
    store
        .store(w, lock_change(tx.txid(), lock_for(&tx)))
        .unwrap();
    expected.get_mut(&tx.txid().to_string()).unwrap().status = PaymentStatus::Confirmed;
    assert_eq!(payments(), expected);
}

#[test]
fn should_keep_a_matching_lock_across_two_stores_and_one_manual_flush() {
    let (store, _tmp, _) = common::fresh_persister_with_mode(common::FlushMode::Manual);
    let w = common::wid(78);
    common::ensure_wallet_meta(&store, &w);
    let tx = transaction(5);
    let key = tx.txid();
    let lock = lock_for(&tx);
    let mut first = lock_change(key, lock.clone());
    first
        .core
        .as_mut()
        .unwrap()
        .records
        .push(record(tx, TransactionContext::Mempool));
    store.store(w, first).unwrap();
    store
        .store(w, lock_change(key, lock_for(&transaction(6))))
        .unwrap();
    store.flush(w).unwrap();
    assert_eq!(
        store.get_core_tx_record(w, &key).unwrap().unwrap().context,
        TransactionContext::InstantSend(lock)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_wait_on_a_legacy_asset_lock_and_resume_with_only_the_reverified_proof() {
    let wallet = Wallet::from_seed_bytes(
        [76; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 1);
    let address = with_pool(
        &mut info,
        AccountType::IdentityRegistration,
        AddressPoolType::Absent,
        |pool| pool.address_at_index(0).unwrap(),
    );
    let mut tx = transaction(7);
    tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(vec![TxOut {
            value: 50_000,
            script_pubkey: address.script_pubkey(),
        }]),
    ));
    let op = OutPoint::new(tx.txid(), 0);
    let verified = lock_for(&tx);
    let mut old = verified.clone();
    old.inputs[0].vout = 1;
    let entry = AssetLockEntry {
        out_point: op,
        transaction: tx.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        operation_id: None,
        shielded_recipient: None,
        amount_duffs: 50_000,
        status: AssetLockStatus::InstantSendLocked,
        proof: Some(AssetLockProof::Instant(InstantAssetLockProof::new(
            old.clone(),
            tx.clone(),
            0,
        ))),
    };
    let mut snapshot = registration(&wallet, &info);
    snapshot.core = Some(CoreChangeSet {
        instant_locks_for_non_final_records: BTreeMap::from([(op.txid, old.clone())]),
        records: vec![record(tx.clone(), TransactionContext::InstantSend(old))],
        ..Default::default()
    });
    let mut locks = AssetLockChangeSet::default();
    locks.asset_locks.insert(op, entry);
    snapshot.asset_locks = Some(locks);
    let (store, _tmp, path) = common::fresh_persister();
    let w = wallet.wallet_id;
    store.store(w, snapshot).unwrap();
    rewind_to_v025(&store);
    drop(store);

    let store = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    assert_eq!(
        store.asset_lock_status(&w, &op).unwrap(),
        Some(AssetLockStatus::Broadcast)
    );
    let state = store.load().unwrap();
    let tracked = &state.wallets[&w].unused_asset_locks[&0][&op];
    assert_eq!(tracked.status, AssetLockStatus::Broadcast);
    assert_eq!(tracked.transaction, tx);
    assert!(tracked.proof.is_none());
    let store = Arc::new(store);
    let first = manager(Arc::clone(&store)).await;
    let handle = first.get_wallet(&w).await.unwrap();
    let error = handle
        .asset_locks()
        .resume_asset_lock(&op, Some(Duration::ZERO))
        .await
        .unwrap_err();
    assert!(matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    ));
    let wm = first.wallet_manager_arc();
    {
        let wm = wm.read().await;
        let retained = &wm.get_wallet_info(&w).unwrap().tracked_asset_locks[&op];
        assert_eq!(retained.status, AssetLockStatus::Broadcast);
        assert!(retained.proof.is_none());
    }
    drop(handle);
    drop(wm);
    assert!(first.shutdown().await.all_clean());
    drop(first);

    store
        .store(w, lock_change(op.txid, verified.clone()))
        .unwrap();
    let second = manager(store).await;
    let handle = second.get_wallet(&w).await.unwrap();
    let (proof, _) = handle
        .asset_locks()
        .resume_asset_lock(&op, Some(Duration::ZERO))
        .await
        .unwrap();
    assert_eq!(
        proof,
        AssetLockProof::Instant(InstantAssetLockProof::new(verified, tx, 0))
    );
    assert!(second.shutdown().await.all_clean());
}
