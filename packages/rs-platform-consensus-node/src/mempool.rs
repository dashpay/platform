//! The transactions that wait for a block, by the priority the application gives them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::{ExecTxResult, ResponseCheckTx};
use platform_consensus::{check_witness, witness_size, ConsensusParams};
use sha2::{Digest, Sha256};

use crate::pool::{encoded_size, Transactions};
use crate::space::{Candidate, Space};

/// Checks transactions before they wait for a block. Many threads can ask at once.
pub trait Checker: Send + Sync {
    /// Checks a transaction with its witness, again when `is_again` says so.
    fn check(&self, transaction: &Witnessed, is_again: bool) -> Result<ResponseCheckTx, String>;

    /// Who stands behind a transaction of one of the two lowest priorities.
    fn party(&self, _transaction: &Witnessed) -> Result<Party, String> {
        Ok(Party::default())
    }
}

/// Who stands behind a transaction that nobody might pay for, or that few orders have room for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Party {
    /// Who is to pay. The room in the mempool for these transactions is shared among payers, and the
    /// payers of those that few orders have room for take turns.
    pub payer: Option<Hash>,
    /// Who signed it. The signers of those that nobody might pay for take turns.
    pub signer: Option<Hash>,
    /// Whether it may have the place that each order keeps for one of these.
    pub may_have_place: bool,
}

/// The priority of transactions that nobody might pay for.
pub(crate) const AFTER_ALL_OTHERS: i64 = i64::MIN;

/// The priority just above it, of transactions that only a few orders have room for, whatever else
/// waits. The application takes them out of their turn.
pub(crate) const FOR_FEW_ORDERS: i64 = i64::MIN + 1;

/// The part of the mempool, one of so many, for transactions of the lowest priority. It may cost
/// nothing to send them, so they must not keep each other out for ever.
const BEHIND_SHARE: usize = 8;

/// The part of it for those that few orders have room for. They would wait there for hours.
const FEW_SHARE: usize = 16;

/// How much waits at most, and how fast it is passed on. The times are in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MempoolSettings {
    /// The transactions that wait.
    pub max_transactions: usize,
    /// Their size in bytes.
    pub max_bytes: usize,
    /// The largest transaction, with its witness.
    pub max_transaction: usize,
    /// The transactions to remember, to refuse them when they come again.
    pub remembered: usize,
    /// The transactions of decided blocks to remember, to say so when they come again.
    pub committed: usize,
    /// Whether to remember those the application refused, with its answer.
    pub remembers_refused: bool,
    /// The blocks a transaction may wait for, or 0 for no limit.
    pub max_blocks: i64,
    /// How long a transaction may wait, or 0 for no limit.
    pub max_age: i64,
    /// How many transactions each peer gets in a second, or 0 for no limit. Ten times as many can
    /// go at once. Tenderdash drops what comes faster than its own limit, and nobody sends it again.
    pub sent_per_second: f64,
}

impl Default for MempoolSettings {
    fn default() -> Self {
        Self {
            max_transactions: 5000,
            max_bytes: 1 << 30,
            max_transaction: 1 << 20,
            remembered: 10_000,
            committed: 10_000,
            remembers_refused: false,
            max_blocks: 0,
            max_age: 0,
            sent_per_second: 0.0,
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
    /// A block of this height has it.
    Committed(i64),
    /// The application refused it before, with this answer.
    Refused(Box<ResponseCheckTx>),
    /// It is too large.
    TooLarge,
    /// No block has room for it.
    NoRoom(Dropped),
    /// No block may hold it with its witness, or without the one it needs.
    BadWitness(WitnessError),
}

/// Why the chain does not take a transaction with its witness.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WitnessError {
    /// They do not belong together.
    #[error("malformed transaction and witness pair: {0}")]
    Malformed(String),
    /// The chain has no witnesses yet, or does not allow any.
    #[error("witnesses are forbidden")]
    Forbidden,
    /// It takes more than all witnesses of a block may.
    #[error("witness too large: it takes {actual} bytes in a sidecar, max {max}")]
    TooLarge {
        /// The limit.
        max: i64,
        /// What the witness takes.
        actual: i64,
    },
}

/// What the parameters in force say of witnesses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WitnessRules {
    /// Whether there can be any.
    is_active: bool,
    max_bytes: i64,
}

impl WitnessRules {
    fn of(params: &ConsensusParams) -> Self {
        Self {
            is_active: params.commits_to_all(),
            max_bytes: params.max_witness_bytes,
        }
    }

    fn check(self, offered: &Witnessed) -> Result<(), WitnessError> {
        let Witnessed {
            transaction,
            witness,
        } = offered;
        if self.is_active {
            check_witness(transaction, witness)
                .map_err(|error| WitnessError::Malformed(error.to_string()))?;
        }
        if witness.is_empty() {
            return Ok(());
        }
        if !self.is_active || self.max_bytes <= 0 {
            return Err(WitnessError::Forbidden);
        }
        let actual = witness_size(witness);
        match actual > self.max_bytes {
            true => Err(WitnessError::TooLarge {
                max: self.max_bytes,
                actual,
            }),
            false => Ok(()),
        }
    }
}

/// Why a transaction that the application finds good does not wait for a block.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Dropped {
    /// It waits already.
    #[error("tx already exists in cache")]
    Known,
    /// A block of this height has it.
    #[error("tx already committed at height {0}")]
    Committed(i64),
    /// Its sender has another one that waits.
    #[error("tx from the same sender already exists in mempool")]
    SameSender,
    /// There is no room, and nothing less important that could make way.
    #[error(
        "mempool is full: number of txs {count} (max: {max}), total txs bytes {bytes} \
         (max: {max_bytes})"
    )]
    Full {
        /// The transactions that wait.
        count: usize,
        /// How many can.
        max: usize,
        /// Their size.
        bytes: usize,
        /// How large they can be together.
        max_bytes: usize,
    },
    /// The chain's rules for witnesses changed meanwhile.
    #[error(transparent)]
    BadWitness(WitnessError),
    /// It takes more than all transactions of a block may.
    #[error("tx size is too big: {size}, max: {max}")]
    TooBig {
        /// The size it takes in a block.
        size: i64,
        /// The limit.
        max: i64,
    },
    /// It wants more gas than a block has, or less than none.
    #[error("gas wanted {wanted} is negative or greater than max gas {max}")]
    TooMuchGas {
        /// What it wants.
        wanted: i64,
        /// The limit.
        max: i64,
    },
}

/// What one block has room for. Something larger would keep all that is less important waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Room {
    bytes: i64,
    /// Without a limit when negative.
    gas: i64,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            bytes: i64::MAX,
            gas: -1,
        }
    }
}

impl Room {
    fn of(params: &ConsensusParams) -> Self {
        Self {
            bytes: params.room_for_transactions().unwrap_or_default(),
            gas: params.block_max_gas,
        }
    }

    fn check_size(self, transaction: &[u8]) -> Result<(), Dropped> {
        let (size, max) = (encoded_size(transaction), self.bytes);
        match size > max {
            true => Err(Dropped::TooBig { size, max }),
            false => Ok(()),
        }
    }

    fn check_gas(self, wanted: i64) -> Result<(), Dropped> {
        let max = self.gas;
        match max >= 0 && !(0..=max).contains(&wanted) {
            true => Err(Dropped::TooMuchGas { wanted, max }),
            false => Ok(()),
        }
    }
}

type Hash = [u8; 32];

/// For how many heights a refused transaction comes after all others, and how often that doubles.
const SHORTEST_STEP_BACK: i64 = 4;
const LONGEST_STEP_BACK: u32 = 6;

/// For how many heights to remember the turn of what was ordered. Its block comes sooner than that.
const TURNS_KEPT: i64 = 16;

#[derive(Debug)]
struct Waiting {
    offered: Arc<Witnessed>,
    priority: i64,
    gas: i64,
    sender: String,
    party: Party,
    /// The peers that have it.
    peers: BTreeSet<u64>,
    height: i64,
    since: i64,
    /// How often it was refused for a block when it was its turn.
    refusals: u32,
    /// The height until which it comes after all others.
    behind_until: i64,
    /// Its place among those of its priority: its number, or a later one once another one of the same
    /// signer was ordered.
    turn: u64,
    /// Whether its block left it out before.
    came_back: bool,
    /// When it was checked last, as a place among all checks.
    checked: u64,
}

impl Waiting {
    /// Whether it has the lowest priority.
    fn is_last(&self) -> bool {
        self.priority == AFTER_ALL_OTHERS
    }

    /// Among whom it takes turns, if it does.
    fn turns(&self) -> Option<(i64, Option<Hash>)> {
        match self.priority {
            AFTER_ALL_OTHERS => Some((self.priority, self.party.signer)),
            FOR_FEW_ORDERS => Some((self.priority, self.party.payer)),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// The transactions by the order they came in.
    waiting: BTreeMap<u64, Waiting>,
    by_hash: HashMap<Hash, u64>,
    by_sender: HashMap<String, u64>,
    bytes: usize,
    next: u64,
    /// How many checks have ended well.
    checks: u64,
    /// What came lately, with the refusals, and the order it came in.
    known: HashMap<Hash, Option<Box<ResponseCheckTx>>>,
    known_order: VecDeque<Hash>,
    /// The heights of what was decided lately, and the order that came in.
    committed: HashMap<Hash, i64>,
    committed_order: VecDeque<Hash>,
    height: i64,
    witness_rules: WitnessRules,
    room: Room,
    /// Whether the node was told at this height that transactions wait.
    is_announced: bool,
    /// Those that their block left out after they were ordered, to be checked again.
    left_out: VecDeque<Witnessed>,
    /// The turns of those that were ordered lately, and the heights of their orders. No turn if one
    /// came back before.
    ordered_turns: VecDeque<(i64, Hash, Option<u64>)>,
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

fn size_of(offered: &Witnessed) -> usize {
    offered.transaction.len() + offered.witness.len()
}

impl State {
    /// The turn that a transaction had when it was ordered lately, if it was.
    fn earlier_turn(&self, hash: &Hash) -> Option<Option<u64>> {
        let turns = self.ordered_turns.iter().rev();
        let mut same = turns.filter(|(_, ordered, _)| ordered == hash);
        same.next().map(|(.., turn)| *turn)
    }

    /// Follows the chain, or the one of its orders, which is ahead of it.
    fn follow_height(&mut self, height: i64) {
        if height > self.height {
            self.height = height;
            self.is_announced = false;
        }
    }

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

    fn commit(&mut self, hash: Hash, height: i64, most: usize) {
        if self.committed.insert(hash, height).is_none() {
            self.committed_order.push_back(hash);
        }
        while self.committed_order.len() > most {
            if let Some(oldest) = self.committed_order.pop_front() {
                self.committed.remove(&oldest);
            }
        }
    }

    fn forget(&mut self, hash: &Hash) {
        if self.known.remove(hash).is_some() {
            self.known_order.retain(|known| known != hash);
        }
    }

    /// Forgets what came lately. What was refused under other rules may come again.
    fn forget_all(&mut self) {
        self.known.clear();
        self.known_order.clear();
    }

    fn remove(&mut self, number: u64) -> Option<Waiting> {
        let waiting = self.waiting.remove(&number)?;
        self.by_hash.remove(&hash(&waiting.offered.transaction));
        self.by_sender.remove(&waiting.sender);
        self.bytes -= size_of(&waiting.offered);
        Some(waiting)
    }

    /// Drops a transaction that may come again.
    fn remove_and_forget(&mut self, number: u64) {
        if let Some(waiting) = self.remove(number) {
            self.forget(&hash(&waiting.offered.transaction));
        }
    }

    /// Drops the transactions of which something is true. They may come again.
    fn remove_and_forget_if(&mut self, is_over: impl Fn(&Waiting) -> bool) {
        let over: Vec<u64> = self
            .waiting
            .iter()
            .filter(|(_, waiting)| is_over(waiting))
            .map(|(number, _)| *number)
            .collect();
        for number in over {
            self.remove_and_forget(number);
        }
    }

    /// Whether a transaction waits. If so, the peer that sent it is known to have it.
    fn is_waiting(&mut self, hash: &Hash, peer: Option<u64>) -> bool {
        let Some(number) = self.by_hash.get(hash) else {
            return false;
        };
        if let Some(waiting) = self.waiting.get_mut(number) {
            waiting.peers.extend(peer);
        }
        true
    }

    /// Takes in that the application refused a transaction.
    fn refuse(&mut self, hash: &Hash, answer: ResponseCheckTx, is_remembered: bool) {
        if !is_remembered {
            self.forget(hash);
        } else if let Some(known) = self.known.get_mut(hash) {
            *known = Some(Box::new(answer));
        }
    }

    fn has_room(&self, size: usize, settings: &MempoolSettings) -> bool {
        self.waiting.len() < settings.max_transactions && self.bytes + size <= settings.max_bytes
    }

    /// Makes room among the transactions of a priority that has only a share of the mempool. When it
    /// is full, whoever has the most of them makes way for those who have fewer.
    fn make_room_behind(
        &mut self,
        priority: i64,
        payer: Option<Hash>,
        settings: &MempoolSettings,
    ) -> bool {
        let share = match priority {
            AFTER_ALL_OTHERS => BEHIND_SHARE,
            FOR_FEW_ORDERS => FEW_SHARE,
            _ => return true,
        };
        let mut payers: HashMap<Option<Hash>, (usize, u64)> = HashMap::new();
        let mut count = 0;
        let same = self.waiting.iter();
        for (number, waiting) in same.filter(|(_, one)| one.priority == priority) {
            count += 1;
            let (own, last) = payers.entry(waiting.party.payer).or_default();
            *own += 1;
            *last = *number;
        }
        if count < (settings.max_transactions / share).max(1) {
            return true;
        }
        let own = payers.get(&payer).map_or(0, |(own, _)| *own);
        let most = payers
            .into_values()
            .max()
            .filter(|(most, _)| *most > own + 1);
        if let Some((_, last)) = most {
            self.remove_and_forget(last);
        }
        most.is_some()
    }

    /// Puts what else these have among those that take turns behind all others that wait there now.
    fn end_turns(&mut self, ended: &BTreeSet<(i64, Option<Hash>)>) {
        if ended.is_empty() {
            return;
        }
        let turn = self.next;
        self.next += 1;
        for waiting in self.waiting.values_mut() {
            if waiting.turns().is_some_and(|turns| ended.contains(&turns)) {
                waiting.turn = turn;
            }
        }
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
            .map(|(_, _, number)| size_of(&self.waiting[number].offered))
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
            self.remove_and_forget(number);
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

    /// Whether a block may hold a transaction with its witness, as far as this node can tell.
    pub fn check_witness(&self, offered: &Witnessed) -> Result<(), WitnessError> {
        self.state().witness_rules.check(offered)
    }

    /// Looks at a transaction from a peer, or from a client of this node. A client hears why the
    /// application refused it before.
    pub fn admit(&self, offered: &Witnessed, peer: Option<u64>) -> Admission {
        if size_of(offered) > self.settings.max_transaction {
            return Admission::TooLarge;
        }
        let hash = hash(&offered.transaction);
        let mut state = self.state();
        let committed = state.committed.get(&hash).copied();
        match (state.witness_rules.check(offered), committed) {
            (Err(error @ WitnessError::Malformed(_)), _) | (Err(error), None) => {
                return Admission::BadWitness(error);
            }
            (_, Some(height)) => {
                return match peer {
                    None => Admission::Committed(height),
                    Some(_) => Admission::Known,
                };
            }
            (Ok(()), None) => {}
        }
        if let Err(error) = state.room.check_size(&offered.transaction) {
            return Admission::NoRoom(error);
        }
        if state.is_waiting(&hash, peer) {
            return Admission::Known;
        }
        if state.remember(hash, self.settings.remembered) {
            return Admission::Check;
        }
        match state.known.get(&hash).cloned().flatten() {
            Some(refusal) if peer.is_none() => Admission::Refused(refusal),
            _ => Admission::Known,
        }
    }

    /// Takes in what the application answered about a transaction. Gives whether it waits now, or
    /// why it does not although the application finds it good.
    pub fn insert(
        &self,
        offered: Witnessed,
        peer: Option<u64>,
        answer: Result<ResponseCheckTx, String>,
        now: i64,
    ) -> Result<bool, Dropped> {
        self.insert_of(Party::default(), offered, peer, answer, now)
    }

    /// Does the same for one behind which somebody stands.
    pub(crate) fn insert_of(
        &self,
        party: Party,
        offered: Witnessed,
        peer: Option<u64>,
        answer: Result<ResponseCheckTx, String>,
        now: i64,
    ) -> Result<bool, Dropped> {
        let (hash, size) = (hash(&offered.transaction), size_of(&offered));
        let mut state = self.state();
        let answer = match answer {
            Ok(answer) if answer.code == 0 => answer,
            Ok(answer) => {
                state.refuse(&hash, answer, self.settings.remembers_refused);
                return Ok(false);
            }
            Err(_) => {
                state.forget(&hash);
                return Ok(false);
            }
        };
        // A block can have taken it, or the rules can have changed, while the application looked
        // at it.
        if state.is_waiting(&hash, peer) {
            return Err(Dropped::Known);
        }
        if let Some(height) = state.committed.get(&hash) {
            return Err(Dropped::Committed(*height));
        }
        if !answer.sender.is_empty() && state.by_sender.contains_key(&answer.sender) {
            state.forget(&hash);
            return Err(Dropped::SameSender);
        }
        if let Err(error) = state.witness_rules.check(&offered) {
            state.forget(&hash);
            return Err(Dropped::BadWitness(error));
        }
        if let Err(error) = state.room.check_size(&offered.transaction) {
            state.forget(&hash);
            return Err(error);
        }
        if let Err(error) = state.room.check_gas(answer.gas_wanted) {
            if !self.settings.remembers_refused {
                state.forget(&hash);
            }
            return Err(error);
        }
        let has_share = state.make_room_behind(answer.priority, party.payer, &self.settings);
        if !has_share || !state.make_room(size, answer.priority, &self.settings) {
            state.forget(&hash);
            return Err(Dropped::Full {
                count: state.waiting.len(),
                max: self.settings.max_transactions,
                bytes: state.bytes,
                max_bytes: self.settings.max_bytes,
            });
        }
        let number = state.next;
        state.next += 1;
        state.checks += 1;
        // One that comes back from its block, which may have had no room for it, goes on waiting where
        // it did. If nobody might pay for it, only once.
        let earlier = state.earlier_turn(&hash);
        let turn = earlier.flatten().unwrap_or(number);
        state.bytes += size;
        state.by_hash.insert(hash, number);
        if !answer.sender.is_empty() {
            state.by_sender.insert(answer.sender.clone(), number);
        }
        let (height, checked) = (state.height, state.checks);
        state.waiting.insert(
            number,
            Waiting {
                offered: Arc::new(offered),
                priority: answer.priority,
                gas: answer.gas_wanted,
                sender: answer.sender,
                party,
                peers: peer.into_iter().collect(),
                height,
                since: now,
                refusals: 0,
                behind_until: 0,
                turn,
                came_back: earlier.is_some(),
                checked,
            },
        );
        Ok(true)
    }

    /// Whether to tell the node that transactions wait. That is news once a height.
    pub fn announce(&self) -> bool {
        let mut state = self.state();
        let is_news = !state.is_announced && !state.waiting.is_empty();
        state.is_announced |= is_news;
        is_news
    }

    /// The next transaction from a number on that a peer does not have, with its own number.
    pub fn next_for(&self, peer: u64, from: u64) -> Option<(u64, Arc<Witnessed>)> {
        let state = self.state();
        let mut later = state.waiting.range(from..);
        let (number, waiting) = later.find(|(_, waiting)| !waiting.peers.contains(&peer))?;
        Some((*number, waiting.offered.clone()))
    }

    /// All transactions, to check them again: first those whose last check is longest ago.
    pub fn all(&self) -> Vec<Arc<Witnessed>> {
        let state = self.state();
        let mut all: Vec<_> = state.waiting.values().collect();
        all.sort_by_key(|waiting| waiting.checked);
        let all = all.into_iter();
        all.map(|waiting| waiting.offered.clone()).collect()
    }

    /// Takes in what the application answered when it checked a transaction again, and who stands
    /// behind it.
    pub(crate) fn checked_again(&self, transaction: &[u8], party: Party, answer: ResponseCheckTx) {
        let hash = hash(transaction);
        let mut state = self.state();
        let Some(number) = state.by_hash.get(&hash).copied() else {
            return;
        };
        let has_room = state.room.check_gas(answer.gas_wanted).is_ok();
        if answer.code == 0 && has_room {
            state.checks += 1;
            let checked = state.checks;
            if let Some(waiting) = state.waiting.get_mut(&number) {
                waiting.priority = answer.priority;
                waiting.party = party;
                waiting.checked = checked;
            }
            return;
        }
        state.remove(number);
        if answer.code != 0 {
            state.refuse(&hash, answer, self.settings.remembers_refused);
        } else if !self.settings.remembers_refused {
            state.forget(&hash);
        }
    }

    /// A transaction that waits, by its hash.
    pub fn find(&self, hash: &Hash) -> Option<Arc<Witnessed>> {
        let state = self.state();
        let number = state.by_hash.get(hash)?;
        Some(state.waiting.get(number)?.offered.clone())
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
        state.forget_all();
    }

    /// The limits.
    pub fn settings(&self) -> &MempoolSettings {
        &self.settings
    }

    /// Gives the next transaction that came back. What is known of it does not count any more.
    pub(crate) fn take_left_out(&self) -> Option<Witnessed> {
        let mut state = self.state();
        let offered = state.left_out.pop_front()?;
        state.forget(&hash(&offered.transaction));
        Some(offered)
    }

    /// The number of transactions that wait, and their size.
    pub fn size(&self) -> (usize, usize) {
        let state = self.state();
        (state.waiting.len(), state.bytes)
    }

    /// All transactions, in the order blocks take them.
    pub fn list(&self) -> Vec<Arc<Witnessed>> {
        let sorted = self.sorted().into_iter();
        sorted.map(|candidate| candidate.offered).collect()
    }

    /// All transactions with their gas, in the order blocks take them. Nobody waits for the
    /// sorting.
    pub(crate) fn sorted(&self) -> Vec<Candidate> {
        let mut waiting: Vec<_> = {
            let state = self.state();
            let waiting = state.waiting.iter();
            waiting
                .map(|(number, waiting)| {
                    let is_behind = waiting.behind_until > state.height;
                    let place = (waiting.turn, *number);
                    let order = (is_behind, Reverse(waiting.priority), place);
                    let candidate = Candidate {
                        offered: waiting.offered.clone(),
                        gas: waiting.gas,
                        may_have_place: waiting.is_last() && waiting.party.may_have_place,
                        is_for_few: waiting.priority == FOR_FEW_ORDERS,
                    };
                    (order, candidate)
                })
                .collect()
        };
        waiting.sort_unstable_by_key(|(order, _)| *order);
        let sorted = waiting.into_iter();
        sorted.map(|(_, candidate)| candidate).collect()
    }

    /// The gas that a block has room for, or a negative number for any.
    pub(crate) fn max_gas(&self) -> i64 {
        self.state().room.gas
    }

    /// Puts transactions behind all others for a few heights, and for longer each time. They had
    /// their chance, and must not stand in the way of the rest again, whatever they pay: those that
    /// are refused pay nothing.
    pub(crate) fn put_last<'a>(&self, transactions: impl Iterator<Item = &'a [u8]>) {
        let mut state = self.state();
        for transaction in transactions {
            let hash = hash(transaction);
            let Some(old) = state.by_hash.get(&hash).copied() else {
                continue;
            };
            let height = state.height;
            let Some(mut waiting) = state.waiting.remove(&old) else {
                continue;
            };
            if waiting.behind_until <= height {
                let heights = SHORTEST_STEP_BACK << waiting.refusals.min(LONGEST_STEP_BACK);
                waiting.behind_until = height.saturating_add(heights);
                waiting.refusals += 1;
            }
            let number = state.next;
            state.next += 1;
            waiting.turn = number;
            state.by_hash.insert(hash, number);
            if !waiting.sender.is_empty() {
                state.by_sender.insert(waiting.sender.clone(), number);
            }
            state.waiting.insert(number, waiting);
        }
    }

    /// Follows the parameters that hold for the next block. What waits and cannot be in it goes.
    pub fn follow_params(&self, params: &ConsensusParams) {
        let mut state = self.state();
        let room = Room::of(params);
        if state.room != room {
            state.room = room;
            state.remove_and_forget_if(|waiting| {
                let size = room.check_size(&waiting.offered.transaction);
                size.and_then(|()| room.check_gas(waiting.gas)).is_err()
            });
            state.forget_all();
        }
        let (old, new) = (state.witness_rules, WitnessRules::of(params));
        if old == new {
            return;
        }
        state.witness_rules = new;
        let is_other = old.is_active != new.is_active || (old.max_bytes > 0) != (new.max_bytes > 0);
        if is_other {
            state.forget_all();
        }
        state.remove_and_forget_if(|waiting| new.check(&waiting.offered).is_err());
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
        state.remove_and_forget_if(|waiting| {
            (max_blocks > 0 && height - waiting.height > max_blocks)
                || (max_age > 0 && now - waiting.since > max_age)
        });
    }
}

impl Transactions for Mempool {
    fn take(&mut self, max_bytes: i64, max_gas: i64, max_witness_bytes: i64) -> Vec<Witnessed> {
        let mut space = Space::new(max_bytes, max_gas, max_witness_bytes);
        let mut taken = Vec::new();
        for candidate in self.sorted() {
            if space.take(&candidate) {
                taken.push(candidate.offered.as_ref().clone());
            } else if space.is_over() {
                break;
            }
        }
        taken
    }

    fn remove(&mut self, transaction: &[u8]) {
        let mut state = self.state();
        if let Some(number) = state.by_hash.get(&hash(transaction)).copied() {
            state.remove(number);
        }
    }

    fn follow_params(&mut self, params: &ConsensusParams) {
        Self::follow_params(self, params);
    }

    fn ordered(&mut self, height: i64, transactions: &[Vec<u8>]) {
        let mut state = self.state();
        state.follow_height(height);
        let mut ended = BTreeSet::new();
        for transaction in transactions {
            let hash = hash(transaction);
            // Whoever sends it again hears that it is known.
            state.remember(hash, self.settings.remembered);
            if let Some(number) = state.by_hash.get(&hash).copied() {
                let waiting = state.waiting.get(&number);
                ended.extend(waiting.and_then(Waiting::turns));
                let turn = waiting.map(|waiting| {
                    let has_turn = !(waiting.is_last() && waiting.came_back);
                    (height, hash, has_turn.then_some(waiting.turn))
                });
                state.ordered_turns.extend(turn);
                state.remove(number);
            }
        }
        state.end_turns(&ended);
        let is_old = |(ordered, ..): &(i64, Hash, Option<u64>)| ordered + TURNS_KEPT < height;
        while state.ordered_turns.front().is_some_and(is_old) {
            state.ordered_turns.pop_front();
        }
    }

    fn came_back(&mut self, transactions: Vec<Witnessed>) {
        self.state().left_out.extend(transactions);
    }

    fn decided(&mut self, height: i64, transactions: &[Vec<u8>], results: &[ExecTxResult]) {
        let mut state = self.state();
        state.follow_height(height);
        for (transaction, result) in transactions.iter().zip(results) {
            let hash = hash(transaction);
            state.commit(hash, height, self.settings.committed);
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

    fn plain(transaction: &[u8]) -> Witnessed {
        Witnessed::from(transaction.to_vec())
    }

    fn take(mempool: &mut Mempool, max_bytes: i64, max_gas: i64) -> Vec<Vec<u8>> {
        let taken = mempool.take(max_bytes, max_gas, 0).into_iter();
        taken.map(|offered| offered.transaction).collect()
    }

    fn add(mempool: &Mempool, transaction: &[u8], priority: i64) -> bool {
        let offered = plain(transaction);
        assert_eq!(mempool.admit(&offered, None), Admission::Check);
        mempool.insert(offered, None, answer(priority), 0) == Ok(true)
    }

    fn list(mempool: &Mempool) -> Vec<Vec<u8>> {
        let list = mempool.list().into_iter();
        list.map(|offered| offered.transaction.clone()).collect()
    }

    #[test]
    fn should_give_blocks_the_most_important_transactions() {
        let mut mempool = mempool(MempoolSettings::default());
        assert!(!mempool.announce());
        for (transaction, priority) in [(b"a", 1), (b"b", 3), (b"c", 3), (b"d", 2)] {
            assert!(add(&mempool, transaction, priority));
        }
        assert!(mempool.announce() && !mempool.announce());
        assert_eq!(take(&mut mempool, -1, -1), [b"b", b"c", b"d", b"a"]);
        // Each takes three bytes and ten units of gas.
        assert_eq!(take(&mut mempool, 6, -1), [b"b", b"c"]);
        assert_eq!(take(&mut mempool, -1, 35), [b"b", b"c", b"d"]);

        let results = [ExecTxResult::default(), ExecTxResult::default()];
        mempool.decided(2, &[b"b".to_vec(), b"x".to_vec()], &results);
        assert_eq!(take(&mut mempool, -1, -1), [b"c", b"d", b"a"]);
        assert!(mempool.announce());
        // What was decided does not come back, whether it waited here or not.
        assert_eq!(mempool.admit(&plain(b"b"), None), Admission::Committed(2));
        assert_eq!(mempool.admit(&plain(b"x"), Some(1)), Admission::Known);
        mempool.clear();
        assert_eq!(mempool.admit(&plain(b"x"), None), Admission::Committed(2));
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
        assert_eq!(mempool.admit(&plain(b"b"), None), Admission::Check);
    }

    #[test]
    fn should_say_why_a_good_transaction_does_not_wait() {
        let mempool = mempool(MempoolSettings {
            max_transactions: 1,
            ..MempoolSettings::default()
        });
        let of_sender = || {
            Ok(ResponseCheckTx {
                sender: "sender".to_string(),
                ..Default::default()
            })
        };
        let insert = |transaction: &[u8], answer| {
            let offered = plain(transaction);
            mempool.insert(offered, Some(1), answer, 0)
        };
        assert_eq!(insert(b"a", of_sender()), Ok(true));
        assert_eq!(insert(b"a", of_sender()), Err(Dropped::Known));
        assert_eq!(insert(b"b", of_sender()), Err(Dropped::SameSender));
        assert!(matches!(
            insert(b"c", answer(0)),
            Err(Dropped::Full { count: 1, .. })
        ));
        // A block takes it while the application looks at it.
        assert_eq!(mempool.admit(&plain(b"d"), None), Admission::Check);
        let mut pool = mempool.clone();
        pool.decided(5, &[b"d".to_vec()], &[ExecTxResult::default()]);
        assert_eq!(insert(b"d", answer(0)), Err(Dropped::Committed(5)));
        // They can come again.
        assert_eq!(mempool.admit(&plain(b"b"), None), Admission::Check);
        assert_eq!(mempool.admit(&plain(b"c"), None), Admission::Check);
    }

    #[test]
    fn should_remember_refusals_only_when_told_to() {
        let forgetful = mempool(MempoolSettings::default());
        assert_eq!(forgetful.admit(&plain(b"a"), None), Admission::Check);
        assert_eq!(forgetful.insert(plain(b"a"), None, refusal(), 0), Ok(false));
        assert_eq!(forgetful.admit(&plain(b"a"), None), Admission::Check);

        let mempool = mempool(MempoolSettings {
            remembers_refused: true,
            ..MempoolSettings::default()
        });
        assert_eq!(mempool.admit(&plain(b"a"), Some(1)), Admission::Check);
        assert_eq!(
            mempool.insert(plain(b"a"), Some(1), refusal(), 0),
            Ok(false)
        );
        assert_eq!(mempool.admit(&plain(b"a"), Some(1)), Admission::Known);
        assert!(matches!(
            mempool.admit(&plain(b"a"), None),
            Admission::Refused(_)
        ));
    }

    #[test]
    fn should_send_peers_only_what_they_lack() {
        let mempool = mempool(MempoolSettings::default());
        assert_eq!(mempool.admit(&plain(b"a"), Some(1)), Admission::Check);
        assert_eq!(mempool.insert(plain(b"a"), Some(1), answer(0), 0), Ok(true));
        assert!(add(&mempool, b"b", 0));
        assert_eq!(mempool.next_for(1, 0), Some((1, Arc::new(plain(b"b")))));
        assert_eq!(mempool.next_for(1, 2), None);
        assert_eq!(mempool.next_for(2, 0), Some((0, Arc::new(plain(b"a")))));
        assert_eq!(mempool.admit(&plain(b"b"), Some(2)), Admission::Known);
        assert_eq!(mempool.next_for(2, 1), None);
    }

    #[test]
    fn should_give_those_first_that_nobody_checked_for_longest() {
        let mempool = mempool(MempoolSettings::default());
        assert!(add(&mempool, b"a", 0) && add(&mempool, b"b", 9) && add(&mempool, b"c", 0));
        let all = || {
            let all = mempool.all().into_iter();
            all.flat_map(|one| one.transaction.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(all(), b"abc");
        mempool.checked_again(b"a", Party::default(), ResponseCheckTx::default());
        assert_eq!(all(), b"bca");
        assert!(add(&mempool, b"d", 0));
        assert_eq!(all(), b"bcad");
    }

    /// Somebody else could fill all orders before it otherwise.
    #[test]
    fn should_let_a_transaction_wait_on_where_it_did_when_its_block_had_no_room_for_it() {
        let mut mempool = mempool(MempoolSettings::default());
        for transaction in [b"a", b"b", b"c"] {
            assert!(add(&mempool, transaction, 1));
        }
        mempool.ordered(1, &[b"a".to_vec(), b"b".to_vec()]);
        assert!(add(&mempool, b"d", 1));
        let come_back = |mempool: &mut Mempool, transaction: &[u8], priority| {
            mempool.came_back(vec![plain(transaction)]);
            let offered = mempool.take_left_out().expect("it came back");
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            assert_eq!(mempool.insert(offered, None, answer(priority), 0), Ok(true));
            list(mempool)
        };
        assert_eq!(come_back(&mut mempool, b"b", 1), [b"b", b"c", b"d"]);
        assert_eq!(come_back(&mut mempool, b"a", 1), [b"a", b"b", b"c", b"d"]);

        // One that nobody might pay for goes behind the others the second time.
        mempool.ordered(2, &[b"a".to_vec()]);
        assert_eq!(
            come_back(&mut mempool, b"a", AFTER_ALL_OTHERS),
            [b"b", b"c", b"d", b"a"]
        );
        assert!(add(&mempool, b"e", AFTER_ALL_OTHERS));
        mempool.ordered(3, &[b"a".to_vec()]);
        assert_eq!(
            come_back(&mut mempool, b"a", AFTER_ALL_OTHERS),
            [b"b", b"c", b"d", b"e", b"a"]
        );
        assert!(mempool.discard(&Sha256::digest(b"e").into()));
        assert!(mempool.discard(&Sha256::digest(b"a").into()));

        // Later nobody remembers.
        mempool.ordered(4, &[b"b".to_vec()]);
        mempool.ordered(5 + TURNS_KEPT, &[]);
        mempool.came_back(vec![plain(b"b")]);
        let offered = mempool.take_left_out().expect("it came back");
        assert_eq!(mempool.admit(&offered, None), Admission::Check);
        assert_eq!(mempool.insert(offered, None, answer(1), 0), Ok(true));
        assert_eq!(list(&mempool), [b"c", b"d", b"b"]);
    }

    /// An order has room for one of these at a time when others fill it.
    #[test]
    fn should_give_a_turn_to_each_of_those_who_may_not_pay() {
        let mut mempool = Mempool::new(MempoolSettings::default(), 1);
        // All of them name the same sponsor, whom that does not cost a turn.
        let signed_by = |signer: u8| Party {
            payer: Some([9; 32]),
            signer: Some([signer; 32]),
            may_have_place: true,
        };
        let add_of = |mempool: &Mempool, signer: u8, name: &str| {
            let answer = ResponseCheckTx {
                priority: AFTER_ALL_OTHERS,
                sender: name.to_string(),
                ..Default::default()
            };
            let offered = Witnessed::from(name.as_bytes().to_vec());
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            mempool.insert_of(signed_by(signer), offered, None, Ok(answer), 0)
        };
        for name in ["a1", "a2", "a3"] {
            assert_eq!(add_of(&mempool, 1, name), Ok(true));
        }
        assert_eq!(add_of(&mempool, 2, "b1"), Ok(true));
        assert!(add(&mempool, b"sure1", 0) && add(&mempool, b"sure2", 0));
        let order = |mempool: &mut Mempool, height: i64, name: &str| {
            mempool.ordered(height, &[name.as_bytes().to_vec()]);
            let sorted = mempool.sorted().into_iter();
            let names = sorted.map(|one| (one.offered.transaction.clone(), one.may_have_place));
            let names = names.map(|(name, has)| (String::from_utf8(name).unwrap(), has));
            let (last, sure): (Vec<_>, Vec<_>) = names.partition(|(_, has)| *has);
            assert!(sure.iter().all(|(name, _)| name.starts_with("sure")));
            last.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(order(&mut mempool, 1, "sure1"), ["a1", "a2", "a3", "b1"]);
        assert_eq!(order(&mut mempool, 2, "a1"), ["b1", "a2", "a3"]);
        // Whoever came meanwhile waited longer than the next one of the first.
        assert_eq!(add_of(&mempool, 3, "c1"), Ok(true));
        assert_eq!(order(&mut mempool, 3, "b1"), ["a2", "a3", "c1"]);
        assert_eq!(order(&mut mempool, 4, "a2"), ["c1", "a3"]);
        // One that nobody might pay for only since the last block belongs to somebody too.
        let doubtful = ResponseCheckTx {
            priority: AFTER_ALL_OTHERS,
            ..Default::default()
        };
        mempool.checked_again(b"sure2", signed_by(1), doubtful);
        assert_eq!(order(&mut mempool, 5, "a3"), ["c1", "sure2"]);
    }

    /// A payer can send as many of these as it likes, each from another key.
    #[test]
    fn should_give_a_turn_to_each_payer_of_what_few_orders_have_room_for() {
        let settings = MempoolSettings {
            max_transactions: 64,
            ..MempoolSettings::default()
        };
        let mut mempool = Mempool::new(settings, 1);
        let add_of = |mempool: &Mempool, payer: u8, name: &str| {
            let answer = ResponseCheckTx {
                priority: FOR_FEW_ORDERS,
                sender: name.to_string(),
                ..Default::default()
            };
            let party = Party {
                payer: Some([payer; 32]),
                signer: Some(Sha256::digest(name).into()),
                may_have_place: true,
            };
            let offered = Witnessed::from(name.as_bytes().to_vec());
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            mempool.insert_of(party, offered, None, Ok(answer), 0) == Ok(true)
        };
        for name in ["a1", "a2", "a3", "a4"] {
            assert!(add_of(&mempool, 1, name));
        }
        assert!(!add_of(&mempool, 1, "a5"), "that is a sixteenth");
        assert!(add(&mempool, b"last", AFTER_ALL_OTHERS) && add(&mempool, b"sure", 0));
        assert!(add_of(&mempool, 2, "b1"), "it takes the place of a4");
        let order = |mempool: &mut Mempool, height: i64, name: &str| {
            mempool.ordered(height, &[name.as_bytes().to_vec()]);
            for one in mempool.sorted() {
                let is_for_few = !matches!(&one.offered.transaction[..], b"last" | b"sure");
                assert_eq!((one.is_for_few, one.may_have_place), (is_for_few, false));
            }
            let names = list(mempool).into_iter().map(String::from_utf8);
            names.map(Result::unwrap).collect::<Vec<_>>()
        };
        assert_eq!(
            order(&mut mempool, 1, "a1"),
            ["sure", "b1", "a2", "a3", "last"]
        );
        assert!(add_of(&mempool, 3, "c1"));
        assert_eq!(
            order(&mut mempool, 2, "b1"),
            ["sure", "a2", "a3", "c1", "last"]
        );
        assert_eq!(order(&mut mempool, 3, "a2"), ["sure", "c1", "a3", "last"]);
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
        mempool.checked_again(b"a", Party::default(), refusal().expect("an answer"));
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
            assert_eq!(mempool.admit(&plain(transaction), None), Admission::Check);
        }
        assert_eq!(mempool.admit(&plain(b"c"), None), Admission::Known);
        assert_eq!(mempool.admit(&plain(b"a"), None), Admission::Check);
        assert_eq!(mempool.admit(&plain(b"long"), None), Admission::TooLarge);
    }
    fn witnessed(content: &[u8]) -> Witnessed {
        let hash = Sha256::digest(content);
        Witnessed {
            transaction: [&[0xff, 1], hash.as_slice()].concat(),
            witness: content.to_vec(),
        }
    }

    fn params(max_witness_bytes: i64) -> ConsensusParams {
        ConsensusParams {
            consensus_version: 3,
            block_max_bytes: 10_000,
            block_max_gas: -1,
            max_witness_bytes,
            ..ConsensusParams::default()
        }
    }

    #[test]
    fn should_take_witnesses_only_as_the_parameters_allow() {
        let mempool = mempool(MempoolSettings::default());
        let good = witnessed(b"a witness");
        let bare = plain(&good.transaction);
        let refused = |offered: &Witnessed, wanted: WitnessError| {
            assert_eq!(mempool.admit(offered, None), Admission::BadWitness(wanted));
        };
        // Before there are witnesses, the transaction is like any other.
        refused(&good, WitnessError::Forbidden);
        assert_eq!(mempool.admit(&bare, None), Admission::Check);

        mempool.follow_params(&params(11));
        assert_eq!(
            mempool.admit(&good, None),
            Admission::Check,
            "it is new again"
        );
        for bad in [
            bare,
            Witnessed {
                witness: b"another".to_vec(),
                ..good.clone()
            },
            Witnessed {
                witness: b"one".to_vec(),
                ..plain(b"plain")
            },
        ] {
            let answer = mempool.admit(&bad, None);
            let is_malformed = matches!(answer, Admission::BadWitness(WitnessError::Malformed(_)));
            assert!(is_malformed, "{answer:?}");
        }
        let (max, actual) = (11, 12);
        refused(
            &witnessed(b"a witness."),
            WitnessError::TooLarge { max, actual },
        );
        mempool.follow_params(&params(0));
        refused(&good, WitnessError::Forbidden);
    }

    #[test]
    fn should_not_keep_a_transaction_that_no_block_has_room_for() {
        let mut mempool = mempool(MempoolSettings::default());
        let overhead: i64 = 11 + 726 + 132 + 260;
        let params = |bytes: i64, block_max_gas| ConsensusParams {
            block_max_bytes: overhead + bytes,
            block_max_gas,
            ..ConsensusParams::default()
        };
        mempool.follow_params(&params(6, 10));
        assert_eq!(
            mempool.admit(&plain(b"large"), None),
            Admission::NoRoom(Dropped::TooBig { size: 7, max: 6 })
        );
        let costly = |gas_wanted| {
            let answer = ResponseCheckTx {
                gas_wanted,
                ..answer(9).unwrap()
            };
            let offered = plain(b"gas");
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            mempool.insert(offered, None, Ok(answer), 0)
        };
        assert!(costly(11).is_err());
        assert!(costly(-1).is_err());
        assert!(add(&mempool, b"four", 5));
        assert!(add(&mempool, b"one", 1));

        // What does not fit any more makes way, also when a check says so.
        mempool.follow_params(&params(5, 10));
        assert_eq!(take(&mut mempool, 5, 10), [b"one"]);
        let answer = ResponseCheckTx {
            gas_wanted: 11,
            ..answer(1).unwrap()
        };
        mempool.checked_again(b"one", Party::default(), answer);
        assert_eq!(mempool.size(), (0, 0));
    }

    #[test]
    fn should_look_again_at_a_costly_transaction_once_blocks_have_more_room() {
        let mempool = mempool(MempoolSettings {
            remembers_refused: true,
            ..MempoolSettings::default()
        });
        let with_gas = |block_max_gas| ConsensusParams {
            block_max_bytes: 10_000,
            block_max_gas,
            ..ConsensusParams::default()
        };
        mempool.follow_params(&with_gas(9));
        assert!(!add(&mempool, b"new", 1));
        assert_eq!(mempool.admit(&plain(b"new"), None), Admission::Known);
        mempool.follow_params(&with_gas(10));
        assert!(add(&mempool, b"new", 1));

        // The same goes for one that waited until a check said that it costs more.
        let answer = ResponseCheckTx {
            gas_wanted: 11,
            ..answer(1).unwrap()
        };
        mempool.checked_again(b"new", Party::default(), answer);
        assert_eq!(mempool.admit(&plain(b"new"), None), Admission::Known);
        mempool.follow_params(&with_gas(11));
        assert!(add(&mempool, b"new", 1));
    }

    #[test]
    fn should_drop_transactions_whose_witnesses_do_not_fit_any_more() {
        let mut mempool = mempool(MempoolSettings::default());
        mempool.follow_params(&params(100));
        for offered in [witnessed(b"short"), witnessed(&[7; 60]), plain(b"plain")] {
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            assert_eq!(mempool.insert(offered, None, answer(0), 0), Ok(true));
        }
        // One that does not fit does not keep the later ones from the block.
        let witnesses = |mempool: &mut Mempool, limit| -> Vec<usize> {
            let taken = mempool.take(-1, -1, limit).into_iter();
            taken.map(|offered| offered.witness.len()).collect()
        };
        assert_eq!(witnesses(&mut mempool, 100), [5, 60, 0]);
        assert_eq!(witnesses(&mut mempool, 0), [0]);
        mempool.follow_params(&params(20));
        assert_eq!(mempool.size().0, 2);
        mempool.follow_params(&params(0));
        assert_eq!(list(&mempool), [b"plain"]);
    }

    /// Nobody pays for sure for those of the lowest priority, so they could wait in any number.
    #[test]
    fn should_share_a_part_of_the_room_among_those_who_may_not_pay() {
        let settings = MempoolSettings {
            max_transactions: 40,
            ..MempoolSettings::default()
        };
        let mempool = Mempool::new(settings, 1);
        let add_of = |payer: u8, name: &str| {
            let answer = ResponseCheckTx {
                priority: AFTER_ALL_OTHERS,
                sender: name.to_string(),
                ..Default::default()
            };
            let offered = Witnessed::from(name.as_bytes().to_vec());
            assert_eq!(mempool.admit(&offered, None), Admission::Check);
            let party = Party {
                payer: Some([payer; 32]),
                ..Party::default()
            };
            mempool.insert_of(party, offered, None, Ok(answer), 0) == Ok(true)
        };
        let waiting = || -> Vec<_> {
            let names = list(&mempool).into_iter().map(String::from_utf8);
            names.map(Result::unwrap).collect()
        };
        for name in ["a1", "a2", "a3", "a4", "a5"] {
            assert!(add_of(1, name));
        }
        assert!(!add_of(1, "a6"), "that is an eighth");
        // Somebody else takes the place of the last ones, until both have as many.
        assert!(add_of(2, "b1") && add_of(2, "b2") && !add_of(2, "b3"));
        assert_eq!(waiting(), ["a1", "a2", "a3", "b1", "b2"]);
        assert!(add_of(3, "c1"));
        assert_eq!(waiting(), ["a1", "a2", "b1", "b2", "c1"]);
        assert!(!add_of(1, "a6"));
        // The others have nothing to do with it, and may come again.
        for number in 0..35 {
            assert!(add(&mempool, format!("sure{number}").as_bytes(), 0));
        }
        assert!(add(&mempool, b"d1", AFTER_ALL_OTHERS));
        assert_eq!(mempool.size().0, 40);
        assert!(
            add(&mempool, b"last", 0),
            "one that may not be paid for goes"
        );
        assert_eq!(mempool.size().0, 40);
    }

    #[test]
    fn should_let_refused_transactions_step_back_whatever_they_pay() {
        let mut mempool = Mempool::new(MempoolSettings::default(), 1);
        for (transaction, priority) in [(b"a", 9), (b"b", 9), (b"c", 1)] {
            assert!(add(&mempool, transaction, priority));
        }
        let first = |mempool: &Mempool| mempool.list()[0].transaction.clone();
        let mut refused_at = Vec::new();
        for height in 1..=40 {
            Transactions::decided(&mut mempool, height, &[], &[]);
            // It is only its turn when it does not step back.
            if first(&mempool) == b"a" {
                refused_at.push(height);
            }
            mempool.put_last([&b"a"[..], b"b"].into_iter());
            assert_eq!(first(&mempool), b"c");
        }
        assert_eq!(
            refused_at,
            [1, 5, 13, 29],
            "it steps back twice as long each time"
        );
        assert_eq!(mempool.size().0, 3);
    }
}
