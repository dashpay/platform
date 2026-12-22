//! Finds transactions and blocks by the events the application attached to them.

use std::collections::BTreeSet;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use platform_consensus::proto::abci::{Event, ResponseProcessProposal};
use platform_consensus_node::{Batch, Database, Write};
use sha2::{Digest, Sha256};

use crate::query::{Argument, Condition, Operator, Query};

const PREFIX: u8 = b'x';
const HASH: u8 = b'h';
const LAST: &[u8] = b"xl";
/// The first and the last height that still have to be added behind the last one.
const GAP: &[u8] = b"xg";
const PAGE: usize = 1000;

/// What a search looks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Transactions = b't' as isize,
    Blocks = b'b' as isize,
}

impl Kind {
    /// The attribute that everything has.
    fn height_tag(self) -> &'static str {
        match self {
            Self::Transactions => "tx.height",
            Self::Blocks => "block.height",
        }
    }
}

/// Marks the entry of a transaction that worked.
const WORKED: u8 = 1;

/// The place of a transaction: its height and its index in the block. For a block, the index is 0.
pub(crate) type Place = (i64, u32);

/// Ends a search that nobody waits for any more.
#[derive(Clone)]
pub(crate) struct Limit {
    pub(crate) deadline: Instant,
    pub(crate) is_over: Arc<AtomicBool>,
}

impl Limit {
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.is_over.load(Ordering::Relaxed) || self.deadline <= Instant::now() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Index {
    database: Arc<dyn Database>,
    /// Two may add blocks, and look at what is there first.
    adding: Arc<Mutex<()>>,
}

fn write_place((height, index): Place) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&(height as u64).to_be_bytes());
    bytes[8..].copy_from_slice(&index.to_be_bytes());
    bytes
}

fn read_place(bytes: &[u8]) -> Option<Place> {
    let (height, index) = bytes.get(..12)?.split_at_checked(8)?;
    let height = u64::from_be_bytes(height.try_into().ok()?) as i64;
    Some((height, u32::from_be_bytes(index.try_into().ok()?)))
}

fn write_gap(first: i64, last: i64) -> Vec<u8> {
    [first, last]
        .iter()
        .flat_map(|height| (*height as u64).to_be_bytes())
        .collect()
}

fn hash_key(hash: &[u8]) -> Vec<u8> {
    let mut key = vec![PREFIX, HASH];
    key.extend(hash);
    key
}

fn length(text: &str) -> [u8; 4] {
    u32::try_from(text.len()).unwrap_or(u32::MAX).to_be_bytes()
}

fn tag_key(kind: Kind, tag: &str) -> Vec<u8> {
    let mut key = vec![PREFIX, kind as u8];
    key.extend(length(tag));
    key.extend(tag.as_bytes());
    key
}

fn value_key(kind: Kind, tag: &str, value: &str) -> Vec<u8> {
    let mut key = tag_key(kind, tag);
    key.extend(length(value));
    key.extend(value.as_bytes());
    key
}

/// The first key after all that start with a prefix.
fn after(prefix: &[u8]) -> Vec<u8> {
    let mut end = prefix.to_vec();
    while let Some(last) = end.pop() {
        if last < u8::MAX {
            end.push(last + 1);
            break;
        }
    }
    end
}

/// The keys that start with a prefix.
fn starting_with(prefix: &[u8]) -> (Vec<u8>, Vec<u8>) {
    (prefix.to_vec(), after(prefix))
}

/// The bounds that all numeric comparisons of one attribute set together.
struct Range<'a> {
    tag: &'a str,
    first: i64,
    last: i64,
}

impl Index {
    pub(crate) fn new(database: Arc<dyn Database>) -> Self {
        Self {
            database,
            adding: Arc::default(),
        }
    }

    /// The last height that is in the index.
    pub(crate) fn last(&self) -> io::Result<Option<i64>> {
        let last = self.database.get(LAST)?;
        Ok(last
            .and_then(|bytes| read_place(&bytes))
            .map(|(height, _)| height))
    }

    /// Starts an index at a height, with all before it still to come.
    pub(crate) fn begin(&self, first: i64, last: i64) -> io::Result<()> {
        let batch = vec![
            Write::Put(LAST.to_vec(), write_place((last, 0)).to_vec()),
            Write::Put(GAP.to_vec(), write_gap(first, last)),
        ];
        self.database.write(batch, true)
    }

    /// The first and the last height that still have to be added behind the last one.
    pub(crate) fn gap(&self) -> io::Result<Option<(i64, i64)>> {
        let bytes = self.database.get(GAP)?.unwrap_or_default();
        let height = |bytes: Option<&[u8]>| {
            let bytes = bytes.and_then(|bytes| bytes.try_into().ok());
            bytes.map(|bytes| u64::from_be_bytes(bytes) as i64)
        };
        let gap = height(bytes.get(..8)).zip(height(bytes.get(8..)));
        Ok(gap.filter(|(first, last)| first <= last))
    }

    /// Adds the next block after the last one.
    pub(crate) fn add_next(
        &self,
        height: i64,
        transactions: &[Vec<u8>],
        response: &ResponseProcessProposal,
    ) -> io::Result<()> {
        let mark = Write::Put(LAST.to_vec(), write_place((height, 0)).to_vec());
        self.add(height, transactions, response, mark)
    }

    /// Adds the first block of the gap, which goes up to `last`.
    pub(crate) fn add_older(
        &self,
        height: i64,
        last: i64,
        transactions: &[Vec<u8>],
        response: &ResponseProcessProposal,
    ) -> io::Result<()> {
        let mark = Write::Put(GAP.to_vec(), write_gap(height + 1, last));
        self.add(height, transactions, response, mark)
    }

    /// Goes on without a block that is gone.
    pub(crate) fn skip_older(&self, height: i64, last: i64) -> io::Result<()> {
        let mark = Write::Put(GAP.to_vec(), write_gap(height + 1, last));
        self.database.write(vec![mark], false)
    }

    /// The height at which a transaction worked, as far as the index has it.
    fn worked_at(&self, hash: &[u8]) -> io::Result<Option<i64>> {
        let entry = self.database.get(&hash_key(hash))?.unwrap_or_default();
        let place = read_place(&entry).filter(|_| entry.get(12) == Some(&WORKED));
        Ok(place.map(|(height, _)| height))
    }

    /// Adds a block. Adding one again changes nothing.
    fn add(
        &self,
        height: i64,
        transactions: &[Vec<u8>],
        response: &ResponseProcessProposal,
        mark: Write,
    ) -> io::Result<()> {
        let _adding = self.adding.lock().unwrap_or_else(PoisonError::into_inner);
        let mut batch = Batch::new();
        let mut add = |kind: Kind, events: &[Event], place: Place| {
            let mut put = |tag: &str, value: &str| {
                let mut key = value_key(kind, tag, value);
                key.extend(write_place(place));
                batch.push(Write::Put(key, Vec::new()));
            };
            put(kind.height_tag(), &height.to_string());
            for event in events.iter().filter(|event| !event.r#type.is_empty()) {
                for attribute in &event.attributes {
                    if attribute.index && !attribute.key.is_empty() {
                        let tag = format!("{}.{}", event.r#type, attribute.key);
                        put(&tag, &attribute.value);
                    }
                }
            }
        };
        add(Kind::Blocks, &response.events, (height, 0));
        for (index, result) in (0_u32..).zip(&response.tx_results) {
            add(Kind::Transactions, &result.events, (height, index));
        }
        let mut worked: BTreeSet<[u8; 32]> = BTreeSet::new();
        let results = transactions.iter().zip(&response.tx_results);
        for (index, (transaction, result)) in (0_u32..).zip(results) {
            let hash: [u8; 32] = Sha256::digest(transaction).into();
            let mut entry = write_place((height, index)).to_vec();
            let before = self.worked_at(&hash)?;
            if result.code == 0 {
                if before.is_some_and(|before| before > height) {
                    continue;
                }
                worked.insert(hash);
                entry.push(WORKED);
            } else if worked.contains(&hash) || before.is_some() {
                // The same bytes again say nothing about the time they worked.
                continue;
            }
            batch.push(Write::Put(hash_key(&hash), entry));
        }
        batch.push(mark);
        // What a crash loses is added again.
        self.database.write(batch, false)
    }

    /// Where the transaction with a hash is.
    pub(crate) fn find(&self, hash: &[u8]) -> io::Result<Option<Place>> {
        let place = self.database.get(&hash_key(hash))?;
        Ok(place.and_then(|bytes| read_place(&bytes)))
    }

    /// Calls `each` with the value and the place behind each key from one up to, but not
    /// including, another one. The first `skip` bytes name the attribute.
    fn walk(
        &self,
        (mut from, end): (Vec<u8>, Vec<u8>),
        skip: usize,
        limit: &Limit,
        mut each: impl FnMut(&str, Place),
    ) -> io::Result<()> {
        loop {
            limit.check()?;
            let page = self.database.scan(&from, &end, PAGE)?;
            for (key, _) in &page {
                let rest = key.get(skip + 4..).unwrap_or_default();
                let split = rest.len().checked_sub(12);
                let entry = split.and_then(|split| rest.split_at_checked(split));
                if let Some((value, place)) = entry {
                    if let (Ok(value), Some(place)) =
                        (std::str::from_utf8(value), read_place(place))
                    {
                        each(value, place);
                    }
                }
            }
            match page.last() {
                Some((last, _)) if page.len() == PAGE => {
                    from.clone_from(last);
                    from.push(0);
                }
                _ => return Ok(()),
            }
        }
    }

    fn within(&self, kind: Kind, range: &Range<'_>, limit: &Limit) -> io::Result<BTreeSet<Place>> {
        let mut found = BTreeSet::new();
        let tag = tag_key(kind, range.tag);
        // Heights have no sign and no zeros in front, so their keys are in order.
        let keys = if range.tag == kind.height_tag() {
            if range.first > range.last || range.last < 0 {
                return Ok(found);
            }
            let first = range.first.max(0).to_string();
            let last = range.last.to_string();
            (
                value_key(kind, range.tag, &first),
                after(&value_key(kind, range.tag, &last)),
            )
        } else {
            starting_with(&tag)
        };
        self.walk(keys, tag.len(), limit, |value, place| {
            let number = value.parse::<i64>();
            if number.is_ok_and(|number| (range.first..=range.last).contains(&number)) {
                found.insert(place);
            }
        })?;
        Ok(found)
    }

    fn fitting(
        &self,
        kind: Kind,
        condition: &Condition,
        limit: &Limit,
    ) -> io::Result<BTreeSet<Place>> {
        let mut found = BTreeSet::new();
        let tag = tag_key(kind, &condition.tag);
        // The index compares what is written, unlike a subscription.
        let text = match &condition.argument {
            Argument::None => "",
            Argument::Text(text)
            | Argument::Number(_, text)
            | Argument::Date(_, text)
            | Argument::Time(_, text) => text,
        };
        match condition.operator {
            Operator::Exists => self.walk(starting_with(&tag), tag.len(), limit, |_, place| {
                found.insert(place);
            })?,
            Operator::Contains => {
                self.walk(starting_with(&tag), tag.len(), limit, |value, place| {
                    if value.contains(text) {
                        found.insert(place);
                    }
                })?
            }
            _ => {
                let prefix = value_key(kind, &condition.tag, text);
                self.walk(starting_with(&prefix), tag.len(), limit, |_, place| {
                    found.insert(place);
                })?;
            }
        }
        Ok(found)
    }

    /// The places of what fits a query.
    pub(crate) fn search(
        &self,
        kind: Kind,
        query: &Query,
        limit: &Limit,
    ) -> io::Result<BTreeSet<Place>> {
        if kind == Kind::Transactions {
            let by_hash = query.conditions.iter().find(|one| one.tag == "tx.hash");
            if let Some(condition) = by_hash {
                let Argument::Text(hash) = &condition.argument else {
                    return Ok(BTreeSet::new());
                };
                let hash = hex::decode(hash).map_err(io::Error::other)?;
                return Ok(self.find(&hash)?.into_iter().collect());
            }
        }
        let mut ranges: Vec<Range<'_>> = Vec::new();
        let mut found: Option<BTreeSet<Place>> = None;
        for condition in &query.conditions {
            let (operator, argument) = (condition.operator, &condition.argument);
            let is_range = !matches!(
                operator,
                Operator::Equal | Operator::Contains | Operator::Exists
            );
            if !is_range {
                continue;
            }
            // Only whole numbers have an order here.
            let Argument::Number(bound, _) = argument else {
                return Ok(BTreeSet::new());
            };
            let bound = *bound as i64;
            let (first, last) = match operator {
                Operator::Less => (i64::MIN, bound.saturating_sub(1)),
                Operator::LessOrEqual => (i64::MIN, bound),
                Operator::Greater => (bound.saturating_add(1), i64::MAX),
                _ => (bound, i64::MAX),
            };
            match ranges.iter_mut().find(|range| range.tag == condition.tag) {
                Some(range) => {
                    range.first = range.first.max(first);
                    range.last = range.last.min(last);
                }
                None => ranges.push(Range {
                    tag: &condition.tag,
                    first,
                    last,
                }),
            }
        }
        let keep = |fitting: BTreeSet<Place>, found: &mut Option<BTreeSet<Place>>| {
            let kept = match found.take() {
                Some(found) => found.intersection(&fitting).copied().collect(),
                None => fitting,
            };
            let is_empty = kept.is_empty();
            *found = Some(kept);
            is_empty
        };
        for range in &ranges {
            if keep(self.within(kind, range, limit)?, &mut found) {
                return Ok(BTreeSet::new());
            }
        }
        for condition in &query.conditions {
            let is_plain = matches!(
                condition.operator,
                Operator::Equal | Operator::Contains | Operator::Exists
            );
            if is_plain && keep(self.fitting(kind, condition, limit)?, &mut found) {
                return Ok(BTreeSet::new());
            }
        }
        Ok(found.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use platform_consensus::proto::abci::{EventAttribute, ExecTxResult};
    use platform_consensus_node::MemoryDatabase;

    use super::*;

    fn paid(amount: &str) -> ExecTxResult {
        let attribute = |key: &str, value: &str, index| EventAttribute {
            key: key.to_string(),
            value: value.to_string(),
            index,
        };
        ExecTxResult {
            events: vec![Event {
                r#type: "paid".to_string(),
                attributes: vec![
                    attribute("amount", amount, true),
                    attribute("secret", "1", false),
                ],
            }],
            ..ExecTxResult::default()
        }
    }

    #[test]
    fn should_find_what_fits_a_query() {
        let index = Index::new(Arc::new(MemoryDatabase::default()));
        for (height, amounts) in [(1, ["5", "17"]), (2, ["50", "x5"])] {
            let transactions = amounts.map(|amount| amount.as_bytes().to_vec());
            let response = ResponseProcessProposal {
                tx_results: amounts.map(paid).to_vec(),
                ..ResponseProcessProposal::default()
            };
            index
                .add_next(height, &transactions, &response)
                .expect("it is added");
        }
        assert_eq!(index.last().expect("no damage"), Some(2));
        let hash = hex::encode(Sha256::digest(b"17"));
        assert_eq!(
            index.find(&Sha256::digest(b"17")).expect("no damage"),
            Some((1, 1))
        );
        let limit = Limit {
            deadline: Instant::now() + Duration::from_secs(60),
            is_over: Arc::default(),
        };
        for (query, places) in [
            ("paid.amount = 5", vec![(1, 0)]),
            ("paid.amount = '5'", vec![(1, 0)]),
            ("paid.amount CONTAINS '5'", vec![(1, 0), (2, 0), (2, 1)]),
            ("paid.amount EXISTS AND tx.height = 2", vec![(2, 0), (2, 1)]),
            (
                "paid.amount > 5 AND paid.amount <= 50",
                vec![(1, 1), (2, 0)],
            ),
            ("tx.height >= 2", vec![(2, 0), (2, 1)]),
            ("paid.secret EXISTS", vec![]),
            (&format!("tx.hash = '{hash}'"), vec![(1, 1)]),
        ] {
            let query = Query::parse(query).expect("a query");
            let found = index
                .search(Kind::Transactions, &query, &limit)
                .expect("no damage");
            assert_eq!(found.into_iter().collect::<Vec<_>>(), places);
        }
        let query = Query::parse("block.height > 1").expect("a query");
        let found = index
            .search(Kind::Blocks, &query, &limit)
            .expect("no damage");
        assert_eq!(found.into_iter().collect::<Vec<_>>(), [(2, 0)]);
        limit.is_over.store(true, Ordering::Relaxed);
        assert!(index.search(Kind::Blocks, &query, &limit).is_err());
    }

    #[test]
    fn should_keep_the_time_a_transaction_worked() {
        let index = Index::new(Arc::new(MemoryDatabase::default()));
        let transactions = [b"a".to_vec()];
        let hash = Sha256::digest(b"a");
        for (height, code, place) in [(1, 5, 1), (2, 0, 2), (3, 5, 2), (4, 0, 4)] {
            let response = ResponseProcessProposal {
                tx_results: vec![ExecTxResult {
                    code,
                    ..ExecTxResult::default()
                }],
                ..ResponseProcessProposal::default()
            };
            index
                .add_next(height, &transactions, &response)
                .expect("it is added");
            assert_eq!(index.find(&hash).expect("no damage"), Some((place, 0)));
        }
    }

    #[test]
    fn should_fill_the_gap_behind_the_last_block() {
        let index = Index::new(Arc::new(MemoryDatabase::default()));
        index.begin(5, 6).expect("it begins");
        let nothing = ResponseProcessProposal::default();
        index.add_next(7, &[], &nothing).expect("it is added");
        assert_eq!(index.gap().expect("no damage"), Some((5, 6)));
        index.add_older(5, 6, &[], &nothing).expect("it is added");
        index.skip_older(6, 6).expect("it is skipped");
        assert_eq!(index.gap().expect("no damage"), None);
        assert_eq!(index.last().expect("no damage"), Some(7));
    }
}
