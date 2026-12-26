//! Runs blocks beside the state machine, where blocks are ordered ahead.
//!
//! The state machine never waits for a run: it asks for one, goes on with votes, and hears of the
//! end. What it asks the application about a block after that is answered from here. The
//! application itself knows one block at a time, and may be busy with another one: whoever asks
//! about a block that ran does not wait for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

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
use crate::deaths::Place;

/// Tells a run from outside when it is to end. Clones share it.
#[derive(Debug, Clone)]
pub struct Control(Arc<Signal>);

#[derive(Debug)]
struct Signal {
    made: Instant,
    /// When the run started, in milliseconds after this was made.
    started: AtomicU64,
    is_off: AtomicBool,
    /// When to end with what there is, in milliseconds after the start.
    end: AtomicU64,
    /// When the run looked at this last, in the same way.
    looked: AtomicU64,
    /// Where to note the transaction that runs.
    place: OnceLock<Place>,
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
            made: Instant::now(),
            started: AtomicU64::new(0),
            is_off: AtomicBool::new(false),
            end: AtomicU64::new(u64::MAX),
            looked: AtomicU64::new(0),
            place: OnceLock::new(),
        }))
    }
}

impl Control {
    /// Calls the run off.
    pub fn stop(&self) {
        self.0.is_off.store(true, Ordering::Relaxed);
    }

    /// Whether the run was called off.
    pub fn is_off(&self) -> bool {
        self.0.is_off.load(Ordering::Relaxed)
    }

    /// Has the time of the run count from now on, and its transactions be noted.
    pub(crate) fn start(&self, place: Option<Place>) {
        if let Some(place) = place {
            // A run that starts over has the same transactions.
            let _ = self.0.place.set(place);
        }
        let now = self.0.made.elapsed().as_millis() as u64;
        self.0.started.store(now, Ordering::Relaxed);
    }

    /// Has the run end with what there is this many nanoseconds after its start.
    pub fn finish_at(&self, nanos: i64) {
        let end = nanos.max(0) as u64 / 1_000_000;
        self.0.end.fetch_min(end, Ordering::Relaxed);
    }

    /// How long the run has gone on.
    pub fn elapsed(&self) -> Duration {
        let started = Duration::from_millis(self.0.started.load(Ordering::Relaxed));
        self.0.made.elapsed().saturating_sub(started)
    }

    /// How long ago the run looked at its orders last, which it does before every transaction.
    pub fn silence(&self) -> Duration {
        let looked = Duration::from_millis(self.0.looked.load(Ordering::Relaxed));
        self.elapsed().saturating_sub(looked)
    }

    /// What to do before the transaction with this number.
    pub fn next(&self, index: usize) -> Order {
        let order = self.order();
        if let (Order::GoOn | Order::Finish, Some(place)) = (order, self.0.place.get()) {
            place.turn_to(index);
        }
        order
    }

    /// What to do now.
    pub fn order(&self) -> Order {
        let elapsed = self.elapsed().as_millis() as u64;
        self.0.looked.store(elapsed, Ordering::Relaxed);
        if self.is_off() {
            return Order::Stop;
        }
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
    /// How the result differs from the one that the state machine knows.
    change: Option<String>,
}

/// What is known of the blocks of a height.
#[derive(Default)]
struct Known {
    height: i64,
    ran: BTreeMap<Vec<u8>, Ran>,
    /// The blocks it built whose hashes it has not heard.
    built: Vec<(RequestProcessProposal, ResponseProcessProposal)>,
    /// Whether the state machine asks for runs now. It runs each block itself otherwise, and this
    /// only passes everything on.
    is_beside: bool,
    /// The last height that the application committed since then.
    committed: i64,
    /// The way to the run in progress.
    control: Option<Control>,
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
    current: Current,
}

/// An application that runs blocks beside the state machine. Clones share it.
#[derive(Clone)]
pub struct Runner {
    /// Taken for as long as the application works, and before the other lock.
    held: Arc<Mutex<Held>>,
    known: Arc<Mutex<Known>>,
}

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

/// Says how the present program answers to a block that it answered to before.
fn difference(
    request: &RequestProcessProposal,
    before: &ResponseProcessProposal,
    now: &ResponseProcessProposal,
) -> String {
    format!(
        "the application runs a block of height {} differently than before: status {}, then {}; \
         hash {}, then {}",
        request.height,
        before.status,
        now.status,
        hex::encode(&before.app_hash),
        hex::encode(&now.app_hash),
    )
}

impl Known {
    fn turn_to(&mut self, height: i64) {
        if self.height != height {
            self.height = height;
            self.ran.clear();
            self.built.clear();
        }
    }

    fn keep(&mut self, request: &RequestProcessProposal, response: &ResponseProcessProposal) {
        self.turn_to(request.height);
        let ran = Ran {
            request: request.clone(),
            response: response.clone(),
            extensions: None,
            change: None,
        };
        self.ran.insert(request.hash.clone(), ran);
    }

    fn extensions(&self, hash: &[u8]) -> Option<Vec<ExtendVoteExtension>> {
        self.ran.get(hash)?.extensions.clone()
    }
}

impl Runner {
    /// Takes over an application.
    pub fn new(app: Box<dyn Application>) -> Self {
        Self {
            held: Arc::new(Mutex::new(Held {
                app,
                current: Current::Nothing,
            })),
            known: Arc::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_beside(&self) -> bool {
        self.known().is_beside
    }

    /// Runs what the state machine asked for. Gives nothing when it was called off, or came too
    /// late.
    pub fn run(&self, task: &Task, control: &Control) -> Result<Option<RunResult>, String> {
        let mut held = self.held();
        let height = match task {
            Task::Build { order, .. } => order.height,
            Task::Check(request) => request.height,
        };
        {
            let mut known = self.known();
            if control.is_off() || !known.is_beside || height <= known.committed {
                return Ok(None);
            }
            known.control = Some(control.clone());
        }
        match task {
            Task::Build { order, without } => self.build(&mut held, order, without, control),
            Task::Check(request) => {
                let result = self.check(&mut held, request, control)?;
                Ok(result.map(|_| RunResult::Checked))
            }
        }
    }

    /// Refuses a block without a run.
    pub(crate) fn refuse(&self, request: &RequestProcessProposal) {
        let response = ResponseProcessProposal {
            status: ProposalStatus::Reject.into(),
            app_hash: vec![0; 32],
            ..Default::default()
        };
        self.known().keep(request, &response);
    }

    fn build(
        &self,
        held: &mut Held,
        order: &RequestProcessProposal,
        without: &BTreeSet<usize>,
        control: &Control,
    ) -> Result<Option<RunResult>, String> {
        held.current = Current::Nothing;
        let (response, is_cut) = match held.app.build(order, without, control)? {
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
        let mut known = self.known();
        known.turn_to(order.height);
        // It may have refused this block before, while something kept it from running it.
        known.ran.retain(|_, ran| {
            ran.response.status() == ProposalStatus::Accept || contents(&ran.request) != request
        });
        // An answer from the log can be of a program that had a fault.
        for ran in known.ran.values_mut() {
            if ran.response.app_hash != answer.app_hash && contents(&ran.request) == request {
                ran.change = Some(difference(&ran.request, &ran.response, &answer));
            }
        }
        known.built.push((request.clone(), answer.clone()));
        held.current = Current::Built(Box::new((request, answer)));
        Ok(Some(RunResult::Built { response, is_cut }))
    }

    /// The answer to a block, which runs only the first time.
    fn answer(&self, request: &RequestProcessProposal) -> Result<ResponseProcessProposal, String> {
        let contents = contents(request);
        let response = {
            let mut known = self.known();
            known.turn_to(request.height);
            let built = || {
                let mut built = known.built.iter().rev();
                let built = built.find(|(built, _)| *built == contents);
                built.map(|(_, response)| response.clone())
            };
            // A later build of the same block counts for more than what is known of it.
            let newer = match known.ran.get(&request.hash) {
                Some(ran) if ran.change.is_none() => None,
                _ => built(),
            };
            match known.ran.get_mut(&request.hash) {
                Some(ran) if newer.is_none() => {
                    ran.change = None;
                    return Ok(ran.response.clone());
                }
                _ => newer,
            }
        };
        let mut held = self.held();
        let Some(response) = response else {
            let response = self.check(&mut held, request, &Control::default())?;
            return response.ok_or_else(|| "a run ended that nobody called off".to_string());
        };
        if matches!(&held.current, Current::Built(own) if own.0 == contents) {
            held.app.adopt(request)?;
            held.current = Current::Block(request.hash.clone());
        }
        self.keep(&mut held, request, response)
    }

    /// Runs a block, whether it ran before or not: the state machine asks a second time only when
    /// it does not trust the first.
    fn check(
        &self,
        held: &mut Held,
        request: &RequestProcessProposal,
        control: &Control,
    ) -> Result<Option<ResponseProcessProposal>, String> {
        self.known().ran.remove(&request.hash);
        held.current = Current::Nothing;
        let Some(response) = held.app.check(request, control)? else {
            return Ok(None);
        };
        held.current = Current::Block(request.hash.clone());
        self.keep(held, request, response).map(Some)
    }

    fn keep(
        &self,
        held: &mut Held,
        request: &RequestProcessProposal,
        response: ResponseProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        self.known().keep(request, &response);
        if response.status() == ProposalStatus::Accept && held.has(&request.hash) {
            self.extend(held, &request.hash)?;
        }
        Ok(response)
    }

    /// Has the application know a block again, for a round. The result of the present program
    /// counts: the one from the log can be of a program that had a fault.
    fn recall(&self, held: &mut Held, hash: &[u8], round: i32) -> Result<(), String> {
        let Some(ran) = self.known().ran.get(hash).cloned() else {
            return Ok(());
        };
        let request = RequestProcessProposal {
            round,
            ..ran.request
        };
        if held.has(hash) {
            return held.app.adopt(&request);
        }
        held.current = Current::Nothing;
        let response = held.app.process_proposal(request.clone())?;
        if response.status() == ProposalStatus::Accept {
            held.current = Current::Block(hash.to_vec());
        }
        let known = &ran.response;
        if (response.status, &response.app_hash) != (known.status, &known.app_hash) {
            let change = difference(&request, known, &response);
            let mut known = self.known();
            // What it built before is no newer than that.
            let same = contents(&request);
            known.built.retain(|(built, _)| *built != same);
            known.keep(&request, &response);
            if let Some(ran) = known.ran.get_mut(hash) {
                ran.change = Some(change);
            }
        }
        Ok(())
    }

    /// Refuses to go on with a block that the state machine knows by another result.
    fn ensure_unchanged(&self, hash: &[u8]) -> Result<(), String> {
        let known = self.known();
        match known.ran.get(hash).and_then(|ran| ran.change.clone()) {
            Some(change) => Err(change),
            None => Ok(()),
        }
    }

    /// The extensions that the votes for a block have. They follow from the block, so that they are
    /// the same in every round. A block that the application refuses has none.
    fn extend(
        &self,
        held: &mut Held,
        hash: &[u8],
    ) -> Result<Option<Vec<ExtendVoteExtension>>, String> {
        let Some(ran) = self.known().ran.get(hash).cloned() else {
            return Err("asked to extend a vote for a block that did not run".to_string());
        };
        if let Some(extensions) = ran.extensions {
            return Ok(Some(extensions));
        }
        let (height, round) = (ran.request.height, ran.request.round);
        if !held.has(hash) {
            self.recall(held, hash, round)?;
            if !held.has(hash) {
                return Ok(None);
            }
        }
        let response = held.app.extend_vote(RequestExtendVote {
            hash: hash.to_vec(),
            height,
            round,
        })?;
        if let Some(ran) = self.known().ran.get_mut(hash) {
            ran.extensions = Some(response.vote_extensions.clone());
        }
        Ok(Some(response.vote_extensions))
    }

    /// The extensions of a block that ran, without a wait for the application when they are here.
    fn extensions(&self, hash: &[u8]) -> Result<Option<Vec<ExtendVoteExtension>>, String> {
        let ready = self.known().extensions(hash);
        match ready {
            Some(extensions) => Ok(Some(extensions)),
            None => self.extend(&mut self.held(), hash),
        }
    }
}

impl Held {
    fn has(&self, hash: &[u8]) -> bool {
        matches!(&self.current, Current::Block(current) if current == hash)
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
        match self.is_beside() {
            true => self.answer(&request),
            false => self.held().app.process_proposal(request),
        }
    }

    fn remember(&mut self, request: RequestProcessProposal, response: ResponseProcessProposal) {
        self.known().keep(&request, &response);
    }

    fn run_beside(&mut self, is_beside: bool) {
        let mut held = self.held();
        let mut known = self.known();
        *known = Known {
            is_beside,
            committed: known.committed,
            ..Known::default()
        };
        drop(known);
        held.current = Current::Nothing;
        held.app.run_beside(is_beside);
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        if !self.is_beside() {
            return self.held().app.extend_vote(request);
        }
        let extensions = self.extensions(&request.hash)?;
        self.ensure_unchanged(&request.hash)?;
        let vote_extensions =
            extensions.ok_or_else(|| "asked to extend a vote for a refused block".to_string())?;
        Ok(ResponseExtendVote { vote_extensions })
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        if !self.is_beside() {
            return self.held().app.verify_vote_extension(request);
        }
        // The application knows nothing of a block that it refused.
        let is_known = {
            let known = self.known();
            let ran = known.ran.get(&request.hash);
            ran.is_some_and(|ran| ran.response.status() == ProposalStatus::Accept)
        };
        let is_good = is_known && {
            let own = self.extensions(&request.hash)?;
            let asked = &request.vote_extensions;
            own.is_some_and(|own| {
                own.len() == asked.len() && own.iter().zip(asked).all(|(a, b)| is_same(a, b))
            })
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
        // Whatever still runs is of no use to anybody.
        if let Some(control) = self.known().control.take() {
            control.stop();
        }
        let mut held = self.held();
        if !self.is_beside() {
            return held.app.finalize_block(request);
        }
        let height = request.height;
        self.recall(&mut held, &request.hash, request.round)?;
        self.ensure_unchanged(&request.hash)?;
        let response = held.app.finalize_block(request)?;
        held.current = Current::Nothing;
        let mut known = self.known();
        known.turn_to(0);
        known.committed = height;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// Knows only blocks that it accepted, as Drive does.
    #[derive(Default)]
    struct App {
        rejects: bool,
        /// Whether each run of a block gives another result, and how many ran.
        is_fickle: bool,
        runs: u8,
        accepted: Vec<Vec<u8>>,
        started: Option<std::sync::mpsc::Sender<()>>,
    }

    impl App {
        fn result(&mut self) -> Vec<u8> {
            self.runs += u8::from(self.is_fickle);
            vec![self.runs; usize::from(self.runs)]
        }
    }

    impl Application for App {
        fn info(&mut self) -> Result<AppInfo, String> {
            Ok(AppInfo::default())
        }
        fn init_chain(&mut self, _: RequestInitChain) -> Result<ResponseInitChain, String> {
            Ok(Default::default())
        }
        fn prepare_proposal(
            &mut self,
            _: RequestPrepareProposal,
        ) -> Result<ResponsePrepareProposal, String> {
            Ok(Default::default())
        }
        fn process_proposal(
            &mut self,
            request: RequestProcessProposal,
        ) -> Result<ResponseProcessProposal, String> {
            let status = match self.rejects {
                true => ProposalStatus::Reject,
                false => ProposalStatus::Accept,
            };
            if !self.rejects {
                self.accepted.push(request.hash);
            }
            Ok(ResponseProcessProposal {
                status: status.into(),
                app_hash: self.result(),
                ..Default::default()
            })
        }
        fn build(
            &mut self,
            _: &RequestProcessProposal,
            _: &BTreeSet<usize>,
            control: &Control,
        ) -> Result<Built, String> {
            let Some(started) = &self.started else {
                self.rejects = false;
                return Ok(Built::Block {
                    response: Box::new(ResponsePrepareProposal {
                        app_hash: self.result(),
                        ..Default::default()
                    }),
                    is_cut: false,
                });
            };
            let _ = started.send(());
            while control.order() == Order::GoOn {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(Built::Stopped)
        }
        fn extend_vote(
            &mut self,
            request: RequestExtendVote,
        ) -> Result<ResponseExtendVote, String> {
            match self.accepted.contains(&request.hash) {
                true => Ok(Default::default()),
                false => Err("which this node has not accepted".to_string()),
            }
        }
        fn verify_vote_extension(
            &mut self,
            _: RequestVerifyVoteExtension,
        ) -> Result<ResponseVerifyVoteExtension, String> {
            Ok(Default::default())
        }
        fn finalize_block(
            &mut self,
            _: RequestFinalizeBlock,
        ) -> Result<ResponseFinalizeBlock, String> {
            Ok(Default::default())
        }
    }

    fn block(hash: u8) -> RequestProcessProposal {
        RequestProcessProposal {
            hash: vec![hash; 32],
            height: 5,
            ..Default::default()
        }
    }

    fn vote(hash: u8) -> RequestVerifyVoteExtension {
        RequestVerifyVoteExtension {
            hash: vec![hash; 32],
            height: 5,
            ..Default::default()
        }
    }

    #[test]
    fn should_refuse_votes_for_a_block_that_the_application_refused() {
        let mut runner = Runner::new(Box::new(App {
            rejects: true,
            ..App::default()
        }));
        runner.run_beside(true);
        let control = Control::default();
        let ran = runner.run(&Task::Check(Arc::new(block(1))), &control);
        assert_eq!(ran, Ok(Some(RunResult::Checked)));
        let answer = runner.verify_vote_extension(vote(1));
        assert_eq!(
            answer.map(|answer| answer.status()),
            Ok(VerifyStatus::Reject)
        );
    }

    #[test]
    fn should_accept_a_block_that_it_built_after_the_application_refused_it() {
        let mut runner = Runner::new(Box::new(App {
            rejects: true,
            ..App::default()
        }));
        runner.run_beside(true);
        let control = Control::default();
        let run = |task| runner.run(&task, &control).unwrap();
        run(Task::Check(Arc::new(block(1))));
        let built = run(Task::Build {
            order: Arc::new(block(0)),
            without: BTreeSet::new(),
        });
        assert!(matches!(built, Some(RunResult::Built { .. })));
        let answer = runner.process_proposal(block(1)).unwrap();
        assert_eq!(answer.status(), ProposalStatus::Accept);
    }

    #[test]
    fn should_know_a_block_that_it_accepted_after_it_built_the_same() {
        let mut runner = Runner::new(Box::new(App::default()));
        runner.run_beside(true);
        let control = Control::default();
        let run = |task| runner.run(&task, &control).unwrap();
        run(Task::Check(Arc::new(block(1))));
        run(Task::Build {
            order: Arc::new(block(0)),
            without: BTreeSet::new(),
        });
        let extended = runner.extend_vote(RequestExtendVote {
            hash: vec![1; 32],
            height: 5,
            round: 0,
        });
        assert!(extended.is_ok(), "{extended:?}");
    }

    /// A runner that knows a block from the log, with the result of a program that had a fault.
    fn repaired(rejects: bool) -> Runner {
        let mut runner = Runner::new(Box::new(App {
            rejects,
            ..App::default()
        }));
        runner.run_beside(true);
        let recorded = ResponseProcessProposal {
            status: ProposalStatus::Accept.into(),
            app_hash: vec![9; 32],
            ..Default::default()
        };
        runner.remember(block(1), recorded);
        runner
    }

    #[test]
    fn should_judge_votes_by_the_result_of_the_repaired_program() {
        for (rejects, expected) in [(false, VerifyStatus::Accept), (true, VerifyStatus::Reject)] {
            let mut runner = repaired(rejects);
            for _ in 0..2 {
                let answer = runner.verify_vote_extension(vote(1)).unwrap();
                assert_eq!(answer.status(), expected);
            }
        }
    }

    #[test]
    fn should_take_the_result_of_the_repaired_program_from_its_own_build() {
        let build = Task::Build {
            order: Arc::new(block(0)),
            without: BTreeSet::new(),
        };
        let finalize = RequestFinalizeBlock {
            hash: vec![1; 32],
            height: 5,
            ..Default::default()
        };
        for goes_on in [true, false] {
            let mut runner = repaired(false);
            runner.run(&build, &Control::default()).unwrap();
            if goes_on {
                let error = runner.finalize_block(finalize.clone()).unwrap_err();
                assert!(error.contains("differently than before"), "{error}");
            }
            let answer = runner.process_proposal(block(1)).unwrap();
            assert!(answer.app_hash.is_empty());
            assert!(runner.finalize_block(finalize.clone()).is_ok());
        }
    }

    #[test]
    fn should_not_go_back_to_a_build_after_a_later_run_with_another_result() {
        let mut runner = Runner::new(Box::new(App {
            is_fickle: true,
            ..App::default()
        }));
        runner.run_beside(true);
        let build = Task::Build {
            order: Arc::new(block(0)),
            without: BTreeSet::new(),
        };
        runner.run(&build, &Control::default()).unwrap();
        let mut other = block(3);
        other.txs = vec![vec![1]];
        let other = Task::Check(Arc::new(other));
        runner.run(&other, &Control::default()).unwrap();
        assert_eq!(runner.process_proposal(block(1)).unwrap().app_hash, [1]);
        // A vote makes the block run again.
        runner.verify_vote_extension(vote(1)).unwrap();
        let answer = runner.process_proposal(block(1)).unwrap();
        assert_eq!(answer.app_hash, [3, 3, 3]);
    }

    #[test]
    fn should_not_sign_or_store_a_block_that_the_repaired_program_runs_differently() {
        let extension = RequestExtendVote {
            hash: vec![1; 32],
            height: 5,
            round: 0,
        };
        let finalize = RequestFinalizeBlock {
            hash: vec![1; 32],
            height: 5,
            ..Default::default()
        };
        for asks_first in [false, true] {
            let mut runner = repaired(false);
            if asks_first {
                runner.verify_vote_extension(vote(1)).unwrap();
            }
            for error in [
                runner.extend_vote(extension.clone()).unwrap_err(),
                runner.finalize_block(finalize.clone()).unwrap_err(),
            ] {
                assert!(error.contains("differently than before"), "{error}");
            }
            // The state machine hears of the result of the present program.
            let answer = runner.process_proposal(block(1)).unwrap();
            assert!(answer.app_hash.is_empty());
            assert!(runner.extend_vote(extension.clone()).is_ok());
            assert!(runner.finalize_block(finalize.clone()).is_ok());
        }
    }

    #[test]
    fn should_judge_a_vote_while_another_block_runs() {
        let (started, has_started) = channel();
        let mut runner = Runner::new(Box::new(App {
            started: Some(started),
            ..App::default()
        }));
        runner.run_beside(true);
        let control = Control::default();
        runner
            .run(&Task::Check(Arc::new(block(1))), &control)
            .unwrap();
        let (other, its_control) = (runner.clone(), control.clone());
        let build = std::thread::spawn(move || {
            let task = Task::Build {
                order: Arc::new(block(0)),
                without: BTreeSet::new(),
            };
            other.run(&task, &its_control)
        });
        has_started.recv().unwrap();
        let (done, is_done) = channel();
        let mut asked = runner.clone();
        let vote = std::thread::spawn(move || {
            asked.verify_vote_extension(vote(1)).unwrap();
            let _ = done.send(());
        });
        let in_time = is_done.recv_timeout(Duration::from_secs(3)).is_ok();
        control.stop();
        assert_eq!(build.join().unwrap(), Ok(None));
        vote.join().unwrap();
        assert!(in_time, "the vote waits for the end of the run");
    }

    #[test]
    fn should_count_the_time_of_a_run_from_its_start() {
        let control = Control::default();
        control.finish_at(0);
        assert_eq!(control.order(), Order::Finish);
        let control = Control::default();
        control.finish_at(60 * 1_000_000_000);
        control.finish_at(90 * 1_000_000_000);
        assert_eq!(control.order(), Order::GoOn);
        control.stop();
        assert_eq!(control.order(), Order::Stop);
    }
}
