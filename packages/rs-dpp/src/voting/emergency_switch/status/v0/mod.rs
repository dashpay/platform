use crate::prelude::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Version 0 of an emergency switch's status.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct EmergencySwitchStatusV0 {
    /// The evonodes that were not banned and had the switch flipped when it was last advanced.
    pub flipped_evonodes: u32,
    /// The evonodes that were not banned when the switch was last advanced.
    pub total_evonodes: u32,
    /// How many of the pause tiers have fired: the first ones, since tiers fire in rising
    /// order of their share.
    pub pause_tiers_fired: u8,
    /// The block time the current or last pause ends at.
    pub paused_until_ms: Option<TimestampMillis>,
    /// The time of the block that turned the feature off.
    pub off_since_ms: Option<TimestampMillis>,
}

/// Whether `flipped` of `total` is at least `numerator / denominator`. Nothing is reached with
/// no evonode to count: without that, an empty list would reach every share.
fn share_reached(
    flipped: u32,
    total: u32,
    numerator: u32,
    denominator: u32,
) -> Result<bool, ProtocolError> {
    if denominator == 0 {
        return Err(ProtocolError::CorruptedCodeExecution(
            "an emergency switch share has a denominator of zero".to_string(),
        ));
    }
    if total == 0 {
        return Ok(false);
    }
    // Two u32 factors: the products fit in a u64.
    Ok(flipped as u64 * denominator as u64 >= total as u64 * numerator as u64)
}

/// A number of pause tiers as the status stores it. A table of more tiers than the status can
/// count is a mistake in the version tables, reported as one and never truncated.
fn tier_count(count: usize) -> Result<u8, ProtocolError> {
    u8::try_from(count).map_err(|_| {
        ProtocolError::CorruptedCodeExecution(
            "an emergency switch has more pause tiers than its status can count".to_string(),
        )
    })
}

impl EmergencySwitchStatusV0 {
    /// Version 0 of [`EmergencySwitchStatus::advance`](super::EmergencySwitchStatus::advance).
    pub(super) fn advance_v0(
        &self,
        flipped_evonodes: u32,
        total_evonodes: u32,
        block_time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let limits = &platform_version.system_limits;
        // Off is latched: the status that turned the feature off is the record of it.
        if self.off_since_ms.is_some() {
            return Ok(self.clone());
        }
        let mut next = EmergencySwitchStatusV0 {
            flipped_evonodes,
            total_evonodes,
            ..self.clone()
        };
        let tiers = &limits.emergency_switch_pause_tiers;
        if share_reached(
            flipped_evonodes,
            total_evonodes,
            limits.emergency_switch_off_share_numerator,
            limits.emergency_switch_off_share_denominator,
        )? {
            next.off_since_ms = Some(block_time_ms);
            // Every pause is spent with it: off is past all of them.
            next.pause_tiers_fired = tier_count(tiers.len())?;
            return Ok(next);
        }
        for (index, tier) in tiers
            .iter()
            .enumerate()
            .skip(self.pause_tiers_fired as usize)
        {
            // The tiers are in rising order of their share: the first one not reached ends it.
            if !share_reached(
                flipped_evonodes,
                total_evonodes,
                tier.share_numerator,
                tier.share_denominator,
            )? {
                break;
            }
            let pause_end = block_time_ms.checked_add(tier.pause_duration_ms).ok_or(
                ProtocolError::Overflow("the end of an emergency switch pause overflows"),
            )?;
            next.pause_tiers_fired = tier_count(index + 1)?;
            // A pause is never shortened: a short tier firing during a long pause leaves it.
            next.paused_until_ms = Some(
                next.paused_until_ms
                    .map_or(pause_end, |paused_until_ms| paused_until_ms.max(pause_end)),
            );
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use crate::voting::emergency_switch::EmergencySwitchStatus;
    use platform_version::version::PlatformVersion;

    const HOUR_MS: u64 = 60 * 60 * 1000;
    const DAY_MS: u64 = 24 * HOUR_MS;
    const NOW: u64 = 1_800_000_000_000;

    fn advance(
        status: &EmergencySwitchStatus,
        flipped: u32,
        total: u32,
        time_ms: u64,
    ) -> EmergencySwitchStatus {
        status
            .advance(flipped, total, time_ms, PlatformVersion::latest())
            .expect("advances")
    }

    #[test]
    fn should_change_nothing_but_the_counts_below_a_quarter() {
        let status = advance(&EmergencySwitchStatus::default(), 24, 100, NOW);
        assert_eq!(status.flipped_evonodes(), 24);
        assert_eq!(status.total_evonodes(), 100);
        assert_eq!(status.pause_tiers_fired(), 0);
        assert_eq!(status.paused_until_ms(), None);
        assert!(!status.blocks_at(NOW));
    }

    #[test]
    fn should_pause_for_an_hour_at_a_quarter() {
        let status = advance(&EmergencySwitchStatus::default(), 25, 100, NOW);
        assert_eq!(status.pause_tiers_fired(), 1);
        assert_eq!(status.paused_until_ms(), Some(NOW + HOUR_MS));
        assert!(status.blocks_at(NOW));
        assert!(status.blocks_at(NOW + HOUR_MS - 1));
        assert!(!status.blocks_at(NOW + HOUR_MS));
        assert!(!status.is_off());
    }

    #[test]
    fn should_pause_for_six_hours_at_a_half_and_ten_days_at_two_thirds() {
        let quarter = advance(&EmergencySwitchStatus::default(), 25, 100, NOW);
        let half = advance(&quarter, 50, 100, NOW + 1);
        assert_eq!(half.pause_tiers_fired(), 2);
        assert_eq!(half.paused_until_ms(), Some(NOW + 1 + 6 * HOUR_MS));
        // 66 of 100 is under two thirds, 67 is over, and 2 of 3 is exactly it.
        let under = advance(&half, 66, 100, NOW + 2);
        assert_eq!(under.pause_tiers_fired(), 2);
        let two_thirds = advance(&half, 67, 100, NOW + 2);
        assert_eq!(two_thirds.pause_tiers_fired(), 3);
        assert_eq!(two_thirds.paused_until_ms(), Some(NOW + 2 + 10 * DAY_MS));
        let exact = advance(&EmergencySwitchStatus::default(), 2, 3, NOW);
        assert_eq!(exact.pause_tiers_fired(), 3);
    }

    #[test]
    fn should_never_fire_a_pause_tier_twice() {
        let quarter = advance(&EmergencySwitchStatus::default(), 25, 100, NOW);
        let withdrawn = advance(&quarter, 0, 100, NOW + 2 * HOUR_MS);
        assert!(!withdrawn.blocks_at(NOW + 2 * HOUR_MS));
        // The same share again, long after the first pause ended: nothing fires.
        let again = advance(&withdrawn, 25, 100, NOW + 3 * HOUR_MS);
        assert_eq!(again.pause_tiers_fired(), 1);
        assert_eq!(again.paused_until_ms(), Some(NOW + HOUR_MS));
        assert!(!again.blocks_at(NOW + 3 * HOUR_MS));
        // The next tier is still there to fire.
        let half = advance(&again, 50, 100, NOW + 4 * HOUR_MS);
        assert_eq!(half.pause_tiers_fired(), 2);
        assert!(half.blocks_at(NOW + 4 * HOUR_MS));
    }

    #[test]
    fn should_spend_every_tier_jumped_over_and_apply_the_longest_pause() {
        let status = advance(&EmergencySwitchStatus::default(), 70, 100, NOW);
        assert_eq!(status.pause_tiers_fired(), 3);
        assert_eq!(status.paused_until_ms(), Some(NOW + 10 * DAY_MS));
        let later = advance(&status, 30, 100, NOW + 11 * DAY_MS);
        assert_eq!(later.pause_tiers_fired(), 3);
        assert!(!later.blocks_at(NOW + 11 * DAY_MS));
    }

    #[test]
    fn should_not_shorten_a_running_pause() {
        // Ten days from a jump to two thirds would be shortened by nothing: no tier is left.
        // A six hour pause that an earlier, longer end outlasts keeps the longer end.
        let mut status = EmergencySwitchStatus::default();
        let EmergencySwitchStatus::V0(v0) = &mut status;
        v0.pause_tiers_fired = 1;
        v0.paused_until_ms = Some(NOW + 7 * HOUR_MS);
        let half = advance(&status, 50, 100, NOW);
        assert_eq!(half.pause_tiers_fired(), 2);
        assert_eq!(half.paused_until_ms(), Some(NOW + 7 * HOUR_MS));
    }

    #[test]
    fn should_turn_off_at_three_quarters_and_stay_off() {
        let under = advance(&EmergencySwitchStatus::default(), 74, 100, NOW);
        assert!(!under.is_off());
        let off = advance(&under, 75, 100, NOW + 5);
        assert!(off.is_off());
        assert_eq!(off.off_since_ms(), Some(NOW + 5));
        assert_eq!(off.pause_tiers_fired(), 3);
        assert!(off.blocks_at(NOW + 1000 * DAY_MS));
        // Every flip withdrawn: nothing changes, the counts included.
        let after = advance(&off, 0, 100, NOW + 20 * DAY_MS);
        assert_eq!(after, off);
        assert!(after.blocks_at(NOW + 20 * DAY_MS));
    }

    #[test]
    fn should_reach_a_share_when_the_list_shrinks() {
        let status = advance(&EmergencySwitchStatus::default(), 24, 100, NOW);
        assert_eq!(status.pause_tiers_fired(), 0);
        let shrunk = advance(&status, 24, 96, NOW + 1);
        assert_eq!(shrunk.pause_tiers_fired(), 1);
    }

    #[test]
    fn should_reach_nothing_with_no_evonode() {
        let status = advance(&EmergencySwitchStatus::default(), 0, 0, NOW);
        assert_eq!(status, EmergencySwitchStatus::default());
    }

    #[test]
    fn should_not_advance_before_the_switches_exist() {
        let before = PlatformVersion::get(15).expect("protocol version 15 exists");
        assert!(EmergencySwitchStatus::default()
            .advance(1, 1, NOW, before)
            .is_err());
    }

    #[test]
    fn should_report_a_pause_end_past_the_end_of_time_as_an_error() {
        assert!(EmergencySwitchStatus::default()
            .advance(1, 4, u64::MAX, PlatformVersion::latest())
            .is_err());
    }
}
