//! The parts of a simulated node: each can die at any call, and forgets what was not on disk.

use std::collections::BTreeMap;
use std::io;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::{
    ExecTxResult, RequestApplySnapshotChunk, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestOfferSnapshot, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseApplySnapshotChunk, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::{block_seed_sign_item, BlockId, Proposal, Time, Vote, VoteType};
use platform_consensus_node::{
    AppInfo, Application, Batch, Database, LogStore, MemoryDatabase, MemoryLogs, MemoryPool,
    Transactions,
};
use platform_consensus_safety::{
    QuorumSigner, Record, RecordStep, RecordStore, SeedRecord, SignerError, SigningRequest,
};

use super::snapshots::{self, Restoring};
use crate::mutate::Random;
use crate::world::{App, World};

/// What a node says when it dies of the simulation rather than of a fault.
pub const CRASH: &str = "simulated crash";

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Decides at which call a node dies.
#[derive(Clone, Default)]
pub struct Fate(Arc<Mutex<Option<Death>>>);

/// When a node dies.
#[derive(Debug, Clone, Copy)]
pub struct Death {
    /// The calls until then.
    pub calls: u64,
    /// Whether the last call still does its work.
    pub is_late: bool,
}

impl Fate {
    /// Lets the node die, or live on.
    pub fn set(&self, death: Option<Death>) {
        *lock(&self.0) = death;
    }

    /// Runs a call, unless the node dies before or right after it.
    pub(super) fn run<T>(&self, call: impl FnOnce() -> T) -> Result<T, String> {
        let mut death = lock(&self.0);
        let Some(death) = death.as_mut() else {
            return Ok(call());
        };
        let is_dead = death.calls == 0;
        death.calls = death.calls.saturating_sub(1);
        if !is_dead {
            return Ok(call());
        }
        if std::mem::take(&mut death.is_late) {
            call();
        }
        Err(CRASH.to_string())
    }

    fn run_io<T>(&self, call: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.run(call).map_err(io::Error::other)?
    }
}

/// What survives a crash of a node.
#[derive(Clone, Default)]
pub struct Disk {
    pub database: Arc<MemoryDatabase>,
    pub logs: MemoryLogs,
    pub record: Arc<Mutex<Option<Record>>>,
    pub app: Arc<Mutex<AppDisk>>,
    /// The record of the seeds it signed.
    pub seeds: Arc<Mutex<Option<SeedRecord>>>,
}

/// What the application committed.
#[derive(Debug, Clone, Default)]
pub struct AppDisk {
    pub height: i64,
    pub app_hash: Vec<u8>,
    /// Whether it needs the seed of its last block.
    pub needs_seed: bool,
    /// The state after each height that it committed or restored, and whether that needs the seed.
    pub past: Vec<(i64, Vec<u8>, bool)>,
    /// The snapshot that it restores.
    pub restoring: Option<Restoring>,
}

impl AppDisk {
    pub(super) fn commit(&mut self, height: i64, app_hash: Vec<u8>, needs_seed: bool) {
        self.past.push((height, app_hash.clone(), needs_seed));
        self.height = height;
        self.app_hash = app_hash;
        self.needs_seed = needs_seed;
    }
}

impl Disk {
    /// Forgets all that was not synced.
    pub fn lose_all(&self) {
        self.database.crash(0);
        self.logs.crash(0);
    }

    /// Forgets some of what was not synced.
    pub fn crash(&self, random: &mut Random) {
        self.database
            .crash(random.below(self.database.unsynced() + 1));
        self.logs.crash(random.below(self.logs.unsynced() + 1));
    }
}

#[derive(Clone)]
pub(super) struct Disks {
    pub(super) disk: Disk,
    pub(super) fate: Fate,
}

impl Database for Disks {
    fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        self.disk.database.get(key)
    }

    fn write(&self, batch: Batch, sync: bool) -> io::Result<()> {
        self.fate.run_io(|| self.disk.database.write(batch, sync))
    }

    fn scan(&self, from: &[u8], to: &[u8], limit: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.disk.database.scan(from, to, limit)
    }

    fn scan_back(
        &self,
        from: &[u8],
        to: &[u8],
        limit: usize,
    ) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.disk.database.scan_back(from, to, limit)
    }
}

impl LogStore for Disks {
    fn read(&mut self, height: i64) -> io::Result<Option<Vec<u8>>> {
        self.disk.logs.read(height)
    }

    fn create(&mut self, height: i64) -> io::Result<()> {
        self.fate.run_io(|| self.disk.logs.create(height))
    }

    fn resume(&mut self, height: i64, length: usize) -> io::Result<()> {
        self.fate.run_io(|| self.disk.logs.resume(height, length))
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.fate.run_io(|| self.disk.logs.append(bytes))
    }

    fn sync(&mut self) -> io::Result<()> {
        self.fate.run_io(|| self.disk.logs.sync())
    }

    fn remove_below(&mut self, height: i64) -> io::Result<()> {
        self.fate.run_io(|| self.disk.logs.remove_below(height))
    }
}

impl RecordStore for Disks {
    fn load(&mut self) -> io::Result<Option<Record>> {
        Ok(lock(&self.disk.record).clone())
    }

    fn save(&mut self, record: &Record) -> io::Result<()> {
        self.fate.run_io(|| {
            *lock(&self.disk.record) = Some(record.clone());
            Ok(())
        })
    }

    fn clear(&mut self) -> io::Result<()> {
        self.fate.run_io(|| {
            *lock(&self.disk.record) = None;
            Ok(())
        })
    }

    fn load_seeds(&mut self) -> io::Result<Option<SeedRecord>> {
        Ok(lock(&self.disk.seeds).clone())
    }

    fn save_seeds(&mut self, record: &SeedRecord) -> io::Result<()> {
        self.fate.run_io(|| {
            *lock(&self.disk.seeds) = Some(record.clone());
            Ok(())
        })
    }
}

/// Transactions that the network adds to from outside.
#[derive(Clone, Default)]
pub struct SharedPool(pub Arc<Mutex<MemoryPool>>);

impl Transactions for SharedPool {
    fn take(&mut self, max_bytes: i64, max_gas: i64, max_witness_bytes: i64) -> Vec<Witnessed> {
        lock(&self.0).take(max_bytes, max_gas, max_witness_bytes)
    }

    fn remove(&mut self, transaction: &[u8]) {
        lock(&self.0).remove(transaction);
    }

    fn decided(&mut self, height: i64, transactions: &[Vec<u8>], results: &[ExecTxResult]) {
        lock(&self.0).decided(height, transactions, results);
    }
}

/// A signature a validator gave.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Given {
    pub member: [u8; 32],
    pub request: [u8; 32],
    /// The step its record was at. Votes of both types share a request ID.
    pub step: Option<RecordStep>,
    pub message: [u8; 32],
}

/// Every signature the validators gave.
pub type Signed = Arc<Mutex<Vec<Given>>>;

/// Checks that no validator signed two votes of one type, or two proposals, in one round. What
/// else they sign may differ: heartbeats have a time, and a vote can have several extensions.
pub(super) fn check_signatures(
    signed: &[Given],
    heights: RangeInclusive<i64>,
    last_round: i32,
) -> Result<(), String> {
    let mut requests = BTreeMap::new();
    for height in heights {
        let seed = block_seed_sign_item("", height, &[0; 32]);
        requests.insert(seed.request_id, (height, 0));
        for round in 0..=last_round {
            let vote = Vote {
                vote_type: VoteType::Prevote,
                height,
                round,
                block_id: BlockId::default(),
                pro_tx_hash: [0; 32],
                index: 0,
                signature: Vec::new(),
                extensions: Vec::new(),
            };
            let item = vote.sign_item("");
            requests.insert(item.request_id, (height, round));
            let proposal = Proposal {
                height,
                round,
                pol_round: -1,
                block_id: BlockId::default(),
                witnesses: None,
                timestamp: Time::default(),
                signature: Vec::new(),
                core_chain_locked_height: 0,
                core_chain_lock_update: None,
            };
            requests.insert(proposal.sign_item("").request_id, (height, round));
        }
    }
    let mut messages = BTreeMap::new();
    for given in signed {
        let Some((height, round)) = requests.get(&given.request) else {
            continue;
        };
        let first = messages
            .entry((given.member, given.request, given.step))
            .or_insert(given.message);
        if *first != given.message {
            let step = given.step;
            return Err(format!(
                "a validator signed twice at {height}/{round}/{step:?}"
            ));
        }
    }
    Ok(())
}

/// A power cut when a validator asks for a signature: the record is on the disk by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// What the signature is for.
    pub step: RecordStep,
    /// Whether the signature gets out before.
    pub is_late: bool,
    /// How often the signer gives nothing after the restart.
    pub silence: usize,
}

/// The next power cut of a node, and what is left of the silence after the last one.
#[derive(Debug, Default)]
pub(super) struct Power {
    pub(super) next: Option<Cut>,
    pub(super) silence: usize,
    /// How many cuts there were.
    pub(super) cuts: usize,
}

/// Signs whatever it is asked to, as Dash Core does.
#[derive(Clone)]
pub(super) struct Signer {
    pub(super) world: Arc<Mutex<World>>,
    pub(super) member: [u8; 32],
    pub(super) signed: Signed,
    pub(super) record: Arc<Mutex<Option<Record>>>,
    pub(super) fate: Fate,
    pub(super) power: Arc<Mutex<Power>>,
    /// Whether Dash Core is gone.
    pub(super) is_dark: Arc<AtomicBool>,
}

impl Signer {
    /// Whether the power goes before the signature gets out, or the signer is silent.
    fn is_off(&self) -> bool {
        let mut power = lock(&self.power);
        if power.silence > 0 {
            power.silence -= 1;
            return true;
        }
        let step = lock(&self.record)
            .as_ref()
            .map(|record| record.position.step);
        let Some(cut) = power.next.take_if(|cut| Some(cut.step) == step) else {
            return false;
        };
        power.silence = cut.silence;
        power.cuts += 1;
        // Nothing that the node does after this reaches the disk.
        self.fate.set(Some(Death {
            calls: u64::from(cut.is_late),
            is_late: false,
        }));
        !cut.is_late
    }
}

impl QuorumSigner for Signer {
    fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
        let failed = |reason: &str| SignerError::Failed(reason.to_string());
        if self.is_dark.load(Relaxed) || self.is_off() {
            return Err(failed("no answer"));
        }
        let signature = self.fate.run(|| {
            let item = request.item();
            lock(&self.signed).push(Given {
                member: self.member,
                request: item.request_id,
                step: lock(&self.record)
                    .as_ref()
                    .map(|record| record.position.step),
                message: item.message_hash,
            });
            let world = lock(&self.world);
            let quorum = world.quorum_with(request.quorum_hash())?;
            quorum.sign(&self.member, item)
        });
        // A signer that dies takes nothing with it: the node only gets no signature.
        signature
            .map_err(|reason| failed(&reason))?
            .ok_or_else(|| failed("not a member"))
    }
}

/// The height and hash of every block a node committed.
pub type Committed = Arc<Mutex<Vec<(i64, Vec<u8>)>>>;

/// The application of a node. Like Drive, it knows a proposal only while it runs, and needs that
/// to extend, verify and commit.
pub(super) struct SimulatedApp {
    pub(super) app: App,
    pub(super) world: Arc<Mutex<World>>,
    pub(super) disk: Arc<Mutex<AppDisk>>,
    pub(super) fate: Fate,
    pub(super) life: u64,
    /// The blocks that nodes committed, with their hashes.
    pub(super) committed: Committed,
    pub(super) ran: Option<(RequestProcessProposal, ResponseProcessProposal)>,
}

impl SimulatedApp {
    fn knows(&self, height: i64, round: i32, hash: &[u8]) -> bool {
        self.ran.as_ref().is_some_and(|(ran, _)| {
            (ran.height, ran.round, ran.hash.as_slice()) == (height, round, hash)
        })
    }
}

impl Application for SimulatedApp {
    fn info(&mut self) -> Result<AppInfo, String> {
        let disk = lock(&self.disk);
        Ok(AppInfo {
            height: disk.height,
            app_hash: disk.app_hash.clone(),
            app_version: 7,
            seed_required: disk.needs_seed,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        self.fate.run(|| ResponseInitChain {
            app_hash: vec![5; 32],
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        self.fate
            .run(|| self.app.prepare(&mut lock(&self.world), &request))?
            .map_err(|error| error.to_string())
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let committed = lock(&self.disk).height;
        if committed > 0 && request.height != committed + 1 {
            return Err(format!("asked for {} after {committed}", request.height));
        }
        let mut response = self
            .fate
            .run(|| self.app.process(&mut lock(&self.world), &request))?
            .map_err(|error| error.to_string())?;
        // What a result says besides is up to each node, and to each of its lives.
        for result in &mut response.tx_results {
            result.info = format!("life {}", self.life);
        }
        let is_good = response.status() == ProposalStatus::Accept;
        self.ran = is_good.then(|| (request, response.clone()));
        Ok(response)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        if !self.knows(request.height, request.round, &request.hash) {
            return Err("asked to extend a vote for a proposal it does not know".to_string());
        }
        self.fate.run(|| self.app.extend(&request))
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        if !self.knows(request.height, request.round, &request.hash) {
            return Ok(ResponseVerifyVoteExtension {
                status: VerifyStatus::Reject.into(),
            });
        }
        self.fate.run(|| self.app.verify(&request))
    }

    fn offer_snapshot(
        &mut self,
        request: RequestOfferSnapshot,
    ) -> Result<ResponseOfferSnapshot, String> {
        self.fate
            .run(|| snapshots::offer(&mut lock(&self.disk), &request))
    }

    fn apply_snapshot_chunk(
        &mut self,
        request: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        self.fate
            .run(|| snapshots::apply(&mut lock(&self.disk), &request))
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        let Some((ran, response)) = self.ran.clone() else {
            return Err("asked to commit a proposal it does not know".to_string());
        };
        if !self.knows(request.height, request.round, &request.hash) {
            return Err("asked to commit another proposal than it ran".to_string());
        }
        self.fate.run(|| {
            lock(&self.committed).push((ran.height, ran.hash));
            let mut disk = lock(&self.disk);
            disk.commit(ran.height, response.app_hash, response.seed_required);
            drop(disk);
            self.app.finalize(&request)
        })
    }
}
