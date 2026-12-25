//! Amounts, block times and durations as text, for messages a person reads.
//!
//! The text is English and the times are UTC. A client that has the value itself formats it for
//! its own locale instead.

use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::TimestampMillis;

const CREDITS_PER_DASH: Credits = 100_000_000 * CREDITS_PER_DUFF;

/// `credits` in DASH, exact to the credit: `1_050_000_000_000` is `10.5 DASH`.
pub fn dash_text(credits: Credits) -> String {
    let whole = credits / CREDITS_PER_DASH;
    match credits % CREDITS_PER_DASH {
        0 => format!("{whole} DASH"),
        fraction => {
            let digits = format!("{fraction:011}");
            format!("{whole}.{} DASH", digits.trim_end_matches('0'))
        }
    }
}

/// `time` to the second: `2027-01-15 08:00:00 UTC`. A time too late for a calendar date, which a
/// key's expiry may be, is given in milliseconds.
pub fn utc_text(time: TimestampMillis) -> String {
    formatted(time, "%Y-%m-%d %H:%M:%S UTC")
}

/// Two times a message compares, each as [`utc_text`] gives it. Different times within the same
/// second are given with their milliseconds, so that they never read as the same time.
pub fn utc_text_pair(first: TimestampMillis, second: TimestampMillis) -> (String, String) {
    let texts = (utc_text(first), utc_text(second));
    if first == second || texts.0 != texts.1 {
        return texts;
    }
    let with_millis = "%Y-%m-%d %H:%M:%S%.3f UTC";
    (
        formatted(first, with_millis),
        formatted(second, with_millis),
    )
}

fn formatted(time: TimestampMillis, format: &str) -> String {
    i64::try_from(time)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|date| date.format(format).to_string())
        .unwrap_or_else(|| format!("{time} ms after 1970"))
}

/// `millis` in the largest unit it is a whole number of: `1_209_600_000` is `14 days`.
pub fn duration_text(millis: u64) -> String {
    let (length, unit) = [
        (86_400_000, "day"),
        (3_600_000, "hour"),
        (60_000, "minute"),
        (1_000, "second"),
    ]
    .into_iter()
    .find(|(length, _)| millis >= *length && millis.is_multiple_of(*length))
    .unwrap_or((1, "millisecond"));
    let count = millis / length;
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_give_credits_in_dash_to_the_credit() {
        for (credits, text) in [
            (0, "0 DASH"),
            (1, "0.00000000001 DASH"),
            (1_000_000_000_000, "10 DASH"),
            (1_050_000_000_000, "10.5 DASH"),
            (1_000_000_000_001, "10.00000000001 DASH"),
            (u64::MAX, "184467440.73709551615 DASH"),
        ] {
            assert_eq!(dash_text(credits), text);
        }
    }

    #[test]
    fn should_give_a_time_as_a_utc_date_or_in_milliseconds_past_any_date() {
        for (time, text) in [
            (0, "1970-01-01 00:00:00 UTC"),
            (1_800_000_000_999, "2027-01-15 08:00:00 UTC"),
            (u64::MAX, "18446744073709551615 ms after 1970"),
            (i64::MAX as u64, "9223372036854775807 ms after 1970"),
        ] {
            assert_eq!(utc_text(time), text);
        }
    }

    #[test]
    fn should_give_two_times_of_one_second_with_their_milliseconds() {
        let second = 1_800_000_000_000;
        for (first, other, texts) in [
            (
                second,
                second + 999,
                ["2027-01-15 08:00:00.000 UTC", "2027-01-15 08:00:00.999 UTC"],
            ),
            (
                second + 999,
                second + 1_000,
                ["2027-01-15 08:00:00 UTC", "2027-01-15 08:00:01 UTC"],
            ),
            (
                second + 5,
                second + 5,
                ["2027-01-15 08:00:00 UTC", "2027-01-15 08:00:00 UTC"],
            ),
        ] {
            let (first, other) = utc_text_pair(first, other);
            assert_eq!([first, other], texts);
        }
    }

    #[test]
    fn should_give_a_duration_in_its_largest_whole_unit() {
        for (millis, text) in [
            (1_209_600_000, "14 days"),
            (86_400_000, "1 day"),
            (129_600_000, "36 hours"),
            (60_000, "1 minute"),
            (1_500, "1500 milliseconds"),
            (0, "0 milliseconds"),
        ] {
            assert_eq!(duration_text(millis), text);
        }
    }
}
