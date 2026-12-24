use std::error::Error;
use std::fs;
use std::future::{pending, Future};
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use platform_consensus::{Bls, SignatureScheme, Time, ORDER_SUFFIX};
use platform_consensus_node::{
    order_genesis, run_seed, start, Application, ChainLocks, Checker, Completions, FileLogs,
    Genesis, GossipSettings, Interleaved, InterleavedParts, Line, QuorumSource, RocksDatabase,
    RuntimeParts, SnapshotSource, StateSyncSettings, Store, Validator,
};
use platform_consensus_p2p::{NodeAddress, NodeInfo, NodeKey, RouterSettings, P2P_VERSION};
use platform_consensus_rpc::{serve, serve_metrics, AppVersion, Queries, RpcParts};
use platform_consensus_safety::{CoreRpc, CoreSigner, FileRecord, Guard, Position, QuorumSigner};
use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::task::spawn_blocking;
use tokio::time::sleep;
use tracing::warn;

use crate::home::{Home, Mode, SignerSettings};
use crate::keys::FileSigner;

/// The version of the blocks, and the version of Tenderdash whose peers and clients this engine
/// can talk to.
pub(crate) const BLOCK_VERSION: u64 = 14;
pub(crate) const VERSION: &str = "3.0.0-dev.1";

/// The application as a node needs it.
pub struct AppParts {
    /// For what belongs to blocks.
    pub app: Box<dyn Application>,
    /// For transactions that arrive.
    pub checker: Arc<dyn Checker>,
    /// For peers that want snapshots.
    pub snapshots: Arc<dyn SnapshotSource>,
    /// For clients.
    pub queries: Option<Arc<dyn Queries>>,
    /// The version of the application's software.
    pub version: String,
    /// For a node that votes on the order of blocks while the application runs earlier ones.
    pub interleaves: Option<Interleaving>,
}

/// What a node needs that votes on the order of blocks while the application runs earlier ones.
pub struct Interleaving {
    /// Dash Core, for the votes and for the blocks.
    pub chain_locks: (Box<dyn ChainLocks>, Box<dyn ChainLocks>),
    /// How long to wait before a block runs and before this node signs it, for tests of crashes.
    pub pause: Duration,
}

/// The part of a node that completes blocks, and what it tells clients.
struct Completing {
    app: Interleaved,
    completions: Completions,
    database: Arc<RocksDatabase>,
    line: Line,
}

pub(crate) fn now() -> Result<Time, Box<dyn Error>> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(Time(since.as_nanos().try_into()?).canonical())
}

/// How often to ask whether a masternode is back in service.
const OUTAGE_CHECKS: Duration = Duration::from_secs(30);

type Signer = Box<dyn QuorumSigner + Send>;

impl SignerSettings {
    /// The masternode to sign for, and two ways to its signer.
    fn open(&self) -> Result<([u8; 32], Signer, Signer), Box<dyn Error>> {
        Ok(match self {
            Self::Core {
                host,
                user,
                password,
            } => (
                CoreRpc::new(host, user, password).masternode()?,
                Box::new(CoreSigner::new(host, user, password)),
                Box::new(CoreSigner::new(host, user, password)),
            ),
            Self::File(path) => {
                let signer = FileSigner::read(path)?;
                let pro_tx_hash = signer.pro_tx_hash();
                (pro_tx_hash, Box::new(signer.clone()), Box::new(signer))
            }
        })
    }

    fn quorums(&self) -> Result<Arc<dyn QuorumSource>, Box<dyn Error>> {
        match self {
            Self::Core {
                host,
                user,
                password,
            } => Ok(Arc::new(CoreRpc::new(host, user, password))),
            Self::File(_) => Err("starting from a snapshot takes a Dash Core".into()),
        }
    }
}

/// The validator, with its record in the data directory. `is_new` says that it never voted on
/// this chain.
fn open_validator(
    home: &Home,
    genesis: &Genesis,
    is_new: bool,
    last_height: i64,
) -> Result<(Validator, Signer), Box<dyn Error>> {
    if is_new && home.state_sync.is_some() {
        return Err("a chain that is new to this masternode has no state to start from".into());
    }
    let (pro_tx_hash, signer, second) = home.signer.open()?;
    let record = FileRecord::open(&home.data.join("signing.json"))?;
    let mut guard = Guard::open(
        Box::new(record) as Box<_>,
        signer,
        &genesis.chain.chain_id,
        pro_tx_hash,
        now()?,
    )?;
    let initial = Position::start_of(genesis.chain.initial_height);
    let has_signed = guard
        .record()
        .is_some_and(|record| record.position != initial);
    if is_new && last_height > 0 && guard.record().is_none() {
        warn!("this chain has blocks already, so this validator may have voted on it");
    } else if is_new && last_height == 0 && !has_signed {
        guard.start_new_chain(genesis.chain.initial_height, last_height)?;
    }
    Ok((Validator { pro_tx_hash, guard }, second))
}

/// The part of a node that runs decided orders and completes blocks, with a store and a signing
/// record of its own.
fn interleave(
    home: &Home,
    app: Box<dyn Application>,
    interleaving: Interleaving,
    genesis: &Genesis,
    orders: Store,
    is_new: bool,
    bls: Arc<dyn SignatureScheme>,
) -> Result<Completing, Box<dyn Error>> {
    let database = Arc::new(RocksDatabase::open(&home.data.join("completed"))?);
    let has_blocks = Store::new(database.clone()).range()?.is_some();
    let validator = (home.mode == Mode::Validator)
        .then(|| -> Result<Validator, Box<dyn Error>> {
            let (pro_tx_hash, signer, _) = home.signer.open()?;
            let record = FileRecord::open(&home.data.join("signing-completed.json"))?;
            let mut guard = Guard::open(
                Box::new(record) as Box<_>,
                signer,
                &genesis.chain.chain_id,
                pro_tx_hash,
                now()?,
            )?;
            if is_new && !has_blocks && guard.record().is_none() {
                guard.start_new_chain(genesis.chain.initial_height, 0)?;
            }
            Ok(Validator { pro_tx_hash, guard })
        })
        .transpose()?;
    let completions = Completions::new(&genesis.chain.chain_id, bls.clone());
    let (app, line) = Interleaved::open(InterleavedParts {
        chain_locks: Some(interleaving.chain_locks),
        app,
        genesis: genesis.clone(),
        orders,
        completed: Store::new(database.clone()),
        completions: completions.clone(),
        validator,
        pause: interleaving.pause,
        bls,
    })?;
    Ok(Completing {
        app,
        completions,
        database,
        line,
    })
}

/// Reads the genesis file.
pub fn read_genesis(home: &Home) -> Result<Genesis, Box<dyn Error>> {
    Ok(Genesis::read(&fs::read_to_string(&home.genesis)?, now()?)?)
}

/// Runs a node with the settings in `home` until `stop` is over. `is_new` says that this masternode
/// never voted on this chain.
pub async fn run(
    home: &Home,
    genesis: Genesis,
    parts: Option<AppParts>,
    is_new: bool,
    stop: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let key = NodeKey::read_or_generate(&home.node_key)?;
    let bls: Arc<dyn SignatureScheme> = Arc::new(Bls);
    let mut router = RouterSettings {
        peers: home.peers.clone(),
        receive_memory: home.receive_memory,
        ..RouterSettings::default()
    };
    let place = home.external.as_ref().unwrap_or(&home.listen);
    if let Some(external) = &home.external {
        let address: NodeAddress = format!("{}@{external}", key.id()).parse()?;
        router.peers.own_address = Some(address);
    }
    let mut info = NodeInfo {
        id: key.id(),
        p2p_version: P2P_VERSION,
        block_version: BLOCK_VERSION,
        app_version: 0,
        listen_address: format!("tcp://{place}"),
        network: genesis.chain.chain_id.clone(),
        version: VERSION.to_string(),
        channels: Vec::new(),
        moniker: home.moniker.clone(),
        pro_tx_hash: Vec::new(),
        rpc_address: home
            .rpc
            .as_ref()
            .map(|(address, _)| format!("tcp://{address}"))
            .unwrap_or_default(),
    };
    let listener = TcpListener::bind(&home.listen).await?;
    if home.mode == Mode::Seed {
        tokio::select! {
            result = run_seed(key, info, router, home.longest_visit, listener) => result?,
            () = stop => {}
        }
        return Ok(());
    }
    let parts = parts.ok_or("this node needs an application")?;
    let origin = home.places.check()?;
    let _held = home.places.hold()?;
    if origin.is_waiting {
        warn!(
            "there is data of Tenderdash here, and the engine starts without it. To go on from \
             it, stop this program and run its `import` command with the same `--home`"
        );
    }
    let was_here = origin.is_imported || origin.is_waiting;
    if is_new && was_here {
        warn!("this node ran Tenderdash before, so it can have voted on this chain already");
    }
    let is_new = is_new && !was_here;

    let mut app = parts.app;
    let mut app_info = app.info()?;
    let mut genesis = genesis;
    if parts.interleaves.is_some() {
        genesis = order_genesis(&genesis);
        info.network.clone_from(&genesis.chain.chain_id);
    }
    info.app_version = app_info.app_version;
    fs::create_dir_all(&home.data)?;
    let database = Arc::new(RocksDatabase::open(&home.data.join("blocks"))?);
    let mut store = Store::new(database.clone());
    if let Some(retention) = home.witness_retention {
        store = store.pruning_witnesses(retention);
    }
    let stored = store.range()?;
    let last_height = stored.map_or(0, |(_, last)| last).max(app_info.height);
    let validator = (home.mode == Mode::Validator)
        .then(|| open_validator(home, &genesis, is_new, last_height))
        .transpose()?;
    let pro_tx_hash = validator
        .as_ref()
        .map(|(validator, _)| validator.pro_tx_hash);
    info.pro_tx_hash = pro_tx_hash.map(Vec::from).unwrap_or_default();
    let mut completions = None;
    let mut clients = None;
    if let Some(interleaving) = parts.interleaves {
        let mut completed = genesis.clone();
        completed.chain.chain_id = completed
            .chain
            .chain_id
            .trim_end_matches(ORDER_SUFFIX)
            .to_string();
        let opened = interleave(
            home,
            app,
            interleaving,
            &completed,
            store.clone(),
            is_new,
            bls.clone(),
        )?;
        app = Box::new(opened.app);
        completions = Some(opened.completions);
        clients = Some((completed, opened.database, opened.line.completed()));
        app_info = app.info()?;
    }
    let state_sync = match home.state_sync {
        Some(discovery) => Some(StateSyncSettings {
            discovery,
            ..StateSyncSettings::new(home.signer.quorums()?)
        }),
        None => None,
    };
    let (handle, running) = start(
        RuntimeParts {
            config: home.machine(app_info.app_version),
            gossip: GossipSettings::default(),
            router,
            key,
            info,
            genesis: genesis.clone(),
            app,
            store,
            logs: Box::new(FileLogs::open(&home.data.join("log"))?),
            validator,
            mempool: home.mempool,
            checker: parts.checker,
            snapshots: parts.snapshots,
            state_sync,
            trusted: home.trusted.clone(),
            witness_archives: home.witness_archives.clone(),
            bls: bls.clone(),
            completions,
        },
        Some(listener),
    )?;
    let server = match &home.rpc {
        Some((address, settings)) => {
            // Clients see the completed blocks.
            let (node, genesis, database) = match clients {
                Some((completed, database, height)) => {
                    let store = Store::new(database.clone());
                    (
                        handle.clone().telling_of(store, height),
                        completed,
                        database,
                    )
                }
                None => (handle.clone(), genesis, database),
            };
            let parts = RpcParts {
                settings: settings.clone(),
                node,
                genesis,
                app: AppVersion {
                    version: parts.version,
                    app_version: app_info.app_version,
                },
                queries: parts.queries,
                pro_tx_hash,
                database,
                bls,
            };
            Some(serve(parts, TcpListener::bind(address).await?))
        }
        None => None,
    };
    let metrics = match &home.metrics {
        Some((address, namespace)) => {
            let listener = TcpListener::bind(address).await?;
            Some(serve_metrics(handle.clone(), namespace.clone(), listener))
        }
        None => None,
    };
    tokio::pin!(running);
    let ended = tokio::select! {
        () = back_in_service(home.outage.is_some(), &home.signer) => {
            Err(io::Error::other("the masternode is in service again. Start this program again"))
        }
        result = &mut running => return Ok(result?),
        result = until_it_ends(server) => result,
        result = until_it_ends(metrics) => result,
        () = stop => Ok(()),
    };
    handle.stop();
    running.await?;
    Ok(ended?)
}

impl Home {
    /// The same node, but without a vote while Dash Core says that its masternode is out of
    /// service. The chain goes on without it, and clients still get their answers.
    pub fn out_of_service(self) -> Result<Self, String> {
        let SignerSettings::Core {
            host,
            user,
            password,
        } = &self.signer
        else {
            return Ok(self);
        };
        if self.mode != Mode::Validator {
            return Ok(self);
        }
        let outage = CoreRpc::new(host, user, password).outage()?;
        let Some(state) = &outage else {
            return Ok(self);
        };
        warn!(
            state,
            "the masternode is out of service, so this node only follows the chain"
        );
        Ok(Self {
            mode: Mode::Full,
            outage,
            ..self
        })
    }
}

/// Waits until a masternode that was out of service is back, or for ever.
async fn back_in_service(was_out: bool, signer: &SignerSettings) {
    let SignerSettings::Core {
        host,
        user,
        password,
    } = signer
    else {
        return pending().await;
    };
    if !was_out {
        return pending().await;
    }
    loop {
        sleep(OUTAGE_CHECKS).await;
        let core = CoreRpc::new(host, user, password);
        if let Ok(Ok(None)) = spawn_blocking(move || core.outage()).await {
            return;
        }
    }
}

/// Waits for a server, or for ever when there is none.
async fn until_it_ends(server: Option<impl Future<Output = io::Result<()>>>) -> io::Result<()> {
    match server {
        Some(server) => server.await,
        None => pending().await,
    }
}

/// Waits until the program is told to stop.
pub async fn told_to_stop() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}
