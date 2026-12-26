//! What waits for the state machine: each peer has a queue of its own, and they take turns, so
//! that a busy peer does not hold up the others. How much of a peer's waits is up to its
//! connection: each item keeps its [`Place`].

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use platform_consensus::machine::{Input, Peer};
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus_p2p::Place;
use tokio::sync::oneshot;

use crate::evidence::Verdict;

/// What the thread of the state machine works on.
pub(crate) enum Item {
    /// Something for the state machine.
    Input(Box<Input>),
    /// Evidence from a peer.
    Evidence(Peer, Box<DuplicateVoteEvidence>),
    /// Evidence from a client, who wants to know what it is worth.
    ClientEvidence(Box<DuplicateVoteEvidence>, oneshot::Sender<Verdict>),
    /// Evidence that another thread of this node found.
    OwnEvidence(Box<DuplicateVoteEvidence>),
    /// Something changed that the thread looks at after every step.
    Look,
}

#[derive(Default)]
struct Queues {
    /// What this node itself has to say, which goes first.
    own: VecDeque<Item>,
    peers: BTreeMap<u64, VecDeque<(Item, Option<Place>)>>,
    /// The peers with something in their queues, in the order of their turns.
    turns: VecDeque<u64>,
    /// Whether nobody works on this for now, so nothing may gather.
    is_shut: bool,
    is_closed: bool,
}

impl Queues {
    fn push(&mut self, peer: u64, item: Item, place: Option<Place>) {
        if self.is_closed || self.is_shut {
            return;
        }
        let queue = self.peers.entry(peer).or_default();
        queue.push_back((item, place));
        if queue.len() == 1 {
            self.turns.push_back(peer);
        }
    }
}

/// The numbers of the queues of clients and of the mempool, which no connection has.
const CLIENTS: u64 = u64::MAX;
const MEMPOOL: u64 = u64::MAX - 1;

/// The node stops.
pub(crate) struct Closed;

#[derive(Default)]
pub(crate) struct Inbox {
    queues: Mutex<Queues>,
    news: Condvar,
}

impl Inbox {
    fn queues(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn push_own(&self, input: Input) {
        self.push_item(Item::Input(Box::new(input)));
    }

    pub(crate) fn push_item(&self, item: Item) {
        let mut queues = self.queues();
        // Nobody takes anything any more.
        if !queues.is_closed && !queues.is_shut {
            queues.own.push_back(item);
        }
        drop(queues);
        self.news.notify_one();
    }

    /// One that takes nothing before it is opened.
    pub(crate) fn shut_at_first() -> Self {
        let inbox = Self::default();
        inbox.shut();
        inbox
    }

    /// Takes in what comes from now on.
    pub(crate) fn open(&self) {
        self.start_over(false);
    }

    /// Forgets everything that waits, and whatever comes before it is opened again.
    pub(crate) fn shut(&self) {
        self.start_over(true);
    }

    fn start_over(&self, is_shut: bool) {
        let mut queues = self.queues();
        *queues = Queues {
            is_shut,
            is_closed: queues.is_closed,
            ..Queues::default()
        };
    }

    pub(crate) fn push_client_evidence(
        &self,
        evidence: DuplicateVoteEvidence,
        answer: oneshot::Sender<Verdict>,
    ) {
        // Clients have to wait for their turn as peers do.
        self.push(
            CLIENTS,
            Item::ClientEvidence(Box::new(evidence), answer),
            None,
        );
    }

    pub(crate) fn push_transactions_available(&self) {
        // This is no news to a state machine that is still to hear it.
        let mut queues = self.queues();
        let queue = queues.peers.get(&MEMPOOL);
        if queue.is_none_or(VecDeque::is_empty) {
            let item = Item::Input(Box::new(Input::TransactionsAvailable));
            queues.push(MEMPOOL, item, None);
            self.news.notify_one();
        }
    }

    pub(crate) fn push(&self, peer: u64, item: Item, place: Option<Place>) {
        self.queues().push(peer, item, place);
        self.news.notify_one();
    }

    /// Forgets what a peer that is gone had to say.
    pub(crate) fn forget(&self, peer: u64) {
        let mut queues = self.queues();
        queues.peers.remove(&peer);
        queues.turns.retain(|turn| *turn != peer);
    }

    pub(crate) fn close(&self) {
        // Whoever waits for an answer hears that there will be none.
        *self.queues() = Queues {
            is_closed: true,
            ..Queues::default()
        };
        self.news.notify_all();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.queues().is_closed
    }

    /// Waits for the next input until a deadline.
    pub(crate) fn next(&self, deadline: Option<Instant>) -> Result<Option<Item>, Closed> {
        let mut queues = self.queues();
        loop {
            if queues.is_closed {
                return Err(Closed);
            }
            if let Some(item) = take(&mut queues) {
                return Ok(Some(item));
            }
            queues = match deadline {
                None => self
                    .news
                    .wait(queues)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(None);
                    }
                    let waited = self.news.wait_timeout(queues, deadline - now);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }
}

fn take(queues: &mut Queues) -> Option<Item> {
    if let Some(item) = queues.own.pop_front() {
        return Some(item);
    }
    let peer = queues.turns.pop_front()?;
    let queue = queues.peers.get_mut(&peer)?;
    let item = queue.pop_front();
    if queue.is_empty() {
        queues.peers.remove(&peer);
    } else {
        queues.turns.push_back(peer);
    }
    item.map(|(item, _)| item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(peer: u64, number: i32) -> Input {
        Input::PeerConnected(format!("{peer} {number}"))
    }

    fn all(inbox: &Inbox) -> Vec<String> {
        std::iter::from_fn(|| match inbox.next(Some(Instant::now())) {
            Ok(Some(Item::Input(input))) => match *input {
                Input::PeerConnected(name) => Some(name),
                Input::TransactionsAvailable => Some("transactions".to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect()
    }

    #[test]
    fn should_let_peers_take_turns_after_its_own() {
        let inbox = Inbox::default();
        for number in 0..3 {
            inbox.push(7, Item::Input(Box::new(input(7, number))), None);
        }
        inbox.push(8, Item::Input(Box::new(input(8, 0))), None);
        inbox.push(9, Item::Input(Box::new(input(9, 0))), None);
        inbox.push_own(input(0, 0));
        inbox.forget(9);
        inbox.push_transactions_available();
        inbox.push_transactions_available();
        assert_eq!(
            all(&inbox),
            ["0 0", "7 0", "8 0", "transactions", "7 1", "7 2"]
        );
        inbox.close();
        assert!(inbox.next(None).is_err());
    }

    #[test]
    fn should_take_nothing_while_it_is_shut() {
        let inbox = Inbox::shut_at_first();
        let fill = |number| {
            inbox.push_own(input(0, number));
            inbox.push(7, Item::Input(Box::new(input(7, number))), None);
            inbox.push_transactions_available();
        };
        fill(0);
        assert!(all(&inbox).is_empty(), "nothing gathers");
        inbox.open();
        fill(1);
        inbox.shut();
        fill(2);
        assert!(all(&inbox).is_empty());
        inbox.open();
        assert!(all(&inbox).is_empty());
        fill(3);
        assert_eq!(all(&inbox), ["0 3", "7 3", "transactions"]);
        inbox.close();
        inbox.shut();
        assert!(inbox.is_closed());
    }
}
