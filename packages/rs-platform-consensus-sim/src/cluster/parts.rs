//! The parts of a simulated node: each can die at any call, and forgets what was not on disk.

use std::collections::BTreeMap;
use std::io;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::Duration;

use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::{
    ExecTxResult, RequestApplySnapshotChunk, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestOfferSnapshot, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseApplySnapshotChunk, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension, ValidatorSetUpdate,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus::{BlockId, Proposal, Time, Vote, VoteType, ORDER_SUFFIX};
use platform_consensus_node::{
    AppInfo, Application, Batch, Database, LogStore, MemoryDatabase, MemoryLogs, MemoryPool,
    Transactions, LAG,
};
use platform_consensus_safety::{
    QuorumSigner, Record, RecordStep, RecordStore, SignerError, SigningRequest,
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
    fn run<T>(&self, call: impl FnOnce() -> T) -> Result<T, String> {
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
    /// The completed blocks and the record of what was signed for them, when blocks are ordered
    /// before they run.
    pub completed: Arc<MemoryDatabase>,
    pub completed_record: Arc<Mutex<Option<Record>>>,
}

/// What the application committed.
#[derive(Debug, Clone, Default)]
pub struct AppDisk {
    pub height: i64,
    pub app_hash: Vec<u8>,
    /// The state after each height that it committed or restored.
    pub past: Vec<(i64, Vec<u8>)>,
    /// The changes of the validators that it announced, by the height that did.
    pub announced: BTreeMap<i64, ValidatorSetUpdate>,
    /// The snapshot that it restores.
    pub restoring: Option<Restoring>,
}

impl AppDisk {
    pub(super) fn commit(&mut self, height: i64, app_hash: Vec<u8>) {
        self.past.push((height, app_hash.clone()));
        self.height = height;
        self.app_hash = app_hash;
    }
}

impl Disk {
    /// The part with the completed blocks, as a disk of its own.
    pub(super) fn of_completed(&self) -> Self {
        Self {
            database: self.completed.clone(),
            record: self.completed_record.clone(),
            ..self.clone()
        }
    }

    /// Forgets some of what was not synced.
    pub fn crash(&self, random: &mut Random) {
        self.database
            .crash(random.below(self.database.unsynced() + 1));
        self.logs.crash(random.below(self.logs.unsynced() + 1));
    }
}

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
            for chain in ["", ORDER_SUFFIX] {
                requests.insert(vote.sign_item(chain).request_id, (height, round));
            }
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

/// Signs whatever it is asked to, as Dash Core does.
pub(super) struct Signer {
    pub(super) world: Arc<Mutex<World>>,
    pub(super) member: [u8; 32],
    pub(super) signed: Signed,
    pub(super) record: Arc<Mutex<Option<Record>>>,
    pub(super) fate: Fate,
}

impl QuorumSigner for Signer {
    fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
        let failed = |reason: &str| SignerError::Failed(reason.to_string());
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
    pub(super) ran: Option<(i64, i32, Vec<u8>, Vec<u8>)>,
    /// How long it takes to run an order.
    pub(super) work: Duration,
    /// Whether it announces a change of the validators before its answers hold it, and the one that
    /// the block it ran last announces.
    pub(super) announces: bool,
    pub(super) announced: Option<ValidatorSetUpdate>,
}

impl SimulatedApp {
    /// Holds a change of the validators back that this height announces, and gives the one that is
    /// due.
    fn hold_back(
        &self,
        height: i64,
        change: &mut Option<ValidatorSetUpdate>,
    ) -> Option<ValidatorSetUpdate> {
        if !self.announces {
            return None;
        }
        let due = lock(&self.disk).announced.get(&(height - LAG)).cloned();
        std::mem::replace(change, due)
    }

    fn knows(&self, height: i64, round: i32, hash: &[u8]) -> bool {
        self.ran
            .as_ref()
            .is_some_and(|(h, r, block, _)| (*h, *r, block.as_slice()) == (height, round, hash))
    }
}

impl Application for SimulatedApp {
    fn info(&mut self) -> Result<AppInfo, String> {
        let disk = lock(&self.disk);
        Ok(AppInfo {
            height: disk.height,
            app_hash: disk.app_hash.clone(),
            app_version: 7,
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

    fn complete_order(
        &mut self,
        request: RequestPrepareProposal,
        core_chain_lock: Option<CoreChainLock>,
    ) -> Result<ResponsePrepareProposal, String> {
        sleep(self.work);
        let height = request.height;
        let mut response = self.prepare_proposal(request)?;
        self.hold_back(height, &mut response.validator_set_update);
        response.core_chain_lock_update = core_chain_lock;
        Ok(response)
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
        self.announced = self.hold_back(request.height, &mut response.validator_set_update);
        // What a result says besides is up to each node, and to each of its lives.
        for result in &mut response.tx_results {
            result.info = format!("life {}", self.life);
        }
        self.ran = (response.status() == ProposalStatus::Accept).then(|| {
            (
                request.height,
                request.round,
                request.hash.clone(),
                response.app_hash.clone(),
            )
        });
        Ok(response)
    }

    fn announced_validators(
        &mut self,
        height: i64,
        now: Option<ValidatorSetUpdate>,
    ) -> Result<Option<ValidatorSetUpdate>, String> {
        match self.announces {
            true => Ok(lock(&self.disk).announced.get(&height).cloned()),
            false => Ok(now),
        }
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
        let Some((height, round, hash, app_hash)) = self.ran.clone() else {
            return Err("asked to commit a proposal it does not know".to_string());
        };
        if (height, round, &hash) != (request.height, request.round, &request.hash) {
            return Err("asked to commit another proposal than it ran".to_string());
        }
        self.fate.run(|| {
            lock(&self.committed).push((height, hash));
            let mut disk = lock(&self.disk);
            disk.commit(height, app_hash);
            if let Some(change) = self.announced.take() {
                disk.announced.insert(height, change);
            }
            self.app.finalize(&request)
        })
    }
}
