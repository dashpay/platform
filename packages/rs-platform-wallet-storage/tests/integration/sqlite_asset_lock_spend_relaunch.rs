//! An asset lock killed before its transaction was sent, over real SQLite relaunches.
//!
//! The load replays the lock from its row, so the wallet knows the transaction when it is sent and
//! no `TransactionDetected` tells the store which coins it took and left. `load()` leaves out a
//! consumed registration lock, so the store has to have them by the time the lock is consumed,
//! whether or not a Core event about the transaction was stored first.

use crate::common::secure_tempdir;
use crate::sqlite_dashpay_backfill_relaunch::{close, open, relaunch};

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Address, Block, InstantLock, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::Utxo;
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

fn store_row(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    lock: &Transaction,
    proof: Option<InstantLock>,
) {
    let out_point = OutPoint::new(lock.txid(), 0);
    let entry = AssetLockEntry {
        out_point,
        transaction: lock.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: CREDIT,
        status: match proof {
            Some(_) => AssetLockStatus::InstantSendLocked,
            None => AssetLockStatus::Built,
        },
        proof: proof.map(|instant_lock| {
            AssetLockProof::Instant(InstantAssetLockProof::new(instant_lock, lock.clone(), 0))
        }),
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

async fn outpoints(wallet: &PlatformWallet) -> Vec<OutPoint> {
    coins(wallet).await.into_keys().collect()
}

async fn coins(wallet: &PlatformWallet) -> BTreeMap<OutPoint, Utxo> {
    let state = wallet.state().await;
    let account = state
        .core_wallet
        .first_bip44_managed_account()
        .expect("bip44 account");
    account.utxos.clone()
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

/// What the store hears between the launch that replays the lock and the next one.
#[derive(Default)]
struct Heard {
    /// The lock's row had its InstantSend proof before the replay.
    proof: bool,
    /// The Core event of the InstantSend lock is stored.
    instant_lock: bool,
    /// A payment spent the change of the lock.
    change_spent: bool,
    /// Platform used the lock.
    consumed: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_consumed_after_its_instant_lock() {
    check_the_launch_after_a_replayed_lock(Heard {
        instant_lock: true,
        consumed: true,
        ..Heard::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_consumed_before_any_core_event() {
    for proof in [false, true] {
        check_the_launch_after_a_replayed_lock(Heard {
            proof,
            consumed: true,
            ..Heard::default()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_its_instant_lock_settled() {
    for proof in [false, true] {
        check_the_launch_after_a_replayed_lock(Heard {
            proof,
            instant_lock: !proof,
            ..Heard::default()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_bring_back_the_spent_change_of_a_replayed_lock() {
    check_the_launch_after_a_replayed_lock(Heard {
        proof: true,
        change_spent: true,
        ..Heard::default()
    })
    .await;
}

async fn check_the_launch_after_a_replayed_lock(heard: Heard) {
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
    let instant_lock = InstantLock {
        txid: lock.txid(),
        ..InstantLock::default()
    };
    let proof = heard.proof.then(|| instant_lock.clone());
    store_row(&persister, wallet_id, &lock, proof);
    close(manager, wallet, persister).await;

    // The next launch holds the input and sends the lock.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(outpoints(&wallet).await, [change], "the load replays it");
    if heard.instant_lock {
        wallet
            .wallet_manager()
            .write()
            .await
            .process_mempool_transaction(&lock, Some(instant_lock))
            .await;
    }
    if heard.instant_lock || heard.proof {
        wait_for_row(&persister, "core_instant_locks", lock.txid()).await;
    }
    if heard.change_spent {
        let payment = transaction(
            change,
            vec![TxOut {
                value: COIN - CREDIT - 2 * FEE,
                script_pubkey: ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array(
                    [8; 20],
                )),
            }],
        );
        wallet
            .wallet_manager()
            .write()
            .await
            .process_mempool_transaction(&payment, None)
            .await;
        assert_eq!(outpoints(&wallet).await, [], "the payment took the change");
        wait_for_row(&persister, "core_transactions", payment.txid()).await;
    }
    if heard.consumed {
        consume_asset_lock_for_test(&wallet, &OutPoint::new(lock.txid(), 0)).await;
    }
    close(manager, wallet, persister).await;

    // Relaunched before the block: a consumed row is not loaded.
    let persister = open(&path);
    let manager = relaunch(&persister).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let coins = coins(&wallet).await;
    if heard.change_spent {
        assert!(coins.is_empty(), "a spent coin is back: {coins:?}");
    } else {
        assert_eq!(coins.keys().collect::<Vec<_>>(), [&change]);
        assert_eq!(
            coins[&change].is_instantlocked,
            heard.proof || heard.instant_lock,
            "the change stays final"
        );
    }
    close(manager, wallet, persister).await;
}
