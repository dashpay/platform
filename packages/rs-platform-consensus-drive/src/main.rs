//! Runs Drive and the consensus engine in one process.

use std::error::Error;
use std::fs;
use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use drive_abci::config::{FromEnv, PlatformConfig};
use drive_abci::platform_types::platform::Platform;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::DefaultCoreRPC;
use platform_consensus::machine::Config;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::{decode, Bls, Time, SECOND};
use platform_consensus_drive::{CoreQuorums, DriveApplication, DriveChecker};
use platform_consensus_node::{
    start, Application, FileLogs, Follower, Genesis, GossipSettings, MempoolSettings, NoSnapshots,
    QuorumSource, RocksDatabase, RuntimeParts, StateSyncSettings, Validator,
};
use platform_consensus_p2p::{
    NodeAddress, NodeInfo, NodeKey, PeerSettings, RouterSettings, P2P_VERSION,
};
use platform_consensus_rpc::{serve, AppVersion, RpcParts};
use platform_consensus_safety::{CoreSigner, FileRecord, Guard, QuorumSigner};
use platform_consensus_sim::corpus;
use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Drive's settings, as `drive-abci` reads them.
    #[arg(long)]
    config: PathBuf,
    /// The chain's `genesis.json`.
    #[arg(long)]
    genesis: PathBuf,
    /// The directory for the engine's blocks and state.
    #[arg(long)]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs recorded blocks through Drive and compares its answers with those Tenderdash stored.
    Replay(ReplayArguments),
    /// Runs a node of a network. This is for local devnets: never let it vote on another network.
    Node(NodeArguments),
}

#[derive(Args)]
struct ReplayArguments {
    /// The records that the oracle dumped.
    corpus: PathBuf,
    /// The last height to run.
    #[arg(long)]
    until: Option<i64>,
}

#[derive(Args)]
struct NodeArguments {
    /// The node key, in Tenderdash's format. It is made when it is not there.
    #[arg(long)]
    node_key: PathBuf,
    /// Where to listen for peers.
    #[arg(long)]
    listen: SocketAddr,
    /// Starts a node that has no blocks with the state that Drive has, as after Tenderdash ran it,
    /// or with a snapshot. Without this it fetches all blocks.
    #[arg(long)]
    state_sync: bool,
    /// Where to answer Tenderdash's RPC calls. This takes no credentials.
    #[arg(long)]
    rpc: Option<SocketAddr>,
    /// A peer to stay connected to, as `<node ID>@<host>:<port>`.
    #[arg(long)]
    peer: Vec<NodeAddress>,
    /// A name for people to read.
    #[arg(long, default_value = "engine")]
    moniker: String,
    /// The masternode to vote for, whose Dash Core signs. A node without one only follows.
    #[arg(long)]
    pro_tx_hash: Option<String>,
    /// Says that this masternode never voted on this chain.
    #[arg(long)]
    new_chain: bool,
    /// How many seconds to wait for transactions before an empty block.
    #[arg(long, default_value_t = 180)]
    empty_block_interval: i64,
}

fn now() -> Result<Time, Box<dyn Error>> {
    Ok(Time(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_nanos()
            .try_into()?,
    )
    .canonical())
}

type Core = Arc<DefaultCoreRPC>;

/// Drive with the settings of a file, open until the process ends.
struct Drive {
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: PlatformConfig,
}

impl Drive {
    fn open(config: &Path) -> Result<Self, Box<dyn Error>> {
        dotenvy::from_path(config)?;
        let config = PlatformConfig::from_env()?;
        let core = &config.core.consensus_rpc;
        let core = DefaultCoreRPC::open(&core.url(), core.username.clone(), core.password.clone())?;
        let platform =
            Platform::open_with_client(config.db_path.clone(), Some(config.clone()), core, None)?;
        Ok(Self {
            platform: Arc::new(platform),
            config,
        })
    }

    fn application(&self) -> DriveApplication<DefaultCoreRPC> {
        DriveApplication::new(Box::leak(Box::new(self.platform.clone())))
    }

    fn checker(&self) -> Result<DriveChecker<DefaultCoreRPC>, Box<dyn Error>> {
        let core = &self.config.core.check_tx_rpc;
        let core: Core = Arc::new(DefaultCoreRPC::open(
            &core.url(),
            core.username.clone(),
            core.password.clone(),
        )?);
        Ok(DriveChecker::new(self.platform.clone(), core))
    }

    fn quorums(&self) -> Result<Arc<dyn QuorumSource>, Box<dyn Error>> {
        let core = &self.config.core.consensus_rpc;
        let core = DefaultCoreRPC::open(&core.url(), core.username.clone(), core.password.clone())?;
        Ok(Arc::new(CoreQuorums(Arc::new(core))))
    }

    fn signer(&self) -> io::Result<CoreSigner> {
        let core = &self.config.core.consensus_rpc;
        let host = format!("{}:{}", core.host, core.port);
        CoreSigner::new(&host, &core.username, &core.password)
    }
}

/// What nodes may word differently is not part of an answer.
fn essence(mut response: ResponseProcessProposal) -> ResponseProcessProposal {
    response.events.clear();
    // Newer versions of Drive leave out this field, which is part of no hash.
    if let Some(version) = response
        .consensus_param_updates
        .as_mut()
        .and_then(|params| params.version.as_mut())
    {
        version.app_version = 0;
    }
    for result in &mut response.tx_results {
        result.log.clear();
        result.info.clear();
        result.events.clear();
    }
    response
}

/// The first line in which two answers differ, as each of them has it.
fn difference(answer: &ResponseProcessProposal, recorded: &ResponseProcessProposal) -> String {
    let (answer, recorded) = (format!("{answer:#?}"), format!("{recorded:#?}"));
    answer
        .lines()
        .zip(recorded.lines())
        .find(|(ours, theirs)| ours != theirs)
        .map(|(ours, theirs)| format!("`{}` instead of `{}`", ours.trim(), theirs.trim()))
        .unwrap_or_else(|| "length".to_string())
}

fn replay(mut follower: Follower, arguments: &ReplayArguments) -> Result<(), Box<dyn Error>> {
    let first = follower.chain().next_height();
    let until = arguments.until.unwrap_or(i64::MAX);
    let start = Instant::now();
    let (mut run, mut differ) = (0_u64, 0_u64);
    println!("Drive is at height {}", first - 1);
    let mut next = 1;
    for file in corpus::files(&arguments.corpus)? {
        // A file is named after its first and last height.
        let last = file
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit('-').next())
            .and_then(|last| last.parse::<i64>().ok())
            .ok_or("a file with an odd name")?;
        if last < first {
            next = last + 1;
            continue;
        }
        for record in corpus::read(&file)? {
            let height = next;
            next += 1;
            if height < first {
                continue;
            }
            if height > until {
                return Ok(());
            }
            follower
                .apply(&record.block, &record.commit)
                .map_err(|error| format!("height {height}: {error}"))?;
            run += 1;
            let answer = follower.store().response(height)?.ok_or("no answer")?;
            let recorded: ResponseProcessProposal = decode(&record.response)?;
            let (answer, recorded) = (essence(answer), essence(recorded));
            if answer != recorded {
                differ += 1;
                if differ <= 20 {
                    println!(
                        "height {height}: the answer differs in {}",
                        difference(&answer, &recorded)
                    );
                }
            }
        }
        let rate = run as f64 / start.elapsed().as_secs_f64();
        println!(
            "height {}: {run} heights lead to the chain's hashes, {differ} answers differ, \
             {rate:.0} heights/s",
            next - 1
        );
    }
    Ok(())
}

/// The validator that a masternode's Dash Core signs for.
fn open_validator(
    pro_tx_hash: &str,
    is_new: bool,
    arguments: &Arguments,
    genesis: &Genesis,
    drive: &Drive,
) -> Result<(Validator, Box<dyn QuorumSigner + Send>), Box<dyn Error>> {
    let bytes: Vec<u8> = (0..pro_tx_hash.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(pro_tx_hash.get(at..at + 2).unwrap_or("x"), 16))
        .collect::<Result<_, _>>()?;
    let pro_tx_hash: [u8; 32] = bytes.try_into().map_err(|_| "a proTxHash has 32 bytes")?;
    let record = FileRecord::open(&arguments.data.join("signing.json"))?;
    let mut guard = Guard::open(
        Box::new(record) as Box<_>,
        Box::new(drive.signer()?) as Box<_>,
        &genesis.chain.chain_id,
        pro_tx_hash,
        now()?,
    )?;
    if is_new && guard.record().is_none() {
        let last_height = i64::try_from(drive.platform.state.load().last_committed_block_height())?;
        guard.start_new_chain(genesis.chain.initial_height, last_height)?;
    }
    let validator = Validator { pro_tx_hash, guard };
    Ok((validator, Box::new(drive.signer()?)))
}

async fn run_node(
    arguments: &Arguments,
    node: &NodeArguments,
    genesis: Genesis,
    drive: Drive,
    database: Arc<RocksDatabase>,
) -> Result<(), Box<dyn Error>> {
    let key = NodeKey::read_or_generate(&node.node_key)?;
    println!("node ID {}", key.id());
    let validator = node
        .pro_tx_hash
        .as_ref()
        .map(|hash| open_validator(hash, node.new_chain, arguments, &genesis, &drive))
        .transpose()?;
    let mut app = drive.application();
    let app_version = app.info()?.app_version;
    let pro_tx_hash = validator
        .as_ref()
        .map(|(validator, _)| validator.pro_tx_hash);
    let info = NodeInfo {
        id: key.id(),
        p2p_version: P2P_VERSION,
        block_version: 14,
        app_version,
        listen_address: format!("tcp://{}", node.listen),
        network: genesis.chain.chain_id.clone(),
        version: "2.0.0".to_string(),
        channels: Vec::new(),
        moniker: node.moniker.clone(),
        pro_tx_hash: pro_tx_hash.map(Vec::from).unwrap_or_default(),
        rpc_address: node
            .rpc
            .map(|address| format!("tcp://{address}"))
            .unwrap_or_default(),
    };
    let rpc = match node.rpc {
        Some(address) => Some((TcpListener::bind(address).await?, genesis.clone())),
        None => None,
    };
    let parts = RuntimeParts {
        config: Config {
            create_empty_blocks: true,
            create_empty_blocks_interval: node.empty_block_interval * SECOND,
            proposed_app_version: app_version,
        },
        gossip: GossipSettings::default(),
        router: RouterSettings {
            peers: PeerSettings {
                persistent: node.peer.clone(),
                ..PeerSettings::default()
            },
            ..RouterSettings::default()
        },
        key,
        info,
        genesis,
        app: Box::new(app),
        database: database.clone(),
        logs: Box::new(FileLogs::open(&arguments.data.join("log"))?),
        validator,
        mempool: MempoolSettings::default(),
        checker: Arc::new(drive.checker()?),
        snapshots: Arc::new(NoSnapshots),
        state_sync: node
            .state_sync
            .then(|| drive.quorums().map(StateSyncSettings::new))
            .transpose()?,
        bls: Arc::new(Bls),
    };
    let listener = TcpListener::bind(node.listen).await?;
    let (handle, running) = start(parts, Some(listener))?;
    let server = rpc.map(|(listener, genesis)| {
        let parts = RpcParts {
            node: handle.clone(),
            genesis,
            app: AppVersion {
                version: env!("CARGO_PKG_VERSION").to_string(),
                app_version,
            },
            pro_tx_hash,
            database,
            bls: Arc::new(Bls),
        };
        serve(parts, listener)
    });
    let server = async {
        match server {
            Some(server) => server.await,
            None => pending().await,
        }
    };
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::pin!(running);
    tokio::select! {
        result = &mut running => return Ok(result?),
        result = server => return Ok(result?),
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
    handle.stop();
    Ok(running.await?)
}

fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let arguments = Arguments::parse();
    let genesis = Genesis::read(&fs::read_to_string(&arguments.genesis)?, now()?)?;
    fs::create_dir_all(&arguments.data)?;
    let drive = Drive::open(&arguments.config)?;
    let database = Arc::new(RocksDatabase::open(&arguments.data.join("blocks"))?);
    match &arguments.command {
        Command::Replay(replayed) => {
            let app = Box::new(drive.application());
            let follower = Follower::open(app, database, Arc::new(Bls), &genesis)?;
            replay(follower, replayed)
        }
        Command::Node(node) => tokio::runtime::Runtime::new()?
            .block_on(run_node(&arguments, node, genesis, drive, database)),
    }
}
