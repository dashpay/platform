//! The mempool priority check tx gives a transaction, in either of its forms.

use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

/// Scale factor applied to `user_fee_increase / transaction length` when computing mempool
/// priority. Normalizing by serialized byte length prevents large transitions from outbidding
/// compact transactions cheaply, while keeping `user_fee_increase == 0` at priority `0` (FIFO)
/// across both `FirstTimeCheck` and `Recheck`.
pub(super) const PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE: u64 = 1_000_000;

/// The highest priority a fee increase gives.
const MAX_PRIORITY: u64 = u32::MAX as u64;

/// Above every priority a fee increase gives, so a transition asking for random values comes after
/// all others, whatever it pays, and its fee increase orders it among its own kind only.
///
/// A block takes only so many of them (`SystemLimits::max_random_draw_work_per_block`), and those
/// a proposer keeps for later stay in the mempool, which fills the next block by priority up to its
/// gas limit: ahead of the others they would take the block from them without using it. The price
/// is that they wait for as long as other transitions fill the blocks.
const PRIORITY_REDUCTION_OF_RANDOM_DRAWS: i64 = MAX_PRIORITY as i64 + 1;

/// The priority `user_fee_increase` gives a transaction of `length` bytes.
pub(super) fn priority_of(user_fee_increase: UserFeeIncrease, length: usize) -> i64 {
    let increase = u64::from(user_fee_increase) * PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE;
    (increase / (length as u64).max(1)).min(MAX_PRIORITY) as i64
}

impl<C> Platform<C> {
    /// What to take from the priority of `state_transition` for the random values it asks for:
    /// nothing if it asks for none, as every one before protocol version 17.
    pub(super) fn priority_reduction_of(
        &self,
        state_transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<i64, Error> {
        if platform_version
            .system_limits
            .max_random_draw_work_per_block
            .is_none()
        {
            return Ok(0);
        }
        let draws = self.random_draws_of(state_transition, None, platform_version)?;
        Ok(if draws.work == 0 {
            0
        } else {
            PRIORITY_REDUCTION_OF_RANDOM_DRAWS
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the length and the fee increase, whose extremes these are.
    #[test]
    fn should_put_every_random_draw_behind_every_other_transition() {
        let of_a_draw = |increase, length| {
            priority_of(increase, length)
                .checked_sub(PRIORITY_REDUCTION_OF_RANDOM_DRAWS)
                .expect("far from the end of the range")
        };
        assert_eq!(priority_of(0, 1), 0, "no other transition is below this");
        assert_eq!(priority_of(0, usize::MAX), 0);
        for length in [0, 1, 223, 65_535, usize::MAX] {
            assert!(priority_of(UserFeeIncrease::MAX, length) <= i64::from(u32::MAX));
            assert!(of_a_draw(UserFeeIncrease::MAX, length) < 0);
        }
        assert_eq!(priority_of(UserFeeIncrease::MAX, 1), i64::from(u32::MAX));
        assert_eq!(
            of_a_draw(UserFeeIncrease::MAX, 1),
            -1,
            "the first of the draws"
        );
        assert_eq!(of_a_draw(0, 1), -(1 << 32), "the last of them");
        // Among themselves they keep the order their fee increase gives by byte
        assert!(of_a_draw(2, 223) > of_a_draw(1, 223));
        assert!(of_a_draw(1, 223) > of_a_draw(1, 224));
        assert!(of_a_draw(1, 224) > of_a_draw(0, 1));
    }
}
