//! The transactions that wait for a block, by the priority the application gives them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use platform_consensus::proto::abci::{ExecTxResult, ResponseCheckTx};
use sha2::{Digest, Sha256};

use crate::pool::{encoded_size, Transactions};

/// Checks transactions before they wait for a block. Many threads can ask at once.
pub trait Checker: Send + Sync {
    /// Checks a transaction, again when `is_again` says so.
    fn check(&self, transaction: &[u8], is_again: bool) -> Result<ResponseCheckTx, String>;
}

/// How much waits at most. The times are in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MempoolSettings {
    /// The transactions that wait.
    pub max_transactions: usize,
    /// Their size in bytes.
    pub max_bytes: usize,
    /// The largest transaction.
    pub max_transaction: usize,
    /// The transactions to remember, to refuse them when they come again.
    pub remembered: usize,
    /// Whether to remember those the application refused, with its answer.
    pub remembers_refused: bool,
    /// The blocks a transaction may wait for, or 0 for no limit.
    pub max_blocks: i64,
    /// How long a transaction may wait, or 0 for no limit.
    pub max_age: i64,
}

impl Default for MempoolSettings {
    fn default() -> Self {
        Self {
            max_transactions: 5000,
            max_bytes: 1 << 30,
            max_transaction: 1 << 20,
            remembered: 10_000,
            remembers_refused: false,
            max_blocks: 0,
            max_age: 0,
        }
    }
}

/// Whether a transaction needs to be checked.
#[derive(Debug, Clone, PartialEq)]
pub enum Admission {
    /// It is new. The answer to its check goes to [`Mempool::insert`].
    Check,
    /// It waits already, or did lately.
    Known,
    /// The application refused it before, with this answer.
    Refused(Box<ResponseCheckTx>),
    /// It is too large.
    TooLarge,
}

type Hash = [u8; 32];

#[derive(Debug)]
struct Waiting {
    transaction: Arc<Vec<u8>>,
    priority: i64,
    gas: i64,
    sender: String,
    /// The peers that have it.
    peers: BTreeSet<u64>,
    height: i64,
    since: i64,
}

#[derive(Debug, Default)]
struct State {
    /// The transactions by the order they came in.
    waiting: BTreeMap<u64, Waiting>,
    by_hash: HashMap<Hash, u64>,
    by_sender: HashMap<String, u64>,
    bytes: usize,
    next: u64,
    /// What came lately, with the refusals, and the order it came in.
    known: HashMap<Hash, Option<Box<ResponseCheckTx>>>,
    known_order: VecDeque<Hash>,
    height: i64,
    /// Whether the node was told at this height that transactions wait.
    is_announced: bool,
}

/// The transactions that wait for a block. Clones share them.
#[derive(Clone)]
pub struct Mempool {
    settings: MempoolSettings,
    state: Arc<Mutex<State>>,
}

fn hash(transaction: &[u8]) -> Hash {
    Sha256::digest(transaction).into()
}

impl State {
    fn remember(&mut self, hash: Hash, most: usize) -> bool {
        if self.known.contains_key(&hash) {
            return false;
        }
        self.known.insert(hash, None);
        self.known_order.push_back(hash);
        while self.known_order.len() > most {
            if let Some(oldest) = self.known_order.pop_front() {
                self.known.remove(&oldest);
            }
        }
        true
    }

    fn forget(&mut self, hash: &Hash) {
        if self.known.remove(hash).is_some() {
            self.known_order.retain(|known| known != hash);
        }
    }

    fn remove(&mut self, number: u64) -> Option<Waiting> {
        let waiting = self.waiting.remove(&number)?;
        self.by_hash.remove(&hash(&waiting.transaction));
        self.by_sender.remove(&waiting.sender);
        self.bytes -= waiting.transaction.len();
        Some(waiting)
    }

    fn has_room(&self, size: usize, settings: &MempoolSettings) -> bool {
        self.waiting.len() < settings.max_transactions && self.bytes + size <= settings.max_bytes
    }

    /// Drops transactions of a lower priority until there is room. Drops none when that would
    /// not do.
    fn make_room(&mut self, size: usize, priority: i64, settings: &MempoolSettings) -> bool {
        if self.has_room(size, settings) {
            return true;
        }
        let mut victims: Vec<_> = self
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.priority < priority)
            .map(|(number, waiting)| (waiting.priority, u64::MAX - number, *number))
            .collect();
        let freed: usize = victims
            .iter()
            .map(|(_, _, number)| self.waiting[number].transaction.len())
            .sum();
        if victims.is_empty() || freed < size {
            return false;
        }
        // The least important ones go first, and the latest among equals.
        victims.sort_unstable();
        for (_, _, number) in victims {
            if self.has_room(size, settings) {
                break;
            }
            if let Some(waiting) = self.remove(number) {
                self.forget(&hash(&waiting.transaction));
            }
        }
        self.has_room(size, settings)
    }
}

impl Mempool {
    /// An empty mempool of a chain at a height.
    pub fn new(settings: MempoolSettings, height: i64) -> Self {
        Self {
            settings,
            state: Arc::new(Mutex::new(State {
                height,
                ..State::default()
            })),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Looks at a transaction from a peer, or from a client of this node. A client hears why the
    /// application refused it before.
    pub fn admit(&self, transaction: &[u8], peer: Option<u64>) -> Admission {
        if transaction.len() > self.settings.max_transaction {
            return Admission::TooLarge;
        }
        let hash = hash(transaction);
        let mut state = self.state();
        if state.remember(hash, self.settings.remembered) {
            return Admission::Check;
        }
        if let Some(number) = state.by_hash.get(&hash).copied() {
            if let Some(waiting) = state.waiting.get_mut(&number) {
                waiting.peers.extend(peer);
            }
            return Admission::Known;
        }
        match state.known.get(&hash).cloned().flatten() {
            Some(refusal) if peer.is_none() => Admission::Refused(refusal),
            _ => Admission::Known,
        }
    }

    /// Takes in what the application answered about a transaction. Gives whether it waits now.
    pub fn insert(
        &self,
        transaction: Vec<u8>,
        peer: Option<u64>,
        answer: Result<ResponseCheckTx, String>,
        now: i64,
    ) -> bool {
        let hash = hash(&transaction);
        let mut state = self.state();
        let answer = match answer {
            Ok(answer) if answer.code == 0 => answer,
            Ok(answer) if self.settings.remembers_refused => {
                if let Some(known) = state.known.get_mut(&hash) {
                    *known = Some(Box::new(answer));
                }
                return false;
            }
            _ => {
                state.forget(&hash);
                return false;
            }
        };
        if state.by_hash.contains_key(&hash)
            || (!answer.sender.is_empty() && state.by_sender.contains_key(&answer.sender))
        {
            return false;
        }
        if !state.make_room(transaction.len(), answer.priority, &self.settings) {
            state.forget(&hash);
            return false;
        }
        let number = state.next;
        state.next += 1;
        state.bytes += transaction.len();
        state.by_hash.insert(hash, number);
        if !answer.sender.is_empty() {
            state.by_sender.insert(answer.sender.clone(), number);
        }
        let height = state.height;
        state.waiting.insert(
            number,
            Waiting {
                transaction: Arc::new(transaction),
                priority: answer.priority,
                gas: answer.gas_wanted,
                sender: answer.sender,
                peers: peer.into_iter().collect(),
                height,
                since: now,
            },
        );
        true
    }

    /// Whether to tell the node that transactions wait. That is news once a height.
    pub fn announce(&self) -> bool {
        let mut state = self.state();
        let is_news = !state.is_announced && !state.waiting.is_empty();
        state.is_announced |= is_news;
        is_news
    }

    /// The next transaction from a number on that a peer does not have, with its own number.
    pub fn next_for(&self, peer: u64, from: u64) -> Option<(u64, Arc<Vec<u8>>)> {
        let state = self.state();
        let mut later = state.waiting.range(from..);
        let (number, waiting) = later.find(|(_, waiting)| !waiting.peers.contains(&peer))?;
        Some((*number, waiting.transaction.clone()))
    }

    /// All transactions, to check them again.
    pub fn all(&self) -> Vec<Arc<Vec<u8>>> {
        let state = self.state();
        let all = state.waiting.values();
        all.map(|waiting| waiting.transaction.clone()).collect()
    }

    /// Takes in what the application answered when it checked a transaction again.
    pub fn checked_again(&self, transaction: &[u8], answer: ResponseCheckTx) {
        let hash = hash(transaction);
        let mut state = self.state();
        let Some(number) = state.by_hash.get(&hash).copied() else {
            return;
        };
        if answer.code == 0 {
            if let Some(waiting) = state.waiting.get_mut(&number) {
                waiting.priority = answer.priority;
            }
            return;
        }
        state.remove(number);
        if self.settings.remembers_refused {
            if let Some(known) = state.known.get_mut(&hash) {
                *known = Some(Box::new(answer));
            }
        } else {
            state.forget(&hash);
        }
    }

    /// A transaction that waits, by its hash.
    pub fn find(&self, hash: &Hash) -> Option<Arc<Vec<u8>>> {
        let state = self.state();
        let number = state.by_hash.get(hash)?;
        Some(state.waiting.get(number)?.transaction.clone())
    }

    /// Drops a transaction that waits, by its hash. Gives whether there was one.
    pub fn discard(&self, hash: &Hash) -> bool {
        let mut state = self.state();
        let number = state.by_hash.get(hash).copied();
        number.and_then(|number| state.remove(number)).is_some()
    }

    /// Drops all transactions, and forgets what came lately.
    pub fn clear(&self) {
        let mut state = self.state();
        while let Some(number) = state.waiting.keys().next().copied() {
            state.remove(number);
        }
        state.known.clear();
        state.known_order.clear();
    }

    /// The limits.
    pub fn settings(&self) -> &MempoolSettings {
        &self.settings
    }

    /// The number of transactions that wait, and their size.
    pub fn size(&self) -> (usize, usize) {
        let state = self.state();
        (state.waiting.len(), state.bytes)
    }

    /// All transactions, in the order blocks take them.
    pub fn list(&self) -> Vec<Arc<Vec<u8>>> {
        let sorted = self.sorted().into_iter();
        sorted.map(|(transaction, _)| transaction).collect()
    }

    /// All transactions with their gas, in the order blocks take them. Nobody waits for the
    /// sorting.
    fn sorted(&self) -> Vec<(Arc<Vec<u8>>, i64)> {
        let mut waiting: Vec<_> = {
            let state = self.state();
            let waiting = state.waiting.iter();
            waiting
                .map(|(number, waiting)| {
                    let order = (Reverse(waiting.priority), *number);
                    (order, waiting.transaction.clone(), waiting.gas)
                })
                .collect()
        };
        waiting.sort_unstable_by_key(|(order, _, _)| *order);
        let sorted = waiting.into_iter();
        sorted
            .map(|(_, transaction, gas)| (transaction, gas))
            .collect()
    }

    /// Drops the transactions that wait too long.
    pub fn expire(&self, now: i64) {
        let MempoolSettings {
            max_blocks,
            max_age,
            ..
        } = self.settings;
        let mut state = self.state();
        let height = state.height;
        let expired: Vec<u64> = state
            .waiting
            .iter()
            .filter(|(_, waiting)| {
                (max_blocks > 0 && height - waiting.height > max_blocks)
                    || (max_age > 0 && now - waiting.since > max_age)
            })
            .map(|(number, _)| *number)
            .collect();
        for number in expired {
            if let Some(waiting) = state.remove(number) {
                state.forget(&hash(&waiting.transaction));
            }
        }
    }
}

impl Transactions for Mempool {
    fn take(&mut self, max_bytes: i64, max_gas: i64) -> Vec<Vec<u8>> {
        let (mut bytes, mut gas) = (0_i64, 0_i64);
        let taken = self
            .sorted()
            .into_iter()
            .take_while(|(transaction, wanted)| {
                bytes = bytes.saturating_add(encoded_size(transaction));
                gas = gas.saturating_add(*wanted);
                (max_bytes < 0 || bytes <= max_bytes) && (max_gas < 0 || gas <= max_gas)
            });
        taken.map(|(transaction, _)| transaction.to_vec()).collect()
    }

    fn remove(&mut self, transaction: &[u8]) {
        let mut state = self.state();
        if let Some(number) = state.by_hash.get(&hash(transaction)).copied() {
            state.remove(number);
        }
    }

    fn decided(&mut self, height: i64, transactions: &[Vec<u8>], results: &[ExecTxResult]) {
        let mut state = self.state();
        if state.height != height {
            state.height = height;
            state.is_announced = false;
        }
        for (transaction, result) in transactions.iter().zip(results) {
            let hash = hash(transaction);
            if result.code == 0 {
                state.remember(hash, self.settings.remembered);
            } else if !self.settings.remembers_refused {
                state.forget(&hash);
            }
            if let Some(number) = state.by_hash.get(&hash).copied() {
                state.remove(number);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(priority: i64) -> Result<ResponseCheckTx, String> {
        Ok(ResponseCheckTx {
            priority,
            gas_wanted: 10,
            ..Default::default()
        })
    }

    fn refusal() -> Result<ResponseCheckTx, String> {
        Ok(ResponseCheckTx {
            code: 5,
            ..Default::default()
        })
    }

    fn mempool(settings: MempoolSettings) -> Mempool {
        Mempool::new(settings, 1)
    }

    fn add(mempool: &Mempool, transaction: &[u8], priority: i64) -> bool {
        assert_eq!(mempool.admit(transaction, None), Admission::Check);
        mempool.insert(transaction.to_vec(), None, answer(priority), 0)
    }

    fn list(mempool: &Mempool) -> Vec<Vec<u8>> {
        let list = mempool.list().into_iter();
        list.map(|transaction| transaction.to_vec()).collect()
    }

    #[test]
    fn should_give_blocks_the_most_important_transactions() {
        let mut mempool = mempool(MempoolSettings::default());
        assert!(!mempool.announce());
        for (transaction, priority) in [(b"a", 1), (b"b", 3), (b"c", 3), (b"d", 2)] {
            assert!(add(&mempool, transaction, priority));
        }
        assert!(mempool.announce() && !mempool.announce());
        assert_eq!(mempool.take(-1, -1), [b"b", b"c", b"d", b"a"]);
        // Each takes three bytes and ten units of gas.
        assert_eq!(mempool.take(6, -1), [b"b", b"c"]);
        assert_eq!(mempool.take(-1, 35), [b"b", b"c", b"d"]);

        let results = [ExecTxResult::default(), ExecTxResult::default()];
        mempool.decided(2, &[b"b".to_vec(), b"x".to_vec()], &results);
        assert_eq!(mempool.take(-1, -1), [b"c", b"d", b"a"]);
        assert!(mempool.announce());
        // What was decided does not come back, whether it waited here or not.
        assert_eq!(mempool.admit(b"b", None), Admission::Known);
        assert_eq!(mempool.admit(b"x", Some(1)), Admission::Known);
    }

    #[test]
    fn should_drop_less_important_transactions_for_better_ones() {
        let mempool = mempool(MempoolSettings {
            max_transactions: 2,
            ..MempoolSettings::default()
        });
        assert!(add(&mempool, b"a", 5));
        assert!(add(&mempool, b"b", 1));
        assert!(!add(&mempool, b"c", 1), "it is no better");
        assert!(add(&mempool, b"d", 2));
        assert_eq!(list(&mempool), [b"a", b"d"]);
        // The ones that had to go may come again.
        assert_eq!(mempool.admit(b"b", None), Admission::Check);
    }

    #[test]
    fn should_remember_refusals_only_when_told_to() {
        let forgetful = mempool(MempoolSettings::default());
        assert_eq!(forgetful.admit(b"a", None), Admission::Check);
        assert!(!forgetful.insert(b"a".to_vec(), None, refusal(), 0));
        assert_eq!(forgetful.admit(b"a", None), Admission::Check);

        let mempool = mempool(MempoolSettings {
            remembers_refused: true,
            ..MempoolSettings::default()
        });
        assert_eq!(mempool.admit(b"a", Some(1)), Admission::Check);
        mempool.insert(b"a".to_vec(), Some(1), refusal(), 0);
        assert_eq!(mempool.admit(b"a", Some(1)), Admission::Known);
        assert!(matches!(mempool.admit(b"a", None), Admission::Refused(_)));
    }

    #[test]
    fn should_send_peers_only_what_they_lack() {
        let mempool = mempool(MempoolSettings::default());
        assert_eq!(mempool.admit(b"a", Some(1)), Admission::Check);
        mempool.insert(b"a".to_vec(), Some(1), answer(0), 0);
        assert!(add(&mempool, b"b", 0));
        assert_eq!(mempool.next_for(1, 0), Some((1, Arc::new(b"b".to_vec()))));
        assert_eq!(mempool.next_for(1, 2), None);
        assert_eq!(mempool.next_for(2, 0), Some((0, Arc::new(b"a".to_vec()))));
        assert_eq!(mempool.admit(b"b", Some(2)), Admission::Known);
        assert_eq!(mempool.next_for(2, 1), None);
    }

    #[test]
    fn should_drop_what_no_longer_holds_or_is_too_old() {
        let mut mempool = mempool(MempoolSettings {
            max_blocks: 2,
            max_age: 1000,
            ..MempoolSettings::default()
        });
        assert!(add(&mempool, b"a", 0));
        assert!(add(&mempool, b"b", 0));
        mempool.checked_again(b"a", refusal().expect("an answer"));
        assert_eq!(list(&mempool), [b"b"]);
        mempool.decided(3, &[], &[]);
        mempool.expire(1000);
        assert_eq!(mempool.size(), (1, 1));
        mempool.decided(4, &[], &[]);
        mempool.expire(1000);
        assert_eq!(mempool.size(), (0, 0));
        assert!(add(&mempool, b"c", 0));
        mempool.expire(1001);
        assert_eq!(mempool.size(), (0, 0));
    }

    #[test]
    fn should_forget_the_oldest_of_too_many_known_transactions() {
        let mempool = mempool(MempoolSettings {
            remembered: 2,
            max_transaction: 1,
            ..MempoolSettings::default()
        });
        for transaction in [b"a", b"b", b"c"] {
            assert_eq!(mempool.admit(transaction, None), Admission::Check);
        }
        assert_eq!(mempool.admit(b"c", None), Admission::Known);
        assert_eq!(mempool.admit(b"a", None), Admission::Check);
        assert_eq!(mempool.admit(b"long", None), Admission::TooLarge);
    }
}
