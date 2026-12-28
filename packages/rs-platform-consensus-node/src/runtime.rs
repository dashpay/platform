//! Runs a node: connects it to its peers, catches up with the chain and takes part from there.

use std::collections::BTreeMap;
use std::future::{pending, Future};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use platform_consensus::machine::{Config, Input, Output, Peer as MachinePeer};
use platform_consensus::proto::consensus::message::Sum as ConsensusSum;
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{Block, ConsensusParams, Remembering, SignatureScheme, Time};
use platform_consensus_p2p::{
    Channel, Event, Letter, NodeAddress, NodeInfo, NodeKey, Peer, Router, RouterBuilder,
    RouterSettings, Sent,
};
use platform_consensus_safety::QuorumSigner;
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify};
use tokio::time::{interval, sleep, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::ahead::{OrderRules, OrderedChain};
use crate::app::{Application, Genesis};
use crate::archive::{archive_channels, run_archive, Archive, SnapshotSource};
use crate::block_seed::{OpenSeedGuard, SeedWave};
use crate::deaths::Deaths;
use crate::engine::{run_engine, run_liveness, Progress};
use crate::evidence::Verdict;
use crate::follower::{ApplyError, Follower, TrustAnchor};
use crate::gossip::{
    Fault, Gossip, GossipSettings, PeerRound, View, Wire, DATA_CHANNEL, STATE_CHANNEL,
    VOTE_CHANNEL, VOTE_SET_CHANNEL,
};
use crate::host::Validator;
use crate::inbox::Inbox;
use crate::log::LogStore;
use crate::mempool::{Checker, Mempool, MempoolSettings};
use crate::neighbours::neighbours;
use crate::news::{News, Newsroom};
use crate::node::{halt, Node, NodeError, Parts};
use crate::orders::{OrderEngine, OrderSync};
use crate::pair::{Aside, Completing, Following, OrderPlaces, Pair, Route};
use crate::pool::Transactions;
use crate::runner::Runner;
use crate::runs::Runs;
use crate::services::{
    address_channel, evidence_channel, run_addresses, run_evidence, run_transactions,
    transaction_channel, TransactionGate,
};
use crate::statesync::{StateSync, StateSyncSettings, SyncPeers};
use crate::store::Store;
use crate::sync::{BlockSync, FetchedBlock, SyncState, SyncWire, BLOCK_CHANNEL};
use crate::workers::{Parcel, Workers};

/// The channels of the consensus, with Tenderdash's limits.
fn consensus_channels() -> Vec<Channel> {
    const MAX_MESSAGE: usize = 1_048_576;
    [
        (STATE_CHANNEL, 18, 64),
        (DATA_CHANNEL, 22, 64),
        (VOTE_CHANNEL, 20, 64),
        (VOTE_SET_CHANNEL, 15, 8),
    ]
    .into_iter()
    .map(|(id, priority, send_capacity)| Channel {
        id,
        priority,
        send_capacity,
        max_message: MAX_MESSAGE,
    })
    .collect()
}

/// How far the channels of the orders are from those of the blocks.
const ORDERS: u8 = 4;
/// The channel on which peers give orders to each other.
const ORDER_SYNC_CHANNEL: u8 = VOTE_SET_CHANNEL + ORDERS;

/// The channel that carries what is said on another one about orders. A node has room for no more
/// than sixteen channels, so two go together.
fn channel_of_orders(channel: u8) -> u8 {
    match channel {
        VOTE_SET_CHANNEL => STATE_CHANNEL + ORDERS,
        channel => channel + ORDERS,
    }
}

fn order_channels() -> Vec<Channel> {
    let channels = consensus_channels().into_iter();
    channels
        .filter(|channel| channel.id != VOTE_SET_CHANNEL)
        .map(|channel| Channel {
            id: channel_of_orders(channel.id),
            ..channel
        })
        .collect()
}

fn block_channel() -> Channel {
    Channel {
        id: BLOCK_CHANNEL,
        priority: 6,
        send_capacity: 32,
        max_message: 104_857_600 + 16,
    }
}

/// What a running node is made of.
pub struct RuntimeParts {
    /// The settings of the state machine.
    pub config: Config,
    /// How often to gossip.
    pub gossip: GossipSettings,
    /// How to connect to peers.
    pub router: RouterSettings,
    /// The key that names the node.
    pub key: NodeKey,
    /// What the node tells peers about itself.
    pub info: NodeInfo,
    /// How the chain starts.
    pub genesis: Genesis,
    /// The application.
    pub app: Box<dyn Application>,
    /// The blocks and the state.
    pub store: Store,
    /// The log.
    pub logs: Box<dyn LogStore>,
    /// The validator, for a node that is one, and a second way to its signer for what cannot
    /// conflict.
    pub validator: Option<(Validator, Box<dyn QuorumSigner + Send>)>,
    /// Where to keep the orders of blocks that are ordered ahead. Without it the node only follows
    /// the completed ones.
    pub orders: Option<Box<dyn OrderPlaces>>,
    /// What the application says of orders.
    pub order_rules: Arc<dyn OrderRules>,
    /// The deaths of this node while it ran a block.
    pub deaths: Deaths,
    /// How this validator signs the seeds of blocks. Without it, it takes them from the others.
    pub seed_guard: Option<OpenSeedGuard>,
    /// How many of the last blocks to collect seeds for: [`SEED_WINDOW`](crate::SEED_WINDOW) on a
    /// chain whose blocks wait for the seed before them.
    pub seed_window: i64,
    /// How many transactions wait at most.
    pub mempool: MempoolSettings,
    /// Who checks transactions.
    pub checker: Arc<dyn Checker>,
    /// The application's snapshots, for peers.
    pub snapshots: Arc<dyn SnapshotSource>,
    /// How to start in the middle of the chain when there are no blocks yet. Without this a node
    /// fetches all blocks.
    pub state_sync: Option<StateSyncSettings>,
    /// The block up to which this node goes without the witnesses.
    pub trusted: Option<TrustAnchor>,
    /// The peers to call only while nobody else has the witnesses of the next block.
    pub witness_archives: Vec<NodeAddress>,
    /// The signature scheme.
    pub bls: Arc<dyn SignatureScheme>,
}

/// What a running node can tell about itself.
#[derive(Clone)]
pub struct NodeHandle {
    router: Router,
    store: Store,
    view: watch::Receiver<Option<Arc<View>>>,
    height: watch::Receiver<i64>,
    blocks: Arc<Mutex<BlockSync>>,
    inbox: Arc<Inbox>,
    transactions: TransactionGate,
    news: Newsroom,
    questions: mpsc::Sender<oneshot::Sender<Vec<PeerReport>>>,
}

/// What this node knows of a peer.
#[derive(Debug, Clone)]
pub struct PeerReport {
    /// The peer's node ID.
    pub id: String,
    /// Its masternode, or nothing.
    pub pro_tx_hash: Vec<u8>,
    /// Where it is, and what it has there.
    pub at: PeerRound,
}

impl NodeHandle {
    /// The connections.
    pub fn router(&self) -> &Router {
        &self.router
    }

    /// The blocks and the state.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// What the state machine has, once the node takes part.
    pub fn view(&self) -> watch::Receiver<Option<Arc<View>>> {
        self.view.clone()
    }

    /// What happens from now on. It lags when it is not read.
    pub fn news(&self) -> broadcast::Receiver<News> {
        self.news.subscribe()
    }

    /// What the peers have, or nothing when the node stops.
    pub async fn peers(&self) -> Vec<PeerReport> {
        let (sender, answer) = oneshot::channel();
        if self.questions.send(sender).await.is_err() {
            return Vec::new();
        }
        answer.await.unwrap_or_default()
    }

    /// The last height whose block and state are stored.
    pub fn height(&self) -> watch::Receiver<i64> {
        self.height.clone()
    }

    /// The highest block a peer has, as far as peers told.
    pub fn highest_of_peers(&self) -> i64 {
        lock(&self.blocks).highest().unwrap_or_default()
    }

    /// The way in for transactions.
    pub fn transactions(&self) -> &TransactionGate {
        &self.transactions
    }

    /// Hands in a proof that a validator voted twice. Gives nothing when the node does not take
    /// part yet, or stops.
    pub async fn submit_evidence(&self, evidence: DuplicateVoteEvidence) -> Option<Verdict> {
        self.view.borrow().as_ref()?;
        let (sender, verdict) = oneshot::channel();
        self.inbox.push_client_evidence(evidence, sender);
        verdict.await.ok()
    }

    /// Stops the node.
    pub fn stop(&self) {
        self.inbox.close();
    }
}

fn clock() -> Time {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Time(i128::try_from(since.as_nanos()).unwrap_or(i128::MAX)).canonical()
}

/// Milliseconds that only go forward.
#[derive(Clone, Copy)]
struct Stopwatch(Instant);

impl Stopwatch {
    fn now(self) -> i64 {
        i64::try_from(self.0.elapsed().as_millis()).unwrap_or(i64::MAX)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ended_early(result: io::Result<()>) -> NodeError {
    match result {
        Ok(()) => halt("the router is gone"),
        Err(error) => halt(error),
    }
}

/// Closes the inboxes when it goes, so that the threads end with the node.
struct CloseOnDrop(Arc<Inbox>, Option<Arc<Pair>>);

/// Ends the threads that collect seeds.
struct CloseSeeds(SeedWave);

impl Drop for CloseSeeds {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
        if let Some(pair) = &self.1 {
            pair.close();
        }
    }
}

/// The stack of the thread that calls the application, as large as a main thread's: Drive's
/// deletions go deep.
const STACK_SIZE: usize = 8 << 20;

/// Starts a node. Gives a handle to it, and what has to be awaited for it to run. That ends when
/// the node stops, and stops the node when it is dropped.
pub fn start(
    parts: RuntimeParts,
    listener: Option<TcpListener>,
) -> Result<(NodeHandle, impl Future<Output = Result<(), NodeError>>), NodeError> {
    let RuntimeParts {
        config,
        gossip,
        router,
        key,
        info,
        genesis,
        app,
        store,
        logs,
        validator,
        orders,
        order_rules,
        deaths,
        seed_guard,
        seed_window,
        mempool,
        checker,
        snapshots,
        state_sync,
        trusted,
        witness_archives,
        bls,
    } = parts;
    let bls: Arc<dyn SignatureScheme> = Arc::new(Remembering::new(bls));
    let has_peers = !(router.peers.persistent.is_empty() && router.peers.bootstrap.is_empty());
    let mut builder = RouterBuilder::new(key, info, router);
    let consensus_events = builder.open(consensus_channels(), 1024);
    let block_events = builder.open(vec![block_channel()], 256);
    let transactions = transaction_channel(mempool.max_transaction);
    let transaction_events = builder.open(vec![transactions], 1000);
    let evidence_events = builder.open(vec![evidence_channel()], 32);
    let address_events = builder.open(vec![address_channel()], 128);
    let archive_events = builder.open(archive_channels(), 32);
    let own = validator
        .as_ref()
        .map(|(validator, _)| validator.pro_tx_hash);
    // Only validators vote on orders, and a node that is none has no use for them.
    let orders = orders.zip(own).map(|(places, own)| {
        let events = builder.open(order_channels(), 1024);
        let sync = Channel {
            id: ORDER_SYNC_CHANNEL,
            ..block_channel()
        };
        (places, own, events, builder.open(vec![sync], 64))
    });
    let router = builder.build();

    let origin = Origin::find(
        app,
        store.clone(),
        bls.clone(),
        &genesis,
        state_sync.clone(),
    )?;
    let last_height = match &origin {
        Origin::Blocks(follower) => follower.chain().last_height,
        Origin::Middle { .. } => 0,
    };
    let inbox = Arc::new(Inbox::default());
    let workers = Arc::new(Workers::start(bls.clone(), inbox.clone(), own));
    let mempool = Mempool::new(mempool, last_height);
    if let Origin::Blocks(follower) = &origin {
        mempool.follow_params(&follower.chain().params);
    }
    let mut order_parts = None;
    if let Some((places, own, events, sync_events)) = orders {
        let order_inbox = Arc::new(Inbox::shut_at_first());
        let pair = Arc::new(Pair::new(places, inbox.clone(), order_inbox));
        order_parts = Some((pair, own, events, sync_events));
    }
    let pair = order_parts.as_ref().map(|(pair, ..)| pair.clone());
    let route = Route {
        blocks: (inbox.clone(), store.clone()),
        pair: pair.clone(),
    };
    let checker = deaths.quarantine().guard(checker);
    let transactions = TransactionGate::new(mempool.clone(), checker, route.clone());
    let (view_sender, view) = watch::channel(None);
    let (height_sender, height) = watch::channel(last_height);
    let stopwatch = Stopwatch(Instant::now());

    let mut blocks = BlockSync::new(store.clone(), None, stopwatch.now());
    if let Some(trusted) = &trusted {
        blocks.trust(trusted.height);
    }
    let blocks = Arc::new(Mutex::new(blocks));
    let news = Newsroom::default();
    let (questions, asked) = mpsc::channel(1);
    let handle = NodeHandle {
        news: news.clone(),
        questions,
        router: router.clone(),
        store: store.clone(),
        view,
        height,
        blocks: blocks.clone(),
        inbox: inbox.clone(),
        transactions: transactions.clone(),
    };
    let (steps, step_events) = mpsc::unbounded_channel();
    let decided = Arc::new(Notify::new());
    let transactions_of_orders = transactions.clone();
    let transaction_task = run_transactions(transactions, transaction_events, decided.clone());
    let evidence_task = run_evidence(route, evidence_events);
    let address_task = run_addresses(router.clone(), address_events);
    let archive = Archive {
        store: store.clone(),
        snapshots,
    };
    let (own_start, start_events) = mpsc::unbounded_channel();
    // An earlier start may have left some headers to fetch.
    let lacks_headers = store.missing_headers().map_err(halt)?.is_some();
    let has_own_start =
        matches!(origin, Origin::Middle { .. }) || (lacks_headers && state_sync.is_some());
    let own_start = has_own_start.then_some(own_start);
    let archive_task = run_archive(archive, archive_events, own_start);
    let seeds = SeedWave::new(
        genesis.chain.chain_id.clone(),
        store.clone(),
        bls.clone(),
        news.clone(),
        {
            let inbox = inbox.clone();
            Box::new(move || inbox.push_look())
        },
        seed_window,
        own,
        seed_guard,
    );
    let neighbourhood = Arc::new(Neighbourhood::new(router.clone()));
    let order_tasks = order_parts.map(|(pair, own, events, sync_events)| {
        let (steps, step_events) = mpsc::unbounded_channel();
        let sync = Arc::new(OrderSync::new());
        let engine = OrderEngine {
            pair: pair.clone(),
            blocks: store.clone(),
            sync: sync.clone(),
            config: config.clone(),
            mempool: mempool.clone(),
            rules: order_rules.clone(),
            bls: bls.clone(),
            clock,
            own,
            steps,
        };
        let task = ConsensusTask {
            lane: Lane::Orders(transactions_of_orders),
            settings: gossip,
            gossip: Gossip::new(gossip, Some(own), store.clone(), rand::random()),
            height: 0,
            neighbourhood: neighbourhood.clone(),
            inbox: pair.orders.clone(),
            workers: Arc::new(Workers::start(bls.clone(), pair.orders.clone(), Some(own))),
            peers: BTreeMap::new(),
            own: Some(own),
            quorum: None,
            stopwatch,
        };
        let (_never, unasked) = mpsc::channel(1);
        let task = async move {
            // Nobody asks about the orders yet.
            let _never = _never;
            task.run(events, step_events, unasked).await
        };
        (pair, engine, task, run_order_sync(sync, sync_events))
    });
    let gossip = ConsensusTask {
        lane: Lane::Blocks(BlockLane {
            seeds: seeds.clone(),
            decided,
            news: news.clone(),
            view: view_sender,
            stored: height_sender.clone(),
        }),
        settings: gossip,
        gossip: Gossip::new(gossip, own, store.clone(), rand::random()),
        height: 0,
        neighbourhood,
        inbox: inbox.clone(),
        workers: workers.clone(),
        peers: BTreeMap::new(),
        own,
        quorum: None,
        stopwatch,
    };
    let archives = WitnessArchives::new(router.clone(), witness_archives);
    let block_task = run_block_sync(blocks.clone(), block_events, archives, stopwatch);
    let gossip_task = gossip.run(consensus_events, step_events, asked);

    let running = async move {
        let _closer = CloseOnDrop(inbox.clone(), pair.clone());
        let _seeds = CloseSeeds(seeds.clone());
        let engine = Engine {
            seeds,
            config,
            genesis,
            store,
            logs,
            validator,
            pair,
            deaths,
            own,
            mempool,
            state_sync,
            trusted,
            bls,
            has_peers,
            runtime: Handle::current(),
            inbox,
            workers,
            blocks,
            height: height_sender,
            news,
            steps,
            stopwatch,
        };
        let (done, ended) = oneshot::channel();
        thread::Builder::new()
            .name("consensus".to_string())
            .stack_size(STACK_SIZE)
            .spawn(move || {
                let _ = done.send(engine.run(origin, start_events));
            })
            .map_err(halt)?;
        let ordering = async move {
            let Some((pair, engine, task, sync_task)) = order_tasks else {
                return pending().await;
            };
            let (done, ended) = oneshot::channel();
            thread::Builder::new()
                .name("orders".to_string())
                .stack_size(STACK_SIZE)
                .spawn(move || {
                    let _ = done.send(engine.run());
                })
                .map_err(halt)?;
            tokio::select! {
                result = ended => match result.unwrap_or_else(|_| Err(halt("the orders are gone"))) {
                    // The node stops, for which the other thread takes its time.
                    Ok(()) if pair.orders.is_closed() => pending().await,
                    Ok(()) => Err(halt("the orders ended")),
                    Err(error) => Err(error),
                },
                result = task => Err(ended_early(result)),
                result = sync_task => Err(ended_early(result)),
            }
        };
        tokio::select! {
            result = ended => result.unwrap_or_else(|_| Err(halt("the engine is gone"))),
            result = ordering => result,
            () = router.run(listener) => Err(halt("the router is gone")),
            result = block_task => Err(ended_early(result)),
            result = gossip_task => Err(ended_early(result)),
            result = transaction_task => Err(ended_early(result)),
            result = evidence_task => Err(ended_early(result)),
            result = address_task => Err(ended_early(result)),
            result = archive_task => Err(ended_early(result)),
        }
    };
    Ok((handle, running))
}

/// Where a node goes on.
enum Origin {
    /// After the blocks it has, or before the first one.
    Blocks(Box<Follower>),
    /// In the middle of the chain, whose state it has to find.
    Middle {
        app: Box<dyn Application>,
        settings: StateSyncSettings,
        /// The threshold that the chain's parameters set for votes.
        threshold: Option<u64>,
    },
}

impl Origin {
    fn find(
        mut app: Box<dyn Application>,
        store: Store,
        bls: Arc<dyn SignatureScheme>,
        genesis: &Genesis,
        settings: Option<StateSyncSettings>,
    ) -> Result<Self, NodeError> {
        let Some(settings) = settings else {
            let follower = Follower::open(app, store, bls, genesis)?;
            return Ok(Self::Blocks(Box::new(follower)));
        };
        // An earlier start may have ended when the application had the snapshot.
        let state = store.state(bls.as_ref()).map_err(halt)?;
        let has_state = state.as_ref().is_some_and(|state| state.last_height > 0);
        let has_blocks = has_state || store.range().map_err(halt)?.is_some();
        if !has_blocks && app.info().map_err(halt)?.height > 0 {
            let params = state
                .as_ref()
                .map_or(&genesis.params, |state| &state.params);
            return Ok(Self::Middle {
                app,
                settings,
                threshold: params.voting_power_threshold,
            });
        }
        let follower = Follower::open(app, store.clone(), bls, genesis)?;
        let chain = follower.chain();
        if chain.last_height > 0 || store.range().map_err(halt)?.is_some() {
            return Ok(Self::Blocks(Box::new(follower)));
        }
        Ok(Self::Middle {
            threshold: chain.params.voting_power_threshold,
            app: follower.into_app(),
            settings,
        })
    }
}

async fn inbox_closes(inbox: &Inbox) {
    while !inbox.is_closed() {
        sleep(Duration::from_millis(100)).await;
    }
}

/// The headers from before the start of this node, which another thread fetches while the node
/// follows the chain. Without them it cannot judge all evidence, so it does not vote yet.
#[derive(Clone)]
struct OlderHeaders {
    are_missing: Arc<AtomicBool>,
    /// Whether to wait for them. Without peers that have them the node goes on.
    are_awaited: Arc<AtomicBool>,
}

impl OlderHeaders {
    fn are_missing(&self) -> bool {
        self.are_missing.load(Ordering::Acquire)
    }

    fn are_awaited(&self) -> bool {
        self.are_awaited.load(Ordering::Acquire)
    }
}

/// How long the only validator waits for a peer to tell of its blocks, in milliseconds.
const ONLY_VALIDATOR_PATIENCE: i64 = 10_000;

/// How long to wait for a peer to tell of its blocks. Only a node that is the only validator can
/// go on without any.
fn patience(follower: &Follower, own: Option<[u8; 32]>, has_peers: bool) -> Option<i64> {
    match follower.chain().validators.validators.as_slice() {
        // Peers can have blocks that the only validator lost.
        [only] if Some(only.pro_tx_hash) == own => match has_peers {
            true => Some(ONLY_VALIDATOR_PATIENCE),
            false => Some(0),
        },
        _ => None,
    }
}

/// What the thread has that calls the application: first it catches up with the chain, then it
/// takes part.
struct Engine {
    seeds: SeedWave,
    config: Config,
    genesis: Genesis,
    store: Store,
    logs: Box<dyn LogStore>,
    validator: Option<(Validator, Box<dyn QuorumSigner + Send>)>,
    pair: Option<Arc<Pair>>,
    deaths: Deaths,
    own: Option<[u8; 32]>,
    mempool: Mempool,
    state_sync: Option<StateSyncSettings>,
    trusted: Option<TrustAnchor>,
    bls: Arc<dyn SignatureScheme>,
    has_peers: bool,
    runtime: Handle,
    inbox: Arc<Inbox>,
    workers: Arc<Workers>,
    blocks: Arc<Mutex<BlockSync>>,
    height: watch::Sender<i64>,
    news: Newsroom,
    steps: mpsc::UnboundedSender<Progress>,
    stopwatch: Stopwatch,
}

impl Engine {
    fn run(
        self,
        origin: Origin,
        mut events: mpsc::UnboundedReceiver<Event>,
    ) -> Result<(), NodeError> {
        let is_middle = matches!(origin, Origin::Middle { .. });
        if is_middle {
            self.news.tell(News::StateSync {
                is_complete: false,
                height: self.genesis.chain.initial_height,
            });
        }
        let Some((mut follower, peers)) = self.begin(origin, &mut events)? else {
            return Ok(());
        };
        if let Some(trusted) = self.trusted.clone() {
            follower = follower.trusting(trusted)?;
        }
        let older = self.fetch_older_headers(events, peers)?;
        let height = follower.chain().last_height;
        if is_middle && height > 0 {
            self.news.tell(News::StateSync {
                is_complete: true,
                height,
            });
            self.news.tell(News::BlockSync {
                is_complete: false,
                height,
            });
        }
        self.height.send_replace(height);
        match self.catch_up(follower, &older)? {
            Some(app) => {
                let decided = lock(&self.blocks).decided(clock());
                self.take_part(app, decided)
            }
            None => Ok(()),
        }
    }

    /// Finds the state to go on from. Gives nothing when the node is to stop. The peers that
    /// connected meanwhile come with it.
    fn begin(
        &self,
        origin: Origin,
        events: &mut mpsc::UnboundedReceiver<Event>,
    ) -> Result<Option<(Follower, SyncPeers)>, NodeError> {
        let (mut app, settings, threshold) = match origin {
            Origin::Blocks(follower) => return Ok(Some((*follower, SyncPeers::new()))),
            Origin::Middle {
                app,
                settings,
                threshold,
            } => (app, settings, threshold),
        };
        let bls = self.bls.as_ref();
        let mut sync = StateSync::new(
            &settings,
            &self.genesis,
            &self.store,
            bls,
            threshold,
            events,
        );
        let begun = async {
            if app.info().map_err(halt)?.height > 0 {
                return sync.adopt(app.as_mut()).await;
            }
            if !sync.restore(app.as_mut()).await? {
                warn!("no peer has a snapshot, so this node fetches all blocks");
            }
            Ok(())
        };
        let is_done = self.runtime.block_on(async {
            tokio::select! {
                result = begun => result.map(|()| true),
                () = inbox_closes(&self.inbox) => Ok(false),
            }
        })?;
        if !is_done {
            return Ok(None);
        }
        let peers = sync.into_peers();
        let follower = Follower::open(app, self.store.clone(), self.bls.clone(), &self.genesis)?;
        Ok(Some((follower, peers)))
    }

    /// Has another thread fetch the older headers, when some are missing.
    fn fetch_older_headers(
        &self,
        mut events: mpsc::UnboundedReceiver<Event>,
        peers: SyncPeers,
    ) -> Result<OlderHeaders, NodeError> {
        let are_missing = self.store.missing_headers().map_err(halt)?.is_some();
        let settings = self.state_sync.clone().filter(|_| are_missing);
        let older = OlderHeaders {
            are_missing: Arc::new(are_missing.into()),
            are_awaited: Arc::new(settings.is_some().into()),
        };
        let Some(settings) = settings else {
            return Ok(older);
        };
        let (genesis, store, bls) = (self.genesis.clone(), self.store.clone(), self.bls.clone());
        let (runtime, inbox) = (self.runtime.clone(), self.inbox.clone());
        let fetched = older.clone();
        thread::Builder::new()
            .name("headers".to_string())
            .spawn(move || {
                let (bls, events) = (bls.as_ref(), &mut events);
                let mut sync = StateSync::new(&settings, &genesis, &store, bls, None, events);
                sync.meet(peers);
                let give_up = || fetched.are_awaited.store(false, Ordering::Release);
                let result = runtime.block_on(async {
                    tokio::select! {
                        result = sync.fetch_older(give_up) => Some(result),
                        () = inbox_closes(&inbox) => None,
                    }
                });
                match result {
                    None => {}
                    Some(Ok(())) => fetched.are_missing.store(false, Ordering::Release),
                    Some(Err(error)) => warn!(%error, "cannot fetch older headers"),
                }
                give_up();
            })
            .map_err(halt)?;
        Ok(older)
    }

    /// Applies the blocks that peers have until there are no more, or until none of them told of its
    /// blocks for as long as [`patience`] says. Gives the application back, or nothing when the node is to
    /// stop.
    fn catch_up(
        &self,
        mut follower: Follower,
        older: &OlderHeaders,
    ) -> Result<Option<Box<dyn Application>>, NodeError> {
        let Self {
            blocks,
            inbox,
            workers,
            news,
            stopwatch,
            ..
        } = self;
        let chain = follower.chain();
        let time = Time::from(chain.last_block_time);
        lock(blocks).begin(chain.next_height(), &chain.params, time, stopwatch.now());
        let patience = patience(&follower, self.own, self.has_peers);
        let start = stopwatch.now();
        let mut prepared = follower.chain().last_height;
        loop {
            if inbox.is_closed() {
                return Ok(None);
            }
            let is_over = patience.is_some_and(|patience| stopwatch.now() - start >= patience);
            if is_over && lock(blocks).highest().is_none() {
                info!("no peer tells of its blocks");
                lock(blocks).stop();
                return Ok(Some(follower.into_app()));
            }
            let (block, state, (last, commits)) = {
                let mut blocks = lock(blocks);
                (
                    blocks.next_block(),
                    blocks.state(stopwatch.now(), clock()),
                    blocks.commits_after(prepared),
                )
            };
            if !commits.is_empty() {
                prepared = last;
                workers.prepare(commits, follower.chain());
            }
            let Some(FetchedBlock {
                height,
                block,
                commit,
                witnesses,
                ..
            }) = block
            else {
                if state == SyncState::Behind || older.are_awaited() {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                match state {
                    SyncState::Behind => continue,
                    SyncState::CaughtUp => info!("no peer has more blocks"),
                    SyncState::AtTip => warn!("the last block is young, whatever peers claim"),
                    SyncState::Stalled => warn!("nobody gives the next block"),
                }
                lock(blocks).stop();
                return Ok(Some(follower.into_app()));
            };
            match follower.apply(&block, &commit, witnesses.as_deref()) {
                Ok(block) => {
                    if height % 1000 == 0 {
                        info!(height, "catching up");
                    }
                    self.clear_mempool(&block, &follower.chain().params)?;
                    self.height.send_replace(height);
                    news.tell_of_evidence(follower.take_validated());
                    let chain = follower.chain();
                    let time = Time::from(chain.last_block_time);
                    lock(blocks).applied(&chain.params, time, stopwatch.now());
                }
                Err(ApplyError::NeedsWitnesses) => lock(blocks).needs_witnesses(false),
                Err(ApplyError::WrongWitnesses) => lock(blocks).needs_witnesses(true),
                Err(ApplyError::NeedsHeaders) if older.are_missing() => {
                    let state = {
                        let mut blocks = lock(blocks);
                        blocks.postpone();
                        blocks.state(stopwatch.now(), clock())
                    };
                    let is_over = matches!(state, SyncState::AtTip | SyncState::Stalled);
                    if is_over && !older.are_awaited() {
                        warn!(height, "cannot judge the evidence in the next block");
                        lock(blocks).stop();
                        return Ok(Some(follower.into_app()));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(error @ ApplyError::NeedsHeaders) => {
                    lock(blocks).refused(&error.to_string());
                }
                Err(ApplyError::Refused(error)) => {
                    warn!(height, %error, "a peer gave a bad block");
                    lock(blocks).refused(&error.to_string());
                }
                Err(ApplyError::Stopped(error)) => return Err(error),
            }
        }
    }

    /// Forgets the transactions that a block brought, as they do not have to wait any more.
    fn clear_mempool(&self, block: &Block, params: &ConsensusParams) -> Result<(), NodeError> {
        self.mempool.follow_params(params);
        if block.transactions.is_empty() {
            return Ok(());
        }
        let height = block.height();
        let response = self.store.response(height).map_err(halt)?;
        let results = response.unwrap_or_default().tx_results;
        self.mempool
            .clone()
            .decided(height, &block.transactions, &results);
        Ok(())
    }

    /// Decides blocks with the others until the node is to stop. `decided` is the last height that
    /// is decided already as far as peers can be believed.
    fn take_part(self, app: Box<dyn Application>, decided: Option<i64>) -> Result<(), NodeError> {
        let chain = self.store.state(self.bls.as_ref()).map_err(halt)?;
        let first = chain.map_or(0, |chain| chain.params.ordered_from);
        let orders = self.pair.as_ref().filter(|_| first > 0);
        let orders = orders.map(|pair| pair.store(first)).transpose();
        let other = orders
            .map_err(halt)?
            .map(|store| Box::new(OrderedChain(store)) as Box<_>);
        let careful = self.deaths.careful_height();
        let runner = Runner::new(app);
        let runs = Runs::start(runner.clone(), self.inbox.clone(), self.deaths).map_err(halt)?;
        let mut aside: Box<dyn Aside> = match self.pair {
            Some(pair) => Box::new(Completing::new(pair, runs, careful, first)),
            None => Box::new(Following(runs)),
        };
        let (validator, signer) = self.validator.unzip();
        let (mut node, mut outputs) = Node::open(Parts {
            config: self.config,
            genesis: self.genesis,
            app: Box::new(runner),
            store: self.store,
            logs: self.logs,
            validator,
            transactions: Box::new(self.mempool),
            bls: self.bls.clone(),
            clock: Box::new(clock),
            other,
        })?;
        node.release_seeds(self.seeds)?;
        let state = node.machine().state();
        info!(height = state.height, "taking part");
        // A proposal for a height that is decided already is of no use to anybody.
        if let Some(height) = decided.filter(|decided| *decided >= state.height) {
            outputs.extend(node.handle(Input::CatchUp { height })?);
        }
        self.news.tell(News::BlockSync {
            is_complete: true,
            height: node.machine().chain().last_height,
        });
        let liveness = self.own.zip(signer).map(|(own, signer)| {
            let (tasks, receiver) = std::sync::mpsc::channel();
            let (bls, inbox) = (self.bls, self.inbox.clone());
            thread::spawn(move || {
                run_liveness(&receiver, signer, bls.as_ref(), own, clock, &inbox);
            });
            tasks
        });
        run_engine(
            node,
            outputs,
            &self.inbox,
            &self.steps,
            liveness.as_ref(),
            aside.as_mut(),
        )
    }
}

/// The peers of a task, by the numbers of their connections.
struct BlockPeers {
    peers: BTreeMap<u64, Peer>,
    channel: u8,
}

impl SyncWire for BlockPeers {
    fn ask(&mut self, peer: u64, request_id: &str, message: Sum) -> bool {
        let letter = Letter {
            body: message,
            request_id: Some(request_id.to_string()),
            response_id: None,
        };
        self.peers
            .get(&peer)
            .is_some_and(|peer| peer.try_send(self.channel, letter) == Sent::Queued)
    }

    fn answer(&mut self, peer: u64, request_id: &str, message: Sum) {
        if let Some(peer) = self.peers.get(&peer) {
            peer.try_send(self.channel, Letter::response(request_id, message));
        }
    }

    fn has_room(&self, peer: u64) -> bool {
        self.peers
            .get(&peer)
            .is_some_and(|peer| peer.has_room(self.channel))
    }

    fn condemn(&mut self, peer: u64, reason: &str) {
        if let Some(peer) = self.peers.get(&peer) {
            peer.condemn(&reason);
        }
    }
}

/// How long to wait for the witnesses from a node that has them all, before the next one is asked
/// or the connection ends, in milliseconds.
const ARCHIVE_PATIENCE: i64 = 60_000;

/// The nodes that have all witnesses. One of them at a time is called while no other peer has
/// those of the next block.
struct WitnessArchives {
    router: Router,
    archives: Vec<NodeAddress>,
    next: usize,
    /// The one that is called, and when it was needed last.
    called: Option<(NodeAddress, i64)>,
    /// When to call another one, while the witnesses are missing.
    until: i64,
}

impl WitnessArchives {
    fn new(router: Router, archives: Vec<NodeAddress>) -> Self {
        Self {
            router,
            archives,
            next: 0,
            called: None,
            until: 0,
        }
    }

    fn tick(&mut self, is_needed: bool, now: i64) {
        if self.archives.is_empty() {
            return;
        }
        if is_needed {
            if let Some((_, needed)) = self.called.as_mut().filter(|_| now < self.until) {
                *needed = now;
                return;
            }
            let address = self.archives[self.next % self.archives.len()].clone();
            self.next += 1;
            self.until = now + ARCHIVE_PATIENCE;
            info!(%address, "asking an archive node for witnesses");
            self.router.call_on_demand(Some(&address));
            self.called = Some((address, now));
            return;
        }
        // The next block may lack them again.
        let is_over =
            |(_, needed): &mut (NodeAddress, i64)| now.saturating_sub(*needed) >= ARCHIVE_PATIENCE;
        if self.called.take_if(is_over).is_some() {
            self.router.call_on_demand(None);
        }
    }
}

async fn run_block_sync(
    blocks: Arc<Mutex<BlockSync>>,
    mut events: mpsc::Receiver<Event>,
    mut archives: WitnessArchives,
    stopwatch: Stopwatch,
) -> io::Result<()> {
    let mut peers = BlockPeers {
        peers: BTreeMap::new(),
        channel: BLOCK_CHANNEL,
    };
    let mut ticks = interval(Duration::from_millis(20));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(Event::Up(peer)) => {
                    let number = peer.number();
                    peers.peers.insert(number, peer);
                    lock(&blocks).peer_up(number, &mut peers)?;
                }
                Some(Event::Down(peer)) => {
                    peers.peers.remove(&peer.number());
                    lock(&blocks).peer_down(peer.number());
                }
                Some(Event::Message { from, message, .. }) => {
                    let Letter { body, request_id, response_id } = *message;
                    lock(&blocks).receive(
                        from.number(),
                        request_id.as_deref(),
                        response_id.as_deref(),
                        body,
                        &mut peers,
                    )?;
                }
                None => return Ok(()),
            },
            _ = ticks.tick() => {
                let now = stopwatch.now();
                let mut blocks = lock(&blocks);
                blocks.tick(now, &mut peers)?;
                archives.tick(blocks.lacks_witnesses().is_some(), now);
            }
        }
    }
}

/// Gives orders to peers, and takes them from peers.
async fn run_order_sync(
    orders: Arc<OrderSync>,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<()> {
    let mut peers = BlockPeers {
        peers: BTreeMap::new(),
        channel: ORDER_SYNC_CHANNEL,
    };
    let mut stretch = 0;
    let mut ticks = interval(Duration::from_millis(20));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let event = tokio::select! {
            event = events.recv() => Some(event),
            _ = ticks.tick() => None,
        };
        let mut sync = orders.lock();
        if stretch != orders.stretch() {
            stretch = orders.stretch();
            let numbers: Vec<u64> = peers.peers.keys().copied().collect();
            for number in numbers {
                sync.peer_up(number, &mut peers)?;
            }
        }
        match event {
            None => sync.tick(orders.now(), &mut peers)?,
            Some(None) => return Ok(()),
            Some(Some(Event::Up(peer))) => {
                let number = peer.number();
                peers.peers.insert(number, peer);
                sync.peer_up(number, &mut peers)?;
            }
            Some(Some(Event::Down(peer))) => {
                peers.peers.remove(&peer.number());
                sync.peer_down(peer.number());
            }
            Some(Some(Event::Message { from, message, .. })) => {
                let Letter {
                    body,
                    request_id,
                    response_id,
                } = *message;
                sync.receive(
                    from.number(),
                    request_id.as_deref(),
                    response_id.as_deref(),
                    body,
                    &mut peers,
                )?;
            }
        }
    }
}

/// The validators to keep connections with: those of the quorum that completes blocks, and those
/// of the one that orders the next ones.
struct Neighbourhood {
    router: Router,
    wanted: Mutex<[Vec<NodeAddress>; 2]>,
}

impl Neighbourhood {
    fn new(router: Router) -> Self {
        Self {
            router,
            wanted: Mutex::default(),
        }
    }

    fn look_for(&self, lane: usize, addresses: Vec<NodeAddress>) {
        let mut wanted = lock(&self.wanted);
        wanted[lane] = addresses;
        let mut all = wanted.concat();
        all.sort_unstable();
        all.dedup();
        self.router.protect(&all);
    }
}

/// What only the task of the blocks does.
struct BlockLane {
    seeds: SeedWave,
    news: Newsroom,
    view: watch::Sender<Option<Arc<View>>>,
    stored: watch::Sender<i64>,
    /// Who wants to hear of a new height.
    decided: Arc<Notify>,
}

/// Which of the two chains a task is for.
#[allow(clippy::large_enum_variant)]
enum Lane {
    Blocks(BlockLane),
    /// The orders, for which transactions wait.
    Orders(TransactionGate),
}

/// Gossips, and hands the state machine what peers say.
struct ConsensusTask {
    lane: Lane,
    settings: GossipSettings,
    gossip: Gossip,
    neighbourhood: Arc<Neighbourhood>,
    inbox: Arc<Inbox>,
    workers: Arc<Workers>,
    peers: BTreeMap<String, Peer>,
    own: Option<[u8; 32]>,
    /// The quorum whose members this node looks for.
    quorum: Option<[u8; 32]>,
    /// The height the node is at.
    height: i64,
    stopwatch: Stopwatch,
}

struct ConsensusPeers<'a>(&'a BTreeMap<String, Peer>, bool);

impl Wire for ConsensusPeers<'_> {
    fn send(&mut self, peer: &str, channel: u8, message: ConsensusSum) -> bool {
        let channel = match self.1 {
            true => channel_of_orders(channel),
            false => channel,
        };
        self.0
            .get(peer)
            .is_some_and(|peer| peer.try_send(channel, to_envelope(message)) == Sent::Queued)
    }
}

impl Lane {
    fn is_orders(&self) -> bool {
        matches!(self, Self::Orders(_))
    }
}

async fn news_of_seeds(lane: &Lane) {
    match lane {
        Lane::Blocks(lane) => lane.seeds.news().await,
        Lane::Orders(_) => pending().await,
    }
}

/// The messages of the consensus are the same on the wire, but each has a type of its own there.
macro_rules! consensus_messages {
    ($($name:ident,)*) => {
        fn to_envelope(message: ConsensusSum) -> Sum {
            match message {
                $(ConsensusSum::$name(message) => Sum::$name(message),)*
            }
        }

        fn from_envelope(message: Sum) -> Option<ConsensusSum> {
            match message {
                $(Sum::$name(message) => Some(ConsensusSum::$name(message)),)*
                _ => None,
            }
        }
    };
}

consensus_messages! {
    NewRoundStep,
    NewValidBlock,
    Proposal,
    ProposalPol,
    BlockPart,
    WitnessPart,
    Vote,
    HasVote,
    HasVotes,
    VoteSetMaj23,
    VoteSetBits,
    Commit,
    HasCommit,
    ProposerHeartbeat,
    RoundSkipVote,
    RoundSkipCertificate,
    SeedShare,
    BlockSeed,
}

impl ConsensusTask {
    async fn run(
        mut self,
        mut events: mpsc::Receiver<Event>,
        mut steps: mpsc::UnboundedReceiver<Progress>,
        mut asked: mpsc::Receiver<oneshot::Sender<Vec<PeerReport>>>,
    ) -> io::Result<()> {
        let mut ticks = interval(Duration::from_millis(5));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                // What this node did goes first: peers should hear of it before it is old.
                biased;
                Some(step) = steps.recv() => {
                    self.follow(step)?;
                    // Steps that wait already make one send do.
                    while let Ok(step) = steps.try_recv() {
                        self.follow(step)?;
                    }
                }
                event = events.recv() => match event {
                    Some(event) => self.handle(event),
                    None => return Ok(()),
                },
                () = news_of_seeds(&self.lane) => self.send_seeds(),
                _ = ticks.tick() => {
                    self.tick()?;
                    self.send_seeds();
                    // Clients can wait for a tick. Peers come first.
                    if let Ok(answer) = asked.try_recv() {
                        // Whoever asked can go meanwhile.
                        let _ = answer.send(self.report());
                    }
                }
            }
            if self.gossip.is_urgent() {
                self.tick()?;
            }
        }
    }

    fn report(&self) -> Vec<PeerReport> {
        let peers = self.gossip.peers();
        peers
            .map(|(id, pro_tx_hash, at)| PeerReport {
                id: id.to_string(),
                pro_tx_hash: pro_tx_hash.to_vec(),
                at: at.clone(),
            })
            .collect()
    }

    fn tick(&mut self) -> io::Result<()> {
        let now = self.stopwatch.now();
        let mut wire = ConsensusPeers(&self.peers, self.lane.is_orders());
        self.gossip.tick(clock(), now, &mut wire)
    }

    fn send_seeds(&mut self) {
        let Lane::Blocks(lane) = &self.lane else {
            return;
        };
        let mut wire = ConsensusPeers(&self.peers, false);
        for number in lane.seeds.send(self.gossip.peers(), &mut wire) {
            let peer = self.peers.values().find(|peer| peer.number() == number);
            if let Some(peer) = peer {
                peer.condemn(&"a seed share or a seed that nobody signed");
            }
        }
    }

    fn follow(&mut self, progress: Progress) -> io::Result<()> {
        let step = match progress {
            Progress::Step(step) => step,
            Progress::Begin(store) => {
                self.begin(store);
                return Ok(());
            }
        };
        if let Lane::Blocks(lane) = &self.lane {
            lane.seeds.follow(&step.view.chain);
        }
        self.gossip.follow(step.view.clone(), self.stopwatch.now());
        for output in &step.outputs {
            if let Output::PeerError(blamed) = output {
                let peer = self.peers.get(&blamed.id);
                if let Some(peer) = peer.filter(|peer| peer.number() == blamed.connection) {
                    peer.blame(&"the state machine finds fault with it");
                }
            }
            let mut wire = ConsensusPeers(&self.peers, self.lane.is_orders());
            self.gossip.announce(output, clock(), &mut wire);
        }
        self.look_for_validators(&step.view);
        let is_new = self.height != step.view.state.height;
        self.height = step.view.state.height;
        let lane = match &self.lane {
            Lane::Blocks(lane) => lane,
            Lane::Orders(transactions) => {
                if is_new {
                    transactions.announce();
                }
                return Ok(());
            }
        };
        lane.view.send_replace(Some(step.view.clone()));
        if is_new {
            lane.stored.send_replace(step.view.chain.last_height);
            lane.decided.notify_one();
        }
        if !step.outputs.is_empty() {
            lane.news.tell(News::Step(Arc::new(step.outputs)));
        }
        lane.news.tell_of_evidence(step.evidence);
        Ok(())
    }

    /// Turns to another chain. All peers are new to it.
    fn begin(&mut self, store: Store) {
        let now = self.stopwatch.now();
        self.gossip = Gossip::new(self.settings, self.own, store, rand::random());
        for (id, peer) in &self.peers {
            let pro_tx_hash = peer.info().pro_tx_hash.clone();
            self.gossip.peer_up(id.clone(), pro_tx_hash, now);
            self.inbox.push_own(Input::PeerConnected(id.clone()));
        }
    }

    fn look_for_validators(&mut self, view: &View) {
        let validators = &view.chain.validators;
        let Some(own) = self.own else { return };
        if self.quorum == Some(validators.quorum_hash) {
            return;
        }
        self.quorum = Some(validators.quorum_hash);
        let neighbours = neighbours(validators, &own);
        debug!(
            count = neighbours.len(),
            "looking for the validators to connect to"
        );
        let lane = usize::from(self.lane.is_orders());
        self.neighbourhood.look_for(lane, neighbours);
    }

    fn handle(&mut self, event: Event) {
        let now = self.stopwatch.now();
        match event {
            Event::Up(peer) => {
                let id = peer.id().to_string();
                self.gossip
                    .peer_up(id.clone(), peer.info().pro_tx_hash.clone(), now);
                self.peers.insert(id.clone(), peer);
                self.inbox.push_own(Input::PeerConnected(id));
            }
            Event::Down(peer) => {
                let id = peer.id().to_string();
                self.gossip.peer_down(&id);
                if let Lane::Blocks(lane) = &self.lane {
                    lane.seeds.peer_down(peer.number(), &id);
                }
                self.peers.remove(&id);
                self.workers.forget(peer.number());
                self.inbox.forget(peer.number());
                self.inbox.push_own(Input::PeerDisconnected(id));
            }
            Event::Message {
                from,
                message,
                place,
                ..
            } => {
                let Some(message) = from_envelope(message.body) else {
                    from.condemn(&"a message of another channel");
                    return;
                };
                let peer = MachinePeer {
                    id: from.id().to_string(),
                    connection: from.number(),
                };
                if matches!(
                    message,
                    ConsensusSum::SeedShare(_) | ConsensusSum::BlockSeed(_)
                ) {
                    let Lane::Blocks(lane) = &self.lane else {
                        from.condemn(&"a seed among the orders");
                        return;
                    };
                    match lane
                        .seeds
                        .receive((from.number(), peer.id.as_str()), &message)
                    {
                        Ok(()) => {}
                        Err(fault @ Fault::Invalid(_)) => from.condemn(&fault),
                        Err(fault @ Fault::Odd(_)) => from.blame(&fault),
                    }
                    return;
                }
                let heard = self.gossip.receive(
                    &peer,
                    message,
                    clock(),
                    now,
                    &mut ConsensusPeers(&self.peers, self.lane.is_orders()),
                );
                match heard {
                    Ok(Some(input)) => {
                        let parcel = Parcel {
                            peer: from.number(),
                            sender: Some(from),
                            input: Box::new(input),
                            place: Some(place),
                        };
                        let chain = self.gossip.view().map(|view| &view.chain);
                        self.workers.pass(parcel, chain);
                    }
                    Ok(None) => {}
                    Err(fault @ Fault::Invalid(_)) => from.condemn(&fault),
                    Err(fault @ Fault::Odd(_)) => from.blame(&fault),
                }
            }
        }
    }
}
