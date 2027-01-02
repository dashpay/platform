use super::*;
use crate::test_support::core_fixtures::{foreign_address, pay, spend_of};
use crate::test_support::phone::{eventually, Answer, Phone, Process};
use crate::util::now_ms;
use dashcore::{OutPoint, Txid};

/// A phone with a payment its last process did not finish.
async fn phone_with_a_stored_payment() -> (Phone, Txid) {
    let phone = Phone::with_coins(&[10_000_000]).await;
    let payment = spend_of(&phone.coins(), vec![pay(9_000_000, &foreign_address(1))]);
    phone.left_unfinished(&[(&payment, now_ms())]);
    (phone, payment.txid())
}

impl Process {
    fn resends(&self) -> &Arc<PendingResendsManager> {
        &self.manager.pending_resends_manager
    }

    /// Start the next pass now.
    fn resend_again(&self) {
        Arc::clone(self.resends()).start();
    }

    async fn handed_over(&self, times: usize) {
        eventually("the payment is handed over", async || {
            self.network.handed().len() == times
        })
        .await;
    }

    async fn pass_ended(&self) {
        eventually("the pass is over", async || !self.resends().is_resending()).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hand_a_payment_over_once() {
    let (phone, txid) = phone_with_a_stored_payment().await;
    let process = phone.launch([]).await;
    process.handed_over(1).await;
    eventually("nothing waits", async || process.resends().waiting() == 0).await;

    process.resend_again();
    process.pass_ended().await;

    assert_eq!(process.network.handed(), [txid]);
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_try_again_what_did_not_leave_the_device() {
    let (phone, txid) = phone_with_a_stored_payment().await;
    let process = phone.launch([Answer::NoPeers]).await;
    process.handed_over(1).await;
    process.pass_ended().await;
    assert_eq!(process.resends().waiting(), 1);

    process.resend_again();

    process.handed_over(2).await;
    eventually("nothing waits", async || process.resends().waiting() == 0).await;
    assert_eq!(process.network.handed(), [txid, txid]);
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_a_running_send_at_shutdown_and_send_nothing_after_it() {
    let (phone, txid) = phone_with_a_stored_payment().await;
    let process = phone.launch([Answer::Hangs]).await;
    process.handed_over(1).await;
    assert!(process.resends().is_resending());

    let report = process.manager.shutdown().await;

    assert!(report.all_clean(), "{report:?}");
    assert!(!process.resends().is_running());
    process.resends().resend_all().await;
    assert_eq!(process.network.handed(), [txid]);
}

/// A second pass beside a running one would send the payment twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_one_pass_at_a_time() {
    let (phone, txid) = phone_with_a_stored_payment().await;
    let process = phone.launch([Answer::Hangs]).await;
    process.handed_over(1).await;

    process.resend_again();
    process.resends().resend_all().await;

    assert_eq!(process.network.handed(), [txid]);
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_nothing_of_a_removed_wallet() {
    let (phone, _) = phone_with_a_stored_payment().await;
    let process = phone.process([]);
    process.network.set_offline(true);
    process.manager.load_from_persistor().await.unwrap();
    eventually("the first pass found no peers", async || {
        process.resends().sync.last_sync_unix_seconds().is_some()
    })
    .await;
    process
        .manager
        .remove_wallet(&phone.wallet_id())
        .await
        .unwrap();
    process.network.set_offline(false);

    process.resend_again();

    eventually("the wallet is forgotten", async || {
        process.resends().waiting() == 0
    })
    .await;
    assert!(process.network.handed().is_empty());
    process.end().await;
}

/// A wait for peers lasts up to 90 seconds, and the wallet can go meanwhile. The peers it then
/// finds get nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_send_nothing_of_a_wallet_removed_while_the_pass_waits_for_peers() {
    let (phone, _) = phone_with_a_stored_payment().await;
    let process = phone.process([]);
    let search = process.network.hold_peer_search().await;
    process.manager.load_from_persistor().await.unwrap();
    eventually("the pass waits for peers", async || {
        process.resends().is_resending()
    })
    .await;
    process
        .manager
        .remove_wallet(&phone.wallet_id())
        .await
        .unwrap();
    assert_eq!(process.resends().waiting(), 1);

    drop(search);

    eventually("the wallet is forgotten", async || {
        process.resends().waiting() == 0
    })
    .await;
    assert!(process.network.handed().is_empty());
    process.end().await;
}

/// The app was started in time and then waited for a network for days.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_send_a_payment_that_became_too_old_while_it_waited() {
    let phone = Phone::with_coins(&[10_000_000, 20_000_000]).await;
    let coins = phone.coins();
    let change = vec![pay(8_000_000, &phone.address())];
    let old = spend_of(&coins[..1], change.clone());
    let child = spend_of(
        &[OutPoint::new(old.txid(), 0)],
        vec![pay(7_000_000, &foreign_address(1))],
    );
    let recent = spend_of(&coins[1..], change);
    let now = now_ms();
    phone.left_unfinished(&[(&old, now - 2), (&child, now - 1), (&recent, now)]);
    let process = phone.process([]);
    process.network.set_offline(true);
    process.manager.load_from_persistor().await.unwrap();
    eventually("the first pass found no peers", async || {
        process.resends().sync.last_sync_unix_seconds().is_some()
    })
    .await;
    assert_eq!(process.resends().waiting(), 3);

    for wallet in process.resends().queue().iter() {
        for send in wallet.sends().iter_mut() {
            if send.transaction.txid() == old.txid() {
                send.since = 1;
            }
        }
    }
    process.network.set_offline(false);
    process.resend_again();

    eventually("nothing waits", async || process.resends().waiting() == 0).await;
    assert_eq!(process.network.handed(), [recent.txid()]);
    assert!(
        process.has_recorded(&old.txid()).await,
        "the next load decides"
    );
    process.end().await;
}

/// The load has no time for a payment the store has a record of, so its age starts there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_let_a_recorded_payment_wait_for_longer_than_it_is_replayed_for() {
    const LIMIT: u64 = 14 * 24 * 60 * 60;
    let phone = Phone::with_coins(&[10_000_000]).await;
    let first = phone.launch([Answer::Unanswered]).await;
    let payment = first.sign(1_000_000).await.unwrap();
    let txid = payment.transaction().txid();
    first.send(&payment).await.unwrap_err();
    eventually("the record is stored", async || first.rows().is_empty()).await;
    first.end().await;
    let process = phone.process([]);
    process.network.set_offline(true);
    process.manager.load_from_persistor().await.unwrap();
    let give_up = |now| {
        for wallet in process.resends().queue().iter() {
            wallet.give_up_too_old(now);
        }
        process.resends().waiting()
    };

    assert_eq!(give_up(now_secs() + LIMIT - 60), 1);
    assert_eq!(give_up(now_secs() + LIMIT + 60), 0);

    assert!(process.has_recorded(&txid).await, "the next load decides");
    assert!(process.network.handed().is_empty());
    process.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_start_no_loop_without_an_unfinished_payment() {
    let process = Phone::with_coins(&[10_000_000]).await.launch([]).await;

    assert!(!process.resends().is_running());
    process.end().await;
}
