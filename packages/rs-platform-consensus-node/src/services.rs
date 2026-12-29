//! The parts of a node that only pass things on: transactions, evidence and addresses.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::machine::{Peer as MachinePeer, Witnessed};
use platform_consensus::proto::abci::ResponseCheckTx;
use platform_consensus::proto::mempool::Txs;
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::proto::p2p::{PexAddress, PexRequest, PexResponse};
use platform_consensus::proto::types::evidence::Sum as EvidenceSum;
use platform_consensus::proto::types::Evidence;
use platform_consensus_p2p::{Channel, Event, Letter, NodeId, Peer, Router, Sent};
use prost::Message;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::{spawn_blocking, JoinHandle};
use tokio::time::{interval, sleep, Instant, MissedTickBehavior};
use tracing::{debug, warn};

use crate::evidence::pending_evidence;
use crate::gossip::Budget;
use crate::inbox::Item;
use crate::mempool::{Admission, Checker, Dropped, Mempool, Party, WitnessError, FOR_FEW_ORDERS};
use crate::pair::Route;

/// The channel of addresses.
pub const ADDRESS_CHANNEL: u8 = 0x00;
/// The channel of transactions.
pub const TRANSACTION_CHANNEL: u8 = 0x30;
/// The channel of evidence.
pub const EVIDENCE_CHANNEL: u8 = 0x38;

const MAX_ADDRESSES: usize = 100;
/// No honest peer asks for addresses more often.
const BETWEEN_ADDRESS_REQUESTS: Duration = Duration::from_millis(100);
/// How often this node asks one of its peers.
const ADDRESS_REQUEST_INTERVAL: Duration = Duration::from_secs(10);
const MAX_EVIDENCE: usize = 100;
/// The transactions of clients that wait to be checked.
const MAX_QUEUED: usize = 1000;
/// Tenderdash puts one transaction in a message.
const MAX_TRANSACTIONS: usize = 100;

pub(crate) fn address_channel() -> Channel {
    Channel {
        id: ADDRESS_CHANNEL,
        priority: 1,
        send_capacity: 10,
        max_message: 256 * 250,
    }
}

pub(crate) fn transaction_channel(max_transaction: usize) -> Channel {
    let largest = Txs {
        txs: vec![vec![0; max_transaction]],
        witnesses: Vec::new(),
    };
    Channel {
        id: TRANSACTION_CHANNEL,
        priority: 2,
        send_capacity: 4,
        // The attributes come on top, and the length of a witness.
        max_message: Letter::request(Sum::MempoolTxs(largest)).encode().len() + 100,
    }
}

pub(crate) fn evidence_channel() -> Channel {
    Channel {
        id: EVIDENCE_CHANNEL,
        priority: 3,
        send_capacity: 8,
        max_message: 1 << 20,
    }
}

/// A task that ends with the value.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Why a client's transaction was not checked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubmitError {
    /// This node had it before.
    #[error("tx already exists in cache")]
    Known,
    /// A block of this height has it.
    #[error("tx already committed at height {0}")]
    Committed(i64),
    /// The application finds it good, but it does not wait for a block.
    #[error(transparent)]
    Dropped(#[from] Dropped),
    /// It is larger than any transaction may be.
    #[error("Tx too large. Max size is {max}, but got {actual}")]
    TooLarge {
        /// The limit.
        max: usize,
        /// The transaction's size.
        actual: usize,
    },
    /// No block may hold it with its witness.
    #[error(transparent)]
    BadWitness(#[from] WitnessError),
    /// Too many wait to be checked.
    #[error("too many transactions wait to be checked")]
    Busy,
    /// The application did not answer.
    #[error("{0}")]
    Failed(String),
}

fn failed(error: impl ToString) -> SubmitError {
    SubmitError::Failed(error.to_string())
}

/// Checks transactions and lets the good ones wait for a block.
#[derive(Clone)]
pub struct TransactionGate {
    mempool: Mempool,
    checker: Arc<dyn Checker>,
    /// There are new transactions to pass on.
    news: Arc<Notify>,
    route: Route,
    /// How many are checked at a time.
    room: Arc<Semaphore>,
    /// How many of clients are checked or wait for that.
    queue: Arc<Semaphore>,
    /// Lets one of those that wait be checked again at a time.
    alone: Arc<Semaphore>,
    start: Instant,
}

impl TransactionGate {
    pub(crate) fn new(mempool: Mempool, checker: Arc<dyn Checker>, route: Route) -> Self {
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        Self {
            mempool,
            checker,
            news: Arc::new(Notify::new()),
            route,
            room: Arc::new(Semaphore::new(2 * threads)),
            queue: Arc::new(Semaphore::new(MAX_QUEUED)),
            alone: Arc::new(Semaphore::new(1)),
            start: Instant::now(),
        }
    }

    fn now(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    /// The transactions.
    pub fn mempool(&self) -> &Mempool {
        &self.mempool
    }

    /// Tells the peers, and whoever proposes the next block, that transactions wait.
    pub(crate) fn announce(&self) {
        self.news.notify_waiters();
        if self.mempool.announce() {
            self.route.proposer().0.push_transactions_available();
        }
    }

    /// Takes a transaction from a client. Gives the application's answer, or why there is none.
    /// The transaction is checked and passed on also when nobody waits for the answer any more.
    pub async fn submit(&self, offered: Witnessed) -> Result<ResponseCheckTx, SubmitError> {
        let queued = self.queue.clone().try_acquire_owned();
        let queued = queued.map_err(|_| SubmitError::Busy)?;
        match self.mempool.admit(&offered, None) {
            Admission::Check => {
                let gate = self.clone();
                let checked = tokio::spawn(async move {
                    let _queued = queued;
                    // The semaphore is never closed.
                    let place = gate.room.clone().acquire_owned().await;
                    let place = place.map_err(failed)?;
                    gate.check(offered, None, place).await
                });
                checked.await.map_err(failed)?
            }
            Admission::Known => Err(SubmitError::Known),
            Admission::Committed(height) => Err(SubmitError::Committed(height)),
            Admission::Refused(answer) => Ok(*answer),
            Admission::TooLarge => Err(SubmitError::TooLarge {
                max: self.mempool.settings().max_transaction,
                actual: offered.transaction.len() + offered.witness.len(),
            }),
            Admission::NoRoom(error) => Err(error.into()),
            Admission::BadWitness(error) => Err(error.into()),
        }
    }

    /// Checks a transaction for a client and does nothing else with it.
    pub async fn look_at(&self, offered: Witnessed) -> Result<ResponseCheckTx, String> {
        let place = self.room.clone().acquire_owned().await;
        let place = place.map_err(|error| error.to_string())?;
        let checker = self.checker.clone();
        let checked = spawn_blocking(move || {
            let _place = place;
            checker.check(&offered, false)
        });
        checked.await.map_err(|error| error.to_string())?
    }

    /// Who stands behind a transaction, if nobody might pay for it or few orders have room for it.
    fn party(&self, offered: &Witnessed, answer: &Result<ResponseCheckTx, String>) -> Party {
        let is_behind = |answer: &ResponseCheckTx| answer.priority <= FOR_FEW_ORDERS;
        if !answer.as_ref().is_ok_and(is_behind) {
            return Party::default();
        }
        let party = self.checker.party(offered);
        party.unwrap_or_else(|error| {
            warn!(%error, "cannot tell who stands behind a transaction");
            Party::default()
        })
    }

    async fn check(
        &self,
        offered: Witnessed,
        peer: Option<u64>,
        place: OwnedSemaphorePermit,
    ) -> Result<ResponseCheckTx, SubmitError> {
        let gate = self.clone();
        let checked = spawn_blocking(move || {
            let _place = place;
            let answer = gate.checker.check(&offered, false);
            let party = gate.party(&offered, &answer);
            let is_in = gate
                .mempool
                .insert_of(party, offered, peer, answer.clone(), gate.now());
            (answer, is_in)
        });
        let (answer, is_in) = checked.await.map_err(failed)?;
        if is_in? {
            self.announce();
        }
        answer.map_err(SubmitError::Failed)
    }

    /// Checks what waits again after a decision.
    async fn check_again(&self) {
        self.mempool.expire(self.now());
        loop {
            // The next height ends this at any wait. Whatever it has not taken by then stays.
            let Ok(place) = self.room.clone().acquire_owned().await else {
                return;
            };
            let Some(offered) = self.mempool.take_left_out() else {
                break;
            };
            if !matches!(self.mempool.admit(&offered, None), Admission::Check) {
                continue;
            }
            let gate = self.clone();
            tokio::spawn(async move { gate.check(offered, None, place).await });
        }
        // Blocks run while orders are made, and need the processors more. What does not hold any more
        // is found when an order is made, too.
        let room = match self.route.has_orders() {
            true => self.alone.clone(),
            false => self.room.clone(),
        };
        self.check_all_again(room).await;
        self.announce();
    }

    /// The next height may end this before it is through. Then that one goes on with the rest.
    async fn check_all_again(&self, room: Arc<Semaphore>) {
        for offered in self.mempool.all() {
            let Ok(place) = room.clone().acquire_owned().await else {
                return;
            };
            let gate = self.clone();
            spawn_blocking(move || {
                let _place = place;
                let answer = gate.checker.check(&offered, true);
                let party = gate.party(&offered, &answer);
                match answer {
                    Ok(answer) => {
                        let transaction = &offered.transaction;
                        gate.mempool.checked_again(transaction, party, answer);
                    }
                    Err(error) => warn!(%error, "cannot check a transaction again"),
                }
            });
        }
    }
}

/// Passes transactions on. `decided` tells of each new height.
pub(crate) async fn run_transactions(
    gate: TransactionGate,
    mut events: mpsc::Receiver<Event>,
    decided: Arc<Notify>,
) -> io::Result<()> {
    let mut senders = BTreeMap::new();
    let mut again: Option<Task> = None;
    loop {
        tokio::select! {
            () = decided.notified() => {
                // A check that still runs is out of date.
                drop(again.take());
                let gate = gate.clone();
                again = Some(Task(tokio::spawn(async move { gate.check_again().await })));
            }
            event = events.recv() => match event {
                Some(Event::Up(peer)) => {
                    let sender = tokio::spawn(send_transactions(gate.clone(), peer.clone()));
                    senders.insert(peer.number(), Task(sender));
                }
                Some(Event::Down(peer)) => {
                    senders.remove(&peer.number());
                }
                Some(Event::Message { from, message, .. }) => {
                    let Sum::MempoolTxs(Txs { txs, witnesses }) = message.body else {
                        from.condemn(&"a message of another channel");
                        continue;
                    };
                    if txs.is_empty() || txs.len() > MAX_TRANSACTIONS {
                        from.blame(&"a message without transactions, or with too many");
                    }
                    if !witnesses.is_empty() && witnesses.len() != txs.len() {
                        from.blame(&"another number of witnesses than of transactions");
                        continue;
                    }
                    let mut witnesses = witnesses.into_iter();
                    for transaction in txs.into_iter().take(MAX_TRANSACTIONS) {
                        let offered = Witnessed {
                            transaction,
                            witness: witnesses.next().unwrap_or_default(),
                        };
                        let peer = from.number();
                        match gate.mempool.admit(&offered, Some(peer)) {
                            Admission::Check => {}
                            Admission::TooLarge => {
                                from.blame(&"a transaction that is too large");
                                continue;
                            }
                            _ => continue,
                        }
                        // This waits when too many are checked already, and holds the peers up.
                        let Ok(place) = gate.room.clone().acquire_owned().await else {
                            return Ok(());
                        };
                        let gate = gate.clone();
                        tokio::spawn(async move { gate.check(offered, Some(peer), place).await });
                    }
                }
                None => return Ok(()),
            },
        }
    }
}

/// What a peer may be sent: ten seconds' worth at once, and at a slow rate at least the one that a
/// transaction takes.
fn transaction_budget(per_second: f64, now: i64) -> Budget {
    Budget::new(per_second, (10.0 * per_second).max(1.0), now)
}

async fn send_transactions(gate: TransactionGate, peer: Peer) {
    let mut next = 0;
    let per_second = gate.mempool.settings().sent_per_second;
    let mut budget = transaction_budget(per_second, gate.now());
    loop {
        let news = gate.news.notified();
        tokio::pin!(news);
        // From here on nothing new is missed.
        news.as_mut().enable();
        while let Some((number, offered)) = gate.mempool.next_for(peer.number(), next) {
            while per_second > 0.0 && !budget.spend(1.0, gate.now()) {
                sleep(Duration::from_millis(50)).await;
            }
            next = number + 1;
            let message = Letter::request(Sum::MempoolTxs(Txs {
                txs: vec![offered.transaction.clone()],
                witnesses: match offered.witness.is_empty() {
                    true => Vec::new(),
                    false => vec![offered.witness.clone()],
                },
            }));
            if peer.send(TRANSACTION_CHANNEL, message).await == Sent::Nowhere {
                return;
            }
        }
        news.await;
    }
}

/// The pieces of evidence that a peer, or all of them, may have checked in a second and at once.
/// Honest peers have little to tell, and what is known here costs them nothing.
const PEER_EVIDENCE: (f64, f64) = (0.5, 8.0);
const ALL_EVIDENCE: (f64, f64) = (80.0, 80.0);
/// How many seconds later a peer gets the same evidence again. It may not have had the block.
const EVIDENCE_REST: u32 = 10;

/// A peer and the evidence it has.
type EvidencePeer = (Peer, BTreeSet<[u8; 32]>);

/// Passes evidence on.
pub(crate) async fn run_evidence(
    route: Route,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<()> {
    let start = Instant::now();
    let now = || i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
    let mut budget = Budget::new(ALL_EVIDENCE.0, ALL_EVIDENCE.1, now());
    let mut peers: BTreeMap<u64, EvidencePeer> = BTreeMap::new();
    // They outlive the connections, so that calling again does not help.
    let mut budgets: BTreeMap<NodeId, Budget> = BTreeMap::new();
    let mut ticks = interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut rested = 0;
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                rested += 1;
                if rested == EVIDENCE_REST {
                    rested = 0;
                    peers.values_mut().for_each(|(_, has)| has.clear());
                    budgets.retain(|_, budget| !budget.has(PEER_EVIDENCE.1, now()));
                }
                let pending = pending_evidence(&route.proposer().1, MAX_EVIDENCE)?;
                for piece in &pending {
                    let hash: [u8; 32] = Sha256::digest(piece.encode_to_vec()).into();
                    for (peer, has) in peers.values_mut() {
                        if has.contains(&hash) {
                            continue;
                        }
                        let message = Evidence {
                            sum: Some(EvidenceSum::DuplicateVoteEvidence(piece.clone())),
                        };
                        if peer.try_send(EVIDENCE_CHANNEL, Sum::Evidence(message)) == Sent::Queued {
                            has.insert(hash);
                        }
                    }
                }
            }
            event = events.recv() => match event {
                Some(Event::Up(peer)) => {
                    peers.insert(peer.number(), (peer, BTreeSet::new()));
                }
                Some(Event::Down(peer)) => {
                    peers.remove(&peer.number());
                }
                Some(Event::Message { from, message, place, .. }) => {
                    let Sum::Evidence(Evidence {
                        sum: Some(EvidenceSum::DuplicateVoteEvidence(piece)),
                    }) = message.body
                    else {
                        from.condemn(&"a message of another channel");
                        continue;
                    };
                    let Some((_, has)) = peers.get_mut(&from.number()) else {
                        continue;
                    };
                    let hash: [u8; 32] = Sha256::digest(piece.encode_to_vec()).into();
                    if has.contains(&hash) || !route.is_news(&piece)? {
                        has.insert(hash);
                        continue;
                    }
                    let own = budgets
                        .entry(from.id())
                        .or_insert_with(|| Budget::new(PEER_EVIDENCE.0, PEER_EVIDENCE.1, now()));
                    // What this node has no time for must not cost the peer.
                    if budget.has(1.0, now()) && own.spend(1.0, now()) {
                        budget.spend(1.0, now());
                        has.insert(hash);
                        let peer = MachinePeer {
                            id: from.id().to_string(),
                            connection: from.number(),
                        };
                        let item = Item::Evidence(peer, Box::new(piece));
                        route.proposer().0.push(from.number(), item, Some(place));
                    }
                }
                None => return Ok(()),
            },
        }
    }
}

/// Learns addresses from peers, and tells them this node's.
pub(crate) async fn run_addresses(
    router: Router,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<()> {
    /// When a peer last asked, and whether this node waits for its answer.
    type AddressPeer = (Peer, Option<Instant>, bool);
    let mut peers: BTreeMap<NodeId, AddressPeer> = BTreeMap::new();
    let mut turn: Option<NodeId> = None;
    let mut next = Box::pin(sleep(BETWEEN_ADDRESS_REQUESTS));
    loop {
        tokio::select! {
            () = &mut next => {
                // The peers take turns. A node that knows few asks often.
                let after = peers.range_mut(turn.unwrap_or(NodeId([0; 20]))..);
                let candidate = after
                    .filter(|(id, (_, _, waits))| Some(**id) != turn && !waits)
                    .map(|(id, state)| (*id, state))
                    .next();
                match candidate {
                    Some((id, (peer, _, waits))) => {
                        turn = Some(id);
                        let request = Sum::PexRequest(PexRequest {});
                        *waits = peer.try_send(ADDRESS_CHANNEL, request) == Sent::Queued;
                    }
                    None => turn = None,
                }
                let knows_few = router.fullness() < 0.05;
                let pause = if knows_few { ADDRESS_REQUEST_INTERVAL / 2 } else { ADDRESS_REQUEST_INTERVAL };
                next = Box::pin(sleep(pause));
            }
            event = events.recv() => match event {
                Some(Event::Up(peer)) => {
                    peers.insert(peer.id(), (peer, None, false));
                }
                Some(Event::Down(peer)) => {
                    peers.remove(&peer.id());
                }
                Some(Event::Message { from, message, .. }) => {
                    let Some((_, asked, waits)) = peers.get_mut(&from.id()) else {
                        continue;
                    };
                    match message.body {
                        Sum::PexRequest(_) => {
                            let now = Instant::now();
                            let is_early = asked
                                .replace(now)
                                .is_some_and(|last| now - last < BETWEEN_ADDRESS_REQUESTS);
                            if is_early {
                                from.blame(&"it asks for addresses too often");
                                continue;
                            }
                            let addresses = router.advertise(from.id(), MAX_ADDRESSES);
                            let addresses = addresses
                                .iter()
                                .map(|address| PexAddress { url: address.to_string() })
                                .collect();
                            from.try_send(
                                ADDRESS_CHANNEL,
                                Sum::PexResponse(PexResponse { addresses }),
                            );
                        }
                        Sum::PexResponse(PexResponse { addresses }) => {
                            if !std::mem::take(waits) || addresses.len() > MAX_ADDRESSES {
                                from.blame(&"addresses nobody asked for, or too many");
                                continue;
                            }
                            for address in addresses {
                                match address.url.parse() {
                                    Ok(address) => {
                                        router.add(address);
                                    }
                                    Err(error) => debug!(%error, "an odd address from a peer"),
                                }
                            }
                        }
                        _ => from.condemn(&"a message of another channel"),
                    }
                }
                None => return Ok(()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::Mutex;

    use super::*;
    use crate::database::MemoryDatabase;
    use crate::inbox::Inbox;
    use crate::mempool::MempoolSettings;
    use crate::store::Store;

    /// Notes what it checks, and takes as long as it is held.
    #[derive(Default)]
    struct Notes {
        checked: Mutex<Vec<u8>>,
        is_held: AtomicBool,
    }

    impl Checker for Notes {
        fn check(&self, transaction: &Witnessed, _: bool) -> Result<ResponseCheckTx, String> {
            let mut checked = self.checked.lock().map_err(|error| error.to_string())?;
            checked.push(transaction.transaction[0]);
            drop(checked);
            while self.is_held.load(Relaxed) {
                std::thread::yield_now();
            }
            Ok(ResponseCheckTx::default())
        }
    }

    #[tokio::test]
    async fn should_go_on_with_the_rest_when_a_height_ends_checking_again() {
        let mempool = Mempool::new(MempoolSettings::default(), 0);
        for transaction in 0..5 {
            let offered = Witnessed {
                transaction: vec![transaction],
                witness: Vec::new(),
            };
            let answer = Ok(ResponseCheckTx::default());
            assert_eq!(mempool.insert(offered, None, answer, 0), Ok(true));
        }
        let notes = Arc::new(Notes::default());
        let route = Route {
            blocks: (
                Arc::new(Inbox::default()),
                Store::new(Arc::new(MemoryDatabase::default())),
            ),
            pair: None,
        };
        let gate = TransactionGate::new(mempool.clone(), notes.clone(), route);
        let checked = || notes.checked.lock().unwrap().clone();
        let run = || {
            let gate = gate.clone();
            Task(tokio::spawn(async move {
                gate.check_all_again(gate.alone.clone()).await
            }))
        };

        notes.is_held.store(true, Relaxed);
        let first = run();
        while checked().is_empty() {
            tokio::task::yield_now().await;
        }
        // The first one still takes its time, so no other has begun when this ends.
        drop(first);
        tokio::task::yield_now().await;
        let before = checked();
        notes.is_held.store(false, Relaxed);
        assert_eq!(before, [0]);
        while mempool.all()[0].transaction == [0] {
            tokio::task::yield_now().await;
        }

        let _second = run();
        while checked().len() < 6 {
            tokio::task::yield_now().await;
        }
        assert_eq!(checked(), [0, 1, 2, 3, 4, 0]);
    }

    #[test]
    fn should_send_transactions_at_any_rate() {
        for (per_second, at_once) in [(0.01, 1), (0.05, 1), (0.1, 1), (0.5, 5), (10.0, 100)] {
            let mut budget = transaction_budget(per_second, 0);
            let sent = (0..1000).filter(|_| budget.spend(1.0, 0)).count();
            assert_eq!(sent, at_once, "{per_second}");
            let later = (1100.0 / per_second) as i64;
            assert!(budget.spend(1.0, later), "{per_second}");
        }
    }
}
