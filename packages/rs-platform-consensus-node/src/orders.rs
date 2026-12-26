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
use crate::engine::{run_engine, run_liveness, Progress};
use crate::mempool::Mempool;
use crate::node::{halt, Node, NodeError, Parts};
use crate::pair::{Ordering, Pair};
use crate::store::Store;
use crate::sync::{BlockSync, FetchedBlock};

/// Fetches and serves the orders of a stretch.
pub(crate) struct OrderSync {
    sync: Mutex<BlockSync>,
    /// Changes when another stretch takes the place of the last one.
    stretch: AtomicU64,
    start: Instant,
}

impl OrderSync {
    pub(crate) fn new(store: Store) -> Self {
        Self {
            sync: Mutex::new(BlockSync::new(store, None, 0)),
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
        *self.lock() = BlockSync::new(store, None, self.now());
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
                let mut sync = self.sync.lock();
                sync.stop();
                sync.begin(height, &completed.params, time, self.sync.now());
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

    /// Orders the blocks of a stretch until it ends.
    fn order(&self, first: i64, store: &Store, genesis: Genesis) -> Result<(), NodeError> {
        let inbox = &self.pair.orders;
        inbox.clear();
        // The task that talks to the peers may be gone when the node stops.
        let _ = self.steps.send(Progress::Begin(store.clone()));
        let completed = CompletedChain {
            store: self.blocks.clone(),
            first_order: first,
            bls: self.bls.clone(),
        };
        let (validator, signer) = self.pair.validator(&genesis).map_err(halt)?;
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
        if aside.starts_over {
            info!("this node knows the keys of its quorum now, so it orders blocks with it");
            return Ok(());
        }
        aside.end(store).map_err(halt)?;
        info!("blocks are not ordered ahead any more");
        Ok(())
    }
}
