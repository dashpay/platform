//! A network that orders blocks ahead, with the threads and the connections of real nodes on this
//! machine and in real time. The application is the made-up one of [`super::platform`].

use std::collections::BTreeMap;
use std::io;
use std::net;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use platform_consensus::machine::{Config, Witnessed};
use platform_consensus::proto::abci::ResponseCheckTx;
use platform_consensus::{Bls, Time, ValidatorSet};
use platform_consensus_node::{
    start, Chain, Checker, Deaths, Genesis, GossipSettings, LogStore, MempoolSettings, NoSnapshots,
    NodeHandle, OrderPlaces, OrderValidator, RuntimeParts, Store, Validator,
};
use platform_consensus_p2p::{
    NodeAddress, NodeInfo, NodeKey, PeerSettings, RouterSettings, P2P_VERSION,
};
use platform_consensus_safety::{Guard, Record};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::ahead::replay;
use super::parts::{check_signatures, lock, Disk, Disks, Fate, Signed, Signer};
use super::platform::{params, Core, Platform, Rules, State, VERSION};
use crate::mutate::Random;
use crate::world::{genesis_params, World};

/// How many times its patience a network may take that goes on, but slowly.
const LONGEST_WAITS: u32 = 5;

/// What a network is like.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Picks the keys.
    pub seed: u64,
    /// The members of a quorum, and the votes that decide.
    pub validators: usize,
    /// See above.
    pub threshold: usize,
    /// The first masternodes of the quorums that take turns.
    pub quorums: Vec<u64>,
    /// How long a transaction takes to run.
    pub pace: Duration,
    /// How long validators wait for a transaction before they make an empty block.
    pub idle: Duration,
}

struct Member {
    key: NodeKey,
    address: NodeAddress,
    /// Holds the port for as long as the network lasts, also while the node is down.
    listener: net::TcpListener,
    pro_tx_hash: [u8; 32],
    disk: Disk,
    /// The orders of each stretch, by its first height, and the record of all of them.
    orders: Arc<Mutex<BTreeMap<i64, Disk>>>,
    order_record: Disk,
    state: Arc<Mutex<State>>,
    is_held: Arc<AtomicBool>,
    /// Whether its signer for the orders does not answer.
    is_mute: Arc<AtomicBool>,
    /// Where it notes its deaths, if it does.
    deaths: Option<PathBuf>,
    running: Option<(NodeHandle, JoinHandle<Result<(), String>>)>,
}

/// A running network.
pub struct AheadNetwork {
    settings: Settings,
    world: Arc<Mutex<World>>,
    core: Arc<Core>,
    genesis: Genesis,
    members: Vec<Member>,
    signed: Signed,
    /// Whether no signer gives a signature.
    is_dark: Arc<AtomicBool>,
}

struct AcceptAll;

impl Checker for AcceptAll {
    fn check(&self, offered: &Witnessed, _: bool) -> Result<ResponseCheckTx, String> {
        Ok(ResponseCheckTx {
            code: u32::from(offered.transaction.starts_with(b"unpaid")),
            ..Default::default()
        })
    }
}

fn now() -> Time {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    Time(since.unwrap_or_default().as_nanos() as i128).canonical()
}

/// The orders of a node, in memory.
struct Places {
    orders: Arc<Mutex<BTreeMap<i64, Disk>>>,
    fate: Fate,
    record: Disk,
    signer: Signer,
    is_mute: Arc<AtomicBool>,
}

impl Places {
    fn disks(&self, first: i64) -> Disks {
        let mut orders = lock(&self.orders);
        orders.retain(|other, _| *other >= first);
        Disks {
            disk: orders.entry(first).or_default().clone(),
            fate: self.fate.clone(),
        }
    }
}

impl OrderPlaces for Places {
    fn store(&mut self, first: i64) -> io::Result<Store> {
        Ok(Store::new(Arc::new(self.disks(first))))
    }

    fn logs(&mut self, first: i64) -> io::Result<Box<dyn LogStore>> {
        Ok(Box::new(self.disks(first)))
    }

    fn validator(&mut self, genesis: &Genesis) -> Result<OrderValidator, String> {
        if self.is_mute.load(Ordering::Relaxed) {
            return Err("the signer does not answer".to_string());
        }
        let record = Disks {
            disk: self.record.clone(),
            fate: self.fate.clone(),
        };
        let pro_tx_hash = self.signer.member;
        let chain = &genesis.chain;
        lock(&self.record.record).get_or_insert_with(|| {
            Record::beginning(&chain.chain_id, pro_tx_hash, chain.initial_height)
        });
        let guard = Guard::open(
            Box::new(record) as Box<_>,
            Box::new(self.signer.clone()) as Box<_>,
            &genesis.chain.chain_id,
            pro_tx_hash,
            now(),
        )
        .map_err(|error| error.to_string())?;
        let second = Box::new(self.signer.clone());
        Ok((Validator { pro_tx_hash, guard }, second))
    }
}

impl AheadNetwork {
    /// Sets up a network whose nodes do not run yet.
    pub async fn new(settings: Settings) -> Result<Self, String> {
        let mut world = World::new(settings.seed, 100, settings.validators);
        let first = settings.quorums.first().copied().unwrap_or_default();
        let quorum = world.quorum(first).map_err(|error| error.to_string())?;
        for number in &settings.quorums {
            world.quorum(*number).map_err(|error| error.to_string())?;
        }
        let last = settings.quorums.iter().max().copied().unwrap_or_default();
        let mut random = Random::new(settings.seed);
        let mut members = Vec::new();
        for index in 0..last as usize + settings.validators {
            let mut secret = [settings.seed as u8; 32];
            secret[0] = index as u8;
            secret[1] = random.below(256) as u8;
            let key = NodeKey::from_secret(&secret);
            let failed = |error: io::Error| error.to_string();
            let listener = net::TcpListener::bind("127.0.0.1:0").map_err(failed)?;
            listener.set_nonblocking(true).map_err(failed)?;
            let port = listener.local_addr().map_err(failed)?.port();
            members.push(Member {
                address: NodeAddress {
                    id: key.id(),
                    host: "127.0.0.1".to_string(),
                    port,
                },
                listener,
                key,
                pro_tx_hash: world.masternode(index as u64),
                disk: Disk::default(),
                orders: Arc::default(),
                order_record: Disk::default(),
                state: Arc::default(),
                is_held: Arc::default(),
                is_mute: Arc::default(),
                deaths: None,
                running: None,
            });
        }
        let core = Core {
            changes: BTreeMap::new(),
            quorums: settings.quorums.clone(),
            threshold: settings.threshold,
            nodes: Vec::new(),
            is_secretive: false,
            evidence_bytes: genesis_params(5).evidence_max_bytes,
        };
        Ok(Self {
            genesis: Genesis {
                chain: Chain {
                    chain_id: "ahead-live".to_string(),
                    initial_height: 1,
                },
                time: now(),
                core_height: 1000,
                params: params(settings.threshold, 0, 4),
                quorum_type: 100,
                validators: Some(ValidatorSet {
                    voting_power_threshold: settings.threshold as u64 * 100,
                    ..quorum.set.clone()
                }),
                app_state: Vec::new(),
            },
            world: Arc::new(Mutex::new(world)),
            core: Arc::new(core),
            members,
            signed: Signed::default(),
            is_dark: Arc::default(),
            settings,
        })
    }

    /// How many nodes there are.
    pub fn size(&self) -> usize {
        self.members.len()
    }

    fn application(&self, state: Arc<Mutex<State>>, pace: Duration) -> Platform {
        Platform {
            world: self.world.clone(),
            core: self.core.clone(),
            state,
            fate: Fate::default(),
            node: 0,
            is_repaired: Arc::new(Mutex::new(true)),
            cut: Arc::default(),
            pace,
            ran: None,
            is_held: Arc::default(),
        }
    }

    /// Has a node note its deaths in a file from its next start on.
    pub fn note_deaths(&mut self, index: usize, path: PathBuf) {
        self.members[index].deaths = Some(path);
    }

    /// Starts a node where it stopped. A slow one takes this many times as long for a transaction.
    pub async fn start(&mut self, index: usize, slowness: u32) -> Result<(), String> {
        let addresses: Vec<_> = self
            .members
            .iter()
            .map(|member| member.address.clone())
            .collect();
        let state = self.members[index].state.clone();
        let mut app = self.application(state, self.settings.pace * slowness);
        let member = &self.members[index];
        app.is_held = member.is_held.clone();
        let fate = Fate::default();
        let disks = || Disks {
            disk: member.disk.clone(),
            fate: fate.clone(),
        };
        let signer = |disk: &Disk| Signer {
            world: self.world.clone(),
            member: member.pro_tx_hash,
            signed: self.signed.clone(),
            record: disk.record.clone(),
            fate: fate.clone(),
            power: Arc::default(),
            is_dark: self.is_dark.clone(),
        };
        let mut guard = Guard::open(
            Box::new(disks()) as Box<_>,
            Box::new(signer(&member.disk)) as Box<_>,
            &self.genesis.chain.chain_id,
            member.pro_tx_hash,
            now(),
        )
        .map_err(|error| error.to_string())?;
        if guard.record().is_none() {
            guard
                .start_new_chain(1, 0)
                .map_err(|error| error.to_string())?;
        }
        let validator = Validator {
            pro_tx_hash: member.pro_tx_hash,
            guard,
        };
        // What it signs depends on no step of the votes.
        let seed_signer = Signer {
            record: Arc::default(),
            ..signer(&member.disk)
        };
        let (seed_disks, chain_id) = (disks(), self.genesis.chain.chain_id.clone());
        let pro_tx_hash = member.pro_tx_hash;
        let seed_guard = Box::new(move || {
            Guard::open(
                Box::new(seed_disks.clone()) as Box<_>,
                Box::new(seed_signer.clone()) as Box<_>,
                &chain_id,
                pro_tx_hash,
                now(),
            )
            .map_err(|error| error.to_string())
        });
        let places = Places {
            orders: member.orders.clone(),
            fate: fate.clone(),
            record: member.order_record.clone(),
            signer: signer(&member.order_record),
            is_mute: member.is_mute.clone(),
        };
        let listener = member.listener.try_clone();
        let listener = listener.and_then(TcpListener::from_std);
        let listener = listener.map_err(|error| error.to_string())?;
        let others = addresses
            .into_iter()
            .filter(|address| address.id != member.key.id());
        let parts = RuntimeParts {
            config: Config {
                create_empty_blocks: true,
                create_empty_blocks_interval: self.settings.idle.as_nanos() as i64,
                proposed_app_version: VERSION,
                times_repeated_blocks: false,
            },
            gossip: GossipSettings {
                interval: 20,
                repeat_interval: 500,
                vote_interval: 50,
            },
            router: RouterSettings {
                peers: PeerSettings {
                    persistent: others.collect(),
                    ..PeerSettings::default()
                },
                ..RouterSettings::default()
            },
            info: NodeInfo {
                id: member.key.id(),
                p2p_version: P2P_VERSION,
                block_version: 14,
                app_version: VERSION,
                listen_address: format!("tcp://127.0.0.1:{}", member.address.port),
                network: self.genesis.chain.chain_id.clone(),
                version: "3.0.0-dev.1".to_string(),
                channels: Vec::new(),
                moniker: format!("node{index}"),
                pro_tx_hash: member.pro_tx_hash.to_vec(),
                rpc_address: String::new(),
            },
            key: member.key.clone(),
            genesis: self.genesis.clone(),
            app: Box::new(app),
            store: Store::new(Arc::new(disks())),
            logs: Box::new(disks()),
            validator: Some((validator, Box::new(signer(&member.disk)))),
            orders: Some(Box::new(places)),
            order_rules: Arc::new(Rules {
                node: index,
                is_careless: false,
            }),
            deaths: match &member.deaths {
                Some(path) => Deaths::open(path).map_err(|error| error.to_string())?,
                None => Deaths::default(),
            },
            seed_guard: Some(seed_guard),
            seed_window: 8,
            mempool: MempoolSettings::default(),
            checker: Arc::new(AcceptAll),
            snapshots: Arc::new(NoSnapshots),
            state_sync: None,
            trusted: None,
            witness_archives: Vec::new(),
            bls: Arc::new(Bls),
        };
        let (handle, running) = start(parts, Some(listener)).map_err(|error| error.to_string())?;
        let task = tokio::spawn(async move { running.await.map_err(|error| error.to_string()) });
        self.members[index].running = Some((handle, task));
        Ok(())
    }

    /// Stops a node. With `crash`, it forgets what it had not synced.
    pub async fn stop(&mut self, index: usize, crash: bool) -> Result<(), String> {
        let member = &mut self.members[index];
        let Some((handle, task)) = member.running.take() else {
            return Ok(());
        };
        handle.stop();
        task.await.map_err(|error| error.to_string())??;
        if crash {
            let orders = lock(&member.orders);
            for disk in [&member.disk].into_iter().chain(orders.values()) {
                disk.database.crash(0);
                disk.logs.crash(0);
            }
        }
        Ok(())
    }

    /// Has a node stand still before it commits its next block, or go on.
    pub fn hold(&mut self, index: usize, is_held: bool) {
        let held = &self.members[index].is_held;
        held.store(is_held, Ordering::Relaxed);
    }

    /// Has the signer of a node answer no request to open it for the orders, or answer again.
    pub fn mute(&mut self, index: usize, is_mute: bool) {
        let mute = &self.members[index].is_mute;
        mute.store(is_mute, Ordering::Relaxed);
    }

    /// Has the signers of all nodes give no signature, or give them again.
    pub fn darken(&mut self, is_dark: bool) {
        self.is_dark.store(is_dark, Ordering::Relaxed);
    }

    /// Forgets everything that a node had but its signing records.
    pub fn forget(&mut self, index: usize) {
        let member = &mut self.members[index];
        member.disk = Disk {
            record: member.disk.record.clone(),
            ..Disk::default()
        };
        lock(&member.orders).clear();
        member.state = Arc::default();
    }

    /// Gives a node a transaction, which it passes on.
    pub async fn submit(&self, index: usize, transaction: &[u8]) -> Result<(), String> {
        let (node, _) = self.members[index]
            .running
            .as_ref()
            .ok_or("the node does not run")?;
        let gate = node.transactions().clone();
        let answer = gate.submit(Witnessed::from(transaction.to_vec())).await;
        answer.map(|_| ()).map_err(|error| error.to_string())
    }

    /// The last height that a node completed.
    pub fn height(&self, index: usize) -> i64 {
        lock(&self.members[index].state).height
    }

    /// Waits until the running nodes that do not stand still completed a height. Gives how long that took.
    /// Gives up when the slowest of them completes nothing for as long as `patience`, or when it
    /// all takes [`LONGEST_WAITS`] times that.
    pub async fn reach(&mut self, height: i64, patience: Duration) -> Result<Duration, String> {
        let start = Instant::now();
        let mut last = (None, start);
        loop {
            let mut heights = BTreeMap::new();
            for (index, member) in self.members.iter_mut().enumerate() {
                let Some((_, task)) = &mut member.running else {
                    continue;
                };
                if task.is_finished() {
                    return Err(format!("node {index} stopped: {:?}", task.await));
                }
                if !member.is_held.load(Ordering::Relaxed) {
                    heights.insert(index, lock(&member.state).height);
                }
            }
            if heights.values().all(|reached| *reached >= height) {
                return Ok(start.elapsed());
            }
            let slowest = heights.values().min().copied();
            if slowest > last.0 {
                last = (slowest, Instant::now());
            }
            let pause = last.1.elapsed();
            if pause > patience || start.elapsed() > patience * LONGEST_WAITS {
                return Err(format!(
                    "the nodes only got to {heights:?}, not {height}, and to no new height for {pause:?}"
                ));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Whether a node orders blocks ahead for the height after its last one.
    pub fn is_ahead(&self, index: usize) -> bool {
        let store = Store::new(self.members[index].disk.database.clone());
        let params = store.params(self.height(index) + 1).ok().flatten();
        params.is_some_and(|params| params.orders_ahead())
    }

    /// How often another quorum took over.
    pub fn handovers(&self) -> usize {
        lock(&self.members[0].state).handovers
    }

    /// How many of a node's blocks have the seed of the block before them.
    pub fn seeds(&self, index: usize) -> usize {
        let store = Store::new(self.members[index].disk.database.clone());
        (1..=self.height(index))
            .filter_map(|height| store.block(height).ok()?)
            .filter(|(block, _)| block.last_block_seed.is_some())
            .count()
    }

    /// The transactions in a node's blocks.
    pub fn transactions(&self, index: usize) -> Vec<Vec<u8>> {
        let store = Store::new(self.members[index].disk.database.clone());
        (1..=self.height(index))
            .filter_map(|height| store.block(height).ok()?)
            .flat_map(|(block, _)| block.transactions.clone())
            .collect()
    }

    /// The heights whose block took another round than the first, or that lack a part of what was
    /// submitted, are no fault. This checks that all nodes have the same blocks, that nobody
    /// signed twice, and that a serial run of the blocks gives the same results.
    pub fn check(&self) -> Result<(), String> {
        let mut blocks = BTreeMap::new();
        let mut last = 0;
        for (index, member) in self.members.iter().enumerate() {
            let store = Store::new(member.disk.database.clone());
            for height in 1..=lock(&member.state).height {
                let meta = store.meta(height).map_err(|error| error.to_string())?;
                let id = meta.and_then(|meta| meta.block_id);
                let known = blocks.entry(height).or_insert_with(|| id.clone());
                if *known != id {
                    return Err(format!("node {index} has another block at height {height}"));
                }
                last = last.max(height);
            }
        }
        check_signatures(&lock(&self.signed), 1..=last + 3, 100)?;
        let store = Store::new(self.members[0].disk.database.clone());
        let app = self.application(Arc::default(), Duration::ZERO);
        replay(&store, &self.genesis, &Bls, app, self.height(0))
    }
}
