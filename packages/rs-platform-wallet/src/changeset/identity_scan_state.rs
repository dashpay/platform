//! Verdict of the last gap-limit identity scan — what it probed, what it
//! could not answer, and how a later scan's verdict folds over it.

/// Whether the last gap-limit identity scan for this wallet answered every
/// index it probed.
///
/// A scan has three endings, and only two of them are visible in what it
/// returns. It can find identities, it can prove there are none, or it can
/// find *some* while one of its probes goes unanswered — and that third
/// ending returns `Ok` with the identities it did find, because discarding
/// them would be worse. `ScanTally::is_trustworthy` is
/// `identities_seen > 0 || failed_probes == 0`, so a scan that saw index 0
/// and got no answer at index 1 is reported as a success.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityScanStateEntry {
    /// Every index the scan probed was answered, and nothing an earlier scan
    /// left unanswered is still outstanding. Only a `true` here may let a
    /// later launch skip discovery.
    pub complete: bool,
    /// The lowest index the scan probed. Together with
    /// [`Self::probed_through`] this is the scan's coverage — what it is
    /// entitled to have an opinion about, and the reason a suffix scan cannot
    /// clear a gap below where it started.
    pub probed_from: u32,
    /// One past the highest index the scan probed.
    pub probed_through: u32,
    /// Indices whose probe never got an answer, ascending — this scan's own,
    /// plus any an earlier scan left that this one did not cover. Empty for a
    /// scan that was cut off before it could fail anything.
    pub failed_indices: Vec<u32>,
    /// A scan ended without naming where its gap was, and nothing has covered
    /// that region since.
    ///
    /// A scan abandoned mid-await answered no index and failed none, so
    /// [`Self::failed_indices`] cannot speak for it: what it never reached has
    /// no name. Only a scan that starts at index 0 and answers everything it
    /// probed covers a region nobody can point at, so the fact rides the state
    /// until one does.
    pub unlocated_gap: bool,
}

impl IdentityScanStateEntry {
    /// A scan that answered every index in `probed_from..probed_through`.
    pub fn completed(probed_from: u32, probed_through: u32) -> Self {
        Self {
            complete: true,
            probed_from,
            probed_through,
            failed_indices: Vec::new(),
            unlocated_gap: false,
        }
    }

    /// A scan that left at least one index unanswered, or was abandoned
    /// before it could finish.
    pub fn incomplete(probed_from: u32, probed_through: u32, failed_indices: Vec<u32>) -> Self {
        Self {
            complete: false,
            unlocated_gap: failed_indices.is_empty(),
            probed_from,
            probed_through,
            failed_indices,
        }
    }

    /// Fold this scan's verdict over `previous`, the one already on record.
    ///
    /// A scan answers the range it walked and nothing else, so an index
    /// `previous` recorded as unanswered is still unanswered unless this scan
    /// covered it. Replacing the verdict outright is what let a clean suffix
    /// scan erase a gap it never probed: discovery resumes one past the
    /// highest registered identity by default, so a wallet with identities at
    /// 0 and 2 and no answer at 1 resumes at 3, answers everything from there
    /// cleanly, and publishes `complete` — after which the warm-launch
    /// shortcut reports a settled identity set while the identity at index 1
    /// and all of its contacts stay missing. That is the same
    /// Ready-over-an-unprobed-gap failure the verdict exists to prevent,
    /// reached from the other side.
    pub fn superseding(mut self, previous: &Self) -> Self {
        let covered = self.probed_from..self.probed_through;
        for index in &previous.failed_indices {
            if !covered.contains(index) && !self.failed_indices.contains(index) {
                self.failed_indices.push(*index);
            }
        }
        self.failed_indices.sort_unstable();

        let supersedes_unlocated_gap = self.complete && self.probed_from == 0;
        self.unlocated_gap =
            self.unlocated_gap || (previous.unlocated_gap && !supersedes_unlocated_gap);

        self.complete = self.complete && self.failed_indices.is_empty() && !self.unlocated_gap;
        self
    }
}
