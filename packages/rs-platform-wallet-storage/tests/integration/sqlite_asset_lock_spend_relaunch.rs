//! An asset lock killed before its transaction was sent, over real SQLite relaunches.
//!
//! The load replays the lock from its row, so the wallet knows the transaction when it is sent and
//! no `TransactionDetected` tells the store which coins it took and left. `load()` leaves out a
//! consumed registration lock, so the store has to have them by the time the lock is consumed,
//! whether or not a Core event about the transaction was stored first.

use crate::common::secure_tempdir;
use crate::sqlite_dashpay_backfill_relaunch::{close, open, relaunch};

use std::time::{Duration, Instant};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Address, Block, InstantLock, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::key_wallet_manager::WalletInterface;
use platform_wallet::test_support::{
    consume_asset_lock_for_test, test_platform_wallet_manager_with,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::{AssetLockStatus, PlatformWallet};
use platform_wallet_storage::SqlitePersister;
use rusqlite::params;

const COIN: u64 = 1_000_000;
const CREDIT: u64 = 600_000;
const FEE: u64 = 1_000;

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

/// An asset lock that spends `coin` and pays its change to `change`.
fn asset_lock(coin: OutPoint, change: &Address) -> Transaction {
    let credit = TxOut {
        value: CREDIT,
        script_pubkey: ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([7; 20])),
    };
    let burn = TxOut {
        value: CREDIT,
        script_pubkey: ScriptBuf::new_op_return(&[]),
    };
    let change = TxOut {
        value: COIN - CREDIT - FEE,
        script_pubkey: change.script_pubkey(),
    };
    Transaction {
        version: 3,
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![credit]),
        )),
        ..transaction(coin, vec![burn, change])
    }
}

fn store_built_row(persister: &SqlitePersister, wallet_id: WalletId, lock: &Transaction) {
    let out_point = OutPoint::new(lock.txid(), 0);
    let entry = AssetLockEntry {
        out_point,
        transaction: lock.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: CREDIT,
        status: AssetLockStatus::Built,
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
async fn should_keep_the_coins_of_a_replayed_lock_consumed_after_its_instant_lock() {
    check_the_launch_after_a_replayed_lock(true, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_consumed_before_any_core_event() {
    check_the_launch_after_a_replayed_lock(false, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_its_instant_lock_settled() {
    check_the_launch_after_a_replayed_lock(true, false).await;
}

async fn check_the_launch_after_a_replayed_lock(instant_lock_stored: bool, consumed: bool) {
    let tmp = secure_tempdir().expect("tempdir");
    let path = tmp.path().join("wallet.db");

    // The app is killed with the lock built and its transaction not sent.
    let persister = open(&path);
    let (manager, wallet_id) = test_platform_wallet_manager_with(persister.clone()).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let [receive, change] = {
        let mut state = wallet.state_mut().await;
        let account = state
            .core_wallet
            .first_bip44_managed_account_mut()
            .expect("bip44 account");
        let pools = account.managed_account_type().address_pools();
        [0, 1].map(|pool| pools[pool].address_at_index(0).expect("an address"))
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
    let lock = asset_lock(coin, &change);
    let change = OutPoint::new(lock.txid(), 1);
    store_built_row(&persister, wallet_id, &lock);
    close(manager, wallet, persister).await;

    // The next launch holds the input and sends the lock.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(coins(&wallet).await, vec![change], "the load replays it");
    if instant_lock_stored {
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
    }
    if consumed {
        consume_asset_lock_for_test(&wallet, &OutPoint::new(lock.txid(), 0)).await;
    }
    close(manager, wallet, persister).await;

    // Relaunched before the block: a consumed row is not loaded.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(coins(&wallet).await, vec![change]);
    close(manager, wallet, persister).await;
}
