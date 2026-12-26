//! Whether an identity's contact requests through key exchanges are read, which decides what goes to
//! a contact next.
//!
//! Nothing here says "read" and has to be taken back. It holds heights that never move back, and
//! what is still open:
//!
//! - `covered`: everything appended up to this block is processed.
//! - `owed`: the block `covered` has to reach. A read that sees something and leaves it raises it to
//!   that block, in the locked update that keeps the page. Every proof at that block or above
//!   contains what was left, so a node behind it cannot close it.
//! - Every request the book keeps is open until tracking has dealt with it: tracked it, or found that
//!   a later one of the same two takes its place, or that the identity did not write it, or that it
//!   is no request.
//!
//! So a read dropped at any point leaves open what it saved and did not finish, and a start, which has
//! none of this, counts as nothing read.
//!
//! [`KeyExchangeRequestsRead::left`] is the one way to read it, and `requests_read_with`
//! (`network::private_contact_requests_v2`) the one place that decides by it, for every gate and every
//! answer about what can be sent. The fields are private to this module, so that no other code can
//! decide by one of them alone.

use std::collections::{BTreeMap, BTreeSet};

/// What a read covers or leaves something of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadOf {
    /// The identity's exchanges, in all of its buckets.
    Exchanges,
    /// The requests in one bucket of DashPay's store.
    Requests(u16),
}

/// What a page tells of how far something is read, noted in the update that keeps the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadNote {
    /// [`KeyExchangeRequestsRead::cover`].
    Covers(ReadOf, u64),
    /// [`KeyExchangeRequestsRead::owe`].
    Owes(ReadOf, u64),
}

/// Something open: not read, or not tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OpenRequests {
    /// Exchanges not read to where they have to be.
    Exchanges,
    /// A bucket of requests not read to where it has to be.
    Bucket(u16),
    /// A kept request of this bucket that tracking has not dealt with.
    Untracked(u16),
}

impl OpenRequests {
    /// What is open, without the bucket.
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Exchanges => "exchanges not read",
            Self::Bucket(_) => "requests not read",
            Self::Untracked(_) => "requests not tracked",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ReadTo {
    covered: Option<u64>,
    owed: u64,
}

impl ReadTo {
    /// The block it is covered to, `at_least` that one. `None` while something is owed.
    fn height(&self, at_least: u64) -> Option<u64> {
        self.covered
            .filter(|covered| *covered >= self.owed.max(at_least))
    }
}

/// See the module. In memory only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KeyExchangeRequestsRead {
    exchanges: ReadTo,
    buckets: BTreeMap<u16, ReadTo>,
    /// The hashes of the entries tracking has dealt with.
    dealt_with: BTreeSet<[u8; 32]>,
}

impl KeyExchangeRequestsRead {
    fn read_to(&mut self, of: ReadOf) -> &mut ReadTo {
        match of {
            ReadOf::Exchanges => &mut self.exchanges,
            ReadOf::Requests(bucket) => self.buckets.entry(bucket).or_default(),
        }
    }

    pub(crate) fn note(&mut self, note: ReadNote) {
        match note {
            ReadNote::Covers(of, height) => self.cover(of, height),
            ReadNote::Owes(of, height) => self.owe(of, height),
        }
    }

    /// Everything appended up to the block `height` is processed.
    pub(crate) fn cover(&mut self, of: ReadOf, height: u64) {
        let read_to = self.read_to(of);
        read_to.covered = read_to.covered.max(Some(height));
    }

    /// A read saw something in the block `height` or before that it leaves.
    pub(crate) fn owe(&mut self, of: ReadOf, height: u64) {
        let read_to = self.read_to(of);
        read_to.owed = read_to.owed.max(height);
    }

    /// Tracking has dealt with the entry of this hash.
    pub(crate) fn deal_with(&mut self, entry: [u8; 32]) {
        self.dealt_with.insert(entry);
    }

    /// Tracking failed on the entry of this hash, whatever it did with it before: what goes with the
    /// request may have changed since, as for a sender who was ignored.
    pub(crate) fn reopen(&mut self, entry: &[u8; 32]) {
        self.dealt_with.remove(entry);
    }

    /// What is open of the requests under some exchanges, and the block they are read to where nothing
    /// is. `buckets` are the buckets of those exchanges, each with the block of the latest exchange in
    /// it: one covered to before an exchange was there may miss a request under it. `entries` are the
    /// kept requests under them, each with its bucket and its hash.
    pub(crate) fn left(
        &self,
        buckets: &BTreeMap<u16, u64>,
        entries: impl IntoIterator<Item = (u16, [u8; 32])>,
    ) -> Result<u64, BTreeSet<OpenRequests>> {
        let mut open = BTreeSet::new();
        let mut height = u64::MAX;
        match self.exchanges.height(0) {
            Some(read_to) => height = height.min(read_to),
            None => {
                open.insert(OpenRequests::Exchanges);
            }
        }
        for (bucket, exchange_at) in buckets {
            let read_to = self.buckets.get(bucket).copied().unwrap_or_default();
            match read_to.height(*exchange_at) {
                Some(read_to) => height = height.min(read_to),
                None => {
                    open.insert(OpenRequests::Bucket(*bucket));
                }
            }
        }
        for (bucket, entry) in entries {
            if !self.dealt_with.contains(&entry) {
                open.insert(OpenRequests::Untracked(bucket));
            }
        }
        if open.is_empty() {
            Ok(height)
        } else {
            Err(open)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The block two are read to is the lowest of what they need. It does not move back with a node
    /// behind. While something is left there is none, whatever a node behind that shows since.
    #[test]
    fn should_give_no_height_until_what_was_left_is_processed() {
        let mut read = KeyExchangeRequestsRead::default();
        let with = |read: &KeyExchangeRequestsRead| read.left(&BTreeMap::from([(7, 5)]), []);
        let open = |of: &[OpenRequests]| Err(of.iter().copied().collect());
        use OpenRequests::{Bucket, Exchanges, Untracked};
        assert_eq!(with(&read), open(&[Exchanges, Bucket(7)]));
        read.cover(ReadOf::Exchanges, 20);
        assert_eq!(with(&read), open(&[Bucket(7)]));
        read.cover(ReadOf::Requests(7), 12);
        read.cover(ReadOf::Requests(7), 11);
        assert_eq!(with(&read), Ok(12));

        read.owe(ReadOf::Requests(7), 15);
        read.cover(ReadOf::Requests(7), 14);
        assert_eq!(with(&read), open(&[Bucket(7)]), "a node behind the entry");
        read.cover(ReadOf::Requests(7), 15);
        assert_eq!(with(&read), Ok(15));

        // What is left in another bucket is nothing to these two
        read.owe(ReadOf::Requests(8), 90);
        assert_eq!(with(&read), Ok(15));
        read.owe(ReadOf::Exchanges, 21);
        assert_eq!(with(&read), open(&[Exchanges]));
        read.cover(ReadOf::Exchanges, 21);

        // An exchange later than the bucket is read to
        let later = BTreeMap::from([(7, 16)]);
        assert_eq!(read.left(&later, []), open(&[Bucket(7)]));

        let entry = (7, [1; 32]);
        let buckets = BTreeMap::from([(7, 5)]);
        assert_eq!(read.left(&buckets, [entry]), open(&[Untracked(7)]));
        read.deal_with(entry.1);
        assert_eq!(read.left(&buckets, [entry]), Ok(15));
        read.reopen(&entry.1);
        assert_eq!(read.left(&buckets, [entry]), open(&[Untracked(7)]));
    }
}
