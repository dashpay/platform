use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_consensus::machine::Witnessed;
use platform_consensus::witness_size;

use crate::pool::encoded_size;

/// A transaction that waits for a block.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// The transaction with its witness.
    pub offered: Arc<Witnessed>,
    /// The gas it wants.
    pub gas: i64,
    /// Whether it may have the place that each order keeps for one that nobody might pay for.
    pub may_have_place: bool,
    /// Whether only a few orders have room for it. The first of these has waited longest.
    pub is_for_few: bool,
}

/// The room that is left in a new block, and the time to fill it.
#[derive(Debug, Clone)]
pub struct Space {
    max_bytes: i64,
    max_gas: i64,
    max_witness_bytes: i64,
    bytes: i64,
    gas: i64,
    witness_bytes: i64,
    has_witnesses: bool,
    /// How many transactions there is room for.
    count: usize,
    until: Option<Instant>,
    /// The time there was in all.
    time: Duration,
    is_full: bool,
}

impl Space {
    /// Room for so many bytes and so much gas, which are without a limit when negative.
    pub(crate) fn new(max_bytes: i64, max_gas: i64, max_witness_bytes: i64) -> Self {
        Self {
            max_bytes,
            max_gas,
            max_witness_bytes,
            bytes: 0,
            gas: 0,
            witness_bytes: 0,
            has_witnesses: false,
            count: usize::MAX,
            until: None,
            time: Duration::ZERO,
            is_full: false,
        }
    }

    /// The same for no more than so many transactions.
    pub(crate) fn for_at_most(self, count: usize) -> Self {
        Self {
            is_full: self.is_full || count == 0,
            count,
            ..self
        }
    }

    /// The same for no longer than this.
    pub(crate) fn within(self, time: Duration) -> Self {
        Self {
            until: Some(Instant::now() + time),
            time,
            ..self
        }
    }

    /// Takes the room for a transaction, if there is enough.
    pub fn take(&mut self, candidate: &Candidate) -> bool {
        let Witnessed {
            transaction,
            witness,
        } = candidate.offered.as_ref();
        // One witness can take all the room, so what does not fit makes way for the next. Once
        // there is one, those that have none take room as well.
        let witness_bytes = self.witness_bytes + witness_size(witness);
        let has_witnesses = self.has_witnesses || !witness.is_empty();
        if self.is_full || has_witnesses && witness_bytes > self.max_witness_bytes {
            return false;
        }
        let bytes = self.bytes.saturating_add(encoded_size(transaction));
        let gas = self.gas.saturating_add(candidate.gas);
        let is_over = |used, max| max >= 0 && used > max;
        if is_over(bytes, self.max_bytes) || is_over(gas, self.max_gas) {
            self.is_full = true;
            return false;
        }
        (self.bytes, self.gas) = (bytes, gas);
        (self.witness_bytes, self.has_witnesses) = (witness_bytes, has_witnesses);
        self.count -= 1;
        self.is_full = self.count == 0;
        true
    }

    /// How many transactions there is still room for.
    pub fn count_left(&self) -> usize {
        self.count
    }

    /// Whether to look at no more transactions: something did not fit, or the time is over.
    pub fn is_over(&self) -> bool {
        self.is_full || self.until.is_some_and(|until| Instant::now() >= until)
    }

    /// Whether a quarter of the time is over.
    pub fn is_quarter_over(&self) -> bool {
        self.has_left_at_most(self.time * 3 / 4)
    }

    /// Whether four fifths of the time are over.
    pub fn is_late(&self) -> bool {
        self.has_left_at_most(self.time / 5)
    }

    fn has_left_at_most(&self, time: Duration) -> bool {
        let left = |until: Instant| until.saturating_duration_since(Instant::now());
        self.until.is_some_and(|until| left(until) <= time)
    }
}
