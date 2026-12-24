//! Lets validators vote on the order of the next blocks while the application runs the last one.
//!
//! There are two chains. The blocks of the first one, the orders, are what the state machine
//! decides: they hold transactions that nobody ran yet. A thread of its own runs each of them after
//! it is decided and builds the block that everybody outside sees, as the proposer of an ordinary
//! chain does: with the application's hash and the results in its own header, and without the
//! transactions that nobody pays for. The quorum signs that block as it signs any other, see
//! [`Completions`], and the application commits it only then.
//!
//! An order names the completed block two heights below and holds the commit for it, so the orders
//! are never further ahead than that. The store of the orders is the queue: a decided order is on
//! disk before the state machine goes on, and whatever the application did not commit runs again.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use platform_consensus::machine::SignRequest;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    CommitInfo, ExecTxResult, RequestExtendVote, RequestFinalizeBlock, RequestInitChain,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, TxRecord, ValidatorSetUpdate,
};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::version::Consensus;
use platform_consensus::{
    digest, is_envelope, Block, BlockId, ChainState, Changes, Commit, PartSet, SignatureScheme,
    Vote, VoteType, Witnesses, ORDER_SUFFIX,
};
use platform_consensus_safety::Quorum;
use prost::Message;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::app::{AppInfo, Application, Genesis};
use crate::completion::{Completions, Waited, COMPLETION_ROUND, KEPT};
use crate::host::Validator;
use crate::recovery::{run, synchronize, LastAnswer, Stored};
use crate::store::Store;

/// How many heights the orders are ahead of the last completed block they name.
pub const LAG: i64 = 2;
/// The first byte of the entry in an order that holds the commit of a completed block. No state
/// transition starts with it.
const CARRIER: u8 = 0xfe;
/// The version of the block protocol.
const BLOCK_PROTOCOL: u64 = 14;
const STACK_SIZE: usize = 8 << 20;

/// How long to wait before a signer that failed is asked again.
const SIGN_AGAIN: Duration = Duration::from_secs(1);

/// What a node asks Dash Core on its own account while it orders blocks.
pub trait ChainLocks: Send {
    /// The newest chain lock that Dash Core has.
    fn newest(&mut self) -> Option<pb::CoreChainLock>;
    /// Whether Dash Core has the block of a chain lock, and finds the lock good.
    fn has(&mut self, lock: &pb::CoreChainLock) -> bool;
}

/// What interleaving needs besides what a node has anyway.
pub struct InterleavedParts {
    /// The application.
    pub app: Box<dyn Application>,
    /// Dash Core for the state machine and for the thread that runs blocks, for an application that
    /// follows it.
    pub chain_locks: Option<(Box<dyn ChainLocks>, Box<dyn ChainLocks>)>,
    /// How the chain starts, by the name that clients know it by.
    pub genesis: Genesis,
    /// The orders, which the state machine writes.
    pub orders: Store,
    /// The completed blocks. This is the chain that clients see.
    pub completed: Store,
    /// The votes that complete blocks.
    pub completions: Completions,
    /// The validator, with a signing record for completed blocks alone.
    pub validator: Option<Validator>,
    /// How long to wait before a block runs, and again before this node signs it. For tests of
    /// crashes at those points.
    pub pause: Duration,
    /// The signature scheme.
    pub bls: Arc<dyn SignatureScheme>,
}

/// A completed block, as far as later orders depend on it.
#[derive(Clone)]
struct Finished {
    block_id: BlockId,
    commit: Commit,
    params: Option<pb::ConsensusParams>,
    /// The change of the validators for the order after the next one that names this block.
    validators: Option<ValidatorSetUpdate>,
    app_version: u64,
}

/// Where the two chains are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The last order that was decided.
    pub ordered: i64,
    /// The last block that the application committed.
    pub completed: i64,
    /// How many orders were decided while the application ran an earlier one.
    pub overlaps: u64,
    /// How many transactions the last run left out, because nobody pays for them or the
    /// application cannot run them.
    pub left_out: u64,
    /// Why no more blocks are completed.
    pub failure: Option<String>,
}

#[derive(Default)]
struct State {
    progress: Progress,
    finished: std::collections::BTreeMap<i64, Finished>,
    is_running: bool,
    is_closed: bool,
    completed: watch::Sender<i64>,
}

/// What the thread that runs blocks and the state machine tell each other.
#[derive(Clone, Default)]
pub struct Line(Arc<(Mutex<State>, Condvar)>);

impl Line {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let (state, _) = self
            .0
             .1
            .wait_timeout(state, Duration::from_millis(100))
            .unwrap_or_else(PoisonError::into_inner);
        state
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.0 .1.notify_all();
    }

    /// Where the two chains are.
    pub fn progress(&self) -> Progress {
        self.state().progress.clone()
    }

    /// The height of the last completed block, as it grows.
    pub fn completed(&self) -> watch::Receiver<i64> {
        self.state().completed.subscribe()
    }

    /// Waits for a block to be completed. That can last as long as a quorum is not there, so only the
    /// end of the node or of the thread that runs blocks ends it.
    fn finished(&self, height: i64, completions: &Completions) -> Result<Finished, String> {
        let mut state = self.state();
        loop {
            if let Some(finished) = state.finished.get(&height) {
                return Ok(finished.clone());
            }
            if let Some(failure) = &state.progress.failure {
                return Err(format!("no more blocks are completed: {failure}"));
            }
            if state.is_closed || completions.is_closed() {
                return Err(format!(
                    "the node stops before the block at height {height} is completed"
                ));
            }
            state = self.wait(state);
        }
    }
}

/// Runs decided orders and completes the blocks.
struct Runner {
    app: Box<dyn Application>,
    chain_locks: Option<Box<dyn ChainLocks>>,
    orders: Store,
    completed: Store,
    completions: Completions,
    validator: Option<Validator>,
    pause: Duration,
    bls: Arc<dyn SignatureScheme>,
    chain: Arc<ChainState>,
    line: Line,
}

fn text(error: impl ToString) -> String {
    error.to_string()
}

/// The transactions of an order, without the commit that it carries.
fn transactions(order: &Block) -> &[Vec<u8>] {
    match order.transactions.split_first() {
        Some((first, rest)) if first.first() == Some(&CARRIER) => rest,
        _ => &order.transactions,
    }
}

/// The commit of a completed block that an order carries.
fn carried(transactions: &[Vec<u8>]) -> Option<Commit> {
    let (_, commit) = transactions
        .first()?
        .split_first()
        .filter(|(first, _)| **first == CARRIER)?;
    Commit::decode(commit).ok()
}

fn carry(commit: &Commit) -> Vec<u8> {
    let mut carrier = vec![CARRIER];
    carrier.extend(commit.to_proto().encode_to_vec());
    carrier
}

/// What an order has in place of the application's hash: the completed block it builds on.
fn mark(finished: Option<&Finished>) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(b"completed");
    if let Some(finished) = finished {
        hash.update(finished.block_id.to_proto().encode_to_vec());
    }
    hash.finalize().to_vec()
}

/// Tells the signing record of the last completed block. Without a record that is what lets the
/// validator sign one day.
fn follow(validator: &mut Validator, chain: &ChainState) -> Result<(), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = platform_consensus::Time(now.unwrap_or_default().as_nanos() as i128);
    validator
        .guard
        .follow_commit(
            chain.last_height,
            chain.last_block_time.into(),
            chain.params.clock_precision(),
            now.canonical(),
        )
        .map_err(text)
}

impl Runner {
    fn work(mut self) {
        let result = self.run_all();
        if let Err(failure) = result {
            error!(%failure, "cannot complete blocks any more");
            self.line
                .change(|state| state.progress.failure = Some(failure));
        }
    }

    fn run_all(&mut self) -> Result<(), String> {
        loop {
            let height = self.chain.next_height();
            {
                let mut state = self.line.state();
                while state.progress.ordered < height {
                    if state.is_closed {
                        return Ok(());
                    }
                    state = self.line.wait(state);
                }
                if state.is_closed {
                    return Ok(());
                }
                state.is_running = true;
            }
            let order = self.orders.block(height).map_err(text)?;
            let (order, _) = order.ok_or_else(|| format!("the order {height} is not here"))?;
            let is_done = self.complete(&order)?;
            self.line.change(|state| state.is_running = false);
            if !is_done {
                return Ok(());
            }
        }
    }

    /// Runs an order as the proposer of an ordinary chain runs the block it makes, and gives that
    /// block. Every node gets the same one.
    fn build(&mut self, order: &Block) -> Result<(Arc<Block>, PartSet), String> {
        let chain = self.chain.clone();
        let height = order.height();
        let is_first = height == chain.initial_height;
        let last_commit = match is_first {
            true => Commit::empty(),
            false => {
                let commit = self.completed.seen_commit(height - 1).map_err(text)?;
                commit.ok_or("the last completed block has no commit")?
            }
        };
        let lock = order
            .core_chain_lock
            .clone()
            .filter(|lock| lock.core_block_height > chain.last_core_chain_locked_height);
        if let Some((chain_locks, lock)) = self.chain_locks.as_mut().zip(lock.as_ref()) {
            // A quorum has it, so this node's Dash Core will have it too. What it does not have yet
            // must not become an answer.
            while !chain_locks.has(lock) {
                if self.line.state().is_closed {
                    return Err("the node stops".to_string());
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        let header = &order.header;
        let response = self.app.complete_order(
            RequestPrepareProposal {
                max_tx_bytes: i64::MAX,
                txs: transactions(order).to_vec(),
                local_last_commit: Some(match is_first {
                    true => CommitInfo::default(),
                    false => CommitInfo::from(&last_commit),
                }),
                misbehavior: Vec::new(),
                height,
                time: header.time,
                next_validators_hash: chain.validators.hash().to_vec(),
                round: COMPLETION_ROUND,
                core_chain_locked_height: chain.last_core_chain_locked_height,
                proposer_pro_tx_hash: header.proposer_pro_tx_hash.clone(),
                proposed_app_version: header.proposed_app_version,
                version: Some(Consensus {
                    block: BLOCK_PROTOCOL,
                    app: chain.last_app_version,
                }),
                quorum_hash: chain.validators.quorum_hash.to_vec(),
                witnesses: Vec::new(),
                max_witness_bytes: 0,
            },
            lock.clone(),
        )?;

        let is_kept = |record: &&TxRecord| {
            matches!(
                TxAction::try_from(record.action),
                Ok(TxAction::Unmodified | TxAction::Added)
            )
        };
        let kept: Vec<_> = response.tx_records.iter().filter(is_kept).collect();
        let left_out = response.tx_records.len() - kept.len();
        if left_out > 0 {
            warn!(
                height,
                left_out, "nobody pays for some ordered transactions"
            );
        }
        self.line
            .change(|state| state.progress.left_out += left_out as u64);
        let transactions: Vec<_> = kept.into_iter().map(|record| record.tx.clone()).collect();
        let outcome = chain
            .outcome(
                self.bls.as_ref(),
                Changes {
                    app_hash: &response.app_hash,
                    tx_results: &response.tx_results,
                    params: response.consensus_param_updates.as_ref(),
                    validators: response.validator_set_update.as_ref(),
                },
            )
            .map_err(text)?;
        let block = pb::Block {
            header: Some(pb::Header {
                version: Some(Consensus {
                    block: BLOCK_PROTOCOL,
                    app: response.app_version,
                }),
                chain_id: chain.chain_id.clone(),
                height,
                time: header.time,
                last_block_id: Some(chain.last_block_id.to_proto()),
                last_commit_hash: digest::commit_hash(&last_commit.threshold_block_signature)
                    .to_vec(),
                data_hash: digest::data_hash(&transactions).to_vec(),
                validators_hash: chain.validators.hash().to_vec(),
                next_validators_hash: outcome.validators.hash().to_vec(),
                consensus_hash: chain.params.hash().to_vec(),
                next_consensus_hash: outcome.params.hash().to_vec(),
                app_hash: outcome.app_hash,
                results_hash: outcome.results_hash.to_vec(),
                evidence_hash: digest::evidence_hash(&[]).to_vec(),
                proposer_pro_tx_hash: header.proposer_pro_tx_hash.clone(),
                proposed_app_version: header.proposed_app_version,
                core_chain_locked_height: lock
                    .as_ref()
                    .map_or(chain.last_core_chain_locked_height, |lock| {
                        lock.core_block_height
                    }),
            }),
            data: Some(pb::Data { txs: transactions }),
            evidence: Some(pb::EvidenceList::default()),
            last_commit: Some(last_commit.to_proto()),
            core_chain_lock: lock,
            witness_part_set_header: None,
        };
        let parts = PartSet::from_bytes(&block.encode_to_vec());
        let block = Block::from_parts(&parts, &chain.params).map_err(text)?;
        Ok((Arc::new(block), parts))
    }

    /// Completes an order. Gives `false` when the node stops first.
    fn complete(&mut self, order: &Block) -> Result<bool, String> {
        let height = order.height();
        thread::sleep(self.pause);
        let (block, parts) = self.build(order)?;
        // The application learns the name of the block it just made, and checks the rest.
        let response = self
            .app
            .process_proposal(RequestProcessProposal::from_block(
                &block,
                COMPLETION_ROUND,
                self.chain.initial_height,
                &self.chain.validators,
                Witnesses::None,
            ))?;
        if response.status != i32::from(ProposalStatus::Accept) {
            return Err(format!("the application refuses its own block at {height}"));
        }
        thread::sleep(self.pause);
        let extensions = self.app.extend_vote(RequestExtendVote {
            hash: block.id.hash.clone(),
            height,
            round: COMPLETION_ROUND,
        })?;
        let extensions: Vec<_> = extensions
            .vote_extensions
            .into_iter()
            .map(|extension| pb::VoteExtension {
                r#type: extension.r#type,
                extension: extension.extension,
                signature: Vec::new(),
                sign_request_id: extension.sign_request_id,
            })
            .collect();
        let own = Some((&block.id, extensions.as_slice()));
        self.completions.expect(height, &self.chain.validators, own);
        let mut is_signed = false;
        let commit = loop {
            // The signer may be away for a while, and no later round asks again.
            is_signed = is_signed || self.vote(&block, &extensions)?;
            match self.completions.wait(height, SIGN_AGAIN) {
                Waited::Commit(commit) => break commit,
                Waited::Later => {}
                Waited::Closed => return Ok(false),
            }
        };
        if commit.block_id != block.id {
            // The application did not commit anything, so running the order again is safe.
            return Err(format!(
                "the quorum completed another block at height {height} than this node"
            ));
        }
        let mut answer: LastAnswer =
            Some((block.id.hash.clone(), COMPLETION_ROUND, response.clone()));
        let stored = Stored {
            block: block.clone(),
            commit: Commit::clone(&commit),
            witnesses: Witnesses::None,
        };
        let chain = run(
            self.app.as_mut(),
            &self.completed,
            self.bls.as_ref(),
            &self.chain,
            &stored,
            &parts,
            None,
            &mut answer,
        )
        .map_err(text)?;
        let chain = chain.ok_or("the application rejects the extensions of a completed block")?;
        self.chain = Arc::new(chain);
        if let Some(validator) = &mut self.validator {
            follow(validator, &self.chain)?;
        }
        let announced = self
            .app
            .announced_validators(height, response.validator_set_update)?;
        info!(
            height,
            hash = hex::encode(&block.id.hash),
            app_hash = hex::encode(&block.header.app_hash),
            transactions = block.transactions.len(),
            "completed a block"
        );
        self.line.change(|state| {
            let finished = Finished {
                block_id: block.id.clone(),
                commit: Commit::clone(&commit),
                params: response.consensus_param_updates,
                validators: announced,
                app_version: block.header.version.unwrap_or_default().app,
            };
            state.finished.insert(height, finished);
            state.finished.retain(|kept, _| *kept > height - KEPT);
            state.progress.completed = height;
            state.completed.send_replace(height);
        });
        Ok(true)
    }

    /// Signs the block. Gives whether that is done, or not this node's to do.
    fn vote(&mut self, block: &Block, extensions: &[pb::VoteExtension]) -> Result<bool, String> {
        let (chain, bls) = (&self.chain, self.bls.as_ref());
        let Some(validator) = &mut self.validator else {
            return Ok(true);
        };
        let Some(index) = chain.validators.index_of(&validator.pro_tx_hash) else {
            return Ok(true);
        };
        let Some(public_key) = chain.validators.validators[index].public_key.clone() else {
            return Ok(true);
        };
        let mut vote = Vote {
            vote_type: VoteType::Precommit,
            height: block.height(),
            round: COMPLETION_ROUND,
            block_id: block.id.clone(),
            pro_tx_hash: validator.pro_tx_hash,
            index: index as i32,
            signature: Vec::new(),
            extensions: extensions.to_vec(),
        };
        let quorum = Quorum {
            chain_id: chain.chain_id.clone(),
            quorum_type: chain.validators.quorum_type,
            quorum_hash: chain.validators.quorum_hash,
            public_key,
        };
        let request = SignRequest::Vote {
            vote: &vote,
            lock: Some((COMPLETION_ROUND, &vote.block_id)),
            pol_round: -1,
        };
        let signed = validator
            .guard
            .sign(bls, &quorum, request, 1_000_000_000)
            .map_err(text)?;
        match signed {
            Ok(signatures) => {
                vote.signature = signatures.signature;
                for (extension, signature) in vote.extensions.iter_mut().zip(signatures.extensions)
                {
                    extension.signature = signature;
                }
                self.completions.add_own(vote);
                Ok(true)
            }
            Err(error) => {
                warn!(%error, "this node does not sign a completed block yet");
                Ok(false)
            }
        }
    }
}

/// The application as the state machine sees it when it only orders: nothing it asks makes it wait
/// for the block before.
pub struct Interleaved {
    chain_locks: Option<Box<dyn ChainLocks>>,
    first: ResponseInitChain,
    orders: Store,
    bls: Arc<dyn SignatureScheme>,
    line: Line,
    completions: Completions,
    initial_height: i64,
    runner: Option<JoinHandle<()>>,
}

impl Interleaved {
    /// Brings the application to the last completed block and starts to run the orders after it.
    pub fn open(parts: InterleavedParts) -> Result<(Self, Line), String> {
        let InterleavedParts {
            chain_locks,
            mut app,
            genesis,
            orders,
            completed,
            completions,
            mut validator,
            pause,
            bls,
        } = parts;
        completions.open();
        let (ours, runners) = chain_locks.unzip();
        let chain = synchronize(app.as_mut(), &completed, bls.as_ref(), &genesis).map_err(text)?;
        let line = Line::default();
        for height in chain.initial_height.max(chain.last_height - KEPT)..=chain.last_height {
            let validators = completed.validators(bls.as_ref(), height).map_err(text)?;
            let block = completed.block(height).map_err(text)?;
            let commit = completed.seen_commit(height).map_err(text)?;
            let response = completed.response(height).map_err(text)?;
            let ((Some((block, _)), Some(commit)), Some(response)) = ((block, commit), response)
            else {
                continue;
            };
            // Others may still need the commit, and nobody votes on this height again.
            if let Some(validators) = validators {
                completions.offer(commit.clone());
                completions.expect(height, &validators, None);
            }
            let announced = app.announced_validators(height, response.validator_set_update)?;
            line.change(|state| {
                let finished = Finished {
                    app_version: block.header.version.unwrap_or_default().app,
                    block_id: block.id.clone(),
                    commit,
                    params: response.consensus_param_updates,
                    validators: announced,
                };
                state.finished.insert(height, finished);
            });
        }
        let last_order = orders.range().map_err(text)?.map_or(0, |(_, last)| last);
        for height in chain.next_height()..=last_order {
            let order = orders.block(height).map_err(text)?;
            let commit = order.and_then(|(order, _)| carried(&order.transactions));
            if let Some(commit) = commit.filter(|commit| commit.height > chain.last_height) {
                completions.offer(commit);
            }
        }
        let ordered = orders.state(bls.as_ref()).map_err(text)?;
        let ordered = ordered.map_or(0, |state| state.last_height);
        line.change(|state| {
            state.progress.completed = chain.last_height;
            state.completed.send_replace(chain.last_height);
            state.progress.ordered = ordered;
        });
        if let Some(validator) = validator.as_mut().filter(|_| chain.last_height > 0) {
            follow(validator, &chain)?;
        }
        info!(ordered, completed = chain.last_height, "interleaving");
        let first = ResponseInitChain {
            consensus_params: Some(genesis.params.to_proto()),
            app_hash: mark(None),
            validator_set_update: Some(chain.validators.to_update()),
            next_core_chain_lock_update: None,
            initial_core_height: chain.last_core_chain_locked_height,
            genesis_time: Some(chain.last_block_time),
        };
        let runner = Runner {
            app,
            chain_locks: runners,
            orders: orders.clone(),
            completed,
            completions: completions.clone(),
            validator,
            pause,
            bls: bls.clone(),
            chain,
            line: line.clone(),
        };
        let runner = thread::Builder::new()
            .name("blocks".to_string())
            .stack_size(STACK_SIZE)
            .spawn(move || runner.work())
            .map_err(text)?;
        let interleaved = Self {
            chain_locks: ours,
            first,
            orders,
            bls,
            line: line.clone(),
            completions,
            initial_height: genesis.chain.initial_height,
            runner: Some(runner),
        };
        Ok((interleaved, line))
    }

    /// The completed block that the order of a height names, or nothing for the first orders.
    fn base(&self, height: i64) -> Result<Option<Finished>, String> {
        match height - LAG {
            below if below < self.initial_height => Ok(None),
            below => self.line.finished(below, &self.completions).map(Some),
        }
    }

    fn answer(base: Option<&Finished>, transactions: usize) -> ResponseProcessProposal {
        ResponseProcessProposal {
            status: ProposalStatus::Accept.into(),
            app_hash: mark(base),
            tx_results: vec![ExecTxResult::default(); transactions],
            consensus_param_updates: base.and_then(|base| base.params.clone()),
            validator_set_update: base.and_then(|base| base.validators.clone()),
            events: Vec::new(),
        }
    }

    /// Why an order is not good, by what needs no application: it holds the commit of the block it
    /// names, and nothing that the order before it has.
    fn fault(
        &self,
        request: &RequestProcessProposal,
        base: Option<&Finished>,
    ) -> Result<Option<&'static str>, String> {
        let carrier = request
            .txs
            .first()
            .filter(|tx| tx.first() == Some(&CARRIER));
        let is_carried = match base {
            Some(base) => carrier.is_some_and(|carrier| *carrier == carry(&base.commit)),
            None => carrier.is_none(),
        };
        if !is_carried {
            return Ok(Some("it holds another commit"));
        }
        let own = &request.txs[usize::from(base.is_some())..];
        if own.iter().any(|tx| tx.first() == Some(&CARRIER)) {
            return Ok(Some("it holds two commits"));
        }
        if own.iter().any(|tx| is_envelope(tx)) {
            return Ok(Some("it holds a transaction with a witness"));
        }
        // Drive does not take back what it leaves out of the first block.
        if request.height == self.initial_height && !own.is_empty() {
            return Ok(Some("the first order holds transactions"));
        }
        if request.height > self.initial_height && !own.is_empty() {
            let before = self.orders.block(request.height - 1).map_err(text)?;
            let (before, _) = before.ok_or("the order before is not here")?;
            let known: std::collections::BTreeSet<_> = transactions(&before).iter().collect();
            if own.iter().any(|transaction| known.contains(transaction)) {
                return Ok(Some("it repeats a transaction"));
            }
        }
        Ok(None)
    }
}

impl Drop for Interleaved {
    fn drop(&mut self) {
        self.line.change(|state| state.is_closed = true);
        self.completions.close();
        if let Some(runner) = self.runner.take() {
            let _ = runner.join();
        }
    }
}

impl Application for Interleaved {
    fn info(&mut self) -> Result<AppInfo, String> {
        let state = self.orders.state(self.bls.as_ref()).map_err(text)?;
        Ok(state.map_or_else(AppInfo::default, |state| AppInfo {
            height: state.last_height,
            app_hash: state.last_app_hash,
            app_version: state.last_app_version,
        }))
    }

    fn init_chain(&mut self, _: RequestInitChain) -> Result<ResponseInitChain, String> {
        Ok(self.first.clone())
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let base = self.base(request.height)?;
        let mut records = Vec::with_capacity(request.txs.len() + 1);
        let mut room = request.max_tx_bytes;
        if let Some(base) = &base {
            let carrier = carry(&base.commit);
            room -= carrier.len() as i64;
            records.push(TxRecord {
                action: TxAction::Added.into(),
                tx: carrier,
                witness: Vec::new(),
            });
        }
        for tx in request.txs {
            room -= tx.len() as i64;
            let has_room = room >= 0 && request.height > self.initial_height;
            let action = match (tx.first(), has_room) {
                (Some(&CARRIER), _) => TxAction::Removed,
                // The prototype orders no witnesses.
                _ if is_envelope(&tx) => TxAction::Removed,
                (_, true) => TxAction::Unmodified,
                (_, false) => TxAction::Delayed,
            };
            records.push(TxRecord {
                action: action.into(),
                tx,
                witness: Vec::new(),
            });
        }
        let kept = |record: &&TxRecord| {
            record.action == i32::from(TxAction::Added)
                || record.action == i32::from(TxAction::Unmodified)
        };
        let answer = Self::answer(base.as_ref(), records.iter().filter(kept).count());
        Ok(ResponsePrepareProposal {
            tx_records: records,
            app_hash: answer.app_hash,
            tx_results: answer.tx_results,
            consensus_param_updates: answer.consensus_param_updates,
            core_chain_lock_update: self
                .chain_locks
                .as_mut()
                .and_then(|chain_locks| chain_locks.newest())
                .filter(|lock| lock.core_block_height > request.core_chain_locked_height),
            validator_set_update: answer.validator_set_update,
            app_version: base.map_or(1, |base| base.app_version),
        })
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        if let Some(commit) = carried(&request.txs) {
            self.completions.offer(commit);
        }
        let base = self.base(request.height)?;
        let mut answer = Self::answer(base.as_ref(), request.txs.len());
        if let Some(fault) = self.fault(&request, base.as_ref())? {
            warn!(height = request.height, fault, "refusing an order");
            answer.status = ProposalStatus::Reject.into();
        }
        // A decided order has a lock that a quorum found good.
        let is_decided = request.height <= self.line.progress().ordered;
        let lock = request.core_chain_lock_update.as_ref();
        if let (Some(chain_locks), Some(lock), false) = (&mut self.chain_locks, lock, is_decided) {
            if !chain_locks.has(lock) {
                warn!(height = request.height, "refusing a chain lock");
                answer.status = ProposalStatus::Reject.into();
            }
        }
        Ok(answer)
    }

    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Ok(ResponseExtendVote::default())
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        let status = match request.vote_extensions.is_empty() {
            true => VerifyStatus::Accept,
            false => VerifyStatus::Reject,
        };
        Ok(ResponseVerifyVoteExtension {
            status: status.into(),
        })
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        // The order is on disk already, which is all that has to be done here.
        self.line.change(|state| {
            state.progress.overlaps += u64::from(state.is_running);
            state.progress.ordered = state.progress.ordered.max(request.height);
        });
        Ok(ResponseFinalizeBlock::default())
    }
}

/// How the chain of orders starts that belongs to a chain.
pub fn order_genesis(genesis: &Genesis) -> Genesis {
    let mut genesis = genesis.clone();
    genesis.chain.chain_id.push_str(ORDER_SUFFIX);
    genesis
}
