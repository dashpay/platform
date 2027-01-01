//! A relaunch over SQLite finishes the asset lock an earlier process left
//! unfinished, with no call from the host.

use crate::common::secure_tempdir;
use crate::sqlite_dashpay_backfill_relaunch::{close, open, relaunch};

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{OutPoint, Transaction, TxOut};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, CoreChangeSet, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use platform_wallet::test_support::test_platform_wallet_manager_with;
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::PlatformWallet;
use platform_wallet_storage::SqlitePersister;
use rusqlite::params;

const AMOUNT: u64 = 1_000_000;

/// The transaction of a lock that registers an identity of `wallet`.
async fn registration_lock(wallet: &PlatformWallet) -> Transaction {
    let state = wallet.state().await;
    let accounts = &state.core_wallet.accounts;
    let credit = accounts
        .identity_registration
        .as_ref()
        .expect("registration account")
        .all_addresses()[0]
        .script_pubkey();
    Transaction {
        version: 3,
        lock_time: 0,
        input: Vec::new(),
        output: Vec::new(),
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![TxOut {
                value: AMOUNT,
                script_pubkey: credit,
            }]),
        )),
    }
}

/// What a process stored that died before it took the proof: the lock at
/// `status`, and its transaction seen with an InstantSend lock.
fn store_interrupted_lock(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    transaction: Transaction,
    status: AssetLockStatus,
) {
    let out_point = OutPoint::new(transaction.txid(), 0);
    let record = TransactionRecord::new(
        transaction.clone(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::InstantSend(InstantLock::default()),
        TransactionType::AssetLock,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    let entry = AssetLockEntry {
        operation_id: None,
        out_point,
        transaction,
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: AMOUNT,
        status,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![record],
                    ..Default::default()
                }),
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: BTreeMap::from([(out_point, entry)]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("store the interrupted lock");
}

fn stored_status(persister: &SqlitePersister, wallet_id: &WalletId) -> String {
    persister
        .lock_conn_for_test()
        .query_row(
            "SELECT status FROM asset_locks WHERE wallet_id = ?1",
            params![wallet_id.as_slice()],
            |row| row.get(0),
        )
        .expect("the lock's row")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_finish_an_interrupted_asset_lock_after_a_sqlite_relaunch() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let tmp = secure_tempdir().expect("tempdir");
        let path = tmp.path().join("wallet.db");

        let persister = open(&path);
        let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let transaction = registration_lock(&wallet).await;
        store_interrupted_lock(&persister, wallet_id, transaction, status.clone());
        close(manager, wallet, persister).await;

        let persister = open(&path);
        let manager = relaunch(&persister).await;

        let deadline = Instant::now() + Duration::from_secs(20);
        while stored_status(&persister, &wallet_id) != "is_locked" {
            assert!(
                Instant::now() < deadline,
                "the {status:?} lock never got its proof"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        close(manager, wallet, persister).await;
    }
}
