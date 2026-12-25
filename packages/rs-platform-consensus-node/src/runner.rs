//! Runs blocks beside the state machine, where blocks are ordered ahead.
//!
//! The state machine never waits for a run: it asks for one, goes on with votes, and hears of the
//! end. What it asks the application about a block after that is answered from here. The
//! application itself knows one block at a time, and may be busy with another one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use platform_consensus::machine::{RunResult, Task};
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    ExtendVoteExtension, RequestApplySnapshotChunk, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestOfferSnapshot, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseApplySnapshotChunk, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension, ValidatorSetUpdate,
};

use crate::app::{AppInfo, Application, Built};

/// Tells a run from outside when it is to end. Clones share it.
#[derive(Debug, Clone)]
pub struct Control(Arc<Signal>);

#[derive(Debug)]
struct Signal {
    started: Instant,
    is_off: AtomicBool,
    /// When to end with what there is, in milliseconds after the start.
    end: AtomicU64,
}

/// What a run has to do before its next transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// Go on.
    GoOn,
    /// End, with the transactions that are done.
    Finish,
    /// End without a result.
    Stop,
}

impl Default for Control {
    fn default() -> Self {
        Self(Arc::new(Signal {
            started: Instant::now(),
            is_off: AtomicBool::new(false),
            end: AtomicU64::new(u64::MAX),
        }))
    }
}

impl Control {
    /// Calls the run off.
    pub fn stop(&self) {
        self.0.is_off.store(true, Ordering::Relaxed);
    }

    /// Has the run end with what there is after this many nanoseconds.
    pub fn finish_within(&self, nanos: i64) {
        let end = self.0.started.elapsed().as_millis() as u64 + nanos.max(0) as u64 / 1_000_000;
        self.0.end.fetch_min(end, Ordering::Relaxed);
    }

    /// What to do now.
    pub fn order(&self) -> Order {
        if self.0.is_off.load(Ordering::Relaxed) {
            return Order::Stop;
        }
        let elapsed = self.0.started.elapsed().as_millis() as u64;
        match elapsed >= self.0.end.load(Ordering::Relaxed) {
            true => Order::Finish,
            false => Order::GoOn,
        }
    }
}

/// A block that ran, with everything the application says of it.
#[derive(Clone)]
struct Ran {
    request: RequestProcessProposal,
    response: ResponseProcessProposal,
    extensions: Option<Vec<ExtendVoteExtension>>,
}

/// What the application knows at the moment.
#[derive(Default)]
enum Current {
    /// Nothing that counts.
    #[default]
    Nothing,
    /// A block it built, whose hash it has not heard.
    Built(Box<(RequestProcessProposal, ResponseProcessProposal)>),
    /// The block with this hash.
    Block(Vec<u8>),
}

struct Held {
    app: Box<dyn Application>,
    height: i64,
    ran: BTreeMap<Vec<u8>, Ran>,
    /// The blocks it built whose hashes it has not heard.
    built: Vec<(RequestProcessProposal, ResponseProcessProposal)>,
    current: Current,
    /// Whether the state machine asks for runs now. It runs each block itself otherwise, and this
    /// only passes everything on.
    is_beside: bool,
}

/// An application that runs blocks beside the state machine. Clones share it.
#[derive(Clone)]
pub struct Runner(Arc<Mutex<Held>>);

/// A block as far as its run depends on it.
fn contents(request: &RequestProcessProposal) -> RequestProcessProposal {
    RequestProcessProposal {
        hash: Vec::new(),
        round: 0,
        next_validators_hash: Vec::new(),
        witnesses: Vec::new(),
        witnesses_omitted: false,
        witness_part_set_header: None,
        ..request.clone()
    }
}

fn is_same(one: &ExtendVoteExtension, other: &ExtendVoteExtension) -> bool {
    let id =
        |extension: &ExtendVoteExtension| extension.sign_request_id.clone().unwrap_or_default();
    (one.r#type, &one.extension, id(one)) == (other.r#type, &other.extension, id(other))
}

fn accepted(response: &ResponsePrepareProposal) -> ResponseProcessProposal {
    ResponseProcessProposal {
        status: ProposalStatus::Accept.into(),
        app_hash: response.app_hash.clone(),
        tx_results: response.tx_results.clone(),
        consensus_param_updates: response.consensus_param_updates.clone(),
        validator_set_update: response.validator_set_update.clone(),
        events: Vec::new(),
        seed_required: response.seed_required,
        announcement: response.announcement.clone(),
    }
}

impl Runner {
    /// Takes over an application.
    pub fn new(app: Box<dyn Application>) -> Self {
        Self(Arc::new(Mutex::new(Held {
            app,
            height: 0,
            ran: BTreeMap::new(),
            built: Vec::new(),
            current: Current::Nothing,
            is_beside: false,
        })))
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs what the state machine asked for. Gives nothing when it was called off.
    pub fn run(&self, task: &Task, control: &Control) -> Result<Option<RunResult>, String> {
        let mut held = self.held();
        match task {
            Task::Build { order, without } => held.build(order, without, control),
            Task::Check(request) => {
                held.check(request)?;
                Ok(Some(RunResult::Checked))
            }
        }
    }
}

impl Held {
    fn turn_to(&mut self, height: i64) {
        if self.height != height {
            self.height = height;
            self.ran.clear();
            self.built.clear();
        }
    }

    fn build(
        &mut self,
        order: &RequestProcessProposal,
        without: &BTreeSet<usize>,
        control: &Control,
    ) -> Result<Option<RunResult>, String> {
        self.turn_to(order.height);
        self.current = Current::Nothing;
        let (response, is_cut) = match self.app.build(order, without, control)? {
            Built::Block { response, is_cut } => (response, is_cut),
            Built::Failed { at } => return Ok(Some(RunResult::Failed { at })),
            Built::Stopped => return Ok(None),
        };
        let kept = response
            .tx_records
            .iter()
            .filter(|record| matches!(record.action(), TxAction::Unmodified | TxAction::Added));
        let request = RequestProcessProposal {
            txs: kept.map(|record| record.tx.clone()).collect(),
            ..contents(order)
        };
        let answer = accepted(&response);
        self.built.push((request.clone(), answer.clone()));
        self.current = Current::Built(Box::new((request, answer)));
        Ok(Some(RunResult::Built { response, is_cut }))
    }

    /// The answer to a block, which runs only the first time.
    fn run(&mut self, request: &RequestProcessProposal) -> Result<ResponseProcessProposal, String> {
        self.turn_to(request.height);
        if let Some(ran) = self.ran.get(&request.hash) {
            return Ok(ran.response.clone());
        }
        let contents = contents(request);
        let built = self.built.iter().find(|(built, _)| *built == contents);
        let response = match built.cloned() {
            Some((_, response)) => {
                if matches!(&self.current, Current::Built(own) if own.0 == contents) {
                    self.app.adopt(request)?;
                    self.current = Current::Block(request.hash.clone());
                }
                response
            }
            None => return self.check(request),
        };
        self.keep(request, response)
    }

    /// Runs a block, whether it ran before or not: the state machine asks a second time only when
    /// it does not trust the first.
    fn check(
        &mut self,
        request: &RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        self.turn_to(request.height);
        self.ran.remove(&request.hash);
        self.current = Current::Nothing;
        let response = self.app.process_proposal(request.clone())?;
        self.current = Current::Block(request.hash.clone());
        self.keep(request, response)
    }

    fn keep(
        &mut self,
        request: &RequestProcessProposal,
        response: ResponseProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let is_good = response.status() == ProposalStatus::Accept;
        let ran = Ran {
            request: request.clone(),
            response: response.clone(),
            extensions: None,
        };
        self.ran.insert(request.hash.clone(), ran);
        if is_good && self.is_current(&request.hash) {
            self.extend(&request.hash)?;
        }
        Ok(response)
    }

    fn is_current(&self, hash: &[u8]) -> bool {
        matches!(&self.current, Current::Block(current) if current == hash)
    }

    /// Has the application know a block again, for a round.
    fn recall(&mut self, hash: &[u8], round: i32) -> Result<bool, String> {
        let Some(ran) = self.ran.get(hash) else {
            return Ok(false);
        };
        let request = RequestProcessProposal {
            round,
            ..ran.request.clone()
        };
        if self.is_current(hash) {
            self.app.adopt(&request)?;
            return Ok(true);
        }
        let known = ran.response.clone();
        self.current = Current::Nothing;
        let response = self.app.process_proposal(request)?;
        if (response.status, &response.app_hash) != (known.status, &known.app_hash) {
            return Err("the application runs a block differently than before".to_string());
        }
        self.current = Current::Block(hash.to_vec());
        Ok(true)
    }

    /// The extensions that the votes for a block have. They follow from the block, so that they are
    /// the same in every round.
    fn extend(&mut self, hash: &[u8]) -> Result<Vec<ExtendVoteExtension>, String> {
        let Some(ran) = self.ran.get(hash) else {
            return Err("asked to extend a vote for a block that did not run".to_string());
        };
        if let Some(extensions) = &ran.extensions {
            return Ok(extensions.clone());
        }
        let (height, round) = (ran.request.height, ran.request.round);
        if !self.is_current(hash) {
            self.recall(hash, round)?;
        }
        let response = self.app.extend_vote(RequestExtendVote {
            hash: hash.to_vec(),
            height,
            round,
        })?;
        if let Some(ran) = self.ran.get_mut(hash) {
            ran.extensions = Some(response.vote_extensions.clone());
        }
        Ok(response.vote_extensions)
    }
}

impl Application for Runner {
    fn info(&mut self) -> Result<AppInfo, String> {
        self.held().app.info()
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        self.held().app.init_chain(request)
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let mut held = self.held();
        held.current = Current::Nothing;
        held.app.prepare_proposal(request)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let mut held = self.held();
        match held.is_beside {
            true => held.run(&request),
            false => held.app.process_proposal(request),
        }
    }

    fn remember(&mut self, request: RequestProcessProposal, response: ResponseProcessProposal) {
        let mut held = self.held();
        held.turn_to(request.height);
        let ran = Ran {
            request: request.clone(),
            response,
            extensions: None,
        };
        held.ran.insert(request.hash, ran);
    }

    fn run_beside(&mut self, is_beside: bool) {
        let mut held = self.held();
        held.is_beside = is_beside;
        held.turn_to(0);
        held.current = Current::Nothing;
        held.app.run_beside(is_beside);
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        let mut held = self.held();
        if !held.is_beside {
            return held.app.extend_vote(request);
        }
        let vote_extensions = held.extend(&request.hash)?;
        Ok(ResponseExtendVote { vote_extensions })
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        let mut held = self.held();
        if !held.is_beside {
            return held.app.verify_vote_extension(request);
        }
        let is_known = held.ran.contains_key(&request.hash);
        let is_good = is_known && {
            let own = held.extend(&request.hash)?;
            let asked = &request.vote_extensions;
            own.len() == asked.len() && own.iter().zip(asked).all(|(a, b)| is_same(a, b))
        };
        let status = match is_good {
            true => VerifyStatus::Accept,
            false => VerifyStatus::Reject,
        };
        Ok(ResponseVerifyVoteExtension {
            status: status.into(),
        })
    }

    fn validators(&mut self) -> Result<Option<ValidatorSetUpdate>, String> {
        self.held().app.validators()
    }

    fn offer_snapshot(
        &mut self,
        request: RequestOfferSnapshot,
    ) -> Result<ResponseOfferSnapshot, String> {
        self.held().app.offer_snapshot(request)
    }

    fn apply_snapshot_chunk(
        &mut self,
        request: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        self.held().app.apply_snapshot_chunk(request)
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        let mut held = self.held();
        if !held.is_beside {
            return held.app.finalize_block(request);
        }
        held.recall(&request.hash, request.round)?;
        let response = held.app.finalize_block(request)?;
        held.current = Current::Nothing;
        held.turn_to(0);
        Ok(response)
    }
}
