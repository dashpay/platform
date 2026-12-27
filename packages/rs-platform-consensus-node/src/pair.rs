//! Joins the thread that completes blocks and the one that orders them. Each tells the other how
//! far it got, and looks at that after every step.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use platform_consensus::machine::{Input, Output};
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::ChainState;
use platform_consensus_safety::QuorumSigner;
use tracing::info;

use crate::ahead::{learn_keys, ready_input, OrderedChain};
use crate::app::Genesis;
use crate::evidence::{is_held, may_be_news, pending_evidence};
use crate::host::Validator;
use crate::inbox::{Inbox, Item};
use crate::log::LogStore;
use crate::node::{Node, NodeError};
use crate::runs::Runs;
use crate::store::Store;

/// Where a node keeps its orders: a place of its own for each stretch of heights that are ordered
/// ahead, by the first of them. What is there of an open stretch must stay, even when no order is
/// decided yet: this validator may be locked on a block that nobody else has.
pub trait OrderPlaces: Send {
    /// The orders. Those of earlier stretches may go.
    fn store(&mut self, first: i64) -> io::Result<Store>;

    /// The log.
    fn logs(&mut self, first: i64) -> io::Result<Box<dyn LogStore>>;

    /// The validator, whose record goes on over all stretches, and a second way to its signer for
    /// what cannot conflict.
    fn validator(&mut self, genesis: &Genesis) -> Result<OrderValidator, String>;
}

/// A validator of orders, and a second way to its signer.
pub type OrderValidator = (Validator, Box<dyn QuorumSigner + Send>);

struct State {
    /// The stores that were opened, by the first height.
    stores: BTreeMap<i64, Store>,
    /// The chain after the last completed block, once the node takes part.
    completed: Option<Arc<ChainState>>,
    /// The first order of the stretch whose orders are followed now, and the last one decided.
    ordered: Option<(i64, i64)>,
    is_closed: bool,
}

/// What the two threads know of each other.
pub(crate) struct Pair {
    /// With a lock of its own, as it may take long to open them. It is never taken after the other.
    places: Mutex<Box<dyn OrderPlaces>>,
    state: Mutex<State>,
    news: Condvar,
    /// What waits for the thread that completes blocks, and for the one that orders them.
    pub(crate) blocks: Arc<Inbox>,
    pub(crate) orders: Arc<Inbox>,
}

impl Pair {
    pub(crate) fn new(
        places: Box<dyn OrderPlaces>,
        blocks: Arc<Inbox>,
        orders: Arc<Inbox>,
    ) -> Self {
        Self {
            places: Mutex::new(places),
            state: Mutex::new(State {
                stores: BTreeMap::new(),
                completed: None,
                ordered: None,
                is_closed: false,
            }),
            news: Condvar::new(),
            blocks,
            orders,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn places(&self) -> MutexGuard<'_, Box<dyn OrderPlaces>> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The orders of a stretch.
    pub(crate) fn store(&self, first: i64) -> io::Result<Store> {
        let is_open = |state: &State| state.stores.get(&first).cloned();
        if let Some(store) = is_open(&self.state()) {
            return Ok(store);
        }
        let mut places = self.places();
        // The other thread may have opened it meanwhile.
        if let Some(store) = is_open(&self.state()) {
            return Ok(store);
        }
        // The last stretch is over, so its orders are of no use any more.
        self.state().stores.retain(|other, _| *other >= first);
        let store = places.store(first)?.forgetting_all();
        self.state().stores.insert(first, store.clone());
        Ok(store)
    }

    pub(crate) fn logs(&self, first: i64) -> io::Result<Box<dyn LogStore>> {
        self.places().logs(first)
    }

    pub(crate) fn validator(&self, genesis: &Genesis) -> Result<OrderValidator, String> {
        self.places().validator(genesis)
    }

    /// Tells the thread of the orders how far the completed blocks got.
    fn complete(&self, chain: Arc<ChainState>) {
        self.state().completed = Some(chain);
        self.news.notify_all();
        self.orders.push_look();
    }

    /// Tells the thread of the completed blocks how far the orders got.
    fn order(&self, first: i64, last: i64) {
        self.state().ordered = Some((first, last));
        self.blocks.push_look();
    }

    /// The last order of the stretch that starts at a height, if that one is followed.
    fn last_order(&self, first: i64) -> Option<i64> {
        let ordered = self.state().ordered;
        ordered
            .filter(|(own, _)| *own == first)
            .map(|(_, last)| last)
    }

    /// The chain after the last completed block.
    pub(crate) fn completed(&self) -> Option<Arc<ChainState>> {
        self.state().completed.clone()
    }

    /// Waits until the next block is one that is ordered ahead. Gives nothing when the node stops.
    pub(crate) fn wait_for_orders(&self) -> Option<Arc<ChainState>> {
        let mut state = self.state();
        loop {
            if state.is_closed {
                return None;
            }
            let chain = state.completed.as_ref();
            if let Some(chain) = chain.filter(|chain| chain.params.orders_ahead()) {
                return Some(chain.clone());
            }
            state = self
                .news
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub(crate) fn close(&self) {
        self.state().is_closed = true;
        self.news.notify_all();
    }

    /// Who proposes the next blocks: the way to its thread, and where it keeps its evidence. Nothing
    /// means the thread that has the blocks themselves.
    pub(crate) fn orderer(&self) -> Option<(Arc<Inbox>, Store)> {
        let state = self.state();
        let (first, _) = state.ordered?;
        let store = state.stores.get(&first)?;
        Some((self.orders.clone(), store.clone()))
    }
}

/// What to do after a step of one of the two threads.
pub(crate) enum Next {
    /// There is something for the state machine.
    Input(Box<Input>),
    /// Wait for the others.
    Wait,
    /// This chain has come to its end.
    End,
}

impl Next {
    fn ready(node: &Node, reached: i64, is_careful: bool) -> Result<Self, NodeError> {
        let input = ready_input(node, reached, is_careful).map_err(crate::node::halt)?;
        Ok(match input {
            Some(input) => Self::Input(Box::new(input)),
            None => Self::Wait,
        })
    }
}

/// Follows a state machine after each of its steps.
pub(crate) trait Aside {
    fn follow(&mut self, node: &mut Node, outputs: &[Output]) -> Result<Next, NodeError>;

    /// Takes in evidence that proved to be good, which the other thread puts into a block.
    fn pass_on(&mut self, _: &[DuplicateVoteEvidence]) {}
}

/// The thread of a node that follows completed blocks, and learns of each from its commit.
pub(crate) struct Following(pub(crate) Runs);

impl Aside for Following {
    fn follow(&mut self, node: &mut Node, outputs: &[Output]) -> Result<Next, NodeError> {
        for output in outputs {
            self.0.follow(output);
        }
        // It never has an order to wait for.
        match node.machine().is_completing() {
            true => Ok(Next::Wait),
            false => Next::ready(node, 0, false),
        }
    }
}

/// The way to the thread that proposes the next block, with the store that has its evidence.
#[derive(Clone)]
pub(crate) struct Route {
    pub(crate) blocks: (Arc<Inbox>, Store),
    pub(crate) pair: Option<Arc<Pair>>,
}

impl Route {
    pub(crate) fn proposer(&self) -> (Arc<Inbox>, Store) {
        let orderer = self.pair.as_ref().and_then(|pair| pair.orderer());
        orderer.unwrap_or_else(|| self.blocks.clone())
    }

    /// Whether orders are made beside the blocks.
    pub(crate) fn has_orders(&self) -> bool {
        let pair = self.pair.as_ref();
        pair.is_some_and(|pair| pair.orderer().is_some())
    }

    /// Whether evidence from a peer may be good, and is not known.
    pub(crate) fn is_news(&self, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
        Ok(may_be_news(&self.blocks.1, evidence)? && !is_held(&self.proposer().1, evidence)?)
    }
}

/// The thread that completes blocks.
pub(crate) struct Completing {
    pub(crate) pair: Arc<Pair>,
    pub(crate) runs: Runs,
    /// The height at which this node must be careful, as running its order killed it before.
    pub(crate) careful: Option<i64>,
    /// The last block that the other thread knows of.
    told: Option<i64>,
    /// The first order of the stretch that the node can look at.
    linked: i64,
    held: HeldRun,
}

/// The run that the log asked for, until the machine knows whether it has to be careful.
#[derive(Default)]
struct HeldRun(Option<Output>);

impl HeldRun {
    /// Picks what to do now. A run may be what ended the process, and a machine that `is_unaware` is
    /// about to hear of that. It asks again then, if others have run it.
    fn pass(&mut self, outputs: &[Output], is_unaware: bool) -> Vec<Output> {
        let mut now = Vec::new();
        for output in outputs {
            match output {
                Output::Run(_) if is_unaware => self.0 = Some(output.clone()),
                Output::Run(_) | Output::StopRun => {
                    self.0 = None;
                    now.push(output.clone());
                }
                Output::HurryRun { .. } => now.push(output.clone()),
                _ => {}
            }
        }
        now.extend(self.0.take_if(|_| !is_unaware));
        now
    }
}

impl Completing {
    pub(crate) fn new(pair: Arc<Pair>, runs: Runs, careful: Option<i64>, linked: i64) -> Self {
        Self {
            pair,
            runs,
            careful,
            told: None,
            linked,
            held: HeldRun::default(),
        }
    }
}

impl Aside for Completing {
    fn follow(&mut self, node: &mut Node, outputs: &[Output]) -> Result<Next, NodeError> {
        let machine = node.machine();
        let is_careful = self.careful == Some(machine.chain().next_height());
        let is_unaware = is_careful && !machine.is_careful();
        for output in self.held.pass(outputs, is_unaware) {
            self.runs.follow(&output);
        }
        let chain = machine.chain().clone();
        let last = chain.last_height;
        if self.told != Some(last) {
            self.told = Some(last);
            self.pair.complete(chain.clone());
            // The application has something for the next block, such as a withdrawal to sign or
            // values to draw.
            if machine.state().propose_immediately || chain.is_seed_due {
                self.pair.orders.push_transactions_available();
            }
        }
        let first = chain.params.ordered_from;
        if first == 0 {
            return Next::ready(node, 0, false);
        }
        let Some(ordered) = self.pair.last_order(first) else {
            return Ok(Next::Wait);
        };
        if self.linked != first {
            let store = self.pair.store(first).map_err(crate::node::halt)?;
            node.link(Box::new(OrderedChain(store)));
            self.linked = first;
        }
        Next::ready(node, ordered, is_careful)
    }

    fn pass_on(&mut self, evidence: &[DuplicateVoteEvidence]) {
        if self.pair.orderer().is_some() {
            for piece in evidence {
                self.pair.orders.push_own_evidence(piece.clone());
            }
        }
    }
}

/// How far the completed blocks may get past the last order of this node. It may have stood still
/// for longer than the others keep the orders that it lacks.
const FAR_BEHIND: i64 = 8;

/// The thread that orders blocks.
pub(crate) struct Ordering {
    pub(crate) pair: Arc<Pair>,
    /// The first order of the stretch.
    pub(crate) first: i64,
    pub(crate) told: Option<i64>,
    /// Whether the node is to start over: with keys that it did not know, or with a later order.
    pub(crate) starts_over: bool,
}

impl Aside for Ordering {
    fn follow(&mut self, node: &mut Node, _: &[Output]) -> Result<Next, NodeError> {
        let Some(completed) = self.pair.completed() else {
            return Ok(Next::Wait);
        };
        if completed.params.ordered_from != self.first {
            return Ok(Next::End);
        }
        let orders = node.machine().chain();
        let lacks_keys = !orders.validators.has_public_keys;
        if lacks_keys && learn_keys(&mut ChainState::clone(orders), &completed) {
            self.starts_over = true;
            return Ok(Next::End);
        }
        let last = orders.last_height.max(self.first - 1);
        if completed.last_height > last + FAR_BEHIND {
            info!(
                last,
                "the orders went on without this node, so it takes a later one"
            );
            self.starts_over = true;
            return Ok(Next::End);
        }
        if self.told != Some(last) {
            self.told = Some(last);
            self.pair.order(self.first, last);
        }
        // The last order of a stretch is known here before its block is completed.
        if !orders.params.orders_ahead() {
            return Ok(Next::Wait);
        }
        Next::ready(node, completed.last_height, false)
    }
}

impl Ordering {
    /// Hands the evidence that waits back to the thread that proposes blocks from now on.
    pub(crate) fn end(&self, orders: &Store) -> io::Result<()> {
        self.pair.state().ordered = None;
        for piece in pending_evidence(orders, usize::MAX)? {
            self.pair.blocks.push_own_evidence(piece);
        }
        self.pair.blocks.push_transactions_available();
        Ok(())
    }

    /// Takes over the evidence that waited for a block before.
    pub(crate) fn take_evidence(&self, blocks: &Store) -> io::Result<()> {
        for piece in pending_evidence(blocks, usize::MAX)? {
            self.pair.orders.push_own_evidence(piece);
        }
        // Transactions that came before were announced to the other thread.
        self.pair.orders.push_transactions_available();
        Ok(())
    }
}

impl Inbox {
    /// Has the thread look at what the other one did.
    pub(crate) fn push_look(&self) {
        self.push_item(Item::Look);
    }

    fn push_own_evidence(&self, evidence: DuplicateVoteEvidence) {
        self.push_item(Item::OwnEvidence(Box::new(evidence)));
    }
}

#[cfg(test)]
mod tests {
    use platform_consensus::machine::{Run, Task};
    use platform_consensus::{ConsensusParams, Time};

    use super::*;
    use crate::app::Chain;
    use crate::{MemoryDatabase, MemoryLogs};

    struct Places;

    impl OrderPlaces for Places {
        fn store(&mut self, _: i64) -> io::Result<Store> {
            Ok(Store::new(Arc::new(MemoryDatabase::default())))
        }

        fn logs(&mut self, _: i64) -> io::Result<Box<dyn LogStore>> {
            Ok(Box::new(MemoryLogs::default()))
        }

        fn validator(&mut self, _: &Genesis) -> Result<OrderValidator, String> {
            Err("nobody votes here".to_string())
        }
    }

    fn run(number: u64) -> Output {
        Output::Run(Run {
            height: 10,
            number,
            pause: 0,
            is_needed: false,
            task: Task::Check(Arc::default()),
        })
    }

    #[test]
    fn should_hold_a_run_until_the_machine_knows_of_the_deaths() {
        let mut held = HeldRun::default();
        assert!(held.pass(&[run(1)], true).is_empty());
        assert!(held.pass(&[], true).is_empty());
        assert_eq!(held.pass(&[], false), [run(1)], "it still wants that run");
        assert!(held.pass(&[], false).is_empty());

        assert!(held.pass(&[run(1)], true).is_empty());
        assert_eq!(held.pass(&[run(2)], false), [run(2)], "it wants another");

        assert!(held.pass(&[run(1)], true).is_empty());
        assert_eq!(held.pass(&[Output::StopRun], false), [Output::StopRun]);

        assert_eq!(held.pass(&[run(3)], false), [run(3)]);
    }

    #[test]
    fn should_tell_whoever_proposes_next_of_the_transactions() {
        let inbox = || Arc::new(Inbox::default());
        let pair = Arc::new(Pair::new(Box::new(Places), inbox(), inbox()));
        let ordering = Ordering {
            pair: pair.clone(),
            first: 5,
            told: None,
            starts_over: false,
        };
        let is_told = |inbox: &Inbox| {
            let item = inbox.next(Some(std::time::Instant::now()));
            matches!(item, Ok(Some(Item::Input(input))) if *input == Input::TransactionsAvailable)
        };
        let store = pair.store(5).expect("a store");
        ordering.take_evidence(&store).expect("no evidence");
        assert!(is_told(&pair.orders) && !is_told(&pair.blocks));
        ordering.end(&store).expect("no evidence");
        assert!(is_told(&pair.blocks) && !is_told(&pair.orders));
    }

    fn genesis() -> Genesis {
        Genesis {
            chain: Chain {
                chain_id: "chain".to_string(),
                initial_height: 5,
            },
            time: Time(0),
            core_height: 1,
            params: ConsensusParams::default(),
            quorum_type: 100,
            validators: None,
            app_state: Vec::new(),
        }
    }

    /// Waits for its signer until it is let go.
    struct Slow(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

    impl OrderPlaces for Slow {
        fn store(&mut self, first: i64) -> io::Result<Store> {
            Places.store(first)
        }

        fn logs(&mut self, first: i64) -> io::Result<Box<dyn LogStore>> {
            Places.logs(first)
        }

        fn validator(&mut self, genesis: &Genesis) -> Result<OrderValidator, String> {
            self.0.send(()).expect("the test waits");
            self.1.recv().expect("the test lets it go");
            Places.validator(genesis)
        }
    }

    #[test]
    fn should_not_wait_for_a_signer_to_tell_how_far_the_orders_got() {
        let inbox = || Arc::new(Inbox::default());
        let (is_there, arrived) = std::sync::mpsc::channel();
        let (let_go, wait) = std::sync::mpsc::channel();
        let places = Box::new(Slow(is_there, wait));
        let pair = Arc::new(Pair::new(places, inbox(), inbox()));
        pair.store(5).expect("a store");
        pair.order(5, 6);
        let other = pair.clone();
        let opening = std::thread::spawn(move || other.validator(&genesis()).is_err());
        arrived.recv().expect("it asks");
        let (done, answer) = std::sync::mpsc::channel();
        let reader = pair.clone();
        std::thread::spawn(move || {
            reader.store(5).expect("it is open");
            let _ = done.send(reader.last_order(5));
        });
        let answer = answer.recv_timeout(std::time::Duration::from_secs(20));
        let_go.send(()).expect("it waits");
        assert_eq!(answer, Ok(Some(6)));
        assert!(opening.join().expect("no panic"));
    }
}
