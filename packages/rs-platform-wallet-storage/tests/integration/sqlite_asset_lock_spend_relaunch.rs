//! An asset lock killed before its transaction was sent, over real SQLite relaunches.
//!
//! The load replays the lock from its row, so the wallet knows the transaction when it is sent and
//! no `TransactionDetected` tells the store what it spends. The store has to learn it from the
//! event that settles the transaction: `load()` leaves out a consumed registration lock, so on the
//! next launch nothing else holds the input.

use crate::common::secure_tempdir;
use crate::sqlite_dashpay_backfill_relaunch::{close, open, relaunch};

use std::time::{Duration, Instant};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Block, InstantLock, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::key_wallet_manager::WalletInterface;
use platform_wallet::test_support::test_platform_wallet_manager_with;
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::{AssetLockStatus, PlatformWallet};
use platform_wallet_storage::SqlitePersister;
use rusqlite::params;

const COIN: u64 = 1_000_000;
const CREDIT: u64 = 600_000;

fn transaction(input: OutPoint, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: input,
            ..Default::default()
        }],
        output,
        special_transaction_payload: None,
    }
}

/// An asset lock that spends `coin` and leaves no change.
fn asset_lock(coin: OutPoint) -> Transaction {
    let credit = TxOut {
        value: CREDIT,
        script_pubkey: ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([7; 20])),
    };
    let burn = TxOut {
        value: CREDIT,
        script_pubkey: ScriptBuf::new_op_return(&[]),
    };
    Transaction {
        version: 3,
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![credit]),
        )),
        ..transaction(coin, vec![burn])
    }
}

fn store_row(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    lock: &Transaction,
    status: AssetLockStatus,
) {
    let out_point = OutPoint::new(lock.txid(), 0);
    let entry = AssetLockEntry {
        out_point,
        transaction: lock.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: CREDIT,
        status,
        proof: None,
        operation_id: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    };
    let mut asset_locks = AssetLockChangeSet::default();
    asset_locks.asset_locks.insert(out_point, entry);
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                asset_locks: Some(asset_locks),
                ..Default::default()
            },
        )
        .expect("store the lock row");
}

async fn coins(wallet: &PlatformWallet) -> Vec<OutPoint> {
    let state = wallet.state().await;
    let account = state
        .core_wallet
        .first_bip44_managed_account()
        .expect("bip44 account");
    account.utxos.keys().copied().collect()
}

/// Wait until the manager's event adapter has committed a row for `txid` to `table`.
async fn wait_for_row(persister: &SqlitePersister, table: &str, txid: Txid) {
    let count = format!("SELECT COUNT(*) FROM {table} WHERE txid = ?1");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rows: i64 = persister
            .lock_conn_for_test()
            .query_row(&count, params![AsRef::<[u8]>::as_ref(&txid)], |row| {
                row.get(0)
            })
            .expect("count rows");
        if rows > 0 {
            return;
        }
        assert!(Instant::now() < deadline, "no {table} row for {txid}");
        tokio::task::yield_now().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_the_input_of_a_consumed_lock_the_load_had_replayed() {
    let tmp = secure_tempdir().expect("tempdir");
    let path = tmp.path().join("wallet.db");

    // The app is killed with the lock built and its transaction not sent.
    let persister = open(&path);
    let (manager, wallet_id) = test_platform_wallet_manager_with(persister.clone()).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let receive = {
        let mut state = wallet.state_mut().await;
        let account = state
            .core_wallet
            .first_bip44_managed_account_mut()
            .expect("bip44 account");
        let pool = account.managed_account_type().address_pools()[0];
        pool.address_at_index(0).expect("a receive address")
    };
    let funding = transaction(
        OutPoint::new(Txid::from_byte_array([0xF0; 32]), 0),
        vec![TxOut {
            value: COIN,
            script_pubkey: receive.script_pubkey(),
        }],
    );
    let coin = OutPoint::new(funding.txid(), 0);
    let block = Block::dummy(100, vec![funding.clone()]);
    wallet
        .wallet_manager()
        .write()
        .await
        .process_block_for_wallets(&block, block.block_hash(), 100, &[wallet_id].into())
        .await;
    wait_for_row(&persister, "core_transactions", funding.txid()).await;
    let lock = asset_lock(coin);
    store_row(&persister, wallet_id, &lock, AssetLockStatus::Built);
    close(manager, wallet, persister).await;

    // The next launch holds the input, sends the lock and uses its InstantSend proof.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(coins(&wallet).await, vec![], "the load replays the lock");
    let instant_lock = InstantLock {
        txid: lock.txid(),
        ..InstantLock::default()
    };
    wallet
        .wallet_manager()
        .write()
        .await
        .process_mempool_transaction(&lock, Some(instant_lock))
        .await;
    wait_for_row(&persister, "core_instant_locks", lock.txid()).await;
    store_row(&persister, wallet_id, &lock, AssetLockStatus::Consumed);
    close(manager, wallet, persister).await;

    // Relaunched before the block: the consumed row is not loaded.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(coins(&wallet).await, vec![]);
    close(manager, wallet, persister).await;
}
