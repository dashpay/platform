//! A network of nodes that move between Tenderdash and the engine, all as programs of their own
//! with their data on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine, BASE64_STANDARD};
use platform_consensus::proto::consensus::wal_message::Sum;
use platform_consensus::{ConsensusParams, Message, Time, VoteType, SECOND};
use platform_consensus_node::{Chain, Genesis};
use platform_consensus_p2p::{NodeAddress, NodeKey};
use platform_consensus_safety::{Position, Quorum as SigningQuorum, RecordStep};
use prost::Message as _;
use serde_json::{json, Value};

use super::tenderdash::{write_files, Setup};
use crate::rpc::post;
use crate::wal::read_log;
use crate::world::{genesis_params, with_witness, witness_of, Quorum, World};

/// The first consensus version with witnesses.
const WITNESS_VERSION: i32 = 3;

/// What a network of nodes that move is like.
#[derive(Debug, Clone)]
pub struct MoveSettings {
    /// Tenderdash's program.
    pub tenderdash: PathBuf,
    /// The engine's stand-alone program.
    pub engine: PathBuf,
    /// The application of Tenderdash's end-to-end tests.
    pub app: PathBuf,
    /// An empty directory for the nodes' files.
    pub directory: PathBuf,
    /// How many validators there are.
    pub validators: usize,
    /// The first of the ports they use, three for each.
    pub port: u16,
    /// The version of the consensus protocol.
    pub consensus_version: i32,
    /// Picks the keys.
    pub seed: u64,
}

/// Which program runs a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// Tenderdash.
    Tenderdash,
    /// The engine.
    Engine,
}

struct Member {
    home: PathBuf,
    program: Program,
    running: Option<Child>,
    /// Its application, which stops with the node, as Drive does when it holds the engine.
    app: Option<Killed>,
    app_port: u16,
    rpc: String,
}

/// A process that is killed when this goes.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = running.kill();
            let _ = running.wait();
        }
    }
}

/// A running network.
pub struct MovingNetwork {
    settings: MoveSettings,
    members: Vec<Member>,
    quorum: SigningQuorum,
    /// The validators and the consensus version as the application's settings have them.
    chain: String,
}

fn log(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

fn spawn(command: &mut Command, output: &Path) -> io::Result<Child> {
    let output = log(output)?;
    command
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()
}

impl MovingNetwork {
    /// Sets up a network of Tenderdash nodes that do not run yet, each with its application.
    pub fn new(settings: MoveSettings) -> Result<Self, String> {
        let failed = |error: io::Error| error.to_string();
        let mut world = World::new(settings.seed, 100, settings.validators);
        let quorum = world.quorum(0).map_err(|error| error.to_string())?;
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = Time(since.unwrap_or_default().as_nanos() as i128).canonical();
        let genesis = Genesis {
            chain: Chain {
                chain_id: "moves".to_string(),
                initial_height: 1,
            },
            time: now,
            core_height: 1,
            params: ConsensusParams {
                propose: SECOND,
                vote: SECOND / 2,
                message_delay: 2 * SECOND,
                ..genesis_params(settings.consensus_version)
            },
            quorum_type: 100,
            validators: Some(quorum.set.clone()),
            app_state: Vec::new(),
        };
        let keys: Vec<_> = (0..settings.validators)
            .map(|index| {
                let mut secret = [settings.seed as u8; 32];
                secret[0] = index as u8;
                NodeKey::from_secret(&secret)
            })
            .collect();
        let port = |index: usize, offset: u16| settings.port + 3 * index as u16 + offset;
        let addresses: Vec<_> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| NodeAddress {
                id: key.id(),
                host: "127.0.0.1".to_string(),
                port: port(index, 0),
            })
            .collect();
        let mut members = Vec::new();
        for (index, key) in keys.iter().enumerate() {
            let home = settings.directory.join(format!("node{index}"));
            let others = addresses.iter().filter(|address| address.id != key.id());
            fs::create_dir_all(&home).map_err(failed)?;
            write_files(&Setup {
                program: &settings.tenderdash,
                home: home.clone(),
                node_key: key.to_json().map_err(failed)?,
                address: addresses[index].clone(),
                peers: others.cloned().collect(),
                genesis: &genesis,
                pro_tx_hash: world.masternode(index as u64),
                quorums: vec![quorum.as_ref()],
                app_port: port(index, 2),
                rpc_port: port(index, 1),
                state_sync: false,
            })?;
            members.push(Member {
                app: None,
                app_port: port(index, 2),
                home,
                program: Program::Tenderdash,
                running: None,
                rpc: format!("127.0.0.1:{}", port(index, 1)),
            });
        }
        Ok(Self {
            quorum: signing_quorum(&quorum),
            chain: app_chain(&quorum, &genesis.params),
            settings,
            members,
        })
    }

    /// Starts a node.
    pub fn start(&mut self, index: usize) -> Result<(), String> {
        let member = &mut self.members[index];
        let app = run_app(&self.settings.app, member, &self.chain);
        member.app = Some(app.map_err(|error| error.to_string())?);
        let mut command = match member.program {
            Program::Tenderdash => {
                let mut command = Command::new(&self.settings.tenderdash);
                command.arg("start");
                command
            }
            Program::Engine => {
                let mut command = Command::new(&self.settings.engine);
                // It must make no difference to a node that was moved.
                command
                    .arg("--new-chain")
                    .env("RUST_LOG", "info,platform_consensus_safety=debug");
                command
            }
        };
        command.arg("--home").arg(&member.home);
        let output = member.home.join(match member.program {
            Program::Tenderdash => "tenderdash.log",
            Program::Engine => "engine.log",
        });
        let running = spawn(&mut command, &output).map_err(|error| error.to_string())?;
        member.running = Some(running);
        Ok(())
    }

    /// Stops a node, with or without time to put its things in order.
    pub fn stop(&mut self, index: usize, kill: bool) -> Result<(), String> {
        let Some(mut running) = self.members[index].running.take() else {
            return Ok(());
        };
        let failed = |error: io::Error| error.to_string();
        if kill {
            running.kill().map_err(failed)?;
        } else {
            let id = running.id().to_string();
            Command::new("kill").arg(&id).status().map_err(failed)?;
        }
        let start = Instant::now();
        while running.try_wait().map_err(failed)?.is_none() {
            if start.elapsed() > Duration::from_secs(20) {
                running.kill().map_err(failed)?;
            }
            sleep(Duration::from_millis(5));
        }
        self.members[index].app = None;
        Ok(())
    }

    /// Moves a stopped node to the other program. Says what the engine printed.
    pub fn switch(&mut self, index: usize) -> Result<String, String> {
        let member = &mut self.members[index];
        let (command, next) = match member.program {
            Program::Tenderdash => ("import", Program::Engine),
            Program::Engine => ("export", Program::Tenderdash),
        };
        let output = Command::new(&self.settings.engine)
            .arg(command)
            .arg("--home")
            .arg(&member.home)
            .env("RUST_LOG", "warn")
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).to_string());
        }
        member.program = next;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Starts every Tenderdash again that is not at a height, if others are there. Tells whether
    /// there was one.
    pub fn restart_stuck(&mut self, height: i64) -> Result<bool, String> {
        let all = 0..self.members.len();
        let (there, stuck): (Vec<_>, Vec<_>) =
            all.partition(|index| self.height(*index) >= Some(height));
        let is_stuck = !there.is_empty()
            && stuck
                .iter()
                .all(|index| self.program(*index) == Program::Tenderdash);
        if is_stuck {
            for index in &stuck {
                self.stop(*index, false)?;
                self.start(*index)?;
            }
        }
        Ok(is_stuck && !stuck.is_empty())
    }

    /// Whether a node was started and not stopped since.
    pub fn is_running(&self, index: usize) -> bool {
        self.members[index].running.is_some()
    }

    /// The program that runs a node.
    pub fn program(&self, index: usize) -> Program {
        self.members[index].program
    }

    fn ask(&self, index: usize, method: &str, params: &Value) -> Option<Value> {
        let question = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let answer = post(&self.members[index].rpc, &question).ok()?;
        answer.get("result").cloned()
    }

    /// The last height of a node, if it answers.
    pub fn height(&self, index: usize) -> Option<i64> {
        let status = self.ask(index, "status", &json!({}))?;
        let height = status["sync_info"]["latest_block_height"].as_str()?;
        height.parse().ok()
    }

    /// Offers every node a transaction, with a witness if the chain has them.
    fn offer(&self, number: i64) {
        for index in 0..self.members.len() {
            let mut transaction = format!("{index}-{number}=moved").into_bytes();
            let mut witness = Vec::new();
            if self.settings.consensus_version >= WITNESS_VERSION {
                transaction = with_witness(&transaction);
                witness = witness_of(&transaction);
            }
            let params = json!({
                "tx": BASE64_STANDARD.encode(transaction),
                "witness": BASE64_STANDARD.encode(witness),
            });
            // One that does not answer hears of it from the others.
            self.ask(index, "broadcast_tx_async", &params);
        }
    }

    /// Waits until some nodes are at a height.
    pub fn reach(
        &mut self,
        nodes: &[usize],
        height: i64,
        patience: Duration,
    ) -> Result<Duration, String> {
        let start = Instant::now();
        // Nobody takes a transaction before it answers.
        while start.elapsed() < patience && nodes.iter().all(|node| self.height(*node).is_none()) {
            sleep(Duration::from_millis(20));
        }
        self.offer(height);
        for index in nodes {
            while self.height(*index).is_none_or(|reached| reached < height) {
                if let Some(running) = &mut self.members[*index].running {
                    if let Ok(Some(status)) = running.try_wait() {
                        return Err(format!("node {index} ended: {status}"));
                    }
                }
                if start.elapsed() > patience {
                    let heights: Vec<_> = nodes.iter().map(|node| self.height(*node)).collect();
                    return Err(format!("no height {height} in time: {heights:?}"));
                }
                sleep(Duration::from_millis(20));
            }
        }
        Ok(start.elapsed())
    }

    /// Checks that all nodes have the same blocks up to a height. Gives how many of them have
    /// witnesses. A chain that allows them must have some.
    pub fn check_blocks(&self, height: i64) -> Result<usize, String> {
        let mut witnessed = 0;
        for height in 1..=height {
            let params = json!({"height": height.to_string()});
            let blocks: Vec<_> = (0..self.members.len())
                .map(|index| {
                    let answer = self.ask(index, "block", &params)?;
                    let witnesses = answer["block"].get("witness_part_set_header").cloned();
                    Some((answer["block_id"].clone(), witnesses))
                })
                .collect();
            let [Some((_, witnesses)), others @ ..] = &blocks[..] else {
                return Err(format!("node 0 has no block at height {height}"));
            };
            if others.iter().any(|block| *block != blocks[0]) {
                return Err(format!("the blocks at height {height} differ: {blocks:?}"));
            }
            witnessed += usize::from(witnesses.is_some());
        }
        if self.settings.consensus_version >= WITNESS_VERSION && witnessed == 0 {
            return Err("no block has witnesses".to_string());
        }
        Ok(witnessed)
    }

    /// Checks that no validator signed two things for one position, by Tenderdash's logs and what
    /// the engine says it signs. Gives the number of signatures.
    pub fn check_signatures(&self) -> Result<usize, String> {
        let mut count = 0;
        for (index, member) in self.members.iter().enumerate() {
            let mut signed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            let wal = member.home.join("data").join("cs.wal");
            for entry in read_log(&wal).map_err(|error| error.to_string())? {
                let Some(Sum::MsgInfo(info)) = entry.msg.and_then(|message| message.sum) else {
                    continue;
                };
                if !info.peer_id.is_empty() {
                    continue;
                }
                let message = Message::from_proto(&info.msg.unwrap_or_default());
                let found = match message.map_err(|error| error.to_string())? {
                    Some(Message::Proposal(proposal)) => Some((
                        (proposal.height, proposal.round, RecordStep::Proposal),
                        self.quorum.proposal_digest(&proposal),
                    )),
                    Some(Message::Vote(vote)) => {
                        let step = match vote.vote_type {
                            VoteType::Prevote => RecordStep::Prevote,
                            VoteType::Precommit => RecordStep::Precommit,
                        };
                        let digest = self.quorum.vote_digest(&vote);
                        let digest = digest.map_err(|error| error.to_string())?;
                        Some(((vote.height, vote.round, step), digest))
                    }
                    _ => None,
                };
                if let Some(((height, round, step), digest)) = found {
                    let position = Position {
                        height,
                        round,
                        step,
                    };
                    let digests = signed.entry(format!("{position:?}")).or_default();
                    digests.insert(hex::encode(digest));
                }
            }
            let engine = member.home.join("engine.log");
            let engine = match engine.exists() {
                true => fs::read_to_string(&engine).map_err(|error| error.to_string())?,
                false => String::new(),
            };
            for line in engine.lines() {
                let Some((_, rest)) = line.split_once("signing position=") else {
                    continue;
                };
                let (position, digest) = rest.split_once(" digest=").ok_or("an odd line")?;
                let digest = digest.trim().trim_matches('"').to_string();
                signed
                    .entry(position.to_string())
                    .or_default()
                    .insert(digest);
            }
            count += signed.len();
            let twice = signed.iter().find(|(_, digests)| digests.len() > 1);
            if let Some((position, digests)) = twice {
                return Err(format!("node {index} signed {digests:?} at {position}"));
            }
        }
        Ok(count)
    }
}

fn signing_quorum(quorum: &Quorum) -> SigningQuorum {
    SigningQuorum {
        chain_id: "moves".to_string(),
        quorum_type: quorum.set.quorum_type,
        quorum_hash: quorum.set.quorum_hash,
        public_key: Vec::new(),
    }
}

/// The validators and the consensus version as the application's settings have them. It forgets
/// what it was told at the start of the chain.
fn app_chain(quorum: &Quorum, params: &ConsensusParams) -> String {
    let update = quorum.set.to_update();
    let members = update.validator_updates.iter().map(|member| {
        format!(
            "{} = \"{}\"\n",
            hex::encode(&member.pro_tx_hash),
            BASE64_STANDARD.encode(member.encode_to_vec())
        )
    });
    format!(
        "genesis_consensus_params = \"{}\"\nmax_witness_bytes = {}\nwitness_retention = {}\n\
         [validator_update.0]\n{}[threshold_public_key_update]\n0 = \"{}\"\n\
         [quorum_hash_update]\n0 = \"{}\"\n[consensus_version_updates]\n1 = {}\n",
        BASE64_STANDARD.encode(params.to_proto().encode_to_vec()),
        params.max_witness_bytes,
        params.witness_retention,
        members.collect::<String>(),
        BASE64_STANDARD.encode(&quorum.set.threshold_public_key),
        hex::encode(quorum.set.quorum_hash),
        params.consensus_version,
    )
}

/// Starts a node's application, which goes on from what it stored.
fn run_app(program: &Path, member: &Member, chain: &str) -> io::Result<Killed> {
    let home = &member.home;
    let directory = home.join("app");
    fs::create_dir_all(&directory)?;
    let settings = home.join("app.toml");
    let text = format!(
        "chain_id = \"moves\"\nlisten = \"tcp://127.0.0.1:{}\"\nprotocol = \"socket\"\n\
         dir = \"{}\"\npersist_interval = 1\nkey_type = \"bls12381\"\n{chain}",
        member.app_port,
        directory.display()
    );
    fs::write(&settings, text)?;
    let mut command = Command::new(program);
    command.arg(&settings).env("TMHOME", home);
    spawn(&mut command, &home.join("app.log")).map(Killed)
}
