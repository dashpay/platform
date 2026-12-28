use dashcore::Txid;

use super::{RecordedPayment, RecordedPayments};

fn recorded(payments: &[(Option<u32>, u32)]) -> RecordedPayments {
    let mut recorded = RecordedPayments::default();
    for (id, &(height, index)) in (0u8..).zip(payments) {
        recorded.add_payment(
            Txid::from_byte_array([id; 32]),
            RecordedPayment {
                height,
                indices: vec![index],
            },
        );
    }
    recorded
}

fn watched_through(payments: &[(Option<u32>, u32)]) -> u32 {
    recorded(payments).watched_through()
}

#[test]
fn should_watch_the_gap_limit_before_the_first_payment() {
    assert_eq!(watched_through(&[]), 9);
}

#[test]
fn should_watch_the_gap_limit_past_the_last_payment_seen() {
    assert_eq!(watched_through(&[(Some(1), 0)]), 10);
    assert_eq!(watched_through(&[(Some(1), 0), (Some(2), 10)]), 20);
}

#[test]
fn should_not_widen_the_window_for_a_payment_outside_it() {
    assert_eq!(watched_through(&[(Some(1), 10)]), 9);
    assert_eq!(watched_through(&[(Some(1), 0), (Some(2), 11)]), 10);
}

#[test]
fn should_not_count_a_missed_payment_once_the_window_grows_over_it() {
    assert_eq!(
        watched_through(&[(Some(3), 1), (Some(1), 0), (Some(2), 11)]),
        11
    );
}

#[test]
fn should_not_widen_the_window_for_a_payment_in_no_block_yet() {
    assert_eq!(watched_through(&[(None, 9)]), 9);
    assert_eq!(watched_through(&[(None, 9), (Some(5), 3)]), 13);
}

#[test]
fn should_assume_the_narrowest_window_for_payments_of_one_block() {
    assert_eq!(watched_through(&[(Some(1), 9), (Some(1), 15)]), 19);
}

#[test]
fn should_take_the_block_of_a_payment_first_read_before_it_was_mined() {
    let txid = Txid::from_byte_array([0; 32]);
    let payment = |height| RecordedPayment {
        height,
        indices: vec![9],
    };
    let mut recorded = recorded(&[(None, 9)]);
    recorded.add_payment(txid, payment(Some(5)));
    assert_eq!(recorded.watched_through(), 19);

    recorded.add_payment(txid, payment(None));
    assert_eq!(recorded.watched_through(), 19);
}
