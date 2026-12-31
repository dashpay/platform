use crate::identity::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonSafeFields;
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

/// The rule that frees the shares of an allocation over time, by kind. A share that is not
/// free can be neither transferred nor offered for sale; it earns all the same. A later
/// protocol version adds a kind by appending one, which changes none before it.
#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, DecodeUntrusted)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum FeeShareReleaseRule {
    /// Nothing before a first release, then a part growing evenly with time.
    Gradual(GradualFeeShareRelease),
}

#[cfg(feature = "json-conversion")]
impl JsonSafeFields for FeeShareReleaseRule {}

impl FeeShareReleaseRule {
    /// How many of an allocation's `shares` the rule leaves free at the block time `now`.
    pub fn free_shares(&self, shares: u32, now: TimestampMillis) -> u32 {
        match self {
            FeeShareReleaseRule::Gradual(gradual) => gradual.free_shares(shares, now),
        }
    }

    /// The times the rule names, each with its key in the declaration.
    pub(super) fn times(&self) -> [(&'static str, TimestampMillis); 3] {
        match self {
            FeeShareReleaseRule::Gradual(gradual) => [
                ("start", gradual.start),
                ("firstRelease", gradual.first_release),
                ("end", gradual.end),
            ],
        }
    }

    /// Why the rule is refused, `None` for one that is well formed.
    pub(super) fn validation_error(&self) -> Option<String> {
        match self {
            FeeShareReleaseRule::Gradual(gradual) => gradual.validation_error(),
        }
    }
}

/// A gradual release: none of the allocation's shares is free before `first_release`, and from
/// it the free part is the part of the time from `start` to `end` that has passed. Block
/// times, in milliseconds, with `start <= first_release <= end`, each from
/// `SystemLimits::min_contract_fee_share_time_ms` to
/// `SystemLimits::max_contract_fee_share_time_ms`.
///
/// Four years with a first release after one year frees a quarter on the first anniversary.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(
    Serialize, Deserialize, Encode, Decode, Debug, Clone, Copy, PartialEq, Eq, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradualFeeShareRelease {
    /// The time the release is counted from.
    pub start: TimestampMillis,
    /// The time before which no share is free.
    pub first_release: TimestampMillis,
    /// The time from which every share is free.
    pub end: TimestampMillis,
}

impl GradualFeeShareRelease {
    /// How many of an allocation's `shares` are free at the block time `now`:
    ///
    /// * none before `first_release`;
    /// * all of them from `end`, and from `first_release` when `start == end`, where nothing
    ///   is divided;
    /// * otherwise `shares * (now - start) / (end - start)`, rounded down, in `u128`.
    ///
    /// Never more than `shares`, and it never panics, whatever the three times are: a rule
    /// out of order, which registration refuses, frees nothing before `first_release` and
    /// everything from it.
    pub fn free_shares(&self, shares: u32, now: TimestampMillis) -> u32 {
        if now < self.first_release {
            return 0;
        }
        // The second is a rule out of order: a part of the time from `start` would take back
        // shares already free since `first_release`
        if now >= self.end || self.first_release < self.start {
            return shares;
        }
        // Here `start <= first_release <= now < end`, so both differences exist and the
        // duration is not zero
        let (Some(elapsed), Some(duration)) = (
            now.checked_sub(self.start),
            self.end.checked_sub(self.start),
        ) else {
            return shares;
        };
        if duration == 0 {
            return shares;
        }
        let free = u128::from(shares) * u128::from(elapsed) / u128::from(duration);
        u32::try_from(free).map_or(shares, |free| free.min(shares))
    }

    /// Why the rule is refused, `None` for one whose times are in order:
    /// `start <= first_release <= end`.
    pub(super) fn validation_error(&self) -> Option<String> {
        if self.start <= self.first_release && self.first_release <= self.end {
            return None;
        }
        Some(format!(
            "a gradual release needs start <= firstRelease <= end, got start {}, firstRelease \
             {} and end {}",
            self.start, self.first_release, self.end
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YEAR: TimestampMillis = 365 * 24 * 60 * 60 * 1000;

    fn gradual(
        start: TimestampMillis,
        first_release: TimestampMillis,
        end: TimestampMillis,
    ) -> GradualFeeShareRelease {
        GradualFeeShareRelease {
            start,
            first_release,
            end,
        }
    }

    #[test]
    fn should_free_nothing_before_the_first_release() {
        let release = gradual(1_000, 2_000, 5_000);
        assert_eq!(release.free_shares(1_000_000, 0), 0);
        assert_eq!(release.free_shares(1_000_000, 1_000), 0);
        assert_eq!(release.free_shares(1_000_000, 1_999), 0);
    }

    /// Four years with a first release after one year frees a quarter on the first
    /// anniversary, and everything on the fourth.
    #[test]
    fn should_free_a_quarter_at_the_first_anniversary_of_four_years() {
        let start = 1_798_761_600_000;
        let release = gradual(start, start + YEAR, start + 4 * YEAR);
        assert_eq!(release.free_shares(1_000_000, start + YEAR - 1), 0);
        assert_eq!(release.free_shares(1_000_000, start + YEAR), 250_000);
        assert_eq!(release.free_shares(1_000_000, start + 2 * YEAR), 500_000);
        assert_eq!(
            release.free_shares(1_000_000, start + 4 * YEAR - 1),
            999_999
        );
        assert_eq!(release.free_shares(1_000_000, start + 4 * YEAR), 1_000_000);
        assert_eq!(release.free_shares(1_000_000, u64::MAX), 1_000_000);
    }

    #[test]
    fn should_round_the_free_part_down() {
        let release = gradual(0, 0, 3);
        assert_eq!(release.free_shares(10, 0), 0);
        assert_eq!(release.free_shares(10, 1), 3);
        assert_eq!(release.free_shares(10, 2), 6);
        assert_eq!(release.free_shares(10, 3), 10);
        // One share is free only at the end
        assert_eq!(release.free_shares(1, 2), 0);
        assert_eq!(release.free_shares(1, 3), 1);
    }

    /// When the start is the end nothing is divided: everything is free at the first release,
    /// which is that same time, and nothing before it.
    #[test]
    fn should_free_everything_at_the_first_release_when_the_start_is_the_end() {
        let release = gradual(5_000, 5_000, 5_000);
        assert_eq!(release.free_shares(1_000_000, 4_999), 0);
        assert_eq!(release.free_shares(1_000_000, 5_000), 1_000_000);
        assert_eq!(release.free_shares(1_000_000, 5_001), 1_000_000);
        let at_zero = gradual(0, 0, 0);
        assert_eq!(at_zero.free_shares(u32::MAX, 0), u32::MAX);
    }

    /// The first release may be the end: nothing until then, everything from it.
    #[test]
    fn should_free_everything_at_once_when_the_first_release_is_the_end() {
        let release = gradual(0, 4_000, 4_000);
        assert_eq!(release.free_shares(1_000, 3_999), 0);
        assert_eq!(release.free_shares(1_000, 4_000), 1_000);
    }

    /// The largest values: `u32::MAX` shares over the whole range of times. The product is
    /// taken in `u128`, so it neither wraps nor panics.
    #[test]
    fn should_free_the_right_part_at_the_largest_values() {
        let release = gradual(0, 0, u64::MAX);
        assert_eq!(release.free_shares(u32::MAX, 0), 0);
        assert_eq!(release.free_shares(u32::MAX, u64::MAX - 1), u32::MAX - 1);
        assert_eq!(release.free_shares(u32::MAX, u64::MAX), u32::MAX);
        // Half of the time, rounded down
        assert_eq!(release.free_shares(u32::MAX, u64::MAX / 2), u32::MAX / 2);
        let late = gradual(u64::MAX - 1, u64::MAX - 1, u64::MAX);
        assert_eq!(late.free_shares(u32::MAX, u64::MAX - 2), 0);
        assert_eq!(late.free_shares(u32::MAX, u64::MAX - 1), 0);
        assert_eq!(late.free_shares(u32::MAX, u64::MAX), u32::MAX);
    }

    /// The free part never shrinks as time passes and never exceeds the allocation.
    #[test]
    fn should_never_free_less_as_time_passes() {
        let release = gradual(10, 25, 97);
        let mut previous = 0;
        for now in 0..=120 {
            let free = release.free_shares(1_000_003, now);
            assert!(free >= previous, "at {now}");
            assert!(free <= 1_000_003, "at {now}");
            previous = free;
        }
        assert_eq!(previous, 1_000_003);
    }

    /// A rule out of order is refused at registration. Asked all the same, it frees nothing
    /// before its first release and everything from it, and never panics.
    #[test]
    fn should_not_panic_on_a_rule_out_of_order() {
        for release in [
            gradual(10, 5, 20),
            gradual(30, 5, 20),
            gradual(10, 25, 20),
            gradual(u64::MAX, 0, 0),
            gradual(u64::MAX, 0, u64::MAX - 1),
        ] {
            for now in [0, 4, 5, 6, 12, 19, 20, 21, 25, 30, u64::MAX] {
                let expected = if now < release.first_release {
                    0
                } else {
                    1_000
                };
                assert_eq!(
                    release.free_shares(1_000, now),
                    expected,
                    "{release:?} at {now}"
                );
            }
        }
    }

    #[test]
    fn should_refuse_times_out_of_order() {
        assert!(gradual(1, 2, 3).validation_error().is_none());
        assert!(gradual(2, 2, 2).validation_error().is_none());
        assert!(gradual(1, 1, 3).validation_error().is_none());
        assert!(gradual(1, 3, 3).validation_error().is_none());
        for release in [gradual(2, 1, 3), gradual(1, 3, 2), gradual(3, 2, 1)] {
            let rule = FeeShareReleaseRule::Gradual(release);
            let reason = rule.validation_error().expect("the order is refused");
            assert!(reason.contains("start <= firstRelease <= end"), "{reason}");
        }
    }
}
