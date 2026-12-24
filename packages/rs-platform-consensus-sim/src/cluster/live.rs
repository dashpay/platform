//! A network of nodes that talk over real connections on this machine, in real time.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use platform_consensus::machine::{Config, Witnessed};
use platform_consensus::proto::abci::ResponseCheckTx;
use platform_consensus::{is_envelope, Bls, ConsensusParams, Time, SECOND};
use platform_consensus_cli::{SharedApp, SocketApp};
use platform_consensus_node::{
    order_genesis, start, Application, Chain, Checker, Completions, Genesis, GossipSettings,
    Interleaved, InterleavedParts, Line, MemoryLogs, MempoolSettings, NodeHandle, Progress,
    RuntimeParts, SnapshotSource, StateSyncSettings, Store, Validator,
};
use platform_consensus_p2p::{
    NodeAddress, NodeInfo, NodeKey, PeerSettings, RouterSettings, P2P_VERSION,
};
use platform_consensus_rpc::{AppVersion, RpcParts, RpcSettings};
use platform_consensus_safety::Guard;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::parts::{
    check_signatures, lock, Committed, Disk, Disks, Fate, Signed, Signer, SimulatedApp,
};
use super::snapshots::{Quorums, Snapshots};
use super::socket::serve;
use super::tenderdash::{run, Setup, Tenderdash};
use crate::world::{genesis_params, offered, App, World};

/// What a live network is like.
#[derive(Debug, Clone)]
pub struct LiveSettings {
    /// Picks the keys.
    pub seed: u64,
    /// The validators, one of the quorum sizes 1, 3, 5 and 7.
    pub validators: usize,
    /// The nodes that only follow, until a quorum has them. The transaction `quorum1` moves on to
    /// one that leaves the first node out and has the first of these, and so on.
    pub others: usize,
    /// The version of the consensus protocol, from 0 to 3.
    pub consensus_version: i32,
    /// How many of the nodes run Tenderdash, from the first on.
    pub tenderdash: usize,
    /// Tenderdash's program.
    pub program: PathBuf,
    /// Where Tenderdash nodes keep their files.
    pub directory: PathBuf,
    /// How a node starts that has no blocks yet when others do.
    pub late_start: LateStart,
    /// How long the application takes to run a block, when the engines order blocks before they
    /// run them.
    pub interleaved: Option<Duration>,
}

/// How a node starts that has no blocks yet when others do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LateStart {
    /// From the first block.
    Blocks,
    /// From a snapshot. The first node of the network gives wrong ones.
    Snapshot,
}

struct Member {
    key: NodeKey,
    address: NodeAddress,
    pro_tx_hash: [u8; 32],
    disk: Disk,
    is_tenderdash: bool,
    running: Option<Running>,
    life: u64,
    line: Option<Line>,
}

enum Running {
    Engine(Box<NodeHandle>, JoinHandle<Result<(), String>>),
    Tenderdash(Tenderdash),
}

/// A running network.
pub struct LiveNetwork {
    world: Arc<Mutex<World>>,
    genesis: Genesis,
    members: Vec<Member>,
    signed: Signed,
    committed: Committed,
    settings: LiveSettings,
}

/// Finds every transaction good.
struct AcceptAll;

impl Checker for AcceptAll {
    fn check(&self, _: &Witnessed, _: bool) -> Result<ResponseCheckTx, String> {
        Ok(ResponseCheckTx::default())
    }
}

fn now() -> Time {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    Time(since.unwrap_or_default().as_nanos() as i128).canonical()
}

impl LiveNetwork {
    /// Sets up a network whose nodes do not run yet.
    pub async fn new(settings: LiveSettings) -> Result<Self, String> {
        let quorum_type = match settings.validators {
            3 => 106,
            _ => 100,
        };
        let mut world = World::new(settings.seed, quorum_type, settings.validators);
        let quorum = world.quorum(0).map_err(|error| error.to_string())?;
        for number in 1..=settings.others as u64 {
            world.quorum(number).map_err(|error| error.to_string())?;
        }
        let mut members = Vec::new();
        for index in 0..settings.validators + settings.others {
            let mut secret = [settings.seed as u8; 32];
            secret[0] = index as u8;
            let key = NodeKey::from_secret(&secret);
            // The system picks a port that is free now, and hardly anyone takes it meanwhile.
            let listener = TcpListener::bind("127.0.0.1:0").await;
            let port = listener.and_then(|listener| listener.local_addr());
            let port = port.map_err(|error| error.to_string())?.port();
            members.push(Member {
                address: NodeAddress {
                    id: key.id(),
                    host: "127.0.0.1".to_string(),
                    port,
                },
                key,
                pro_tx_hash: world.masternode(index as u64),
                is_tenderdash: index < settings.tenderdash,
                disk: Disk::default(),
                running: None,
                life: 0,
                line: None,
            });
        }
        Ok(Self {
            genesis: Genesis {
                chain: Chain {
                    chain_id: "live".to_string(),
                    initial_height: 1,
                },
                time: now(),
                core_height: 1000,
                // Nobody wants to wait half a minute for a node that is stopped on purpose.
                params: ConsensusParams {
                    propose: 3 * SECOND,
                    vote: SECOND,
                    ..genesis_params(settings.consensus_version)
                },
                quorum_type,
                validators: Some(quorum.set.clone()),
                app_state: Vec::new(),
            },
            world: Arc::new(Mutex::new(world)),
            members,
            signed: Signed::default(),
            committed: Committed::default(),
            settings,
        })
    }

    /// Forgets a node's blocks and state, but not what its application has.
    pub fn forget_blocks(&mut self, index: usize) {
        let disk = &mut self.members[index].disk;
        disk.database = Arc::default();
        disk.logs = MemoryLogs::default();
    }

    /// Starts a node where it stopped.
    pub async fn start(&mut self, index: usize) -> Result<(), String> {
        if self.members[index].is_tenderdash {
            self.start_tenderdash(index).await
        } else {
            self.start_engine(index).await
        }
    }

    fn application(&self, index: usize, fate: &Fate) -> SimulatedApp {
        let member = &self.members[index];
        SimulatedApp {
            app: App {
                extends_votes: true,
                is_picky: false,
            },
            world: self.world.clone(),
            disk: member.disk.app.clone(),
            fate: fate.clone(),
            life: member.life,
            committed: self.committed.clone(),
            ran: None,
            work: self.settings.interleaved.unwrap_or_default(),
            announces: self.settings.interleaved.is_some(),
            announced: None,
        }
    }

    async fn start_tenderdash(&mut self, index: usize) -> Result<(), String> {
        let peers = self.members.iter().map(|member| member.address.clone());
        let peers = peers.enumerate().filter(|(other, _)| *other != index);
        let peers = peers.map(|(_, address)| address).collect();
        let failed = |error: io::Error| error.to_string();
        let has_blocks = !lock(&self.committed).is_empty();
        // The application outlives the program, as Drive would.
        self.members[index].life += 1;
        let app = self.application(index, &Fate::default());
        let snapshots = Snapshots {
            disk: self.members[index].disk.app.clone(),
            lies: false,
        };
        let app_port = serve(Box::new(app), snapshots).map_err(failed)?;
        let rpc = TcpListener::bind("127.0.0.1:0").await.map_err(failed)?;
        let rpc_port = rpc.local_addr().map_err(failed)?.port();
        drop(rpc);
        let member = &self.members[index];
        let world = lock(&self.world);
        let running = run(&Setup {
            program: &self.settings.program,
            home: self.settings.directory.join(format!("node{index}")),
            node_key: member.key.to_json().map_err(failed)?,
            address: member.address.clone(),
            peers,
            genesis: &self.genesis,
            pro_tx_hash: member.pro_tx_hash,
            quorums: world.quorums().map(Arc::as_ref).collect(),
            app_port,
            rpc_port,
            state_sync: self.settings.late_start == LateStart::Snapshot && has_blocks,
        })?;
        drop(world);
        self.members[index].running = Some(Running::Tenderdash(running));
        Ok(())
    }

    async fn start_engine(&mut self, index: usize) -> Result<(), String> {
        let addresses: Vec<_> = self
            .members
            .iter()
            .map(|member| member.address.clone())
            .collect();
        let has_blocks = !lock(&self.committed).is_empty();
        self.members[index].life += 1;
        let fate = Fate::default();
        let app = self.application(index, &fate);
        let member = &mut self.members[index];
        let disk = member.disk.clone();
        let disks = || Disks {
            disk: disk.clone(),
            fate: fate.clone(),
        };
        let signer = || Signer {
            world: self.world.clone(),
            member: member.pro_tx_hash,
            signed: self.signed.clone(),
            record: disk.record.clone(),
            fate: fate.clone(),
        };
        let genesis = match self.settings.interleaved {
            Some(_) => order_genesis(&self.genesis),
            None => self.genesis.clone(),
        };
        let mut guard = Guard::open(
            Box::new(disks()) as Box<_>,
            Box::new(signer()) as Box<_>,
            &genesis.chain.chain_id,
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
        let validator = Some((validator, Box::new(signer()) as Box<_>));
        let state_sync =
            (self.settings.late_start == LateStart::Snapshot && has_blocks).then(|| {
                StateSyncSettings {
                    discovery: Duration::from_secs(1),
                    answer_time: Duration::from_secs(1),
                    ..StateSyncSettings::new(Arc::new(Quorums(self.world.clone())))
                }
            });
        let snapshots = Snapshots {
            disk: disk.app.clone(),
            lies: index == 0,
        };
        let mut completions = None;
        let (app, checker, snapshots) = if self.settings.interleaved.is_some() {
            let own = disk.of_completed();
            let disks = || Disks {
                disk: own.clone(),
                fate: fate.clone(),
            };
            let signer = Signer {
                world: self.world.clone(),
                member: member.pro_tx_hash,
                signed: self.signed.clone(),
                record: own.record.clone(),
                fate: fate.clone(),
            };
            let mut guard = Guard::open(
                Box::new(disks()) as Box<_>,
                Box::new(signer) as Box<_>,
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
            let votes = Completions::new(&self.genesis.chain.chain_id, Arc::new(Bls));
            let (app, line) = Interleaved::open(InterleavedParts {
                chain_locks: None,
                app: Box::new(app),
                genesis: self.genesis.clone(),
                orders: Store::new(Arc::new(Disks {
                    disk: disk.clone(),
                    fate: fate.clone(),
                })),
                completed: Store::new(Arc::new(disks())),
                completions: votes.clone(),
                validator: Some(Validator {
                    pro_tx_hash: member.pro_tx_hash,
                    guard,
                }),
                pause: Duration::ZERO,
                bls: Arc::new(Bls),
            })?;
            completions = Some(votes);
            member.line = Some(line);
            let checker: Arc<dyn Checker> = Arc::new(AcceptAll);
            let snapshots: Arc<dyn SnapshotSource> = Arc::new(snapshots);
            (Box::new(app) as Box<dyn Application>, checker, snapshots)
        } else if index.is_multiple_of(2) {
            let app: Box<dyn Application> = Box::new(app);
            let checker: Arc<dyn Checker> = Arc::new(AcceptAll);
            let snapshots: Arc<dyn SnapshotSource> = Arc::new(snapshots);
            (app, checker, snapshots)
        } else {
            // Some have their application behind a socket, as Tenderdash does.
            let port = serve(Box::new(app), snapshots).map_err(|error| error.to_string())?;
            let address = format!("tcp://127.0.0.1:{port}");
            let failed = |error: io::Error| error.to_string();
            let shared = Arc::new(SharedApp::open(&address).map_err(failed)?);
            let app = SocketApp::open(&address).map_err(failed)?;
            (
                Box::new(app) as Box<_>,
                shared.clone() as Arc<_>,
                shared as Arc<_>,
            )
        };
        let listener = TcpListener::bind(("127.0.0.1", member.address.port))
            .await
            .map_err(|error| error.to_string())?;
        let others = addresses
            .into_iter()
            .filter(|address| address.id != member.key.id());
        let parts = RuntimeParts {
            config: Config {
                create_empty_blocks: true,
                create_empty_blocks_interval: 0,
                proposed_app_version: 7,
            },
            gossip: GossipSettings {
                interval: 20,
                repeat_interval: 500,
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
                app_version: 7,
                listen_address: format!("tcp://127.0.0.1:{}", member.address.port),
                network: genesis.chain.chain_id.clone(),
                version: "3.0.0-dev.1".to_string(),
                channels: Vec::new(),
                moniker: format!("node{index}"),
                pro_tx_hash: member.pro_tx_hash.to_vec(),
                rpc_address: String::new(),
            },
            key: member.key.clone(),
            genesis,
            app,
            store: Store::new(Arc::new(disks())),
            logs: Box::new(disks()),
            validator,
            mempool: MempoolSettings::default(),
            checker,
            snapshots,
            state_sync,
            trusted: None,
            witness_archives: Vec::new(),
            bls: Arc::new(Bls),
            completions,
        };
        let (handle, running) = start(parts, Some(listener)).map_err(|error| error.to_string())?;
        let task = tokio::spawn(async move { running.await.map_err(|error| error.to_string()) });
        member.running = Some(Running::Engine(Box::new(handle), task));
        Ok(())
    }

    /// What an RPC server for a running engine needs.
    pub fn rpc(&self, index: usize) -> Option<RpcParts> {
        let node = self.node(index)?.clone();
        Some(RpcParts {
            settings: RpcSettings::default(),
            database: node.store().database().clone(),
            node,
            genesis: self.genesis.clone(),
            app: AppVersion {
                version: "simulated".to_string(),
                app_version: 7,
            },
            queries: None,
            pro_tx_hash: Some(self.members[index].pro_tx_hash),
            bls: Arc::new(Bls),
        })
    }

    /// Stops a node. With `crash`, it forgets what it had not synced.
    pub async fn stop(&mut self, index: usize, crash: bool) -> Result<(), String> {
        let member = &mut self.members[index];
        let (handle, task) = match member.running.take() {
            Some(Running::Engine(handle, task)) => (handle, task),
            // It is killed, and keeps what is in its files.
            Some(Running::Tenderdash(_)) | None => return Ok(()),
        };
        handle.stop();
        task.await.map_err(|error| error.to_string())??;
        if crash {
            member.disk.database.crash(0);
            member.disk.completed.crash(0);
            MemoryLogs::crash(&member.disk.logs, 0);
        }
        Ok(())
    }

    /// Gives a node a transaction, which it passes on.
    pub async fn submit(&self, index: usize, transaction: &[u8]) -> Result<(), String> {
        let node = self.node(index).ok_or("the node does not run")?;
        let gate = node.transactions().clone();
        let answer = gate.submit(offered(transaction.to_vec())).await;
        let answer = answer.map_err(|error| error.to_string())?;
        if answer.code == 0 {
            Ok(())
        } else {
            Err(answer.info)
        }
    }

    /// The transactions in a node's blocks, without those the application adds.
    pub fn transactions(&self, index: usize) -> Vec<Vec<u8>> {
        let Some(node) = self.node(index) else {
            return Vec::new();
        };
        (1..=self.height(index))
            .filter_map(|height| node.store().block(height).ok()?)
            .flat_map(|(block, _)| block.transactions.clone())
            .filter(|transaction| {
                let content = match is_envelope(transaction) {
                    true => transaction.get(34..).unwrap_or_default(),
                    false => transaction,
                };
                !content.starts_with(b"added ")
            })
            .collect()
    }

    /// Where the two chains of a node are that orders blocks before it runs them.
    pub fn progress(&self, index: usize) -> Progress {
        let line = self.members[index].line.as_ref();
        line.map(Line::progress).unwrap_or_default()
    }

    /// The completed blocks of a node that orders blocks before it runs them.
    pub fn completed(&self, index: usize) -> Store {
        Store::new(self.members[index].disk.completed.clone())
    }

    /// How the chain starts that clients see.
    pub fn genesis(&self) -> &Genesis {
        &self.genesis
    }

    /// An application that never ran anything, as a new node has it.
    pub fn new_application(&self) -> Box<dyn Application> {
        Box::new(SimulatedApp {
            disk: Arc::default(),
            committed: Committed::default(),
            work: Duration::ZERO,
            ..self.application(0, &Fate::default())
        })
    }

    /// The height a node's application is at.
    pub fn height(&self, index: usize) -> i64 {
        lock(&self.members[index].disk.app).height
    }

    /// A handle to a running node.
    pub fn node(&self, index: usize) -> Option<&NodeHandle> {
        match &self.members[index].running {
            Some(Running::Engine(handle, _)) => Some(handle),
            _ => None,
        }
    }

    /// Waits until the running nodes are at a height. Gives how long that took.
    pub async fn reach(&mut self, height: i64, patience: Duration) -> Result<Duration, String> {
        let start = Instant::now();
        loop {
            for (index, member) in self.members.iter_mut().enumerate() {
                match &mut member.running {
                    Some(Running::Engine(_, task)) if task.is_finished() => {
                        return Err(format!("node {index} stopped: {:?}", task.await));
                    }
                    Some(Running::Tenderdash(program)) => {
                        if program.has_ended() {
                            return Err(format!("node {index} stopped, see its log"));
                        }
                    }
                    _ => {}
                }
            }
            let heights: BTreeMap<_, _> = (0..self.members.len())
                .filter(|index| self.members[*index].running.is_some())
                .map(|index| (index, self.height(index)))
                .collect();
            if heights.values().all(|reached| *reached >= height) {
                return Ok(start.elapsed());
            }
            if start.elapsed() > patience {
                return Err(format!("the nodes only got to {heights:?}, not {height}"));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Checks that the nodes have the same blocks and that nobody signed twice.
    pub fn check(&self) -> Result<(), String> {
        let mut blocks = BTreeMap::new();
        for (height, hash) in lock(&self.committed).iter() {
            if *blocks.entry(*height).or_insert(hash.clone()) != *hash {
                return Err(format!(
                    "the nodes have different blocks at height {height}"
                ));
            }
        }
        let last = blocks.keys().last().copied().unwrap_or(0) + 1;
        // Nothing here takes nearly as many rounds.
        check_signatures(&lock(&self.signed), 1..=last, 100)
    }
}
