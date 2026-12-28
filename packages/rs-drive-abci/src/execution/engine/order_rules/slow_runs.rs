use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Less than this is not worth a line.
const LEAST: Duration = Duration::from_millis(20);
/// How long there is no other line after one.
const BETWEEN_LINES: Duration = Duration::from_secs(60);
/// The name of a batch tells the kind of each member, and there can be many.
const LONGEST_NAME: usize = 80;

/// Tells in the log which transitions run much longer than a block counts for them. The count follows
/// from a list that is kept by hand, and this shows what is missing there.
///
/// How long something takes depends on the node. So nothing of this may reach what a block does, and
/// there is no way to ask for it.
#[derive(Debug, Default)]
pub(crate) struct SlowRuns(Mutex<Lines>);

#[derive(Debug, Default)]
struct Lines {
    last: Option<Instant>,
    /// How many had no line of their own since the last one.
    unsaid: u64,
    /// The one of them that took the most times as long as it counts, in hundredths.
    most_unsaid: u64,
}

impl SlowRuns {
    /// Writes a line if a transition took more than twice as long as it counts. Waiting for Dash Core is
    /// part of the time.
    pub(crate) fn note(&self, name: &str, counted_us: u64, took: Duration) {
        if let Some((unsaid, most_unsaid)) = self.line(counted_us, took, Instant::now()) {
            let name: String = name.chars().take(LONGEST_NAME).collect();
            tracing::warn!(
                name,
                counted_us,
                took_us = took.as_micros() as u64,
                unsaid,
                most_unsaid_percent = most_unsaid,
                "a transition took more than twice as long as it counts"
            );
        }
    }

    /// Whether there is a line now, how many had none before it, and what the worst of them took in
    /// hundredths of its count.
    fn line(&self, counted_us: u64, took: Duration, now: Instant) -> Option<(u64, u64)> {
        if took <= LEAST || took <= Duration::from_micros(counted_us.saturating_mul(2)) {
            return None;
        }
        let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.last.is_some_and(|last| now < last + BETWEEN_LINES) {
            let share = took.as_micros() as u64 * 100 / counted_us.max(1);
            lines.unsaid = lines.unsaid.saturating_add(1);
            lines.most_unsaid = lines.most_unsaid.max(share);
            return None;
        }
        lines.last = Some(now);
        let unsaid = std::mem::take(&mut lines.unsaid);
        Some((unsaid, std::mem::take(&mut lines.most_unsaid)))
    }

    #[cfg(test)]
    pub(crate) fn has_written(&self) -> bool {
        self.0.lock().unwrap().last.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_write_one_line_a_minute_about_what_takes_twice_its_count() {
        let runs = SlowRuns::default();
        let start = Instant::now();
        let line = |counted_ms: u64, took_ms, after| {
            let took = Duration::from_millis(took_ms);
            runs.line(counted_ms * 1_000, took, start + Duration::from_secs(after))
        };
        assert_eq!(line(1, 20, 0), None);
        assert_eq!(line(30, 60, 0), None);
        assert_eq!(line(30, 61, 0), Some((0, 0)));
        assert_eq!(line(1, 21, 1), None);
        assert_eq!(line(1, 500, 59), None);
        assert_eq!(line(1, 21, 60), Some((2, 50_000)));
        assert_eq!(line(1, 21, 120), Some((0, 0)));
    }
}
