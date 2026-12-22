use std::error::Error;
use std::fs;
use std::future::{pending, Future};
use std::io;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use platform_consensus::{Bls, SignatureScheme, Time};
use platform_consensus_node::{
    run_seed, start, Application, Checker, FileLogs, Genesis, GossipSettings, QuorumSource,
    RocksDatabase, RuntimeParts, SnapshotSource, StateSyncSettings, Store, Validator,
};
use platform_consensus_p2p::{NodeAddress, NodeInfo, NodeKey, RouterSettings, P2P_VERSION};
use platform_consensus_rpc::{serve, serve_metrics, AppVersion, Queries, RpcParts};
use platform_consensus_safety::{CoreRpc, CoreSigner, FileRecord, Guard, QuorumSigner};
use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};

use crate::home::{Home, Mode, SignerSettings};
use crate::keys::FileSigner;

/// The version of the blocks, and the version of Tenderdash whose peers and clients this engine
/// can talk to.
const BLOCK_VERSION: u64 = 14;
const VERSION: &str = "2.0.0";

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
}

fn now() -> Result<Time, Box<dyn Error>> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(Time(since.as_nanos().try_into()?).canonical())
}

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
                CoreRpc::new(host, user, password)?.masternode()?,
                Box::new(CoreSigner::new(host, user, password)?),
                Box::new(CoreSigner::new(host, user, password)?),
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
            } => Ok(Arc::new(CoreRpc::new(host, user, password)?)),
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
    if is_new && guard.record().is_none() {
        guard.start_new_chain(genesis.chain.initial_height, last_height)?;
    }
    Ok((Validator { pro_tx_hash, guard }, second))
}

/// Reads the genesis file.
pub fn read_genesis(home: &Home) -> Result<Genesis, Box<dyn Error>> {
    Ok(Genesis::read(&fs::read_to_string(&home.genesis)?, now()?)?)
}

/// Runs a node with the settings in `home` until it is told to stop. `is_new` says that this
/// masternode never voted on this chain.
pub async fn run(
    home: &Home,
    genesis: Genesis,
    parts: Option<AppParts>,
    is_new: bool,
) -> Result<(), Box<dyn Error>> {
    let key = NodeKey::read_or_generate(&home.node_key)?;
    let bls: Arc<dyn SignatureScheme> = Arc::new(Bls);
    let mut router = RouterSettings {
        peers: home.peers.clone(),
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
    let parts = match (home.mode, parts) {
        (Mode::Seed, _) => {
            tokio::select! {
                result = run_seed(key, info, router, home.longest_visit, listener) => result?,
                result = told_to_stop() => result?,
            }
            return Ok(());
        }
        (_, None) => return Err("this node needs an application".into()),
        (_, Some(parts)) => parts,
    };

    let mut app = parts.app;
    let app_info = app.info()?;
    info.app_version = app_info.app_version;
    fs::create_dir_all(&home.data)?;
    let database = Arc::new(RocksDatabase::open(&home.data.join("blocks"))?);
    let stored = Store::new(database.clone()).range()?;
    let last_height = stored.map_or(0, |(_, last)| last).max(app_info.height);
    let validator = (home.mode == Mode::Validator)
        .then(|| open_validator(home, &genesis, is_new, last_height))
        .transpose()?;
    let pro_tx_hash = validator
        .as_ref()
        .map(|(validator, _)| validator.pro_tx_hash);
    info.pro_tx_hash = pro_tx_hash.map(Vec::from).unwrap_or_default();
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
            database: database.clone(),
            logs: Box::new(FileLogs::open(&home.data.join("log"))?),
            validator,
            mempool: home.mempool,
            checker: parts.checker,
            snapshots: parts.snapshots,
            state_sync,
            bls: bls.clone(),
        },
        Some(listener),
    )?;
    let server = match &home.rpc {
        Some((address, settings)) => {
            let parts = RpcParts {
                settings: settings.clone(),
                node: handle.clone(),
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
        result = &mut running => return Ok(result?),
        result = until_it_ends(server) => result,
        result = until_it_ends(metrics) => result,
        result = told_to_stop() => result,
    };
    handle.stop();
    running.await?;
    Ok(ended?)
}

/// Waits for a server, or for ever when there is none.
async fn until_it_ends(server: Option<impl Future<Output = io::Result<()>>>) -> io::Result<()> {
    match server {
        Some(server) => server.await,
        None => pending().await,
    }
}

async fn told_to_stop() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}
