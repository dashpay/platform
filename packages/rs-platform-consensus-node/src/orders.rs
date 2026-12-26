//! The thread that orders blocks, next to the one that completes them.

use std::sync::atomic::{AtomicU64, Ordering as Atomic};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use platform_consensus::machine::Config;
use platform_consensus::{SignatureScheme, Time};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};

use crate::ahead::{
    adopt_order, order_start, CompletedChain, OrderError, OrderRules, OrderStart, Orderer,
};
use crate::app::Genesis;
use crate::database::MemoryDatabase;
use crate::engine::{run_engine, run_liveness, Progress};
use crate::mempool::Mempool;
use crate::node::{halt, Node, NodeError, Parts};
use crate::pair::{OrderValidator, Ordering, Pair};
use crate::store::Store;
use crate::sync::{BlockSync, FetchedBlock};

/// How long to try to open the signer. Until then the node follows the completed blocks.
const SIGNER_PATIENCE: Duration = Duration::from_secs(120);

/// Fetches and serves the orders of a stretch.
pub(crate) struct OrderSync {
    sync: Mutex<BlockSync>,
    /// Changes when another stretch takes the place of the last one.
    stretch: AtomicU64,
    start: Instant,
}

impl OrderSync {
    /// Has nothing to serve before the first stretch.
    pub(crate) fn new() -> Self {
        let nothing = Store::new(Arc::new(MemoryDatabase::default()));
        Self {
            sync: Mutex::new(BlockSync::new(nothing, None, 0).in_a_hurry()),
            stretch: AtomicU64::new(0),
            start: Instant::now(),
        }
    }

    pub(crate) fn now(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, BlockSync> {
        self.sync.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The number of the stretch. All peers are new to another one.
    pub(crate) fn stretch(&self) -> u64 {
        self.stretch.load(Atomic::Acquire)
    }

    fn begin(&self, store: Store) {
        *self.lock() = BlockSync::new(store, None, self.now()).in_a_hurry();
        self.stretch.fetch_add(1, Atomic::Release);
    }
}

/// What the thread has that orders blocks.
pub(crate) struct OrderEngine {
    pub(crate) pair: Arc<Pair>,
    /// The completed blocks.
    pub(crate) blocks: Store,
    pub(crate) sync: Arc<OrderSync>,
    pub(crate) config: Config,
    pub(crate) mempool: Mempool,
    pub(crate) rules: Arc<dyn OrderRules>,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) clock: fn() -> Time,
    pub(crate) own: [u8; 32],
    pub(crate) steps: UnboundedSender<Progress>,
}

impl OrderEngine {
    /// Orders blocks whenever the chain wants that, until the node stops.
    pub(crate) fn run(&self) -> Result<(), NodeError> {
        while let Some(completed) = self.pair.wait_for_orders() {
            let first = completed.params.ordered_from;
            let store = self.pair.store(first).map_err(halt)?;
            self.sync.begin(store.clone());
            if let Some(genesis) = self.find_start(first, &store)? {
                self.order(first, &store, *genesis)?;
            }
            if self.pair.orders.is_closed() {
                break;
            }
        }
        Ok(())
    }

    /// Finds out how the orders go on, for which it may take one that others have. Gives nothing
    /// when that is over meanwhile.
    fn find_start(&self, first: i64, store: &Store) -> Result<Option<Box<Genesis>>, NodeError> {
        let mut fetching = None;
        loop {
            let completed = self.pair.completed();
            let completed = completed.filter(|chain| chain.params.ordered_from == first);
            let Some(completed) = completed.filter(|_| !self.pair.orders.is_closed()) else {
                self.sync.lock().stop();
                return Ok(None);
            };
            let bls = self.bls.as_ref();
            let height = match order_start(&completed, &self.blocks, store, bls).map_err(halt)? {
                OrderStart::Go(genesis) => {
                    self.sync.lock().stop();
                    return Ok(Some(genesis));
                }
                OrderStart::Fetch(height) => height,
                OrderStart::Wait => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
            };
            if fetching != Some(height) {
                info!(height, "this node lacks an order that others have");
                fetching = Some(height);
                let time = Time::from(completed.last_block_time);
                let now = self.sync.now();
                // The next orders may be here already, or on their way.
                self.sync.lock().begin(height, &completed.params, time, now);
            }
            let fetched = self.sync.lock().next_block();
            let Some(FetchedBlock {
                block,
                commit,
                witnesses,
                ..
            }) = fetched
            else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            let order = (block.as_slice(), commit.as_slice(), witnesses.as_deref());
            match adopt_order(&completed, &self.blocks, store, bls, order) {
                Ok(()) => {}
                Err(OrderError::NeedsWitnesses(are_wrong)) => {
                    self.sync.lock().needs_witnesses(are_wrong);
                }
                Err(OrderError::Refused(error)) => {
                    warn!(height, %error, "a peer gave a bad order");
                    self.sync.lock().refused(&error.to_string());
                }
                Err(OrderError::Failed(error)) => return Err(halt(error)),
            }
        }
    }

    /// Opens the way to the signer. All nodes do so at the same height, and Dash Core may not answer
    /// just then. Gives nothing when the node stops.
    fn find_validator(&self, genesis: &Genesis) -> Result<Option<OrderValidator>, NodeError> {
        let start = Instant::now();
        loop {
            match self.pair.validator(genesis) {
                Ok(found) => return Ok(Some(found)),
                Err(error) if start.elapsed() > SIGNER_PATIENCE => return Err(halt(error)),
                Err(error) => warn!(%error, "no signer for the orders yet"),
            }
            if self.pair.orders.is_closed() {
                return Ok(None);
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    /// Orders the blocks of a stretch until it ends.
    fn order(&self, first: i64, store: &Store, genesis: Genesis) -> Result<(), NodeError> {
        let inbox = &self.pair.orders;
        inbox.open();
        // The task that talks to the peers may be gone when the node stops.
        let _ = self.steps.send(Progress::Begin(store.clone()));
        let completed = CompletedChain {
            store: self.blocks.clone(),
            first_order: first,
            bls: self.bls.clone(),
        };
        let Some((validator, signer)) = self.find_validator(&genesis)? else {
            return Ok(());
        };
        let orderer = Orderer::new(completed.clone(), store.clone(), self.rules.clone());
        let (node, outputs) = Node::open(Parts {
            config: self.config.clone(),
            genesis,
            app: Box::new(orderer.with_mempool(self.mempool.clone())),
            store: store.clone(),
            logs: self.pair.logs(first).map_err(halt)?,
            validator: Some(validator),
            transactions: Box::new(self.mempool.clone()),
            bls: self.bls.clone(),
            clock: Box::new(self.clock),
            other: Some(Box::new(completed)),
        })?;
        let (tasks, receiver) = mpsc::channel();
        let (bls, liveness_inbox) = (self.bls.clone(), inbox.clone());
        let (own, clock) = (self.own, self.clock);
        thread::spawn(move || {
            run_liveness(&receiver, signer, bls.as_ref(), own, clock, &liveness_inbox);
        });
        let height = node.machine().state().height;
        info!(height, "ordering blocks ahead");
        let mut aside = Ordering {
            pair: self.pair.clone(),
            first,
            told: None,
            starts_over: false,
        };
        aside.take_evidence(&self.blocks).map_err(halt)?;
        run_engine(node, outputs, inbox, &self.steps, Some(&tasks), &mut aside)?;
        inbox.shut();
        if aside.starts_over {
            info!("this node starts to order blocks anew");
            return Ok(());
        }
        aside.end(store).map_err(halt)?;
        info!("blocks are not ordered ahead any more");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use platform_consensus::proto::blocksync::{StatusRequest, StatusResponse};
    use platform_consensus::proto::p2p::envelope::Sum;

    use super::*;
    use crate::sync::SyncWire;

    #[derive(Default)]
    struct Answers(Vec<Sum>);

    impl SyncWire for Answers {
        fn ask(&mut self, _: u64, _: &str, _: Sum) -> bool {
            true
        }

        fn answer(&mut self, _: u64, _: &str, message: Sum) {
            self.0.push(message);
        }

        fn has_room(&self, _: u64) -> bool {
            true
        }

        fn condemn(&mut self, _: u64, _: &str) {}
    }

    #[test]
    fn should_offer_no_orders_before_it_has_some() {
        let sync = OrderSync::new();
        let mut wire = Answers::default();
        let ask = Sum::StatusRequest(StatusRequest {});
        let mut sync = sync.lock();
        sync.peer_up(1, &mut wire).expect("no damage");
        sync.receive(1, Some("1"), None, ask, &mut wire)
            .expect("no damage");
        let nothing = Sum::StatusResponse(StatusResponse::default());
        assert_eq!(wire.0, [nothing.clone(), nothing]);
    }
}
