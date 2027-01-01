//! When the wallet looks again for the outcome of a dispatched operation,
//! and when it sends the operation's bytes again.
//!
//! Looking is a proved read and decides the outcome; sending the same bytes
//! again decides nothing and only keeps the transition in front of the
//! network. Both back off, and the sends stop at a limit: an operation the
//! network has not taken after that many sends is shown as stalled and keeps
//! what it holds, because no number of unanswered sends proves that the
//! bytes cannot execute.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use dpp::prelude::UserFeeIncrease;

use super::record::OperationId;

/// How many signed transitions one operation may hold.
///
/// Only an operation whose kind allows a further attempt after its dispatch
/// holds more than one. Every attempt is kept until the record is dropped
/// and is asked about each time the operation is resolved, so the number is
/// bounded.
pub(crate) const MAX_ATTEMPTS: usize = 16;

/// The highest user fee increase an operation reaches that signs its first attempt with
/// `user_fee_increase` and each further one with 1 percent more, as an identity registration does.
pub(crate) fn highest_attempt_fee_increase(user_fee_increase: UserFeeIncrease) -> UserFeeIncrease {
    const MAX_BUMPS: UserFeeIncrease = (MAX_ATTEMPTS - 1) as UserFeeIncrease;
    user_fee_increase.saturating_add(MAX_BUMPS)
}

/// The pace of the resume loop, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResumePolicy {
    /// The wait before the first look, and the unit the later waits double
    /// from.
    pub(crate) check_base: u64,
    /// The longest wait between two looks.
    pub(crate) check_max: u64,
    /// The wait before the first send of the same bytes again, and the unit
    /// the later waits double from.
    pub(crate) rebroadcast_base: u64,
    /// The longest wait between two sends.
    pub(crate) rebroadcast_max: u64,
    /// How many times the bytes are sent again before the operation is
    /// stalled.
    pub(crate) max_rebroadcasts: u32,
}

impl ResumePolicy {
    /// What the wallet runs with: looks 15 s apart doubling to 10 minutes,
    /// sends 30 s apart doubling to an hour, twelve sends (about six hours).
    pub(crate) const DEFAULT: Self = Self {
        check_base: 15,
        check_max: 10 * 60,
        rebroadcast_base: 30,
        rebroadcast_max: 60 * 60,
        max_rebroadcasts: 12,
    };

    /// The wait before the next look, after `looks` looks that did not close
    /// the operation.
    pub(crate) fn check_delay(&self, looks: u32) -> u64 {
        backoff(self.check_base, self.check_max, looks)
    }

    /// Whether an operation whose bytes were sent again `rebroadcasts` times
    /// is stalled: the wallet sends them no more.
    pub(crate) fn is_stalled(&self, rebroadcasts: u32) -> bool {
        rebroadcasts >= self.max_rebroadcasts
    }

    /// Whether the bytes of an operation last handed to the network at
    /// `last_attempt_at`, and sent again `rebroadcasts` times since the
    /// first send, are due to be sent again at `now`.
    pub(crate) fn rebroadcast_due(
        &self,
        rebroadcasts: u32,
        last_attempt_at: Option<u64>,
        now: u64,
    ) -> bool {
        if self.is_stalled(rebroadcasts) {
            return false;
        }
        let wait = backoff(self.rebroadcast_base, self.rebroadcast_max, rebroadcasts);
        last_attempt_at.is_none_or(|last| now >= last.saturating_add(wait))
    }
}

/// `base` doubled `steps` times, at most `max`.
fn backoff(base: u64, max: u64, steps: u32) -> u64 {
    1u64.checked_shl(steps)
        .and_then(|factor| base.checked_mul(factor))
        .map_or(max, |wait| wait.min(max))
}

/// When each open operation is next looked at. Kept in memory: a restart
/// looks at every open operation at once.
#[derive(Default)]
pub(crate) struct ResumeSchedule {
    next: Mutex<HashMap<OperationId, NextLook>>,
    /// Whether an operation this schedule has not seen is due at once,
    /// however recently it was sent.
    at_once: bool,
}

#[derive(Clone, Copy)]
struct NextLook {
    /// How many looks did not close the operation.
    looks: u32,
    /// When the next one is due, in seconds since the Unix epoch.
    due_at: u64,
}

impl ResumeSchedule {
    /// A schedule under which every operation is due a look now: for one
    /// look at all of them, outside the loop.
    pub(crate) fn looking_at_once() -> Self {
        Self {
            next: Mutex::default(),
            at_once: true,
        }
    }

    /// Whether the operation is due a look at `now`. One this schedule has
    /// not seen is due once `check_base` has passed since its bytes were
    /// last handed to the network: its sender, if it is still running, is
    /// waiting for the result itself.
    pub(crate) fn is_due(
        &self,
        policy: &ResumePolicy,
        id: OperationId,
        last_attempt_at: Option<u64>,
        now: u64,
    ) -> bool {
        let next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        match next.get(&id) {
            Some(look) => now >= look.due_at,
            None => {
                self.at_once
                    || last_attempt_at
                        .is_none_or(|last| now >= last.saturating_add(policy.check_base))
            }
        }
    }

    /// Note a look at `now` that did not close the operation.
    pub(crate) fn looked(&self, policy: &ResumePolicy, id: OperationId, now: u64) {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let looks = next.get(&id).map_or(0, |look| look.looks);
        next.insert(
            id,
            NextLook {
                looks: looks.saturating_add(1),
                due_at: now.saturating_add(policy.check_delay(looks)),
            },
        );
    }

    /// Forget every operation but `open`: the others are closed or gone.
    pub(crate) fn keep_only(&self, open: &[OperationId]) {
        self.next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, _| open.contains(id));
    }

    /// Forget an operation that is closed or gone.
    pub(crate) fn forget(&self, id: OperationId) {
        self.next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: ResumePolicy = ResumePolicy::DEFAULT;
    const ID: OperationId = OperationId([7; 16]);

    #[test]
    fn should_double_the_wait_between_looks_up_to_its_ceiling() {
        let waits: Vec<u64> = (0..8).map(|looks| POLICY.check_delay(looks)).collect();
        assert_eq!(waits, [15, 30, 60, 120, 240, 480, 600, 600]);
        assert_eq!(POLICY.check_delay(u32::MAX), 600);
    }

    #[test]
    fn should_send_again_only_once_the_doubling_wait_has_passed() {
        assert!(!POLICY.rebroadcast_due(0, Some(1_000), 1_029));
        assert!(POLICY.rebroadcast_due(0, Some(1_000), 1_030));
        assert!(!POLICY.rebroadcast_due(3, Some(1_000), 1_239));
        assert!(POLICY.rebroadcast_due(3, Some(1_000), 1_240));
        // The ceiling: an hour.
        assert!(!POLICY.rebroadcast_due(11, Some(1_000), 4_599));
        assert!(POLICY.rebroadcast_due(11, Some(1_000), 4_600));
    }

    #[test]
    fn should_stop_sending_at_the_limit() {
        assert!(!POLICY.is_stalled(11));
        assert!(POLICY.is_stalled(12));
        assert!(!POLICY.rebroadcast_due(12, Some(0), u64::MAX));
    }

    #[test]
    fn should_look_at_once_after_a_restart_and_leave_a_fresh_send_to_its_sender() {
        let schedule = ResumeSchedule::default();
        // Sent long ago, by an earlier process.
        assert!(schedule.is_due(&POLICY, ID, Some(1_000), 9_000));
        // Sent just now: its sender is waiting for the result.
        assert!(!schedule.is_due(&POLICY, ID, Some(9_000), 9_014));
        assert!(schedule.is_due(&POLICY, ID, Some(9_000), 9_015));
    }

    #[test]
    fn should_space_the_looks_that_do_not_close_an_operation() {
        let schedule = ResumeSchedule::default();
        schedule.looked(&POLICY, ID, 1_000);
        assert!(!schedule.is_due(&POLICY, ID, None, 1_014));
        assert!(schedule.is_due(&POLICY, ID, None, 1_015));
        schedule.looked(&POLICY, ID, 1_015);
        assert!(!schedule.is_due(&POLICY, ID, None, 1_044));
        assert!(schedule.is_due(&POLICY, ID, None, 1_045));
        schedule.forget(ID);
        assert!(schedule.is_due(&POLICY, ID, None, 1_016));
    }
}
