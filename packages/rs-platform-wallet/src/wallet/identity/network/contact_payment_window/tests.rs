use std::collections::{HashMap, HashSet};

use super::{RecordedPayment, RecordedPayments};

fn watched_through(payments: &[(Option<u32>, u32)]) -> u32 {
    RecordedPayments {
        indices: HashMap::new(),
        read: HashSet::new(),
        payments: payments
            .iter()
            .map(|&(height, index)| RecordedPayment { height, index })
            .collect(),
    }
    .watched_through()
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
fn should_take_locked_payments_outside_blocks_last() {
    assert_eq!(watched_through(&[(Some(u32::MAX), 12), (Some(5), 3)]), 22);
}

#[test]
fn should_not_widen_the_window_for_a_payment_that_can_still_drop_out() {
    assert_eq!(watched_through(&[(None, 9)]), 9);
    assert_eq!(watched_through(&[(None, 9), (Some(5), 3)]), 13);
}

#[test]
fn should_assume_the_narrowest_window_for_payments_of_one_block() {
    assert_eq!(watched_through(&[(Some(1), 9), (Some(1), 15)]), 19);
}
