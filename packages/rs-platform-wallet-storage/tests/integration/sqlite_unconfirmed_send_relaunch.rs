//! Payments that no block holds when the app is closed, over real SQLite relaunches.
//!
//! The store has the inputs of a payment as spent from the moment it hears of the payment. The load
//! takes them back in memory and applies the payment again, so that the wallet knows it, sends it
//! again, and frees its inputs when it loses them to another transaction.

use crate::sqlite_asset_lock_spend_relaunch::{
    asset_lock, change_of, child_lock, instant_lock, store_row, transaction, wait_for_row, App,
    Funded, COIN, CREDIT, FEE,
};
use crate::sqlite_dashpay_backfill_relaunch::open;

use dashcore::{Address, Block, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use platform_wallet::changeset::{
    CoreChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet_storage::{LoadPolicy, SqlitePersister, SqlitePersisterConfig};
use rusqlite::{params, Connection};

/// How long the shared rule applies a payment without an InstantSend lock again.
const TWO_WEEKS: i64 = 336 * 60 * 60;
const PAID: u64 = 300_000;

/// A payment of [`PAID`] that spends `coins`, worth `value`, and pays its change to `change`.
fn pay(coins: &[OutPoint], value: u64, change: Option<&Address>) -> Transaction {
    let mut output = vec![TxOut {
        value: PAID,
        script_pubkey: ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([9; 20])),
    }];
    output.extend(change.map(|change| TxOut {
        value: value - PAID - FEE,
        script_pubkey: change.script_pubkey(),
    }));
    let mut payment = transaction(coins[0], output);
    payment.input.extend(coins[1..].iter().map(|coin| TxIn {
        previous_output: *coin,
        ..Default::default()
    }));
    payment
}

/// Every stored row of the wallet's coins and transactions.
fn rows_on_disk(persister: &SqlitePersister) -> Vec<String> {
    let conn = persister.lock_conn_for_test();
    let mut all = Vec::new();
    for table in ["core_utxos", "core_transactions"] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2"))
            .expect("read the table");
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..columns)
                    .map(|column| row.get::<_, rusqlite::types::Value>(column))
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("read the rows");
        all.extend(rows.map(|row| format!("{table} {:?}", row.expect("a row"))));
    }
    all
}

impl App {
    /// See a payment without a lock, and wait until it is stored.
    async fn send(&self, payment: &Transaction) {
        self.see(payment, None).await;
        wait_for_row(&self.persister, "core_transactions", payment.txid()).await;
    }

    /// What a load of the store applies and broadcasts again.
    fn sends_again(&self) -> Vec<Txid> {
        let state = self.persister.load().expect("the store loads");
        state.wallets[&self.wallet_id]
            .unconfirmed_outgoing_txs
            .iter()
            .map(Transaction::txid)
            .collect()
    }

    /// What the payment cost the wallet, if the running wallet knows it.
    async fn cost_of(&self, payment: &Transaction) -> Option<i64> {
        let state = self.wallet.state().await;
        let account = state
            .core_wallet
            .first_bip44_managed_account()
            .expect("bip44 account");
        let record = account.transactions().get(&payment.txid())?;
        Some(-record.net_amount)
    }

    /// Store `winner` in a block without the wallet hearing of it, as when the round that swept the
    /// payment it beat was lost.
    fn store_mined(&self, winner: &Transaction) {
        let block = Block::dummy(101, vec![winner.clone()]);
        let record = TransactionRecord::new(
            winner.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InBlock(BlockInfo::new(101, block.block_hash(), 1_700_000_000)),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            vec![],
            vec![],
            0,
        );
        let core = CoreChangeSet {
            records: vec![record],
            ..Default::default()
        };
        self.persister
            .store(
                self.wallet_id,
                PlatformWalletChangeSet {
                    core: Some(core),
                    ..Default::default()
                },
            )
            .expect("store the winner");
    }

    /// Have the store think that it first had `payment` `seconds` ago.
    fn age(&self, payment: &Transaction, seconds: i64) {
        let changed = self
            .persister
            .lock_conn_for_test()
            .execute(
                "UPDATE core_transactions SET first_seen = unixepoch() - ?1 WHERE txid = ?2",
                params![seconds, AsRef::<[u8]>::as_ref(&payment.txid())],
            )
            .expect("age the payment");
        assert_eq!(changed, 1);
    }

    /// The next two launches, each of which must show the same coins and balance and write nothing.
    async fn relaunch_twice_with(self, coins: &[OutPoint], balance: u64, case: &str) -> Self {
        let (path, wallet_id) = (self.path.clone(), self.wallet_id);
        self.close().await;
        // Before the first launch, so that a write of that one shows too.
        let stored = rows_on_disk(&open(&path));
        let mut app = Self::launch(&path, wallet_id).await;
        for launch in [1, 2] {
            assert_eq!(app.held().await, coins, "{case}: coins, launch {launch}");
            assert_eq!(app.balance().await, balance, "{case}: balance, {launch}");
            assert_eq!(
                rows_on_disk(&app.persister),
                stored,
                "{case}: store, {launch}"
            );
            if launch == 1 {
                app = app.relaunch().await;
            }
        }
        app
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_apply_a_payment_again_at_every_launch_until_a_block_has_it() {
    for (has_change, is_locked) in [(true, false), (false, false), (true, true)] {
        let case = format!("{has_change} {is_locked}");
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(1).await;
        let payment = pay(&coins, COIN, has_change.then_some(&change));
        app.see(&payment, is_locked.then(|| instant_lock(&payment)))
            .await;
        wait_for_row(&app.persister, "core_transactions", payment.txid()).await;
        let left = if has_change {
            vec![change_of(&payment)]
        } else {
            vec![]
        };
        let balance = app.balance().await;
        let cost = app.cost_of(&payment).await;
        assert!(cost.is_some());

        let app = app.relaunch_twice_with(&left, balance, &case).await;

        assert_eq!(app.sends_again(), [payment.txid()], "{case}");
        assert_eq!(app.cost_of(&payment).await, cost, "{case}");
        app.mine(&[&payment], 101).await;
        let app = app.relaunch_twice_with(&left, balance, &case).await;
        assert_eq!(app.sends_again(), [], "{case}: in a block");
        app.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_apply_a_payment_before_the_one_that_spends_its_change() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(1).await;
    let parent = pay(&coins, COIN, Some(&change));
    let left = COIN - PAID - FEE;
    let child = pay(&[change_of(&parent)], left, Some(&change));
    app.send(&parent).await;
    app.send(&child).await;
    // The store can have got to know the child first.
    app.age(&child, 60);

    let app = app
        .relaunch_twice_with(&[change_of(&child)], left - PAID - FEE, "chain")
        .await;

    assert_eq!(app.sends_again(), [parent.txid(), child.txid()]);
    assert!(app.cost_of(&child).await.is_some());
    app.close().await;
}

/// The point of applying it again: the store alone would keep the other coin spent for good. The
/// store frees it at once. The running wallet has no record of what funded the coin, which no load
/// restores, so it offers the coin from the next launch on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_free_the_other_coin_when_a_payment_applied_again_loses_later() {
    for in_block in [false, true] {
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(2).await;
        app.send(&pay(&coins, 2 * COIN, Some(&change))).await;
        let app = app.relaunch().await;
        let winner = pay(&coins[..1], COIN, None);

        if in_block {
            app.mine(&[&winner], 101).await;
        } else {
            app.see(&winner, Some(instant_lock(&winner))).await;
        }

        assert_eq!(app.held().await, [], "{in_block}: its change is gone");
        let app = app
            .relaunch_twice_with(&[coins[1]], COIN, &format!("{in_block}"))
            .await;
        app.close().await;
    }
}

/// The dead payment, and the one built on its change, stay in the store. What the load makes of
/// them must not change when the coin that came back is spent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_offer_the_other_coin_of_a_payment_that_lost_one_and_keep_it_spent_once_paid() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(2).await;
    let lost = pay(&coins, 2 * COIN, Some(&change));
    let child = pay(&[change_of(&lost)], 2 * COIN - PAID - FEE, Some(&change));
    app.send(&lost).await;
    app.send(&child).await;
    app.store_mined(&pay(&coins[..1], COIN, None));

    let app = app.relaunch_twice_with(&[coins[1]], COIN, "lost").await;

    assert_eq!(app.sends_again(), []);
    let payment = pay(&coins[1..], COIN, Some(&change));
    app.send(&payment).await;
    let left = COIN - PAID - FEE;
    assert_eq!(app.held().await, [change_of(&payment)]);
    assert_eq!(app.balance().await, left);
    let app = app
        .relaunch_twice_with(&[change_of(&payment)], left, "paid")
        .await;
    assert_eq!(app.sends_again(), [payment.txid()]);
    app.mine(&[&payment], 102).await;
    let app = app
        .relaunch_twice_with(&[change_of(&payment)], left, "paid and mined")
        .await;
    assert_eq!(app.sends_again(), []);
    app.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_give_a_payment_up_after_two_weeks_without_a_lock() {
    for (is_locked, age, is_given_up) in [
        (false, TWO_WEEKS - 60, false),
        (false, TWO_WEEKS + 60, true),
        (true, TWO_WEEKS + 60, false),
    ] {
        let case = format!("{is_locked} {age}");
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(1).await;
        let payment = pay(&coins, COIN, Some(&change));
        app.see(&payment, is_locked.then(|| instant_lock(&payment)))
            .await;
        wait_for_row(&app.persister, "core_transactions", payment.txid()).await;
        app.age(&payment, age);

        if !is_given_up {
            let app = app
                .relaunch_twice_with(&[change_of(&payment)], COIN - PAID - FEE, &case)
                .await;
            assert_eq!(app.sends_again(), [payment.txid()], "{case}");
            app.close().await;
            continue;
        }
        let app = app.relaunch_twice_with(&coins, COIN, &case).await;
        assert_eq!(app.sends_again(), [], "{case}");

        let second = pay(&coins, COIN, None);
        app.send(&second).await;
        let app = app.relaunch_twice_with(&[], 0, "paid again").await;
        assert_eq!(app.sends_again(), [second.txid()]);
        app.close().await;
    }
}

/// Undo V037 in the file, so that the next launch runs it over rows without a time.
fn rewind_to_v036(path: &std::path::Path) {
    let conn = Connection::open(path).expect("open the file");
    conn.execute_batch(
        "ALTER TABLE core_transactions DROP COLUMN first_seen; \
         DELETE FROM refinery_schema_history WHERE version >= 37;",
    )
    .expect("undo V037");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_leave_a_payment_from_before_the_store_kept_times_as_it_is() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(2).await;
    let old = pay(&coins[..1], COIN, Some(&change));
    app.send(&old).await;
    let (path, wallet_id) = (app.path.clone(), app.wallet_id);
    let left = COIN - PAID - FEE;
    let mut held = [coins[1], change_of(&old)];
    held.sort();
    app.close().await;
    rewind_to_v036(&path);

    let app = App::launch(&path, wallet_id).await;

    let app = app
        .relaunch_twice_with(&held, COIN + left, "after the update")
        .await;
    assert_eq!(app.sends_again(), []);
    assert_eq!(app.cost_of(&old).await, None, "it is not applied");
    // Hearing of it again does not tell how old it is.
    app.see(&old, None).await;
    let new = pay(&coins[1..], COIN, None);
    app.send(&new).await;
    let app = app
        .relaunch_twice_with(&[change_of(&old)], left, "a new payment")
        .await;
    assert_eq!(app.sends_again(), [new.txid()]);
    app.age(&new, TWO_WEEKS + 60);
    let app = app
        .relaunch_twice_with(&held, COIN + left, "given up")
        .await;
    assert_eq!(app.sends_again(), []);
    app.close().await;
}

/// The load applies the lock from its own row. If it applied only the payment again, it would count
/// both the change the lock spent and the change of the lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_bring_back_the_change_of_a_payment_that_a_lock_spent() {
    for has_proof in [false, true] {
        let case = format!("{has_proof}");
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(2).await;
        let payment = pay(&coins[..1], COIN, Some(&change));
        app.send(&payment).await;
        let mut lock = asset_lock(change_of(&payment), &change);
        lock.input.push(TxIn {
            previous_output: coins[1],
            ..Default::default()
        });
        app.build(&lock).await;
        app.see(&lock, None).await;
        wait_for_row(&app.persister, "core_transactions", lock.txid()).await;
        if has_proof {
            let proof = Some(instant_lock(&lock));
            store_row(&app.persister, app.wallet_id, &lock, proof);
        }

        let app = app
            .relaunch_twice_with(&[change_of(&lock)], COIN - CREDIT - FEE, &case)
            .await;

        assert_eq!(app.sends_again(), [payment.txid()], "{case}");
        app.close().await;
    }
}

/// The store can hear of the block of a payment and not of the one before it. That one is in a
/// block too, and its change is gone, whatever the store says of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_bring_back_the_change_of_a_payment_whose_child_is_in_a_block() {
    for is_lock_between in [false, true] {
        let case = format!("{is_lock_between}");
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(2).await;
        let parent = pay(&coins[..1], COIN, Some(&change));
        app.send(&parent).await;
        let (spent, left) = if is_lock_between {
            let lock = child_lock(&parent, coins[1], &change);
            app.build(&lock).await;
            app.see(&lock, None).await;
            wait_for_row(&app.persister, "core_transactions", lock.txid()).await;
            let proof = Some(instant_lock(&lock));
            store_row(&app.persister, app.wallet_id, &lock, proof);
            (change_of(&lock), vec![])
        } else {
            (change_of(&parent), vec![coins[1]])
        };
        let child = pay(&[spent], COIN, None);
        app.send(&child).await;
        app.mine(&[&child], 101).await;
        let balance = COIN * left.len() as u64;

        let app = app.relaunch_twice_with(&left, balance, &case).await;

        assert_eq!(app.sends_again(), [], "{case}");
        app.close().await;
    }
}

/// The news of the payment makes the store keep the coins of the locks linked to it, but no record
/// of them. Only their rows say what they spent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_bring_back_the_change_of_a_lock_whose_child_has_no_record() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(3).await;
    let parent = asset_lock(coins[0], &change);
    let child = child_lock(&parent, coins[1], &change);
    let last = child_lock(&child, coins[2], &change);
    for lock in [&parent, &child, &last] {
        store_row(&app.persister, app.wallet_id, lock, None);
    }
    let app = app.relaunch().await;
    let left = COIN - CREDIT - FEE;
    let payment = pay(&[change_of(&last)], left, None);
    app.send(&payment).await;

    let app = app.relaunch_twice_with(&[], 0, "locks").await;

    assert_eq!(app.sends_again(), [payment.txid()]);
    app.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_offer_the_other_coin_of_a_lock_that_lost_one() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(2).await;
    let mut lock = asset_lock(coins[0], &change);
    lock.input.push(TxIn {
        previous_output: coins[1],
        ..Default::default()
    });
    app.build(&lock).await;
    app.see(&lock, None).await;
    wait_for_row(&app.persister, "core_transactions", lock.txid()).await;
    app.store_mined(&pay(&coins[..1], COIN, None));

    let app = app.relaunch_twice_with(&[coins[1]], COIN, "lock").await;

    assert_eq!(app.sends_again(), []);
    app.close().await;
}

/// The payment lost `coins[1]`, so it is not applied. Its other coin is free, and that one is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_offer_a_coin_that_an_accepted_lock_took_from_a_payment() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(2).await;
    app.send(&pay(&coins, 2 * COIN, Some(&change))).await;
    let lock = asset_lock(coins[1], &change);
    let proof = Some(instant_lock(&lock));
    store_row(&app.persister, app.wallet_id, &lock, proof);

    let app = app.relaunch().await;

    assert_eq!(app.sends_again(), []);
    let held = app.held().await;
    assert!(held.contains(&coins[0]), "{held:?}");
    assert!(!held.contains(&coins[1]), "{held:?}");
    app.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_give_back_a_coin_that_a_sweep_holds() {
    let Funded {
        app,
        coins,
        change,
        _tmp,
    } = Funded::with(1).await;
    let payment = pay(&coins, COIN, Some(&change));
    app.send(&payment).await;
    app.persister
        .lock_conn_for_test()
        .execute(
            "UPDATE core_utxos SET spent_in_txid = zeroblob(32) WHERE spent = 1",
            [],
        )
        .expect("hold the coin");
    app.age(&payment, TWO_WEEKS + 60);

    let app = app.relaunch_twice_with(&[], 0, "held").await;

    assert_eq!(app.sends_again(), []);
    app.close().await;
}

/// Under Recovery a record counts before the height column beside it. A payment whose column names a
/// block is still not in one, and a coin is as confirmed as the record of what made it says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_read_the_records_and_not_the_height_columns_under_recovery() {
    for (age, sent_again) in [(0, true), (TWO_WEEKS + 60, false)] {
        let Funded {
            app,
            coins,
            change,
            _tmp,
        } = Funded::with(1).await;
        let payment = pay(&coins, COIN, Some(&change));
        app.send(&payment).await;
        app.age(&payment, age);
        for (txid, height) in [(payment.txid(), Some(101)), (coins[0].txid, None)] {
            let changed = app
                .persister
                .lock_conn_for_test()
                .execute(
                    "UPDATE core_transactions SET height = ?1 WHERE txid = ?2",
                    params![height, AsRef::<[u8]>::as_ref(&txid)],
                )
                .expect("change the column");
            assert_eq!(changed, 1);
        }
        let (path, wallet_id) = (app.path.clone(), app.wallet_id);
        app.close().await;

        let recovery = SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery);
        let persister = SqlitePersister::open(recovery).expect("open under recovery");
        let state = persister.load().expect("the store loads");

        let wallet = &state.wallets[&wallet_id];
        let sends: Vec<Txid> = wallet
            .unconfirmed_outgoing_txs
            .iter()
            .map(Transaction::txid)
            .collect();
        assert_eq!(sends, Vec::from_iter(sent_again.then(|| payment.txid())));
        let spent = wallet
            .wallet_info
            .utxos()
            .into_iter()
            .find(|coin| coin.outpoint == coins[0])
            .expect("the coin of the payment comes back");
        assert_eq!((spent.is_confirmed, spent.height), (true, 100), "{age}");
    }
}
