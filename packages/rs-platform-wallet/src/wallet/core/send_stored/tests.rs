use crate::broadcaster::BroadcastError;
use crate::test_support::core_fixtures::{foreign_address, pay, spend_of};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::phone::{eventually, Answer, Phone, Process};
use crate::test_support::prelude::*;
use crate::test_support::UnansweredBroadcaster;
use crate::util::now_ms;
use crate::wallet::core::{core_transaction_builder, CoreWallet};
use crate::SignedCoreTransaction;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Address, Txid};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet_manager::WalletInterface;
use PersistenceErrorKind::{Constraint, Fatal, Transient, Unsettled};

const COIN: u64 = 10_000_000;
const PAYMENT: u64 = 1_000_000;

async fn launched(answers: impl IntoIterator<Item = Answer>) -> Process {
    Phone::with_coins(&[COIN]).await.launch(answers).await
}

/// The caller was told that `payment` was not sent and may pay again with other coins, so nothing
/// may send it later: not `process`, and not the next one.
async fn is_forgotten(phone: &Phone, process: Process, payment: &SignedCoreTransaction) {
    let txid = payment.transaction().txid();
    let handed = process.network.handed();
    assert_eq!(process.rows(), []);
    assert_eq!(process.manager.pending_resends_manager.waiting(), 0);
    let again = process.sign(PAYMENT).await;
    assert!(again.is_ok(), "the user can pay again: {again:?}");
    assert_eq!(process.network.handed(), handed);
    process.end().await;

    let next = phone.launch([]).await;
    eventually("nothing waits", async || {
        next.manager.pending_resends_manager.waiting() == 0
    })
    .await;
    assert!(!next.network.handed().contains(&txid));
    assert!(!next.has_recorded(&txid).await);
    assert_eq!(next.rows(), []);
    next.end().await;
}

/// The changesets that store or delete a row.
fn row_writes(process: &Process) -> usize {
    let changes = process.persister().stored_changesets().into_iter();
    changes
        .filter_map(|changes| changes.core)
        .filter(|core| !core.pending_broadcasts.is_empty())
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_a_payment_before_sending_it_and_replace_the_row_with_its_record() {
    for answer in [Answer::Accepted, Answer::Unanswered] {
        let process = launched([answer]).await;
        let payment = process.sign(PAYMENT).await.unwrap();
        let txid = payment.transaction().txid();

        let sent = process.send(&payment).await;

        assert_eq!(sent.is_ok(), matches!(answer, Answer::Accepted), "{sent:?}");
        assert_eq!(process.network.handed(), [txid], "{answer:?}");
        assert_eq!(process.network.stored_when_handed(), [true], "{answer:?}");
        eventually("the record takes the row with it", async || {
            process.rows().is_empty()
        })
        .await;
        let changes = process.core_changes();
        let deletion = changes
            .iter()
            .find(|core| core.pending_broadcasts.get(&txid) == Some(&None))
            .unwrap();
        assert!(deletion.records.iter().any(|record| record.txid == txid));
        process.end().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_no_row_on_a_backend_that_does_not_keep_it() {
    for capabilities in [
        PersistenceCapabilities::NONE,
        PersistenceCapabilities::ATOMIC_CHANGESETS,
        PersistenceCapabilities::PENDING_BROADCASTS,
        // No load would read the row.
        PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::PENDING_BROADCASTS),
    ] {
        let phone = Phone::with_coins(&[COIN]).await.attesting(capabilities);
        let process = phone.launch([Answer::Accepted]).await;
        let payment = process.sign(PAYMENT).await.unwrap();

        process.send(&payment).await.unwrap();

        let txid = payment.transaction().txid();
        eventually("the record is stored", async || {
            let changes = process.core_changes();
            let mut records = changes.iter().flat_map(|core| &core.records);
            records.any(|record| record.txid == txid)
        })
        .await;
        assert_eq!(process.network.handed(), [txid], "{capabilities:?}");
        assert_eq!(row_writes(&process), 0, "{capabilities:?}");
        process.end().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_send_a_payment_it_could_not_store() {
    for kind in [Transient, Unsettled, Constraint, Fatal] {
        let phone = Phone::with_coins(&[COIN]).await;
        let process = phone.launch([]).await;
        let payment = process.sign(PAYMENT).await.unwrap();
        let may_be_kept = matches!(kind, Unsettled | Fatal);
        if may_be_kept {
            // The write was applied after all.
            phone.left_unfinished(&[(payment.transaction(), now_ms())]);
        }

        process.persister().answer_next_writes([Some(kind), None]);
        let sent = process.send(&payment).await;

        let writes = if may_be_kept { 2 } else { 1 };
        assert_eq!(row_writes(&process), writes, "{kind:?}");

        assert_matches!(
            sent,
            Err(PlatformWalletError::TransactionBroadcast(_)),
            "{kind:?}"
        );
        assert!(process.network.handed().is_empty(), "{kind:?}");
        is_forgotten(&phone, process, &payment).await;
    }
}

/// The store may have the row after all, so the next load may send the payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_payment_whose_row_may_be_left() {
    for (answers, writes) in [
        // The write of the row may have been applied, and its deletion fails.
        (vec![], [Some(Unsettled), Some(Fatal)]),
        (vec![], [Some(Fatal), Some(Fatal)]),
        // The payment did not leave the device, and the deletion fails.
        (vec![Answer::NoPeers], [None, Some(Fatal)]),
    ] {
        let process = launched(answers).await;
        let payment = process.sign(PAYMENT).await.unwrap();

        process.persister().answer_next_writes(writes);
        let sent = process.send(&payment).await;

        assert_matches!(
            sent,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_)),
            "{writes:?}"
        );
        let again = process.sign(PAYMENT).await;
        assert!(again.is_err(), "{writes:?}: the coin is still taken");
        process.end().await;
    }
}

/// Its store refuses every write, and wrote nothing of this payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_call_a_payment_of_a_removed_wallet_not_sent() {
    let process = launched([]).await;
    let payment = process.sign(PAYMENT).await.unwrap();
    let wallet = process.wallet().await;
    process
        .manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .unwrap();

    let sent = wallet.core().send_stored(payment.transaction()).await;

    assert_matches!(sent, Err(BroadcastError::Rejected { .. }));
    assert!(process.network.handed().is_empty());
    assert_eq!(row_writes(&process), 0);
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_delete_the_row_of_a_payment_that_did_not_leave_the_device() {
    let phone = Phone::with_coins(&[COIN]).await;
    let process = phone.launch([Answer::NoPeers]).await;
    let payment = process.sign(PAYMENT).await.unwrap();

    let sent = process.send(&payment).await;

    assert_matches!(sent, Err(PlatformWalletError::TransactionBroadcast(_)));
    assert_eq!(process.network.stored_when_handed(), [true]);
    is_forgotten(&phone, process, &payment).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_delete_the_row_of_a_payment_whose_coin_another_transaction_has() {
    let phone = Phone::with_coins(&[COIN, COIN]).await;
    let process = phone.launch([]).await;
    let payment = process.sign(PAYMENT).await.unwrap();
    let coin = payment.transaction().input[0].previous_output;
    let winner = spend_of(&[coin], vec![pay(PAYMENT, &foreign_address(1))]);
    let lock = InstantLock {
        txid: winner.txid(),
        ..InstantLock::default()
    };
    process
        .manager
        .wallet_manager
        .write()
        .await
        .process_mempool_transaction(&winner, Some(lock))
        .await;

    let sent = process.send(&payment).await;

    assert_matches!(sent, Err(PlatformWalletError::TransactionSuperseded { .. }));
    assert!(process.network.handed().is_empty());
    assert_eq!(row_writes(&process), 2, "stored, then deleted");
    is_forgotten(&phone, process, &payment).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_row_of_a_sent_payment_until_the_wallet_records_it() {
    for answer in [Answer::AcceptedUnrecorded, Answer::UnansweredUnrecorded] {
        let process = launched([answer]).await;
        let payment = process.sign(PAYMENT).await.unwrap();
        let txid = payment.transaction().txid();

        match (answer, process.send(&payment).await) {
            (Answer::AcceptedUnrecorded, sent) => assert_eq!(sent.unwrap(), txid),
            (_, sent) => assert_matches!(
                sent,
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
            ),
        }
        assert_eq!(process.rows(), [txid], "{answer:?}");

        crate::test_support::block_rescan::see_in_mempool(
            &process.manager.wallet_manager,
            payment.transaction(),
        )
        .await;
        eventually("the record takes the row with it", async || {
            process.rows().is_empty()
        })
        .await;
        process.end().await;
    }
}

/// Its record is stored, or on its way to the store. A second row would outlive it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_no_second_row_for_a_payment_sent_again() {
    let process = launched([Answer::Unanswered, Answer::Accepted]).await;
    let payment = process.sign(PAYMENT).await.unwrap();
    process.send(&payment).await.unwrap_err();
    eventually("the record takes the row with it", async || {
        process.rows().is_empty()
    })
    .await;

    let wallet = process.wallet().await;
    wallet
        .core()
        .send_stored(payment.transaction())
        .await
        .unwrap();

    assert_eq!(process.network.stored_when_handed(), [true, false]);
    assert!(process.rows().is_empty());
    process.end().await;
}

/// The caller of a raw broadcast keeps the transaction itself, and need not have paid for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_no_row_for_a_raw_broadcast() {
    let process = launched([Answer::UnansweredUnrecorded]).await;
    let payment = process.sign(PAYMENT).await.unwrap();

    let wallet = process.wallet().await;
    let sent = wallet
        .core()
        .broadcast_transaction(payment.transaction())
        .await;

    assert!(sent.is_err());
    assert_eq!(process.network.stored_when_handed(), [false]);
    assert_eq!(row_writes(&process), 0);
    process.end().await;
}

/// While its row may be left, a lost payment is not called lost: that answer frees its other coins.
#[tokio::test]
async fn should_delete_the_row_of_a_payment_that_lost_while_it_was_sent() {
    for deletion in [None, Some(Fatal)] {
        let (wallets, wallet_id, generation, signer) = fixtures::funded_bip44().await;
        let persister =
            Arc::new(RecordingPersister::new().attesting(PersistenceCapabilities::DURABLE_SENDS));
        let broadcaster = Arc::new(UnansweredBroadcaster::default());
        broadcaster.sweep_meanwhile(&generation, Txid::from_byte_array([0xee; 32]));
        let core = CoreWallet::new(
            fixtures::mock_sdk(),
            wallets,
            wallet_id,
            Arc::clone(&broadcaster),
            generation,
        )
        .with_persister(fixtures::writer(wallet_id, &persister));
        let builder =
            core_transaction_builder().add_output(&Address::dummy(Network::Testnet, 42), PAYMENT);
        let payment = core
            .finalize_transaction(builder, &[AccountTypePreference::BIP44], 0, &signer)
            .await
            .unwrap();

        persister.answer_next_writes([None, deletion]);
        let sent = core.send_stored(payment.transaction()).await;

        assert_eq!(broadcaster.sent(), 1);
        let rows = persister.store_handle().pending_broadcasts(&wallet_id);
        match deletion {
            None => {
                assert_matches!(sent, Err(BroadcastError::Superseded { .. }));
                assert_eq!(rows, []);
            }
            Some(_) => {
                assert_matches!(sent, Err(BroadcastError::MaybeSent { .. }));
                assert_eq!(rows.len(), 1);
            }
        }
    }
}
