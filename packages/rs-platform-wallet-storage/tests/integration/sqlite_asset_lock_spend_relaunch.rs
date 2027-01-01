//! Asset locks killed before their transactions were sent, over real SQLite relaunches.
//!
//! The load replays a lock from its row, in memory only, so the store has the lock's input as
//! unspent until something tells it more. From then on it must have the coins of every linked lock:
//! `load()` leaves out a used registration lock once its transaction is in a block, and a lock with a
//! spent input is not replayed.

use crate::common::secure_tempdir;
use crate::sqlite_dashpay_backfill_relaunch::{close, open, relaunch};

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::{Address, Block, InstantLock, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::key_wallet_manager::WalletInterface;
use platform_wallet::test_support::{
    consume_asset_lock_for_test, test_platform_wallet_manager_with,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::{AssetLockStatus, PlatformWallet, PlatformWalletManager, TrackedAssetLock};
use platform_wallet_storage::SqlitePersister;
use rusqlite::params;
use tokio::runtime::{Builder, Runtime};

pub(crate) const COIN: u64 = 1_000_000;
pub(crate) const CREDIT: u64 = 600_000;
pub(crate) const FEE: u64 = 1_000;

pub(crate) fn transaction(input: OutPoint, output: Vec<TxOut>) -> Transaction {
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
pub(crate) fn asset_lock(coin: OutPoint, change: &Address) -> Transaction {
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

pub(crate) fn store_row(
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

pub(crate) fn change_of(lock: &Transaction) -> OutPoint {
    OutPoint::new(lock.txid(), 1)
}

/// A lock on the change of `parent` and one more `coin`.
pub(crate) fn child_lock(parent: &Transaction, coin: OutPoint, change: &Address) -> Transaction {
    let mut child = asset_lock(change_of(parent), change);
    child.input.push(TxIn {
        previous_output: coin,
        ..Default::default()
    });
    child
}

/// A payment to somebody else. The wallet itself does not build one on the change of a replayed
/// lock before the network settles that lock; another device with the same phrase can.
fn payment(coin: OutPoint) -> Transaction {
    let paid = TxOut {
        value: COIN - CREDIT - 2 * FEE,
        script_pubkey: ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([8; 20])),
    };
    transaction(coin, vec![paid])
}

pub(crate) fn instant_lock(transaction: &Transaction) -> InstantLock {
    InstantLock {
        txid: transaction.txid(),
        ..InstantLock::default()
    }
}

/// What a load started for a launch. It ends with the launch, as it does with a process: the task
/// that sends payments again waits for peers long after the manager shut down.
struct Session(Option<Runtime>);

impl Session {
    async fn load(
        persister: &Arc<SqlitePersister>,
    ) -> (Self, Arc<PlatformWalletManager<SqlitePersister>>) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let persister = Arc::clone(persister);
        let manager = runtime
            .spawn(async move { relaunch(&persister).await })
            .await
            .expect("the load");
        (Self(Some(runtime)), manager)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// One launch of the app on a store.
pub(crate) struct App {
    pub(crate) path: PathBuf,
    pub(crate) persister: Arc<SqlitePersister>,
    manager: Arc<PlatformWalletManager<SqlitePersister>>,
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) wallet_id: WalletId,
    session: Session,
}

/// A wallet's first launch: `coins` mined coins of [`COIN`] each.
pub(crate) struct Funded {
    pub(crate) app: App,
    pub(crate) coins: Vec<OutPoint>,
    pub(crate) change: Address,
    pub(crate) _tmp: tempfile::TempDir,
}

impl Funded {
    pub(crate) async fn with(coins: usize) -> Self {
        let tmp = secure_tempdir().expect("tempdir");
        let path = tmp.path().join("wallet.db");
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
        let paid = TxOut {
            value: COIN,
            script_pubkey: receive.script_pubkey(),
        };
        let funding = transaction(
            OutPoint::new(Txid::from_byte_array([0xF0; 32]), 0),
            vec![paid; coins],
        );
        let app = App {
            path,
            persister,
            manager,
            wallet,
            wallet_id,
            session: Session(None),
        };
        app.mine(&[&funding], 100).await;
        wait_for_row(&app.persister, "core_transactions", funding.txid()).await;
        Self {
            app,
            coins: (0..coins as u32)
                .map(|vout| OutPoint::new(funding.txid(), vout))
                .collect(),
            change,
            _tmp: tmp,
        }
    }
}

impl App {
    pub(crate) async fn launch(path: &Path, wallet_id: WalletId) -> Self {
        let persister = open(path);
        let (session, manager) = Session::load(&persister).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        Self {
            path: path.to_path_buf(),
            persister,
            manager,
            wallet,
            wallet_id,
            session,
        }
    }

    /// The next launch, after everything this one had to store is stored.
    pub(crate) async fn relaunch(self) -> Self {
        let (path, wallet_id) = (self.path.clone(), self.wallet_id);
        self.close().await;
        Self::launch(&path, wallet_id).await
    }

    /// The next launch after the app used the lock, or only stored its proof. The task that waits for
    /// the proof writes it, and the test does not wait for that task.
    async fn relaunch_after(self, heard: Heard, lock: &Transaction) -> Self {
        let (path, wallet_id) = (self.path.clone(), self.wallet_id);
        self.close().await;
        if heard == Heard::InstantLock {
            store_row(&open(&path), wallet_id, lock, Some(instant_lock(lock)));
        }
        Self::launch(&path, wallet_id).await
    }

    pub(crate) async fn close(self) {
        let report = self.manager.shutdown().await;
        assert!(report.all_clean(), "{report:?}");
        drop(self.session);
        close(self.manager, self.wallet, self.persister).await;
    }

    fn store_lock(&self, lock: &Transaction, has_proof: bool) {
        let proof = has_proof.then(|| instant_lock(lock));
        store_row(&self.persister, self.wallet_id, lock, proof);
    }

    /// Track a lock built in this launch. The load did not replay it.
    pub(crate) async fn build(&self, lock: &Transaction) {
        self.store_lock(lock, false);
        let out_point = OutPoint::new(lock.txid(), 0);
        let tracked = TrackedAssetLock {
            operation_id: None,
            out_point,
            transaction: lock.clone(),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount: CREDIT,
            status: AssetLockStatus::Built,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        };
        let mut state = self.wallet.state_mut().await;
        state.tracked_asset_locks.insert(out_point, tracked);
    }

    pub(crate) async fn mine(&self, transactions: &[&Transaction], height: u32) {
        let transactions = transactions.iter().map(|tx| (*tx).clone()).collect();
        let block = Block::dummy(height, transactions);
        self.wallet
            .wallet_manager()
            .write()
            .await
            .process_block_for_wallets(&block, block.block_hash(), height, &[self.wallet_id].into())
            .await;
    }

    pub(crate) async fn see(&self, transaction: &Transaction, lock: Option<InstantLock>) {
        self.wallet
            .wallet_manager()
            .write()
            .await
            .process_mempool_transaction(transaction, lock)
            .await;
    }

    async fn consume(&self, lock: &Transaction) {
        consume_asset_lock_for_test(&self.wallet, &OutPoint::new(lock.txid(), 0)).await;
    }

    /// The coins the wallet offers.
    pub(crate) async fn held(&self) -> Vec<OutPoint> {
        let state = self.wallet.state().await;
        let account = state
            .core_wallet
            .first_bip44_managed_account()
            .expect("bip44 account");
        account.utxos.keys().copied().collect()
    }

    pub(crate) async fn balance(&self) -> u64 {
        self.wallet.state().await.core_wallet.balance.total()
    }
}

/// Wait until the manager's event adapter has committed a row for `txid` to `table`.
pub(crate) async fn wait_for_row(persister: &SqlitePersister, table: &str, txid: Txid) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while rows(persister, table, txid) == 0 {
        assert!(Instant::now() < deadline, "no {table} row for {txid}");
        tokio::task::yield_now().await;
    }
}

fn rows(persister: &SqlitePersister, table: &str, txid: Txid) -> i64 {
    persister
        .lock_conn_for_test()
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE txid = ?1"),
            params![AsRef::<[u8]>::as_ref(&txid)],
            |row| row.get(0),
        )
        .expect("count rows")
}

/// What happens to a replayed lock before the next launch.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Heard {
    InstantLock,
    Consumed,
    Block,
}

impl App {
    async fn hear(&self, heard: &[Heard], lock: &Transaction) {
        for event in heard {
            match event {
                Heard::InstantLock => self.see(lock, Some(instant_lock(lock))).await,
                Heard::Consumed => self.consume(lock).await,
                Heard::Block => self.mine(&[lock], 101).await,
            }
        }
    }
}

const NEWS: [&[Heard]; 6] = [
    &[],
    &[Heard::InstantLock],
    &[Heard::Consumed],
    &[Heard::Block],
    &[Heard::InstantLock, Heard::Consumed],
    &[Heard::Consumed, Heard::Block],
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_replayed_lock_whatever_the_store_hears_first() {
    for heard in NEWS {
        for has_proof in [false, true] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(1).await;
            let lock = asset_lock(coins[0], &change);
            app.store_lock(&lock, has_proof);
            let app = app.relaunch().await;
            assert_eq!(app.held().await, [change_of(&lock)], "the load replays it");
            app.hear(heard, &lock).await;
            let mut app = app.relaunch().await;
            for _launch in 3..=4 {
                assert_eq!(
                    app.held().await,
                    [change_of(&lock)],
                    "{heard:?} {has_proof}"
                );
                app = app.relaunch().await;
            }
            app.close().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_bring_back_the_spent_change_of_a_replayed_lock() {
    for has_proof in [false, true] {
        for in_one_block in [false, true] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(1).await;
            let lock = asset_lock(coins[0], &change);
            app.store_lock(&lock, has_proof);
            let app = app.relaunch().await;
            let payment = payment(change_of(&lock));
            if in_one_block {
                app.mine(&[&lock, &payment], 101).await;
            } else {
                app.see(&payment, None).await;
            }
            assert_eq!(app.held().await, [], "the payment took the change");

            let app = app.relaunch().await;

            assert_eq!(app.held().await, [], "{has_proof} {in_one_block}");
            app.close().await;
        }
    }
}

/// The parent's coins alone would leave the store with neither the change the child spends nor the
/// child's spend of its other coin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_lock_built_on_the_change_of_a_replayed_lock() {
    for heard in NEWS {
        for (has_proof, child_hears) in [(false, false), (true, false), (false, true)] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(2).await;
            let parent = asset_lock(coins[0], &change);
            let child = child_lock(&parent, coins[1], &change);
            app.store_lock(&parent, has_proof);
            app.store_lock(&child, false);
            let app = app.relaunch().await;
            assert_eq!(
                app.held().await,
                [change_of(&child)],
                "the load replays both"
            );
            app.hear(heard, if child_hears { &child } else { &parent })
                .await;
            let mut app = app.relaunch().await;
            for _launch in 3..=4 {
                assert_eq!(
                    app.held().await,
                    [change_of(&child)],
                    "{heard:?} {has_proof} {child_hears}"
                );
                app = app.relaunch().await;
            }
            app.close().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_a_whole_chain_of_replayed_locks_with_the_first_news_of_any() {
    for first in 0..4 {
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(3).await;
        let a = asset_lock(coins[0], &change);
        let b = child_lock(&a, coins[1], &change);
        let c = child_lock(&b, coins[2], &change);
        for lock in [&a, &b, &c] {
            app.store_lock(lock, false);
        }
        let app = app.relaunch().await;
        match [&a, &b, &c].get(first) {
            Some(lock) => app.see(lock, Some(instant_lock(lock))).await,
            None => app.see(&payment(change_of(&c)), None).await,
        }

        let app = app.relaunch().await;

        let left = if first < 3 {
            vec![change_of(&c)]
        } else {
            vec![]
        };
        assert_eq!(app.held().await, left, "{first}");
        app.close().await;
    }
}

/// The record of the winner does not name the coin, because the replayed lock had taken it. The
/// winner has to come from another device: this wallet does not offer the coin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_the_input_another_transaction_took_from_a_replayed_lock() {
    for in_block in [false, true] {
        for taken in [0, 1] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(2).await;
            let parent = asset_lock(coins[0], &change);
            let child = child_lock(&parent, coins[1], &change);
            app.store_lock(&parent, false);
            app.store_lock(&child, false);
            let app = app.relaunch().await;
            let winner = payment(coins[taken]);
            if in_block {
                app.mine(&[&winner], 101).await;
            } else {
                app.see(&winner, Some(instant_lock(&winner))).await;
            }

            let app = app.relaunch().await;

            let left = [coins[1], change_of(&parent)][taken];
            assert_eq!(app.held().await, [left], "{in_block} {taken}");
            app.close().await;
        }
    }
}

/// Keeps the only worker busy, so the event adapter stores nothing until this is dropped.
struct AdapterStopped {
    _release: mpsc::Sender<()>,
}

impl AdapterStopped {
    fn now() -> Self {
        let (release, released) = mpsc::channel::<()>();
        let (start, started) = mpsc::channel::<()>();
        tokio::spawn(async move {
            start.send(()).expect("the test waits");
            let _ = released.recv();
        });
        started.recv().expect("the worker runs");
        Self { _release: release }
    }
}

/// The app is killed after Platform used the lock and before the store heard of its block. The
/// record that says what the lock spent is gone from memory by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn should_keep_the_input_of_a_lock_used_after_a_chain_lock_dropped_its_record() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(1).await;
    let lock = asset_lock(coins[0], &change);
    app.store_lock(&lock, false);
    let app = app.relaunch().await;
    let stopped = AdapterStopped::now();
    app.mine(&[&lock], 101).await;
    app.wallet
        .state_mut()
        .await
        .apply_chain_lock(ChainLock::dummy(101));
    assert_eq!(rows(&app.persister, "core_transactions", lock.txid()), 0);
    app.consume(&lock).await;
    let killed = copy_of_store(&app.path);
    drop(stopped);
    let wallet_id = app.wallet_id;
    app.close().await;

    let app = App::launch(&killed, wallet_id).await;

    assert!(!app.held().await.contains(&coins[0]));
    app.mine(&[&lock], 101).await;
    let app = app.relaunch().await;
    assert_eq!(
        app.held().await,
        [change_of(&lock)],
        "the block is scanned again"
    );
    app.close().await;
}

/// The store has the coin as spent and the load does not restore the lock's record, so only the
/// lock's row says who took the coin when the coin's own block arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_the_coin_of_an_unfinished_lock_when_its_block_arrives_later() {
    for heard in [Heard::InstantLock, Heard::Consumed] {
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(1).await;
        let paid = TxOut {
            value: COIN,
            script_pubkey: change.script_pubkey(),
        };
        let funding = transaction(coins[0], vec![paid]);
        app.see(&funding, Some(instant_lock(&funding))).await;
        let lock = asset_lock(OutPoint::new(funding.txid(), 0), &change);
        app.store_lock(&lock, false);
        let app = app.relaunch().await;
        app.hear(&[heard], &lock).await;
        let app = app.relaunch_after(heard, &lock).await;
        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?}");

        app.mine(&[&funding], 101).await;

        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} its block");
        let app = app.relaunch().await;
        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} relaunch");
        app.mine(&[&lock], 102).await;
        let app = app.relaunch().await;
        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} lock mined");
        app.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_the_change_a_child_lock_spent_when_the_parents_block_arrives_later() {
    for parent_is_stored in [false, true] {
        for heard in [Heard::InstantLock, Heard::Consumed] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(2).await;
            let parent = asset_lock(coins[0], &change);
            let child = child_lock(&parent, coins[1], &change);
            app.store_lock(&parent, true);
            app.store_lock(&child, true);
            if parent_is_stored {
                app.see(&parent, Some(instant_lock(&parent))).await;
            }
            let app = app.relaunch().await;
            app.hear(&[heard], &parent).await;
            let app = app.relaunch().await;

            let case = format!("{parent_is_stored} {heard:?}");
            app.see(&parent, Some(instant_lock(&parent))).await;
            assert_eq!(app.held().await, [change_of(&child)], "{case} seen again");
            let app = app.relaunch().await;
            assert_eq!(
                app.held().await,
                [change_of(&child)],
                "{case} seen again, relaunch"
            );

            app.mine(&[&parent], 101).await;

            assert_eq!(app.held().await, [change_of(&child)], "{case}");
            let app = app.relaunch().await;
            assert_eq!(app.held().await, [change_of(&child)], "{case} relaunch");
            app.close().await;
        }
    }
}

/// The child is settled and its parent is not, so the load applies the parent, and that credits the
/// change the child spent. Neither the load nor the parent's block may offer or store it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_the_change_a_settled_child_lock_spent_when_the_parent_is_mined() {
    for heard in [Heard::InstantLock, Heard::Consumed] {
        for first_seen_again in [false, true] {
            let Funded {
                app,
                coins,
                change,
                _tmp,
            } = Funded::with(2).await;
            let parent = asset_lock(coins[0], &change);
            let child = child_lock(&parent, coins[1], &change);
            app.store_lock(&parent, false);
            app.store_lock(&child, true);
            app.see(&child, Some(instant_lock(&child))).await;
            wait_for_row(&app.persister, "core_transactions", child.txid()).await;
            let case = format!("{heard:?} {first_seen_again}");
            let app = app.relaunch().await;
            assert_eq!(app.held().await, [change_of(&child)], "{case} loaded");
            app.hear(&[heard], &child).await;
            let app = app.relaunch().await;
            assert_eq!(app.held().await, [change_of(&child)], "{case} heard");
            if first_seen_again {
                app.see(&parent, Some(instant_lock(&parent))).await;
                assert_eq!(app.held().await, [change_of(&child)], "{case} seen");
            }

            app.mine(&[&parent], 101).await;

            assert_eq!(app.held().await, [change_of(&child)], "{case} mined");
            let app = app.relaunch().await;
            assert_eq!(app.held().await, [change_of(&child)], "{case} relaunch");
            app.close().await;
        }
    }
}

/// Like the two tests above with a payment in place of the parent lock: the store has the payment
/// without a block, and the lock spent its change and another coin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_store_the_change_of_a_payment_back_when_a_settled_lock_took_it() {
    for heard in [Heard::InstantLock, Heard::Consumed] {
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(2).await;
        let paid = TxOut {
            value: COIN,
            script_pubkey: change.script_pubkey(),
        };
        let send = transaction(coins[0], vec![paid]);
        app.see(&send, Some(instant_lock(&send))).await;
        let mut lock = asset_lock(OutPoint::new(send.txid(), 0), &change);
        lock.input.push(TxIn {
            previous_output: coins[1],
            ..Default::default()
        });
        app.build(&lock).await;
        app.see(&lock, Some(instant_lock(&lock))).await;
        app.hear(&[heard], &lock).await;
        let app = app.relaunch_after(heard, &lock).await;
        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} loaded");

        app.mine(&[&send], 101).await;

        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} mined");
        let app = app.relaunch().await;
        assert_eq!(app.held().await, [change_of(&lock)], "{heard:?} relaunch");
        app.close().await;
    }
}

/// Another transaction took one input of the lock, so the load does not apply the lock and its other
/// input stays free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_offer_the_free_input_of_a_contested_lock_after_its_block() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(2).await;
    let paid = TxOut {
        value: COIN,
        script_pubkey: change.script_pubkey(),
    };
    let funding = transaction(coins[0], vec![paid]);
    let free = OutPoint::new(funding.txid(), 0);
    app.see(&funding, Some(instant_lock(&funding))).await;
    let mut lock = asset_lock(free, &change);
    lock.input.push(TxIn {
        previous_output: coins[1],
        ..Default::default()
    });
    app.store_lock(&lock, false);
    let winner = payment(coins[1]);
    app.see(&winner, Some(instant_lock(&winner))).await;
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [free]);

    app.mine(&[&funding], 101).await;

    assert_eq!(app.held().await, [free], "its block");
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [free], "relaunch");
    app.close().await;
}

/// The app is killed before the store heard anything of a lock sent and used in the same launch,
/// except that Platform used it.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn should_not_offer_the_input_of_a_lock_sent_and_used_before_the_store_heard_of_it() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(1).await;
    let lock = asset_lock(coins[0], &change);
    app.build(&lock).await;
    let stopped = AdapterStopped::now();
    app.see(&lock, None).await;
    app.mine(&[&lock], 101).await;
    app.wallet
        .state_mut()
        .await
        .apply_chain_lock(ChainLock::dummy(101));
    app.consume(&lock).await;
    let killed = copy_of_store(&app.path);
    drop(stopped);
    let wallet_id = app.wallet_id;
    app.close().await;

    let app = App::launch(&killed, wallet_id).await;

    assert_eq!(app.held().await, [change_of(&lock)]);
    assert_eq!(app.balance().await, COIN - CREDIT - FEE);
    app.mine(&[&lock], 101).await;
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [change_of(&lock)], "after its block");
    app.close().await;
}

fn copy_of_store(path: &Path) -> PathBuf {
    let copy = path.with_file_name("killed.db");
    for suffix in ["", "-wal"] {
        let with_suffix = |path: &Path| PathBuf::from(format!("{}{suffix}", path.display()));
        std::fs::copy(with_suffix(path), with_suffix(&copy)).expect("copy the store");
    }
    copy
}

/// The store has only the row of the lock. The coin's block must not store the coin as spent: with
/// nothing else of the lock stored, the next load would not apply the lock and would lose its
/// change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_change_of_a_lock_when_only_the_block_of_its_coin_arrives() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(1).await;
    let paid = TxOut {
        value: COIN,
        script_pubkey: change.script_pubkey(),
    };
    let funding = transaction(coins[0], vec![paid]);
    app.see(&funding, Some(instant_lock(&funding))).await;
    let lock = asset_lock(OutPoint::new(funding.txid(), 0), &change);
    app.store_lock(&lock, false);
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [change_of(&lock)]);

    app.mine(&[&funding], 101).await;

    assert_eq!(app.held().await, [change_of(&lock)], "its block");
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [change_of(&lock)], "relaunch");
    assert_eq!(app.balance().await, COIN - CREDIT - FEE);
    let app = app.relaunch().await;
    assert_eq!(app.held().await, [change_of(&lock)], "second relaunch");
    app.close().await;
}
