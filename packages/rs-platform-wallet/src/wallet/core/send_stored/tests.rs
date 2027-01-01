use crate::broadcaster::BroadcastError;
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::phone::{eventually, Answer, Phone, Process};
use crate::test_support::prelude::*;
use crate::test_support::UnansweredBroadcaster;
use crate::wallet::core::{core_transaction_builder, CoreWallet};
use dashcore::{Address, Txid};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use PersistenceErrorKind::{Fatal, Transient, Unsettled};

const COIN: u64 = 10_000_000;
const PAYMENT: u64 = 1_000_000;

async fn launched(answers: impl IntoIterator<Item = Answer>) -> Process {
    Phone::with_coins(&[COIN]).await.launch(answers).await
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
    for kind in [Transient, Unsettled, Fatal] {
        let process = launched([]).await;
        let payment = process.sign(PAYMENT).await.unwrap();

        process.persister().answer_next_writes([Some(kind), None]);
        let sent = process.send(&payment).await;

        assert_matches!(
            sent,
            Err(PlatformWalletError::TransactionBroadcast(_)),
            "{kind:?}"
        );
        assert!(process.network.handed().is_empty(), "{kind:?}");
        assert!(process.rows().is_empty(), "{kind:?}");
        let again = process.sign(PAYMENT).await;
        assert!(again.is_ok(), "{kind:?}: the coin is free again: {again:?}");
        process.end().await;
    }
}

/// The store may have the row after all, so the next load may send the payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_coins_of_a_payment_whose_row_may_be_left() {
    for (answers, writes) in [
        // The write of the row may have been applied, and its deletion fails.
        (vec![], [Some(Unsettled), Some(Fatal)]),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_delete_the_row_of_a_payment_that_did_not_leave_the_device() {
    let phone = Phone::with_coins(&[COIN]).await;
    let process = phone.launch([Answer::NoPeers]).await;
    let payment = process.sign(PAYMENT).await.unwrap();

    let sent = process.send(&payment).await;

    assert_matches!(sent, Err(PlatformWalletError::TransactionBroadcast(_)));
    assert_eq!(process.network.stored_when_handed(), [true]);
    assert!(process.rows().is_empty());
    assert!(process.sign(PAYMENT).await.is_ok(), "the coin is free");
    process.end().await;

    let next = phone.launch([]).await;
    assert_eq!(next.coins().await, phone.coins());
    assert_eq!(next.manager.pending_resends_manager.waiting(), 0);
    assert!(next.network.handed().is_empty());
    next.end().await;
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

#[tokio::test]
async fn should_delete_the_row_of_a_payment_that_lost_while_it_was_sent() {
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

    let sent = core.send_stored(payment.transaction()).await;

    assert_matches!(sent, Err(BroadcastError::Superseded { .. }));
    assert_eq!(broadcaster.sent(), 1);
    let writes = persister.stored_changesets().into_iter();
    let rows: Vec<_> = writes
        .flat_map(|changes| changes.core.unwrap().pending_broadcasts.into_values())
        .map(|row| row.is_some())
        .collect();
    assert_eq!(rows, [true, false], "stored, then deleted");
}
