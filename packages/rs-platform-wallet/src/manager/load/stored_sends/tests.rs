use dashcore::{OutPoint, Transaction, Txid};

use super::{replace_rows_with_records, FoundRows};
use crate::changeset::CoreChangeSet;
use crate::test_support::core_fixtures::{foreign_address, outside, pay, spend_of, stored_utxo};
use crate::test_support::phone::{eventually, Answer, Phone, Process};
use crate::test_support::prelude::*;
use crate::util::now_ms;

const COIN: u64 = 10_000_000;
const PAYMENT: u64 = 1_000_000;
const MINUTE: u64 = 60_000;
/// How long a send is replayed for.
const LIMIT: u64 = 14 * 24 * 60 * MINUTE;

/// A payment that spends `inputs` and gives the phone `change`.
fn payment(phone: &Phone, inputs: &[OutPoint], change: u64) -> Transaction {
    spend_of(
        inputs,
        vec![
            pay(PAYMENT, &foreign_address(1)),
            pay(change, &phone.address()),
        ],
    )
}

async fn handed(process: &Process, transactions: &[Txid]) {
    eventually("the stored payments are sent", async || {
        process.network.handed() == transactions
    })
    .await;
}

/// The app is killed while it sends. The row is all that is left of the payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_a_payment_whose_process_ended_during_the_send() {
    let phone = Phone::with_coins(&[COIN]).await;
    let killed = phone.launch([Answer::Hangs]).await;
    let signed = killed.sign(PAYMENT).await.unwrap();
    let txid = signed.transaction().txid();
    let one = [txid];
    tokio::select! {
        _ = killed.send(&signed) => panic!("the send never ends"),
        () = handed(&killed, &one) => {}
    }
    assert_eq!(killed.rows(), [txid]);
    drop(killed);

    let next = phone.launch([Answer::Unanswered]).await;

    assert!(next.has_recorded(&txid).await);
    let coins = next.coins().await;
    assert!(!coins.contains(&phone.coins()[0]), "its coin is taken");
    assert!(next.rows().is_empty());
    let changes = next.core_changes();
    let replaced = changes
        .iter()
        .find(|core| core.pending_broadcasts.get(&txid) == Some(&None))
        .unwrap();
    let recorded: Vec<Txid> = replaced.records.iter().map(|record| record.txid).collect();
    assert_eq!(recorded, [txid], "the record comes with the deletion");
    assert!(!replaced.account_records.is_empty());
    assert_eq!(replaced.spent_utxos.len(), 1);
    assert_eq!(replaced.new_utxos.len(), 1, "the change");
    handed(&next, &[txid]).await;
    next.end().await;

    // The record is an unconfirmed send like any other.
    let later = phone.launch([]).await;
    handed(&later, &[txid]).await;
    assert!(later.rows().is_empty());
    later.end().await;
}

/// The clock may have gone back between the two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_a_payment_before_the_one_that_spends_its_change() {
    let phone = Phone::with_coins(&[COIN]).await;
    let parent = payment(&phone, &phone.coins(), 8_000_000);
    let change = OutPoint::new(parent.txid(), 1);
    let child = payment(&phone, &[change], 6_000_000);
    let now = now_ms();
    phone.left_unfinished(&[(&child, now - 2), (&parent, now - 1)]);

    let process = phone.launch([]).await;

    let left = OutPoint::new(child.txid(), 1);
    assert_eq!(process.coins().await, [left]);
    handed(&process, &[parent.txid(), child.txid()]).await;
    assert!(process.rows().is_empty());
    process.end().await;
}

/// A payment and one that spends its change, whose txid sorts first: the order of the txids is not
/// the one to store them in.
fn parent_and_child(phone: &Phone) -> (Transaction, Transaction) {
    let parent = payment(phone, &phone.coins(), 8_000_000);
    let change = OutPoint::new(parent.txid(), 1);
    let child = (5_000_000..6_000_000)
        .map(|left| payment(phone, &[change], left))
        .find(|child| child.txid() < parent.txid())
        .unwrap();
    (parent, child)
}

/// The app may be killed between the two. A store that had only the child would have no coin to
/// link its spend to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_the_record_of_a_payment_before_that_of_its_child() {
    let phone = Phone::with_coins(&[COIN]).await;
    let (parent, child) = parent_and_child(&phone);
    let now = now_ms();
    phone.left_unfinished(&[(&parent, now), (&child, now)]);

    let process = phone.launch([]).await;

    let recorded: Vec<Txid> = process
        .core_changes()
        .iter()
        .flat_map(|core| &core.records)
        .map(|record| record.txid)
        .collect();
    assert_eq!(recorded, [parent.txid(), child.txid()]);
    assert!(process.rows().is_empty());
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_row_of_a_payment_whose_parent_was_not_recorded() {
    for refusal in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let phone = Phone::with_coins(&[COIN]).await;
        let (parent, child) = parent_and_child(&phone);
        let now = now_ms();
        let damaged = payment(&phone, &[outside(9)], 8_000_000);
        phone.left_unfinished(&[(&parent, now), (&child, now), (&damaged, now)]);
        phone.store().damage_pending_broadcast(damaged.txid());
        let process = phone.process([]);
        process.network.set_offline(true);

        process.persister().answer_next_writes([Some(refusal)]);
        process.manager.load_from_persistor().await.unwrap();

        // The deletion of the damaged row, which nothing is built on, comes after the refusal.
        let rows = process.rows();
        assert!(rows.contains(&child.txid()), "{refusal:?}");
        assert!(!rows.contains(&damaged.txid()), "{refusal:?}");
        // A store that may take the change later gets it with the next one.
        assert_eq!(
            rows.contains(&parent.txid()),
            refusal == PersistenceErrorKind::Fatal
        );
        process.end().await;

        let next = phone.launch([]).await;
        handed(&next, &[parent.txid(), child.txid()]).await;
        assert!(next.rows().is_empty(), "{refusal:?}");
        next.end().await;
    }
}

/// The wallet can be removed and added again while the load goes on with other wallets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_rows_of_a_registration_that_is_gone() {
    let phone = Phone::with_coins(&[COIN]).await;
    let process = phone.launch([]).await;
    let commits = || {
        process
            .manager
            .commits
            .registered(&phone.wallet_id())
            .unwrap()
    };
    let first = commits();
    process
        .manager
        .remove_wallet(&phone.wallet_id())
        .await
        .unwrap();
    process.manager.load_from_persistor().await.unwrap();
    let stored = payment(&phone, &phone.coins(), 8_000_000);
    phone.left_unfinished(&[(&stored, now_ms())]);
    let found = || FoundRows {
        all: BTreeSet::from([stored.txid()]),
        applied: vec![(stored.txid(), 1)],
        ..FoundRows::default()
    };
    let wallets = process.manager.wallet_manager.read().await;

    replace_rows_with_records(&wallets, vec![(first, found())]);
    assert_eq!(process.rows(), [stored.txid()]);

    replace_rows_with_records(&wallets, vec![(commits(), found())]);
    assert!(process.rows().is_empty());
    drop(wallets);
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_the_older_of_two_payments_with_one_coin() {
    let phone = Phone::with_coins(&[COIN]).await;
    let older = payment(&phone, &phone.coins(), 8_000_000);
    let newer = payment(&phone, &phone.coins(), 7_000_000);
    let now = now_ms();
    phone.left_unfinished(&[(&newer, now - 1), (&older, now - 2)]);

    let process = phone.launch([]).await;

    handed(&process, &[older.txid()]).await;
    assert!(!process.has_recorded(&newer.txid()).await);
    assert!(process.rows().is_empty());
    process.end().await;
}

/// The record of an incoming coin had not reached the store when the process ended. The other coin
/// is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_drop_a_payment_that_spends_a_coin_the_store_never_got() {
    let phone = Phone::with_coins(&[COIN]).await;
    let coins = phone.coins();
    let lost = payment(&phone, &[coins[0], outside(9)], 8_000_000);
    phone.left_unfinished(&[(&lost, now_ms())]);

    let process = phone.launch([]).await;

    assert_eq!(process.coins().await, coins);
    assert!(!process.has_recorded(&lost.txid()).await);
    assert!(process.rows().is_empty());
    assert_eq!(process.manager.pending_resends_manager.waiting(), 0);
    assert!(process.network.handed().is_empty());
    process.end().await;
}

/// The user sees the payment as gone and may pay again. Were the missing coin stored while the row
/// is still there, a later load would send the first payment too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_no_coin_before_the_row_of_the_payment_that_missed_it_is_gone() {
    for refusal in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let phone = Phone::with_coins(&[COIN]).await;
        let incoming = spend_of(&[outside(9)], vec![pay(COIN, &phone.address())]);
        let missing = OutPoint::new(incoming.txid(), 0);
        let lost = payment(&phone, &[phone.coins()[0], missing], 18_000_000);
        phone.left_unfinished(&[(&lost, now_ms())]);
        let process = phone.process([]);
        process.persister().refuse_stores(Some(refusal));
        process.manager.load_from_persistor().await.unwrap();

        let wallet = process.wallet().await;
        let arrives = || PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                new_utxos: vec![stored_utxo(&incoming, 0, phone.address())],
                ..CoreChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        };
        wallet.persister().store_or_owe(arrives()).unwrap_err();
        assert_eq!(process.rows(), [lost.txid()], "{refusal:?}");
        assert!(coins_stored(&process).is_empty(), "{refusal:?}");

        // One more refusal changes nothing, and what the wallet learnt meanwhile is not lost.
        process.persister().refuse_stores(None);
        process.persister().answer_next_writes([Some(refusal)]);
        wallet.persister().store(arrives()).unwrap_err();
        assert!(coins_stored(&process).is_empty(), "{refusal:?}");

        wallet.persister().settle().unwrap();
        assert!(process.rows().is_empty(), "{refusal:?}");
        assert_eq!(coins_stored(&process), [missing], "{refusal:?}");
        assert!(process.network.handed().is_empty());
        process.end().await;
    }
}

/// The coins the store was given, without the ones the phone started with.
fn coins_stored(process: &Process) -> Vec<OutPoint> {
    process
        .core_changes()
        .iter()
        .flat_map(|changes| &changes.new_utxos)
        .map(|coin| coin.outpoint)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_drop_a_payment_whose_coin_a_recorded_one_has() {
    let phone = Phone::with_coins(&[COIN, COIN]).await;
    let first = phone.launch([Answer::Unanswered]).await;
    let winner = first.sign(PAYMENT).await.unwrap();
    first.send(&winner).await.unwrap_err();
    eventually("the record is stored", async || first.rows().is_empty()).await;
    first.end().await;
    let lost = payment(&phone, &phone.coins(), 18_000_000);
    phone.left_unfinished(&[(&lost, now_ms())]);

    let process = phone.launch([]).await;

    let taken = winner.transaction().input[0].previous_output;
    let coins = process.coins().await;
    for coin in phone.coins() {
        assert_eq!(coins.contains(&coin), coin != taken);
    }
    assert!(!process.has_recorded(&lost.txid()).await);
    assert!(process.rows().is_empty());
    handed(&process, &[winner.transaction().txid()]).await;
    process.end().await;
}

/// The user may have paid in another way since. What is built on its change goes with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_give_up_a_payment_that_was_stored_too_long_ago() {
    let phone = Phone::with_coins(&[COIN]).await;
    let old = payment(&phone, &phone.coins(), 8_000_000);
    let child = payment(&phone, &[OutPoint::new(old.txid(), 1)], 6_000_000);
    let now = now_ms();
    phone.left_unfinished(&[(&old, now - LIMIT - MINUTE), (&child, now)]);

    let process = phone.launch([]).await;

    assert_eq!(process.coins().await, phone.coins(), "the coin is free");
    assert!(process.rows().is_empty());
    assert_eq!(process.manager.pending_resends_manager.waiting(), 0);
    assert!(process.network.handed().is_empty());
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_a_payment_that_is_not_known_to_be_too_old() {
    let now = now_ms();
    for (case, stored_at_ms) in [
        ("within the limit", now - LIMIT + MINUTE),
        ("no time", 0),
        ("a clock set back", now + LIMIT),
    ] {
        let phone = Phone::with_coins(&[COIN]).await;
        let stored = payment(&phone, &phone.coins(), 8_000_000);
        phone.left_unfinished(&[(&stored, stored_at_ms)]);

        let process = phone.launch([]).await;

        assert!(process.has_recorded(&stored.txid()).await, "{case}");
        let changes = process.core_changes();
        let replaced = changes
            .iter()
            .find(|core| core.pending_broadcasts.get(&stored.txid()) == Some(&None))
            .unwrap();
        assert_eq!(
            replaced.first_seen,
            BTreeMap::from([(stored.txid(), stored_at_ms / 1000)]),
            "{case}: the record is as old as the row"
        );
        handed(&process, &[stored.txid()]).await;
        process.end().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_delete_a_row_it_cannot_read_and_send_the_others() {
    let phone = Phone::with_coins(&[COIN]).await;
    let readable = payment(&phone, &phone.coins(), 8_000_000);
    let damaged = payment(&phone, &[outside(9)], 8_000_000);
    phone.left_unfinished(&[(&readable, now_ms()), (&damaged, now_ms())]);
    phone.store().damage_pending_broadcast(damaged.txid());

    let process = phone.launch([]).await;

    handed(&process, &[readable.txid()]).await;
    assert!(process.rows().is_empty());
    process.end().await;
}

/// The store lists the send, so its coin is spent when the row is looked at.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_a_recorded_payment_once_and_delete_its_row() {
    let phone = Phone::with_coins(&[COIN]).await;
    let first = phone.launch([Answer::Unanswered]).await;
    let signed = first.sign(PAYMENT).await.unwrap();
    let txid = signed.transaction().txid();
    first.send(&signed).await.unwrap_err();
    eventually("the record is stored", async || first.rows().is_empty()).await;
    first.end().await;
    phone.left_unfinished(&[(signed.transaction(), now_ms())]);

    let process = phone.launch([]).await;

    assert!(process.rows().is_empty());
    handed(&process, &[txid]).await;
    assert_eq!(process.manager.pending_resends_manager.waiting(), 0);
    process.end().await;
    assert_eq!(phone.store().pending_broadcasts(&phone.wallet_id()), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_fail_a_load_that_cannot_read_the_rows_and_keep_them() {
    let phone = Phone::with_coins(&[COIN]).await;
    let stored = payment(&phone, &phone.coins(), 8_000_000);
    phone.left_unfinished(&[(&stored, now_ms())]);
    let process = phone.process([]);

    process
        .persister()
        .fail_next_pending_broadcasts_load(PersistenceErrorKind::Transient);
    let failed = process.manager.load_from_persistor().await;

    assert!(failed.is_err());
    assert!(process.manager.list_wallet_ids_blocking().is_empty());
    assert_eq!(process.rows(), [stored.txid()]);
    assert!(process.network.handed().is_empty());

    process.manager.load_from_persistor().await.unwrap();
    handed(&process, &[stored.txid()]).await;
    assert!(process.rows().is_empty());
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_ask_a_backend_that_keeps_no_rows() {
    let phone = Phone::with_coins(&[COIN])
        .await
        .attesting(PersistenceCapabilities::ATOMIC_CHANGESETS);
    let process = phone.process([]);
    process
        .persister()
        .fail_next_pending_broadcasts_load(PersistenceErrorKind::Fatal);

    process.manager.load_from_persistor().await.unwrap();

    process.end().await;
}

/// An app loads again whenever it is activated. The send that runs owns its row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_leave_the_row_of_a_running_send_to_it() {
    let phone = Phone::with_coins(&[COIN]).await;
    let process = phone.launch([Answer::Hangs]).await;
    let signed = process.sign(PAYMENT).await.unwrap();
    let txid = signed.transaction().txid();

    tokio::select! {
        _ = process.send(&signed) => panic!("the send never ends"),
        () = async {
            handed(&process, &[txid]).await;
            process.manager.load_from_persistor().await.unwrap();
        } => {}
    }

    assert_eq!(process.rows(), [txid]);
    assert_eq!(process.manager.pending_resends_manager.waiting(), 0);
    assert_eq!(process.network.handed(), [txid]);
    process.end().await;
}

/// The wallet is not loaded: it was removed, or its load failed. Its rows are still there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_send_a_payment_from_before_the_wallet_was_imported_again() {
    let phone = Phone::with_coins(&[COIN]).await;
    let earlier = payment(&phone, &phone.coins(), 8_000_000);
    phone.left_unfinished(&[(&earlier, now_ms())]);
    let process = phone.process([]);

    process
        .manager
        .register_wallet(phone.imported(), Some(0))
        .await
        .unwrap();

    assert!(process.rows().is_empty(), "the import left the row");
    process.end().await;
    let next = phone.launch([]).await;
    assert!(!next.has_recorded(&earlier.txid()).await);
    assert_eq!(next.manager.pending_resends_manager.waiting(), 0);
    assert!(next.network.handed().is_empty());
    next.end().await;
}

/// A later load never sends such a payment, so its row may stay beside the coin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_hold_the_store_back_for_a_payment_that_is_too_old() {
    let phone = Phone::with_coins(&[COIN]).await;
    let old = payment(&phone, &[phone.coins()[0], outside(9)], 8_000_000);
    phone.left_unfinished(&[(&old, now_ms() - LIMIT - MINUTE)]);
    let process = phone.process([]);
    process
        .persister()
        .refuse_stores(Some(PersistenceErrorKind::Fatal));
    process.manager.load_from_persistor().await.unwrap();
    process.persister().refuse_stores(None);
    let before = process.core_changes().len();

    let wallet = process.wallet().await;
    let height = PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            synced_height: Some(7),
            ..CoreChangeSet::default()
        }),
        ..PlatformWalletChangeSet::default()
    };
    wallet.persister().store(height).unwrap();

    assert_eq!(process.core_changes().len(), before + 1);
    assert_eq!(process.rows(), [old.txid()], "only its deletion was lost");
    // Not clean: a change was lost.
    let _ = process.manager.shutdown().await;
}

/// Nothing of the new payment was offered to the store, so it is not sent and holds no coin, however
/// the store refuses to delete the earlier one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_say_why_nothing_is_sent_while_the_row_of_an_earlier_payment_is_left() {
    for refusal in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Unsettled,
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let phone = Phone::with_coins(&[COIN]).await;
        let lost = payment(&phone, &[phone.coins()[0], outside(9)], 8_000_000);
        phone.left_unfinished(&[(&lost, now_ms())]);
        let process = phone.process([]);
        process.persister().refuse_stores(Some(refusal));
        process.manager.load_from_persistor().await.unwrap();

        let signed = process.sign(PAYMENT).await.unwrap();
        let error = process.send(&signed).await.unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::TransactionBroadcast(reason)
                if reason.contains("the stored copy of an earlier payment could not be deleted"),
            "{refusal:?}"
        );
        assert!(process.network.handed().is_empty(), "{refusal:?}");

        // Signed while the store still refuses: the only coin is free.
        let again = process.sign(PAYMENT).await.unwrap();
        process.persister().refuse_stores(None);
        process.send(&again).await.unwrap();
        assert_eq!(process.network.handed(), [again.transaction().txid()]);
        process.end().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_import_a_wallet_whose_earlier_payments_cannot_be_deleted() {
    let phone = Phone::with_coins(&[COIN]).await;
    let earlier = payment(&phone, &phone.coins(), 8_000_000);
    phone.left_unfinished(&[(&earlier, now_ms())]);
    let process = phone.process([]);
    let import = async || {
        let wallet = phone.imported();
        process.manager.register_wallet(wallet, Some(0)).await
    };

    process
        .persister()
        .fail_next_store(PersistenceErrorKind::Fatal);
    assert!(import().await.is_err());
    assert!(process.manager.list_wallet_ids_blocking().is_empty());
    assert_eq!(process.rows(), [earlier.txid()]);

    import().await.unwrap();
    assert!(process.rows().is_empty());
    process.end().await;
}
