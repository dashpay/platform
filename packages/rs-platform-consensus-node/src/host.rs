//! The environment of the state machine: it asks the application, the guard and the stores, and
//! writes down every answer. After a crash it gives the same answers from the log.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use platform_consensus::digest::results_hash;
use platform_consensus::machine::{
    Beginning, Decided, Env, Halt, Input, Order, SignRequest, Signatures, Witnessed,
};
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseExtendVote, ResponseFinalizeBlock, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::proto::types::evidence::Sum;
use platform_consensus::proto::types::{DuplicateVoteEvidence, Evidence, EvidenceList};
use platform_consensus::{
    is_order_chain, Block, BlockId, BlockSeed, ChainState, Changes, Commit, ConsensusParams,
    Message as ConsensusMessage, PartSet, SignatureScheme, Time, Vote, MILLISECOND, SECOND,
};
use platform_consensus_safety::{Guard, Quorum, QuorumSigner, RecordStore, Refusal};
use prost::Message;
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::ahead::OtherChain;
use crate::app::Application;
use crate::block_seed::SeedWave;
use crate::evidence::EvidencePool;
use crate::log::{is_logged, read_entries, read_log, Answer, Entry, LogStore, Logged, SIGN};
use crate::pool::Transactions;
use crate::store::Store;

/// The validator a node votes for.
pub struct Validator {
    /// The masternode, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// The way to its signatures.
    pub guard: Guard<Box<dyn RecordStore + Send>, Box<dyn QuorumSigner + Send>>,
}

/// The longest pause before a node asks again for the signature of its vote.
const LONGEST_PAUSE: i64 = 4 * SECOND;

/// One attempt in so many has much more time, for a signer that is slow and not silent.
const ATTEMPTS: u32 = 8;

/// The time of that one, which is what the guard gives the first attempt.
const LONG_ATTEMPT: i64 = 30 * SECOND;

/// The requests whose answers are in the log.
#[derive(Debug, Clone, Copy)]
#[repr(u32)]
enum Kind {
    Now = 1,
    Sign = SIGN,
    PendingEvidence = 3,
    CheckEvidence = 4,
    Transactions = 5,
    PrepareProposal = 6,
    ProcessProposal = 7,
    ExtendVote = 8,
    VerifyVoteExtension = 9,
    CheckOrder = 10,
}

/// What is left of a log to replay.
#[derive(Default)]
struct Replay {
    entries: VecDeque<(Entry, usize)>,
    /// Where the last entry that was used ends.
    used: usize,
    /// The proposals the application ran before the crash, with what it answered.
    proposals: Vec<(RequestProcessProposal, ResponseProcessProposal)>,
}

/// A vote that the signer gave no signature for.
pub(crate) struct Unsigned {
    pub(crate) vote: Vote,
    lock: Option<(i32, BlockId)>,
    pol_round: i32,
    /// How often it was asked for again.
    tries: u32,
}

pub(crate) struct Host {
    pub(crate) app: Box<dyn Application>,
    pub(crate) store: Store,
    pub(crate) logs: Box<dyn LogStore>,
    pub(crate) validator: Option<Validator>,
    pub(crate) transactions: Box<dyn Transactions>,
    pub(crate) evidence: EvidencePool,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) clock: Box<dyn FnMut() -> Time + Send>,
    /// The chain the current height continues.
    pub(crate) chain: Arc<ChainState>,
    /// What collects the seeds of decided blocks, in a node that runs with others.
    pub(crate) seeds: Option<SeedWave>,
    /// The other chain, where one chain orders the blocks of the other.
    pub(crate) other: Option<Box<dyn OtherChain>>,
    /// The last vote, when it has no signature.
    pub(crate) unsigned: Option<Unsigned>,
    replay: Option<Replay>,
    /// Whether the input being handled is in the log, so that the answers belong there too.
    is_recording: bool,
    /// Whether the log holds something that is not on disk.
    is_dirty: bool,
}

fn failed(what: &str) -> impl Fn(io::Error) -> Halt + '_ {
    move |error| Halt(format!("{what}: {error}"))
}

fn digest(request: &[u8]) -> u64 {
    let hash = Sha256::digest(request);
    let mut start = [0; 8];
    start.copy_from_slice(&hash[..8]);
    u64::from_le_bytes(start)
}

impl Host {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        app: Box<dyn Application>,
        store: Store,
        logs: Box<dyn LogStore>,
        validator: Option<Validator>,
        transactions: Box<dyn Transactions>,
        bls: Arc<dyn SignatureScheme>,
        clock: Box<dyn FnMut() -> Time + Send>,
        chain: Arc<ChainState>,
    ) -> Self {
        Self {
            evidence: EvidencePool::new(store.clone(), bls.clone(), chain.clone()),
            app,
            store,
            logs,
            validator,
            transactions,
            bls,
            clock,
            chain,
            seeds: None,
            other: None,
            unsigned: None,
            replay: None,
            is_recording: false,
            is_dirty: false,
        }
    }

    fn other(&mut self) -> Result<&mut dyn OtherChain, Halt> {
        match &mut self.other {
            Some(other) => Ok(other.as_mut()),
            None => Err(Halt("there is no chain of orders here".to_string())),
        }
    }

    /// Tells the application how the next height runs its blocks.
    pub(crate) fn tell_app(&mut self) {
        let is_beside = self.runs_beside();
        self.app.run_beside(is_beside);
    }

    /// Lets the transactions wait again that a block left out of its order.
    fn take_back(&mut self, height: i64, kept: &[Vec<u8>]) {
        // A node that learned of the block from its commit may not have the order.
        let Some(Ok(order)) = self.other.as_mut().map(|other| other.order(height)) else {
            return;
        };
        let mut kept = kept.iter().peekable();
        let mut left_out = Vec::new();
        for (place, transaction) in order.block.transactions.iter().enumerate() {
            if kept.next_if_eq(&transaction).is_none() {
                left_out.push(Witnessed {
                    transaction: transaction.clone(),
                    witness: order.witnesses.get(place).cloned().unwrap_or_default(),
                });
            }
        }
        if !left_out.is_empty() {
            self.transactions.came_back(left_out);
        }
    }

    fn runs_beside(&self) -> bool {
        let chain = &self.chain;
        chain.params.orders_ahead() && !is_order_chain(&chain.chain_id)
    }

    /// Tells the guard of the last block.
    pub(crate) fn tell_guard(&mut self) -> Result<(), Halt> {
        let chain = &self.chain;
        let Some(validator) = self.validator.as_mut().filter(|_| chain.last_height > 0) else {
            return Ok(());
        };
        let time = Time::from(chain.last_block_time);
        let precision = chain.params.clock_precision();
        let now = (self.clock)().canonical();
        validator
            .guard
            .follow_commit(chain.last_height, time, precision, now)
            .map_err(|error| Halt(error.to_string()))
    }

    /// Opens the log of the current height. Gives what the height started with, when the log
    /// goes back to its start.
    pub(crate) fn open_log(&mut self) -> Result<Option<Beginning>, Halt> {
        let height = self.chain.next_height();
        let content = self.logs.read(height).map_err(failed("the log"))?;
        let mut entries: VecDeque<_> = read_entries(&content.unwrap_or_default()).into();
        let Some((Entry::Beginning(beginning), used)) = entries.pop_front() else {
            return Ok(None);
        };
        self.replay = Some(Replay {
            entries,
            used,
            proposals: Vec::new(),
        });
        Ok(Some(beginning))
    }

    /// What this node was told at the current height when another program ran it.
    pub(crate) fn handover(&mut self) -> Result<Vec<Input>, Halt> {
        let height = self.chain.next_height();
        let content = self.logs.handover(height).map_err(failed("the log"))?;
        let entries = read_log(&content.unwrap_or_default());
        Ok(entries
            .into_iter()
            .filter_map(|entry| match entry {
                Logged::Input(input) => Some(*input),
                Logged::NotSigned => None,
            })
            .collect())
    }

    /// Starts the log of the current height over.
    pub(crate) fn start_log(&mut self, beginning: &Beginning) -> Result<(), Halt> {
        let height = self.chain.next_height();
        self.logs.create(height).map_err(failed("the log"))?;
        self.append(&Entry::Beginning(beginning.clone()))?;
        self.logs.remove_below(height).map_err(failed("the log"))
    }

    fn append(&mut self, entry: &Entry) -> Result<(), Halt> {
        self.is_dirty = true;
        self.logs.append(&entry.frame()).map_err(failed("the log"))
    }

    /// Has the log reach the disk.
    pub(crate) fn sync(&mut self) -> Result<(), Halt> {
        if self.is_dirty {
            self.logs.sync().map_err(failed("the log"))?;
            self.is_dirty = false;
        }
        Ok(())
    }

    /// Whether the log only has to be on the disk before each signature. After a power cut a replay
    /// comes to the same request then, which has the same signature, so what the node said of its
    /// own needs no sync. Validators sign orders so often that the time of a disk counts.
    fn syncs_seldom(&self) -> bool {
        is_order_chain(&self.chain.chain_id)
    }

    /// The next input in the log, while it is replayed.
    pub(crate) fn next_input(&self) -> Option<Input> {
        match self.replay.as_ref()?.entries.front()? {
            (Entry::Input(input), _) => Some(input.clone()),
            _ => None,
        }
    }

    /// How many entries of the log are still to be replayed.
    pub(crate) fn left_to_replay(&self) -> usize {
        self.replay
            .as_ref()
            .map_or(0, |replay| replay.entries.len())
    }

    /// Leaves the next entry of the log behind.
    pub(crate) fn pass_over(&mut self) {
        if let Some(replay) = &mut self.replay {
            if let Some((_, end)) = replay.entries.pop_front() {
                replay.used = end;
            }
        }
    }

    pub(crate) fn is_replaying(&self) -> bool {
        self.replay.is_some()
    }

    /// Ends the replay: whatever is left in the log does not belong to this run and goes. The
    /// application forgot the proposals it ran before the crash, so it runs them again.
    pub(crate) fn go_live(&mut self) -> Result<(), Halt> {
        let Some(replay) = self.replay.take() else {
            return Ok(());
        };
        let height = self.chain.next_height();
        self.logs
            .resume(height, replay.used)
            .map_err(failed("the log"))?;
        // What is in the log may not have reached the disk before the crash of the process, and
        // from here on others hear of it.
        self.is_dirty = true;
        self.sync()?;
        // Blocks that are ordered ahead run again beside the state machine, when it asks for that.
        // The step that the log breaks off in may still ask about one.
        if self.runs_beside() {
            for (request, recorded) in replay.proposals {
                self.app.remember(request, recorded);
            }
            return Ok(());
        }
        for (request, recorded) in replay.proposals {
            let answer = self
                .app
                .process_proposal(request)
                .map_err(|error| Halt(format!("the application: {error}")))?;
            let accepts = |answer: &ResponseProcessProposal| {
                answer.status == i32::from(ProposalStatus::Accept)
            };
            // A proposal can be refused because Dash Core was not there to ask.
            let is_better_informed = !accepts(&recorded) && accepts(&answer);
            if !is_better_informed && !agree(&recorded, &answer) {
                return Err(Halt(
                    "the application answers a proposal differently than before".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Takes the answer to a request from the log, while it is replayed.
    fn recall(&mut self, kind: Kind, request: u64) -> Result<Option<Answer>, Halt> {
        let Some(replay) = &mut self.replay else {
            return Ok(None);
        };
        match replay.entries.pop_front() {
            Some((Entry::Answer(answer), end))
                if answer.kind == kind as u32 && answer.request == request =>
            {
                replay.used = end;
                Ok(Some(answer))
            }
            _ => {
                self.go_live()?;
                Ok(None)
            }
        }
    }

    /// Answers a request from the log or, when it is not there, by asking.
    fn answer(
        &mut self,
        kind: Kind,
        request: &[u8],
        ask: impl FnOnce(&mut Self) -> Result<Vec<Vec<u8>>, Halt>,
    ) -> Result<Vec<Vec<u8>>, Halt> {
        let request = digest(request);
        if let Some(answer) = self.recall(kind, request)? {
            return Ok(answer.parts);
        }
        let parts = ask(self)?;
        if self.is_recording {
            self.append(&Entry::Answer(Answer {
                kind: kind as u32,
                request,
                parts: parts.clone(),
            }))?;
        }
        Ok(parts)
    }

    fn call<Request: Message, Response: Message + Default>(
        &mut self,
        kind: Kind,
        request: Request,
        ask: impl FnOnce(&mut dyn Application, Request) -> Result<Response, String>,
    ) -> Result<Response, Halt> {
        let encoded = request.encode_to_vec();
        let parts = self.answer(kind, &encoded, |host| {
            let response = ask(host.app.as_mut(), request)
                .map_err(|error| Halt(format!("the application: {error}")))?;
            Ok(vec![response.encode_to_vec()])
        })?;
        Response::decode(parts.first().map(Vec::as_slice).unwrap_or_default())
            .map_err(|error| Halt(format!("the log: {error}")))
    }

    /// This validator's share in the quorum of the current height, when it is a member.
    pub(crate) fn quorum(&self) -> Option<Quorum> {
        let validators = &self.chain.validators;
        let index = validators.index_of(&self.validator.as_ref()?.pro_tx_hash)?;
        Some(Quorum {
            chain_id: self.chain.chain_id.clone(),
            quorum_type: validators.quorum_type,
            quorum_hash: validators.quorum_hash,
            public_key: validators.validators[index].public_key.clone()?,
        })
    }

    /// Asks again for the vote that has no signature. The log needs no word of it: the vote goes
    /// there like any other message, and without it a replay comes to this wait again.
    pub(crate) fn sign_again(&mut self) -> Result<Option<Vote>, Halt> {
        self.sync()?;
        let quorum = self.quorum();
        let (Some(unsigned), Some((validator, quorum))) =
            (&mut self.unsigned, self.validator.as_mut().zip(quorum))
        else {
            return Ok(None);
        };
        let timeout = unsigned.timeout(&self.chain.params);
        let lock = unsigned.lock.as_ref().map(|(round, id)| (*round, id));
        let signed = validator.guard.sign_again(
            self.bls.as_ref(),
            &quorum,
            &unsigned.vote,
            lock,
            unsigned.pol_round,
            timeout,
        );
        match signed {
            Ok(signatures) => {
                let unsigned = self.unsigned.take();
                unsigned
                    .map(|unsigned| signatures.complete(unsigned.vote))
                    .transpose()
            }
            Err(error @ Refusal::Signer(_)) => {
                warn!(%error, tries = unsigned.tries, "this node still cannot sign its vote");
                unsigned.tries = unsigned.tries.saturating_add(1);
                Ok(None)
            }
            Err(error) => {
                warn!(%error, "this node does not sign its vote any more");
                self.unsigned = None;
                Ok(None)
            }
        }
    }

    fn sign_live(&mut self, request: SignRequest<'_>, timeout: i64) -> Result<Vec<Vec<u8>>, Halt> {
        // The extensions of a precommit are not on disk yet. And with a record of a vote that no
        // replay leads to, a node could not say what it voted, and others might wait for that.
        self.sync()?;
        let quorum = self.quorum();
        let Some((validator, quorum)) = self.validator.as_mut().zip(quorum) else {
            return Ok(Vec::new());
        };
        let signed = validator
            .guard
            .sign(self.bls.as_ref(), &quorum, request, timeout)
            .map_err(|error| Halt(error.to_string()))?;
        Ok(match signed {
            Ok(signatures) => {
                let mut parts = vec![signatures.signature];
                parts.extend(signatures.extensions);
                parts
            }
            Err(error) => {
                warn!(%error, "this node does not sign");
                // The signer may have signed all the same, which the log has to tell.
                match error {
                    Refusal::Signer(_) => vec![Vec::new()],
                    _ => Vec::new(),
                }
            }
        })
    }
}

impl Unsigned {
    fn of(request: &SignRequest<'_>) -> Option<Self> {
        let SignRequest::Vote {
            vote,
            lock,
            pol_round,
        } = request
        else {
            return None;
        };
        Some(Self {
            vote: (*vote).clone(),
            lock: lock.map(|(round, id)| (round, id.clone())),
            pol_round: *pol_round,
            tries: 0,
        })
    }

    /// How many times it was asked for again, and how long to wait until the next time.
    pub(crate) fn pause(&self, params: &ConsensusParams) -> (u32, i64) {
        let first = params.vote_timeout(self.vote.round).max(MILLISECOND);
        let pause = first.saturating_mul(1 << self.tries.min(16));
        (self.tries, pause.min(LONGEST_PAUSE))
    }

    /// How long the next attempt may take: mostly no longer than the pause before it, so that the
    /// node has time for everything else.
    fn timeout(&self, params: &ConsensusParams) -> i64 {
        match (self.tries.saturating_add(1)) % ATTEMPTS {
            0 => LONG_ATTEMPT,
            _ => self.pause(params).1,
        }
    }
}

/// Whether two answers to a proposal lead to the same block. An application is free to word its
/// logs differently.
fn agree(one: &ResponseProcessProposal, other: &ResponseProcessProposal) -> bool {
    let outcome = |answer: &ResponseProcessProposal| ResponseProcessProposal {
        tx_results: Vec::new(),
        events: Vec::new(),
        ..answer.clone()
    };
    one.tx_results.len() == other.tx_results.len()
        && results_hash(&one.tx_results) == results_hash(&other.tx_results)
        && outcome(one) == outcome(other)
}

fn evidence_list(evidence: &[DuplicateVoteEvidence]) -> Vec<u8> {
    EvidenceList {
        evidence: evidence
            .iter()
            .map(|evidence| Evidence {
                sum: Some(Sum::DuplicateVoteEvidence(evidence.clone())),
            })
            .collect(),
    }
    .encode_to_vec()
}

fn encode_request(request: &SignRequest<'_>) -> Vec<u8> {
    match request {
        SignRequest::Proposal(proposal) => proposal.to_proto().encode_to_vec(),
        SignRequest::Vote {
            vote,
            lock,
            pol_round,
        } => {
            let mut encoded = vote.to_proto().encode_to_vec();
            if let Some((round, block_id)) = lock {
                encoded.extend(round.to_le_bytes());
                encoded.extend(block_id.to_proto().encode_to_vec());
            }
            encoded.extend(pol_round.to_le_bytes());
            encoded
        }
        SignRequest::SeedShare { commit, .. } => commit.to_proto().encode_to_vec(),
    }
}

impl Env for Host {
    fn now(&mut self) -> Result<Time, Halt> {
        let parts = self.answer(Kind::Now, &[], |host| {
            let now = (host.clock)().canonical();
            Ok(vec![now.0.to_le_bytes().to_vec()])
        })?;
        parts
            .first()
            .and_then(|time| time.as_slice().try_into().ok())
            .map(|time| Time(i128::from_le_bytes(time)))
            .ok_or_else(|| Halt("the log holds an odd time".to_string()))
    }

    fn skip_log(&mut self) {
        self.is_recording = false;
    }

    fn log(&mut self, input: &Input) -> Result<(), Halt> {
        self.is_recording = is_logged(input);
        if !self.is_recording {
            return Ok(());
        }
        if self.next_input().as_ref() == Some(input) {
            self.pass_over();
            return Ok(());
        }
        self.go_live()?;
        self.append(&Entry::Input(input.clone()))?;
        let is_own = matches!(
            input,
            Input::Message { from: None, message, .. }
                if !matches!(message, ConsensusMessage::RoundSkipCertificate(_))
        );
        if is_own && !self.syncs_seldom() {
            self.sync()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Halt> {
        if self.is_replaying() || self.syncs_seldom() {
            return Ok(());
        }
        self.sync()
    }

    fn sign(&mut self, request: SignRequest<'_>, timeout: i64) -> Result<Option<Signatures>, Halt> {
        let encoded = encode_request(&request);
        let unsigned = Unsigned::of(&request).filter(|_| self.chain.params.fixes_validators());
        let mut parts = self.answer(Kind::Sign, &encoded, |host| {
            host.sign_live(request, timeout)
        })?;
        self.unsigned = unsigned.filter(|_| parts.first().is_some_and(Vec::is_empty));
        if parts.first().is_none_or(Vec::is_empty) {
            return Ok(None);
        }
        Ok(Some(Signatures {
            signature: parts.remove(0),
            extensions: parts,
        }))
    }

    fn pending_evidence(
        &mut self,
        max_bytes: i64,
    ) -> Result<(Vec<DuplicateVoteEvidence>, i64), Halt> {
        let request = max_bytes.to_le_bytes();
        let parts = self.answer(Kind::PendingEvidence, &request, |host| {
            let (evidence, _) = host
                .evidence
                .pending(max_bytes)
                .map_err(failed("the evidence"))?;
            Ok(vec![evidence_list(&evidence)])
        })?;
        let encoded = parts.first().map(Vec::as_slice).unwrap_or_default();
        let list =
            EvidenceList::decode(encoded).map_err(|error| Halt(format!("the log: {error}")))?;
        let evidence = list
            .evidence
            .into_iter()
            .filter_map(|evidence| evidence.sum)
            .map(|Sum::DuplicateVoteEvidence(evidence)| evidence)
            .collect();
        Ok((evidence, encoded.len() as i64))
    }

    fn check_evidence(&mut self, evidence: &[DuplicateVoteEvidence]) -> Result<bool, Halt> {
        if evidence.is_empty() {
            return Ok(true);
        }
        let request = evidence_list(evidence);
        let parts = self.answer(Kind::CheckEvidence, &request, |host| {
            let is_good = host
                .evidence
                .check(evidence)
                .map_err(failed("the evidence"))?;
            Ok(vec![vec![u8::from(is_good)]])
        })?;
        Ok(parts == [[1]])
    }

    fn transactions(
        &mut self,
        max_bytes: i64,
        max_gas: i64,
        max_witness_bytes: i64,
    ) -> Result<Vec<Witnessed>, Halt> {
        let limits = [max_bytes, max_gas, max_witness_bytes];
        let request: Vec<u8> = limits
            .iter()
            .flat_map(|limit| limit.to_le_bytes())
            .collect();
        let parts = self.answer(Kind::Transactions, &request, |host| {
            let taken = host
                .transactions
                .take(max_bytes, max_gas, max_witness_bytes);
            let parts = taken.into_iter().flat_map(
                |Witnessed {
                     transaction,
                     witness,
                 }| [transaction, witness],
            );
            Ok(parts.collect())
        })?;
        let mut parts = parts.into_iter();
        Ok(std::iter::from_fn(|| {
            Some(Witnessed {
                transaction: parts.next()?,
                witness: parts.next()?,
            })
        })
        .collect())
    }

    fn remove_transaction(&mut self, transaction: &[u8]) -> Result<(), Halt> {
        self.transactions.remove(transaction);
        Ok(())
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt> {
        self.call(Kind::PrepareProposal, request, |app, request| {
            app.prepare_proposal(request)
        })
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt> {
        let replayed = self.is_replaying().then(|| request.clone());
        let response = self.call(Kind::ProcessProposal, request, |app, request| {
            app.process_proposal(request)
        })?;
        if let (Some(request), Some(replay)) = (replayed, &mut self.replay) {
            replay.proposals.push((request, response.clone()));
        }
        Ok(response)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, Halt> {
        self.call(Kind::ExtendVote, request, |app, request| {
            app.extend_vote(request)
        })
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt> {
        self.call(Kind::VerifyVoteExtension, request, |app, request| {
            app.verify_vote_extension(request)
        })
    }

    fn save_block(
        &mut self,
        block: &Block,
        parts: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
    ) -> Result<(), Halt> {
        // A height whose block was stored is not replayed.
        self.go_live()?;
        self.store
            .save_block(block, parts, commit, witnesses)
            .map_err(failed("the block store"))
    }

    fn end_height(&mut self, height: i64, response: &ResponseProcessProposal) -> Result<(), Halt> {
        // The block reaches the disk with it.
        self.store
            .save_response(height, response)
            .map_err(failed("the state store"))?;
        let chain = &self.chain;
        let is_due = chain.params.releases_seeds() && response.seed_required;
        let Some(seeds) = self.seeds.as_ref().filter(|_| is_due) else {
            return Ok(());
        };
        let outcome = chain.outcome(self.bls.as_ref(), Changes::from(response));
        let next = outcome.map_err(|error| Halt(error.to_string()))?.validators;
        seeds
            .begin(height, &chain.params, &chain.validators, &next)
            .map_err(failed("the seed of a block"))
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, Halt> {
        self.app
            .finalize_block(request)
            .map_err(|error| Halt(format!("the application: {error}")))
    }

    fn order(&mut self, height: i64) -> Result<Arc<Order>, Halt> {
        self.other()?.order(height).map_err(failed("the orders"))
    }

    fn block_seed(&mut self, height: i64) -> Result<BlockSeed, Halt> {
        let seed = self.store.block_seed(height);
        seed.map_err(failed("the seed of a block"))?
            .ok_or_else(|| Halt(format!("the seed of block {height} is gone")))
    }

    fn completed_commit(&mut self, height: i64) -> Result<Option<Commit>, Halt> {
        let other = self.other()?;
        other
            .completed_commit(height)
            .map_err(failed("the completed blocks"))
    }

    fn check_order(&mut self, request: RequestProcessProposal) -> Result<bool, Halt> {
        let encoded = request.encode_to_vec();
        let parts = self.answer(Kind::CheckOrder, &encoded, |host| {
            let is_good = host
                .app
                .check_order(&request)
                .map_err(|error| Halt(format!("the application: {error}")))?;
            Ok(vec![vec![u8::from(is_good)]])
        })?;
        Ok(parts == [[1]])
    }

    fn check_completed_commit(
        &mut self,
        height: i64,
        commit: Option<&Commit>,
    ) -> Result<bool, Halt> {
        let other = self.other()?;
        other
            .check_completed_commit(height, commit)
            .map_err(failed("the completed blocks"))
    }

    fn decided(&mut self, decided: Decided<'_>) -> Result<(), Halt> {
        self.store
            .follow(&decided)
            .map_err(failed("the state store"))?;
        self.chain = Arc::new(decided.state.clone());
        let (height, transactions) = (decided.block.height(), &decided.block.transactions);
        match is_order_chain(&self.chain.chain_id) {
            true => self.transactions.ordered(height, transactions),
            false => {
                let results = &decided.response.tx_results;
                self.transactions.decided(height, transactions, results);
                self.take_back(height, transactions);
            }
        }
        self.transactions.follow_params(&self.chain.params);
        self.tell_app();
        self.evidence
            .follow(self.chain.clone(), &decided.block.evidence)
            .map_err(failed("the evidence"))?;
        self.tell_guard()?;
        self.start_log(&decided.beginning)
    }
}
