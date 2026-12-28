//! Tenderdash v3.0.0-dev.1's hand-written scenarios for its state machine, told to the engine's.
//!
//! Each test names the Go test it comes from. Go sets some of a round's state by hand, where these
//! tests send the inputs that lead there. The node's own messages come back to it at once, as Go
//! handles them before those of peers.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use platform_consensus::machine::{
    Beginning, BlockAndParts, Config, Decided, Env, Halt, Input, Machine, Output, Peer, RoundState,
    SignRequest, Signatures, Silence, SkipSignature, Step, Timeout, Witnessed,
};
use platform_consensus::merkle;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::{
    CommitInfo, ExtendVoteExtension, RequestExtendVote, RequestFinalizeBlock,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension,
};
use platform_consensus::proto::consensus as wire;
use platform_consensus::proto::consensus::message::Sum;
use platform_consensus::proto::types as pb;
use platform_consensus::proto::types::{DuplicateVoteEvidence, VoteExtensionType};
use platform_consensus::{
    BitArray, Block, BlockId, ChainState, Commit, ConsensusError, ConsensusParams, Message, Part,
    PartSet, PartSetHeader, Proposal, ProposerHeartbeat, RoundSkipVote, SignatureScheme, Time,
    Vote, VoteType, MILLISECOND, SECOND,
};
use platform_consensus_node::{Gossip, GossipSettings, MemoryDatabase, Store, View, Wire};
use platform_consensus_sim::world::{
    genesis_params, hash, offered, with_witness, witness_parts, App, Pretend, Quorum, World,
};
use prost::Message as _;

const GENESIS: Time = Time(1_700_000_000_000_000_000);
/// The other validators of a network of four, when the node is the first.
const OTHERS: [usize; 3] = [1, 2, 3];
const UNLOCKED: (i32, Option<BlockId>) = (-1, None);

/// What the node asked of its application and its block store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Prepare,
    Process,
    Extend,
    VerifyPrecommit,
    VerifyCommit,
    Save,
    Finalize,
}
use Call::*;

/// Which precommits of other validators the application accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Precommits {
    All,
    /// Those for the block and round it processed last.
    LastProcessed,
    None,
}

/// Everything around the machine: clock, signer, application and stores.
///
/// The application answers as Drive does, from the proposal it processed last, and a call that
/// does not fit that proposal fails the test.
struct Outside {
    world: World,
    app: App,
    quorum: Arc<Quorum>,
    validator: Option<[u8; 32]>,
    chain_id: String,
    now: Time,
    transactions: Vec<Vec<u8>>,
    /// The height, the round and the block hash it processed last.
    processed: Option<(i64, i32, Vec<u8>)>,
    /// Whether it processes a second block in the round it processed last.
    replaces_blocks: bool,
    refused_rounds: Vec<i32>,
    is_gone: bool,
    accepted_precommits: Precommits,
    /// The extensions a commit must have.
    expected: Vec<ExtendVoteExtension>,
    /// The extensions it gives to precommits, when those are others.
    extended: Option<Vec<ExtendVoteExtension>>,
    calls: Vec<(i64, i32, Call)>,
    prepared: Vec<RequestPrepareProposal>,
    extend_requests: Vec<RequestExtendVote>,
    verified: Vec<RequestVerifyVoteExtension>,
    finalized: Vec<RequestFinalizeBlock>,
    saved: Vec<(Block, Commit)>,
    saved_witnesses: Vec<Option<PartSetHeader>>,
    /// The inputs it was given to log.
    logged: Vec<Input>,
}

fn broken(error: ConsensusError) -> Halt {
    Halt(format!("the made-up application: {error}"))
}

impl Outside {
    fn has_processed(&self, height: i64, round: i32, hash: &[u8]) -> bool {
        self.processed
            .as_ref()
            .is_some_and(|last| (last.0, last.1, last.2.as_slice()) == (height, round, hash))
    }
}

impl Env for Outside {
    fn now(&mut self) -> Result<Time, Halt> {
        Ok(self.now)
    }

    fn log(&mut self, input: &Input) -> Result<(), Halt> {
        self.logged.push(input.clone());
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Halt> {
        Ok(())
    }

    fn sign(&mut self, request: SignRequest<'_>, _: i64) -> Result<Option<Signatures>, Halt> {
        let member = self.validator.expect("only a validator signs");
        Ok(match request {
            SignRequest::Proposal(proposal) => self
                .quorum
                .sign(&member, &proposal.sign_item(&self.chain_id))
                .map(|signature| Signatures {
                    signature,
                    extensions: Vec::new(),
                }),
            SignRequest::Vote { vote, .. } => {
                let mut vote = vote.clone();
                self.quorum
                    .sign_vote(&self.chain_id, &mut vote)
                    .map(|()| Signatures {
                        signature: vote.signature,
                        extensions: vote
                            .extensions
                            .into_iter()
                            .map(|extension| extension.signature)
                            .collect(),
                    })
            }
            SignRequest::SeedShare { .. } => None,
        })
    }

    fn pending_evidence(&mut self, _: i64) -> Result<(Vec<DuplicateVoteEvidence>, i64), Halt> {
        Ok((Vec::new(), 0))
    }

    fn check_evidence(&mut self, _: &[DuplicateVoteEvidence]) -> Result<bool, Halt> {
        Ok(true)
    }

    fn transactions(&mut self, _: i64, _: i64, _: i64) -> Result<Vec<Witnessed>, Halt> {
        Ok(self.transactions.iter().cloned().map(offered).collect())
    }

    fn remove_transaction(&mut self, _: &[u8]) -> Result<(), Halt> {
        Ok(())
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt> {
        self.calls.push((request.height, request.round, Prepare));
        self.processed = None;
        let app = self.app.clone();
        let response = app.prepare(&mut self.world, &request).map_err(broken)?;
        self.prepared.push(request);
        Ok(response)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt> {
        let (height, round) = (request.height, request.round);
        self.calls.push((height, round, Process));
        if self.is_gone {
            return Err(Halt("the application is gone".to_string()));
        }
        let last = self.processed.take();
        let app = self.app.clone();
        let mut response = app.process(&mut self.world, &request).map_err(broken)?;
        if self.refused_rounds.contains(&round) {
            response.status = ProposalStatus::Reject.into();
            return Ok(response);
        }
        let is_replaced =
            last.is_some_and(|last| (last.0, last.1) == (height, round) && last.2 != request.hash);
        assert!(
            self.replaces_blocks || !is_replaced,
            "another block for a round that was processed last"
        );
        self.processed = Some((height, round, request.hash));
        Ok(response)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, Halt> {
        self.calls.push((request.height, request.round, Extend));
        assert!(
            self.has_processed(request.height, request.round, &request.hash),
            "extensions for a block that was not processed last"
        );
        self.extend_requests.push(request);
        Ok(ResponseExtendVote {
            vote_extensions: self.extended.as_ref().unwrap_or(&self.expected).clone(),
        })
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt> {
        let (height, round) = (request.height, request.round);
        let is_processed = self.has_processed(height, round, &request.hash);
        let is_accepted = if request.validator_pro_tx_hash.is_empty() {
            self.calls.push((height, round, VerifyCommit));
            assert!(
                is_processed,
                "a commit of a block that was not processed last"
            );
            request.vote_extensions == self.expected
        } else {
            self.calls.push((height, round, VerifyPrecommit));
            match self.accepted_precommits {
                Precommits::All => true,
                Precommits::LastProcessed => is_processed,
                Precommits::None => false,
            }
        };
        self.verified.push(request);
        Ok(ResponseVerifyVoteExtension {
            status: if is_accepted {
                VerifyStatus::Accept
            } else {
                VerifyStatus::Reject
            }
            .into(),
        })
    }

    fn save_block(
        &mut self,
        block: &Block,
        _: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
    ) -> Result<(), Halt> {
        self.saved_witnesses
            .push(witnesses.map(|parts| parts.header().clone()));
        self.calls.push((commit.height, commit.round, Save));
        self.saved.push((block.clone(), commit.clone()));
        Ok(())
    }

    fn end_height(&mut self, _: i64, _: &ResponseProcessProposal) -> Result<(), Halt> {
        Ok(())
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, Halt> {
        self.calls.push((request.height, request.round, Finalize));
        assert!(
            self.has_processed(request.height, request.round, &request.hash),
            "the decision on a block that was not processed last"
        );
        let response = self.app.finalize(&request);
        self.finalized.push(request);
        Ok(response)
    }

    fn decided(&mut self, _: Decided<'_>) -> Result<(), Halt> {
        Ok(())
    }
}

/// Made-up signatures that count how often one is checked.
struct CountingScheme(Arc<AtomicUsize>);

impl SignatureScheme for CountingScheme {
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed);
        Pretend.verify(public_key, sign_hash, signature)
    }

    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError> {
        Pretend.recover_signature(shares)
    }

    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError> {
        Pretend.recover_public_key(shares)
    }
}

/// A network, of which one node is run. Its validators take turns to propose, from the first one.
struct Network {
    validators: usize,
    /// The node's validator, by its position in the set.
    own: Option<usize>,
    params: ConsensusParams,
    config: Config,
    genesis: Time,
}

fn network(validators: usize) -> Network {
    Network {
        validators,
        own: Some(0),
        params: genesis_params(0),
        config: Config {
            create_empty_blocks: true,
            create_empty_blocks_interval: 0,
            proposed_app_version: 7,
            times_repeated_blocks: true,
        },
        genesis: GENESIS,
    }
}

impl Network {
    fn node(self) -> Node {
        // Two thirds of the validators and one more decide, as this quorum type has no threshold.
        let mut world = World::new(1, 100, self.validators).pretending();
        let quorum = world.quorum(0).expect("a quorum");
        let validator = self
            .own
            .map(|index| quorum.set.validators[index].pro_tx_hash);
        let chain = ChainState {
            chain_id: "scenarios".to_string(),
            initial_height: 1,
            last_height: 0,
            last_block_id: BlockId::default(),
            last_block_time: self.genesis.into(),
            last_core_chain_locked_height: 1,
            last_validators: quorum.set.clone(),
            validators: quorum.set.clone(),
            params: self.params,
            last_app_version: 0,
            last_app_hash: vec![5; 32],
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        };
        let outside = Outside {
            world,
            app: App {
                extends_votes: false,
                is_picky: false,
            },
            quorum,
            validator,
            chain_id: chain.chain_id.clone(),
            now: GENESIS,
            transactions: Vec::new(),
            processed: None,
            replaces_blocks: false,
            refused_rounds: Vec::new(),
            is_gone: false,
            accepted_precommits: Precommits::All,
            expected: Vec::new(),
            extended: None,
            calls: Vec::new(),
            prepared: Vec::new(),
            extend_requests: Vec::new(),
            verified: Vec::new(),
            finalized: Vec::new(),
            saved: Vec::new(),
            saved_witnesses: Vec::new(),
            logged: Vec::new(),
        };
        Node::new(self.config, outside, Arc::new(chain), None)
    }

    /// A node that enters a round of the first height.
    fn start(self, round: i32) -> Node {
        let mut node = self.node();
        node.start(round);
        node
    }
}

struct Node {
    machine: Machine,
    config: Config,
    outside: Outside,
    checked_signatures: Arc<AtomicUsize>,
    /// The node's own messages, which come back to it.
    own: VecDeque<Message>,
    /// The height from which on they do not, as a single validator would never stop.
    last_height: i64,
    timer: Option<Timeout>,
    watch: Option<(Silence, i64)>,
    signing: Option<Silence>,
    /// Every vote the node signed.
    cast: Vec<Arc<Vote>>,
    outputs: Vec<Output>,
}

impl Node {
    fn new(
        config: Config,
        outside: Outside,
        chain: Arc<ChainState>,
        last_commit: Option<Arc<Commit>>,
    ) -> Self {
        let checked_signatures = Arc::new(AtomicUsize::new(0));
        let machine = Machine::new(
            config.clone(),
            outside.validator,
            Arc::new(CountingScheme(checked_signatures.clone())),
            chain,
            last_commit,
            Beginning::fresh(outside.now),
        )
        .expect("a machine");
        Self {
            machine,
            config,
            outside,
            checked_signatures,
            own: VecDeque::new(),
            last_height: i64::MAX,
            timer: None,
            watch: None,
            signing: None,
            cast: Vec::new(),
            outputs: Vec::new(),
        }
    }

    /// The node after a restart, with nothing but its last block.
    fn restart(self) -> Self {
        let chain = self.machine.chain().clone();
        let last_commit = self.machine.state().last_commit.clone();
        Self::new(self.config, self.outside, chain, last_commit)
    }

    fn step(&mut self, input: Input) -> Result<(), Halt> {
        for output in self.machine.step(input, &mut self.outside)? {
            match &output {
                Output::Enqueue(message) => {
                    if let Message::Vote(vote) = message {
                        let key = |vote: &Vote| (vote.height, vote.round, vote.vote_type);
                        assert!(
                            self.cast.iter().all(|cast| key(cast) != key(vote)),
                            "the node votes twice: {vote:?}"
                        );
                        self.cast.push(vote.clone());
                    }
                    self.own.push_back(message.clone());
                }
                Output::Schedule(timeout) => self.timer = Some(*timeout),
                Output::WatchProposer { silence, duration } => {
                    self.watch = Some((*silence, *duration))
                }
                Output::StopLiveness | Output::Announce(_) => self.watch = None,
                Output::SignRoundSkip { silence, .. } => {
                    assert!(self.signing.is_none(), "one skip vote is signed at a time");
                    self.signing = Some(*silence);
                }
                _ => {}
            }
            self.outputs.push(output);
        }
        Ok(())
    }

    fn input(&mut self, input: Input) {
        self.step(input).expect("the machine goes on");
        self.handle_own_messages();
    }

    fn handle_own_messages(&mut self) {
        while self.height() < self.last_height {
            let Some(message) = self.own.pop_front() else {
                break;
            };
            let input = Input::Message {
                message,
                from: None,
                received: self.outside.now,
            };
            self.step(input).expect("the machine goes on");
        }
    }

    fn start(&mut self, round: i32) {
        self.input(Input::Start);
        if round == 0 {
            self.time_out(Step::NewHeight);
        } else {
            self.input(Input::Signed {
                round: round - 1,
                lock: None,
            });
        }
        assert_eq!(self.round(), round);
    }

    /// Lets the wait of the current round's step run out.
    fn time_out(&mut self, step: Step) {
        let timeout = self.timer.take().expect("the timer is set");
        let here = (self.height(), self.round(), step);
        assert_eq!((timeout.height, timeout.round, timeout.step), here);
        let params = &self.machine.chain().params;
        match step {
            Step::Propose => assert_eq!(timeout.duration, params.propose_timeout(here.1)),
            Step::PrevoteWait | Step::PrecommitWait => {
                assert_eq!(timeout.duration, params.vote_timeout(here.1))
            }
            _ => {}
        }
        self.outside.now = self.outside.now.plus(timeout.duration.max(0));
        self.input(Input::Timeout(timeout));
    }

    fn deliver_at(&mut self, message: Message, peer: &str, received: Time) {
        self.input(Input::Message {
            message,
            from: Some(Peer {
                id: peer.to_string(),
                connection: 1,
            }),
            received,
        });
    }

    fn deliver(&mut self, message: Message) {
        self.deliver_at(message, "peer", self.outside.now);
    }

    fn state(&self) -> &RoundState {
        self.machine.state()
    }

    fn height(&self) -> i64 {
        self.state().height
    }

    fn round(&self) -> i32 {
        self.state().round
    }

    fn place(&self) -> (i64, i32, Step) {
        (self.height(), self.round(), self.state().step)
    }

    fn lock(&self) -> (i32, Option<BlockId>) {
        let state = self.state();
        let id = state.locked.as_ref().map(|locked| locked.id.clone());
        (state.locked_round, id)
    }

    fn valid(&self) -> (i32, Option<BlockId>) {
        let state = self.state();
        let id = state.valid.as_ref().map(|valid| valid.id().clone());
        (state.valid_round, id)
    }

    /// The round's block, which is complete.
    fn block(&self) -> BlockAndParts {
        let state = self.state();
        BlockAndParts {
            block: state.proposal_block.clone().expect("a block"),
            parts: state.proposal_parts.clone().expect("its parts"),
        }
    }

    fn witness_verdict(&self) -> Option<bool> {
        self.state().witnesses.as_ref()?.verdict
    }

    fn proposal(&self) -> &Proposal {
        self.state().proposal.as_ref().expect("a proposal")
    }

    fn own_vote(&self, vote_type: VoteType, round: i32) -> &BlockId {
        let place = (self.height(), round, vote_type);
        let vote = self
            .cast
            .iter()
            .find(|vote| (vote.height, vote.round, vote.vote_type) == place);
        &vote.expect("the node voted").block_id
    }

    fn own_prevote(&self, round: i32) -> &BlockId {
        self.own_vote(VoteType::Prevote, round)
    }

    fn own_precommit(&self, round: i32) -> &BlockId {
        self.own_vote(VoteType::Precommit, round)
    }

    fn saw(&self, name: &str, height: i64, round: i32) -> bool {
        self.outputs.iter().any(|output| match output {
            Output::Event(event) => {
                (event.kind.name(), event.height, event.round) == (name, height, round)
            }
            _ => false,
        })
    }

    /// The application's and the store's calls for the first height since the last time.
    fn calls(&mut self) -> Vec<(Call, i32)> {
        std::mem::take(&mut self.outside.calls)
            .into_iter()
            .filter(|(height, ..)| *height == 1)
            .map(|(_, round, call)| (call, round))
            .collect()
    }

    fn rounds_of(calls: &[(Call, i32)], wanted: Call) -> Vec<i32> {
        calls
            .iter()
            .filter(|(call, _)| *call == wanted)
            .map(|(_, round)| *round)
            .collect()
    }

    fn member(&self, index: usize) -> [u8; 32] {
        self.outside.quorum.set.validators[index].pro_tx_hash
    }

    fn proposer(&self, round: i32) -> usize {
        self.machine
            .chain()
            .proposer_index(round)
            .expect("a proposer")
    }

    /// A block of the current height that a validator could make.
    fn make_block(&mut self, proposer: usize, transaction: &str) -> BlockAndParts {
        let time = if self.height() == 1 {
            self.machine.chain().last_block_time.into()
        } else {
            self.outside.now
        };
        self.make_block_at(proposer, transaction, time)
    }

    fn make_block_at(&mut self, proposer: usize, transaction: &str, time: Time) -> BlockAndParts {
        self.make_block_of(proposer, transaction.as_bytes().to_vec(), time)
    }

    fn make_block_of(
        &mut self,
        proposer: usize,
        transaction: Vec<u8>,
        time: Time,
    ) -> BlockAndParts {
        let proposer = self.member(proposer);
        let chain = self.machine.chain().clone();
        let last_commit = self.state().last_commit.clone();
        let last_commit = last_commit.map_or_else(Commit::empty, |commit| Commit::clone(&commit));
        let app = self.outside.app.clone();
        let (block, parts) = app
            .block(
                &mut self.outside.world,
                &Pretend,
                &chain,
                proposer,
                time,
                &last_commit,
                vec![transaction],
                None,
            )
            .expect("a block");
        BlockAndParts { block, parts }
    }

    fn sign_proposal(&self, signer: usize, proposal: &mut Proposal) {
        let item = proposal.sign_item(&self.outside.chain_id);
        let signature = self.outside.quorum.sign(&self.member(signer), &item);
        proposal.signature = signature.expect("a signature");
    }

    /// The proposal of a round's proposer.
    fn make_proposal(&self, round: i32, pol_round: i32, id: &BlockId, time: Time) -> Proposal {
        let mut proposal = Proposal {
            height: self.height(),
            round,
            pol_round,
            block_id: id.clone(),
            witnesses: None,
            timestamp: time,
            signature: Vec::new(),
            core_chain_locked_height: self.machine.chain().last_core_chain_locked_height,
            core_chain_lock_update: None,
        };
        self.sign_proposal(self.proposer(round), &mut proposal);
        proposal
    }

    fn deliver_parts(&mut self, block: &BlockAndParts) {
        let (height, round) = (self.height(), self.round());
        for index in 0..block.parts.count() as usize {
            let part = block.parts.get(index).expect("a part").clone();
            self.deliver(Message::BlockPart {
                height,
                round,
                part,
            });
        }
    }

    /// Delivers a round's proposal with its block.
    fn propose(&mut self, round: i32, pol_round: i32, block: &BlockAndParts) {
        let proposal = self.make_proposal(round, pol_round, block.id(), block.block.time());
        self.deliver(Message::Proposal(proposal));
        self.deliver_parts(block);
    }

    fn make_vote(
        &self,
        voter: usize,
        vote_type: VoteType,
        round: i32,
        id: &BlockId,
        extensions: &[ExtendVoteExtension],
    ) -> Arc<Vote> {
        let vote = self.outside.quorum.vote(
            &self.outside.chain_id,
            &self.member(voter),
            vote_type,
            (self.height(), round),
            id,
            unsigned(extensions),
        );
        Arc::new(vote.expect("a vote"))
    }

    fn prevote(&mut self, voters: &[usize], round: i32, id: &BlockId) {
        self.vote(voters, VoteType::Prevote, round, id, &[]);
    }

    fn precommit(&mut self, voters: &[usize], round: i32, id: &BlockId) {
        self.vote(voters, VoteType::Precommit, round, id, &[]);
    }

    fn vote(
        &mut self,
        voters: &[usize],
        vote_type: VoteType,
        round: i32,
        id: &BlockId,
        extensions: &[ExtendVoteExtension],
    ) {
        let votes: Vec<_> = voters
            .iter()
            .map(|voter| self.make_vote(*voter, vote_type, round, id, extensions))
            .collect();
        for vote in votes {
            self.deliver(Message::Vote(vote));
        }
    }

    /// Has everyone else precommit nil, and the round run out.
    fn give_up_round(&mut self) {
        let round = self.round();
        let own = self.outside.validator;
        let others: Vec<_> = (0..self.outside.quorum.set.validators.len())
            .filter(|index| Some(self.member(*index)) != own)
            .collect();
        self.precommit(&others, round, &nil());
        self.time_out(Step::PrecommitWait);
        assert_eq!(self.round(), round + 1);
    }

    /// Locks the first of four validators on its own block in round 0.
    fn lock_own_block(&mut self) -> BlockAndParts {
        let block = self.block();
        assert_eq!(self.own_prevote(0), block.id());
        self.prevote(&OTHERS, 0, block.id());
        assert!(self.saw("Lock", 1, 0));
        assert_eq!(self.own_precommit(0), block.id());
        assert_eq!(self.lock(), (0, Some(block.id().clone())));
        block
    }

    fn make_commit(&self, round: i32, id: &BlockId, extensions: &[ExtendVoteExtension]) -> Commit {
        self.make_commit_at(self.height(), round, id, extensions)
    }

    fn make_commit_at(
        &self,
        height: i64,
        round: i32,
        id: &BlockId,
        extensions: &[ExtendVoteExtension],
    ) -> Commit {
        self.outside
            .quorum
            .commit(
                &self.outside.chain_id,
                (height, round),
                id,
                unsigned(extensions),
            )
            .expect("a commit")
    }

    fn connect(&mut self, peer: &str) {
        self.input(Input::PeerConnected(peer.to_string()));
    }

    fn send_commit(&mut self, commit: &Commit, peer: &str) {
        self.connect(peer);
        self.deliver_at(
            Message::Commit(Arc::new(commit.clone())),
            peer,
            self.outside.now,
        );
    }

    /// Whether the signatures of a commit are good, whatever the application thinks of it.
    fn is_authentic(&self, commit: &Commit) -> bool {
        let set = &self.outside.quorum.set;
        let chain_id = &self.outside.chain_id;
        set.verify_commit(&Pretend, chain_id, &commit.block_id, commit.height, commit)
            .is_ok()
    }

    /// The commits the node passes on to peers.
    fn relayed_commits(&self) -> Vec<Commit> {
        self.outputs
            .iter()
            .filter_map(|output| match output {
                Output::HasCommit(commit) => Some(Commit::clone(commit)),
                _ => None,
            })
            .collect()
    }

    fn reported_peers(&self) -> Vec<&str> {
        self.outputs
            .iter()
            .filter_map(|output| match output {
                Output::PeerError(peer) => Some(peer.id.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Checks that the first height ended with this commit.
    fn assert_committed(&self, commit: &Commit) {
        assert_eq!(self.height(), 2);
        let saved: Vec<_> = self
            .outside
            .saved
            .iter()
            .map(|(_, commit)| commit)
            .collect();
        assert_eq!(saved, [commit]);
        assert_eq!(self.state().last_commit.as_deref(), Some(commit));
    }

    /// Checks that a commit that was refused left nothing behind.
    fn assert_nothing_committed(&self) {
        let state = self.state();
        assert_eq!(state.height, 1);
        assert_eq!(state.commit, None);
        assert_eq!((state.commit_round, state.commit_time), (-1, None));
        assert!(state.step < Step::ApplyCommit);
        assert!(self.outside.saved.is_empty());
        assert!(self.relayed_commits().is_empty());
        assert!(self.reported_peers().is_empty());
    }
}

fn nil() -> BlockId {
    BlockId::default()
}

/// The ID of a block nobody has.
fn unknown_block() -> BlockId {
    BlockId {
        hash: vec![1; 32],
        part_set_header: PartSetHeader {
            total: 1,
            hash: vec![2; 32],
        },
        state_id: vec![3; 32],
    }
}

/// The ID with another block hash.
fn with_other_hash(id: &BlockId) -> BlockId {
    let mut other = id.clone();
    other.hash[0] ^= 0xff;
    other
}

fn complete(block: &pb::Block) -> BlockAndParts {
    let parts = PartSet::from_bytes(&block.encode_to_vec());
    BlockAndParts {
        block: Arc::new(Block::from_parts(&parts, &genesis_params(0)).expect("a block")),
        parts: Arc::new(parts),
    }
}

/// The block cut into parts of another size.
fn cut(block: &BlockAndParts, size: usize) -> BlockAndParts {
    let bytes = block.parts.bytes().expect("all parts");
    let chunks: Vec<_> = bytes.chunks(size).collect();
    let (root, proofs) = merkle::proofs(&chunks);
    let mut parts = PartSet::from_header(PartSetHeader {
        total: chunks.len() as u32,
        hash: root.to_vec(),
    });
    for (index, (chunk, proof)) in chunks.iter().zip(proofs).enumerate() {
        let part = Part::from_proto(pb::Part {
            index: index as u32,
            bytes: chunk.to_vec(),
            proof: Some(proof),
        });
        parts
            .add(Arc::new(part.expect("a part")))
            .expect("the part fits");
    }
    BlockAndParts {
        block: Arc::new(Block::from_parts(&parts, &genesis_params(0)).expect("a block")),
        parts: Arc::new(parts),
    }
}

fn unsigned(extensions: &[ExtendVoteExtension]) -> Vec<pb::VoteExtension> {
    extensions
        .iter()
        .map(|extension| pb::VoteExtension {
            r#type: extension.r#type,
            extension: extension.extension.clone(),
            signature: Vec::new(),
            sign_request_id: extension.sign_request_id.clone(),
        })
        .collect()
}

fn threshold_extension(content: &str) -> ExtendVoteExtension {
    ExtendVoteExtension {
        r#type: VoteExtensionType::ThresholdRecover.into(),
        extension: content.as_bytes().to_vec(),
        sign_request_id: None,
    }
}

fn withdrawal(name: &str) -> ExtendVoteExtension {
    ExtendVoteExtension {
        r#type: VoteExtensionType::ThresholdRecoverRaw.into(),
        extension: hash(&[name.as_bytes()]).to_vec(),
        sign_request_id: Some(format!("{name} request").into_bytes()),
    }
}

/// TestStateProposerSelection0
#[test]
fn should_let_the_next_validator_propose_at_the_next_height() {
    let mut node = network(4).start(0);
    assert_eq!(node.proposer(0), 0);
    let block = node.block();
    assert!(node.saw("CompleteProposal", 1, 0));

    node.precommit(&OTHERS, 0, block.id());

    assert!(node.saw("NewRound", 2, 0));
    assert_eq!(node.proposer(0), 1);
}

/// TestStateProposerSelection2
#[test]
fn should_let_the_next_validator_propose_in_the_next_round() {
    let mut node = network(4).start(2);
    for round in 2..6 {
        assert_eq!(node.round(), round);
        assert_eq!(node.proposer(round), round as usize % 4);
        node.give_up_round();
    }
    assert_eq!(node.calls(), [(Prepare, 4), (Process, 4)]);
}

/// TestStateEnterProposeNoPrivValidator
#[test]
fn should_wait_for_a_proposal_without_a_validator_key() {
    let mut node = Network {
        own: None,
        ..network(1)
    }
    .start(0);
    node.time_out(Step::Propose);
    assert!(node.saw("TimeoutPropose", 1, 0));
    assert_eq!(node.state().proposal, None);
    assert!(node.cast.is_empty());
}

/// TestStateEnterProposeYesPrivValidator
#[test]
fn should_propose_without_a_timeout_with_a_validator_key() {
    let mut node = network(1).node();
    node.last_height = 1;
    node.start(0);
    assert_eq!(node.place(), (1, 0, Step::Propose));
    let late = node.timer.expect("the wait for a proposal");

    node.last_height = 2;
    let input = node.own.pop_front().map(|message| Input::Message {
        message,
        from: None,
        received: node.outside.now,
    });
    node.input(input.expect("the node's proposal"));
    assert!(node.saw("CompleteProposal", 1, 0));
    assert_eq!(node.height(), 2);
    node.step(Input::Timeout(late))
        .expect("the machine goes on");
    assert!(!node.saw("TimeoutPropose", 1, 0));
}

/// Has the second of two validators propose a block that is not to be prevoted, in round 1, and
/// vote for it.
fn assert_not_voted_for(mut node: Node, proposal: Proposal, block: &BlockAndParts) {
    let id = proposal.block_id.clone();
    node.deliver(Message::Proposal(proposal));
    node.deliver_parts(block);
    assert_eq!(node.state().step, Step::Propose);
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());

    node.prevote(&[1], 1, &id);
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), UNLOCKED);
    assert_eq!(node.calls(), []);
    node.precommit(&[1], 1, &id);
    assert_eq!(node.height(), 1);
}

/// TestStateBadProposal
#[test]
fn should_prevote_nil_when_the_proposal_names_another_block_than_its_parts_make() {
    let mut node = network(2).start(1);
    let block = node.make_block(1, "bad");
    let id = with_other_hash(block.id());
    let proposal = node.make_proposal(1, -1, &id, block.block.time());
    assert_not_voted_for(node, proposal, &block);
}

/// TestStateOversizedBlock
#[test]
fn should_prevote_nil_on_a_block_that_is_too_large() {
    let mut params = genesis_params(0);
    params.block_max_bytes = 2_000;
    let mut node = Network {
        params,
        ..network(2)
    }
    .start(1);
    let block = node.make_block(1, &"x".repeat(2_001));
    let proposal = node.make_proposal(1, -1, block.id(), block.block.time());
    assert_not_voted_for(node, proposal, &block);
}

/// Decides height 1, and has a block of round 0 of height 2 become the valid block of the first
/// validator without a lock on it: its proposal and parts come after the prevotes, dated `delay`
/// after the block's time. Then lets rounds pass until it is the first validator's turn.
fn propose_with_valid_block(
    params: ConsensusParams,
    time: impl Fn(&Node) -> Time,
    delay: i64,
) -> (Node, BlockAndParts) {
    let network = Network {
        params,
        ..network(4)
    };
    propose_with_valid_block_in(network, time, delay)
}

fn propose_with_valid_block_in(
    network: Network,
    time: impl Fn(&Node) -> Time,
    delay: i64,
) -> (Node, BlockAndParts) {
    let mut node = network.start(0);
    let first = node.lock_own_block();
    node.precommit(&OTHERS, 0, first.id());
    assert_eq!(node.place(), (2, 0, Step::Propose));

    node.time_out(Step::Propose);
    let time = time(&node);
    let block = node.make_block_at(1, "valid", time);
    node.prevote(&OTHERS, 0, block.id());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(0), nil());
    let proposal = node.make_proposal(0, -1, block.id(), time);
    node.deliver_at(Message::Proposal(proposal), "peer", time.plus(delay));
    node.deliver_parts(&block);
    assert_eq!(node.valid(), (0, Some(block.id().clone())));
    assert_eq!(node.lock(), UNLOCKED);

    while node.round() < 3 {
        if node.round() > 0 {
            node.time_out(Step::Propose);
        }
        node.give_up_round();
    }
    assert_eq!(node.proposer(3), 0);
    assert!(node.saw("CompleteProposal", 2, 3));
    (node, block)
}

fn assert_proposed_new_block(node: &Node, valid: &BlockAndParts) {
    let block = node.block();
    assert_ne!(block.id(), valid.id());
    assert_eq!(node.proposal().pol_round, -1);
    assert_eq!(node.own_prevote(3), block.id());
}

/// TestStateProposalTime
#[test]
fn should_propose_the_valid_block_again_only_when_its_time_is_good() {
    let strict = || {
        let mut params = genesis_params(0);
        params.message_delay = 5 * MILLISECOND;
        params.precision = 10 * MILLISECOND;
        params
    };
    let now = |node: &Node| node.outside.now;
    let (node, valid) = propose_with_valid_block(strict(), now, 15 * MILLISECOND);
    assert_eq!(node.block().id(), valid.id());
    assert_eq!(node.proposal().pol_round, 0);
    assert_eq!(node.own_prevote(3), valid.id());

    let day = 24 * 3600 * SECOND;
    let tomorrow = |node: &Node| node.outside.now.plus(day);
    let before_the_last_block =
        |node: &Node| Time::from(node.machine.chain().last_block_time).plus(-SECOND);
    let cases = [
        propose_with_valid_block(strict(), tomorrow, -day),
        propose_with_valid_block(strict(), before_the_last_block, 31 * SECOND),
        propose_with_valid_block(strict(), now, 16 * MILLISECOND),
    ];
    for (node, valid) in &cases {
        assert_proposed_new_block(node, valid);
    }
}

/// TestProposeNewBlockOverUntimelyValidBlock
#[test]
fn should_propose_a_new_block_over_an_untimely_valid_block() {
    let now = |node: &Node| node.outside.now;
    let (node, valid) = propose_with_valid_block(genesis_params(0), now, 3600 * SECOND);
    assert_proposed_new_block(&node, &valid);
}

/// A network in which nobody asks for the time of a block that is proposed again.
fn network_without_times(validators: usize) -> Network {
    let mut network = network(validators);
    network.config.times_repeated_blocks = false;
    network
}

#[test]
fn should_propose_the_valid_block_again_however_late_it_came() {
    let now = |node: &Node| node.outside.now;
    let network = network_without_times(4);
    let (node, valid) = propose_with_valid_block_in(network, now, 3600 * SECOND);
    assert_eq!(node.block().id(), valid.id());
    assert_eq!(node.proposal().pol_round, 0);
    assert_eq!(node.own_prevote(3), valid.id());
}

/// The node misses the block of the first round, and gets it an hour late in the second.
#[test]
fn should_prevote_a_late_block_only_when_an_earlier_majority_was_for_it() {
    let late = |has_majority: bool, pol_round: i32| {
        let mut node = Network {
            own: Some(3),
            ..network_without_times(4)
        }
        .start(0);
        let first = node.make_block(0, "first");
        node.propose(0, -1, &first);
        node.prevote(&[0, 1, 2], 0, first.id());
        node.precommit(&[0, 1, 2], 0, first.id());
        assert_eq!(node.place(), (2, 0, Step::Propose));

        node.time_out(Step::Propose);
        let block = node.make_block(node.proposer(0), "late");
        let voted = if has_majority {
            block.id().clone()
        } else {
            nil()
        };
        node.prevote(&[0, 1, 2], 0, &voted);
        node.precommit(&[0, 1, 2], 0, &nil());
        node.time_out(Step::PrecommitWait);
        assert_eq!(node.round(), 1);

        let time = block.block.time();
        let proposal = node.make_proposal(1, pol_round, block.id(), time);
        node.deliver_at(
            Message::Proposal(proposal),
            "peer",
            time.plus(3600 * SECOND),
        );
        node.deliver_parts(&block);
        if node.machine.state().step == Step::Propose {
            node.time_out(Step::Propose);
        }
        (node.own_prevote(1).clone(), block.id().clone())
    };
    let (vote, block) = late(true, 0);
    assert_eq!(vote, block);
    for (has_majority, pol_round) in [(false, 0), (true, -1)] {
        assert_eq!(late(has_majority, pol_round).0, nil());
    }
}

/// TestStateLastBlockTimeInFuture
#[test]
fn should_wait_for_the_genesis_time_before_it_proposes() {
    let genesis = GENESIS.plus(25 * MILLISECOND);
    let mut node = Network {
        genesis,
        ..network(1)
    }
    .node();
    node.last_height = 2;
    node.start(0);
    assert_eq!(node.place(), (1, 0, Step::NewRound));
    assert_eq!(node.calls(), []);

    node.time_out(Step::NewRound);
    assert_eq!(node.outside.now, genesis);
    assert_eq!(node.height(), 2);
    assert_eq!(node.outside.saved[0].0.time(), genesis);
}

/// TestStateFullRound1
#[test]
fn should_decide_alone() {
    let mut node = network(1).node();
    node.last_height = 2;
    node.start(0);
    assert!(node.saw("NewRound", 1, 0));
    assert!(node.saw("CompleteProposal", 1, 0));
    assert!(node.saw("NewRound", 2, 0));
    let decided = &node.outside.saved[0].0.id;
    assert!(node.cast[..2].iter().all(|vote| vote.block_id == *decided));
    let last_commit = node.state().last_commit.as_ref().expect("a commit");
    assert_eq!(last_commit.block_id, *decided);
}

/// TestStateFullRoundNil
#[test]
fn should_vote_nil_without_a_proposal() {
    let mut node = network(1).node();
    node.input(Input::CatchUp { height: 1 });
    node.start(0);
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(0), nil());
    assert_eq!(*node.own_precommit(0), nil());
}

/// TestStateFullRound2
#[test]
fn should_wait_for_the_votes_of_the_second_validator() {
    let mut node = network(2).start(0);
    let block = node.block();
    assert_eq!(node.own_prevote(0), block.id());
    assert_eq!(node.state().step, Step::Prevote);

    node.prevote(&[1], 0, block.id());
    assert_eq!(node.own_precommit(0), block.id());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));
    assert_eq!(node.state().step, Step::Precommit);

    node.precommit(&[1], 0, block.id());
    assert_eq!(node.height(), 2);
}

/// TestStateLock_NoPOL
#[test]
fn should_keep_its_lock_while_the_other_validator_votes_for_other_blocks() {
    let mut node = network(2).start(0);
    let block = node.block();
    let lock = (0, Some(block.id().clone()));
    let other = with_other_hash(block.id());

    node.prevote(&[1], 0, block.id());
    assert_eq!(node.own_prevote(0), block.id());
    assert_eq!(node.own_precommit(0), block.id());
    assert_eq!(node.lock(), lock);
    node.precommit(&[1], 0, &other);
    node.time_out(Step::PrecommitWait);

    // The other validator's round, without a proposal.
    assert_eq!(node.round(), 1);
    node.time_out(Step::Propose);
    assert_eq!(node.state().proposal_block, None);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&[1], 1, &other);
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), lock);
    node.precommit(&[1], 1, &other);
    node.time_out(Step::PrecommitWait);

    // The node's own round, in which it proposes its locked block.
    assert_eq!(node.round(), 2);
    assert!(node.saw("CompleteProposal", 1, 2));
    assert_eq!(node.block(), block);
    assert_eq!(node.own_prevote(2), block.id());
    node.prevote(&[1], 2, &other);
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(2), nil());
    assert_eq!(node.lock(), lock);
    node.precommit(&[1], 2, &other);
    node.time_out(Step::PrecommitWait);

    // The other validator proposes a block of its own.
    assert_eq!(node.round(), 3);
    let second = node.make_block(1, "second");
    node.propose(3, -1, &second);
    assert!(node.saw("CompleteProposal", 1, 3));
    assert_eq!(*node.own_prevote(3), nil());
    node.prevote(&[1], 3, second.id());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(3), nil());
    assert_eq!(node.lock(), lock);
    node.precommit(&[1], 3, second.id());
    assert_eq!(node.height(), 1);
}

/// TestStateLock_POLUpdateLock
#[test]
fn should_move_its_lock_to_a_block_with_a_majority() {
    let mut node = network(4).start(0);
    node.lock_own_block();
    node.give_up_round();

    let second = node.make_block(1, "second");
    node.propose(1, -1, &second);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, second.id());
    assert!(node.saw("Lock", 1, 1));
    assert_eq!(node.own_precommit(1), second.id());
    assert_eq!(node.lock(), (1, Some(second.id().clone())));
}

/// TestStateLock_POLRelock
#[test]
fn should_lock_on_the_same_block_again() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();

    node.propose(1, 0, &block);
    assert_eq!(node.own_prevote(1), block.id());
    node.prevote(&OTHERS, 1, block.id());
    assert!(node.saw("Relock", 1, 1));
    assert_eq!(node.own_precommit(1), block.id());
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
}

/// TestStateLock_PrevoteNilWhenLockedAndMissProposal
#[test]
fn should_prevote_nil_when_locked_without_a_proposal() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();

    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, &nil());
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));
}

/// TestStateLock_PrevoteNilWhenLockedAndDifferentProposal
#[test]
fn should_prevote_nil_when_locked_on_another_block() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();

    let second = node.make_block(1, "second");
    node.propose(1, -1, &second);
    assert!(node.saw("CompleteProposal", 1, 1));
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, &nil());
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));
}

/// TestStateLock_POLDoesNotUnlock
#[test]
fn should_not_unlock_when_a_majority_votes_nil() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.precommit(&[1, 3], 0, &nil());
    node.precommit(&[2], 0, block.id());
    node.time_out(Step::PrecommitWait);

    for round in 1..=2 {
        assert_eq!(node.round(), round);
        let other = node.make_block(node.proposer(round), &format!("block {round}"));
        node.propose(round, -1, &other);
        assert!(node.saw("CompleteProposal", 1, round));
        assert_eq!(*node.own_prevote(round), nil());
        node.prevote(&OTHERS, round, &nil());
        assert_eq!(*node.own_precommit(round), nil());
        assert_eq!(node.lock(), (0, Some(block.id().clone())));
        node.give_up_round();
    }
}

/// TestStateLock_MissingProposalWhenPOLSeenDoesNotUpdateLock
#[test]
fn should_not_lock_on_a_block_it_does_not_have() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();

    let second = node.make_block(1, "second");
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, second.id());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));
}

/// TestStateLock_DoesNotLockOnOldProposal
#[test]
fn should_not_lock_on_a_block_of_an_earlier_round_without_a_new_proposal() {
    let mut node = network(4).start(0);
    let block = node.block();
    assert_eq!(node.own_prevote(0), block.id());
    node.prevote(&OTHERS, 0, &nil());
    assert_eq!(*node.own_precommit(0), nil());
    assert_eq!(node.lock(), UNLOCKED);
    node.give_up_round();

    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, block.id());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), UNLOCKED);
}

/// TestStateLock_POLSafety1
#[test]
fn should_not_unlock_on_late_prevotes_of_an_earlier_round() {
    let mut node = network(4).start(0);
    let first = node.block();
    assert_eq!(node.own_prevote(0), first.id());
    let late: Vec<_> = OTHERS
        .iter()
        .map(|voter| node.make_vote(*voter, VoteType::Prevote, 0, first.id(), &[]))
        .collect();
    node.give_up_round();
    assert_eq!(*node.own_precommit(0), nil());
    assert_eq!(node.lock(), UNLOCKED);

    let second = node.make_block(1, "second");
    node.propose(1, -1, &second);
    assert_eq!(node.own_prevote(1), second.id());
    node.prevote(&OTHERS, 1, second.id());
    assert_eq!(node.own_precommit(1), second.id());
    let lock = (1, Some(second.id().clone()));
    assert_eq!(node.lock(), lock);
    node.give_up_round();

    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(2), nil());
    node.outputs.clear();
    for vote in late {
        node.deliver(Message::Vote(vote));
    }
    let majority = node.machine.votes().prevote_majority(0);
    assert_eq!(majority, Some(first.id()));
    assert_eq!(node.place(), (1, 2, Step::Prevote));
    assert!(!node
        .outputs
        .iter()
        .any(|output| matches!(output, Output::NewRoundStep { .. })));
    assert_eq!(node.lock(), lock);
}

/// TestStateLock_POLSafety2
#[test]
fn should_not_prevote_a_block_whose_majority_is_older_than_its_lock() {
    let mut node = network(4).start(1);
    let first = node.make_block(0, "first");
    let second = node.make_block(1, "second");
    node.propose(1, -1, &second);
    assert_eq!(node.own_prevote(1), second.id());
    node.prevote(&OTHERS, 1, second.id());
    assert_eq!(node.own_precommit(1), second.id());
    let lock = (1, Some(second.id().clone()));
    assert_eq!(node.lock(), lock);
    node.precommit(&[1, 3], 1, &nil());
    node.precommit(&[2], 1, second.id());
    node.time_out(Step::PrecommitWait);

    node.propose(2, 0, &first);
    assert_eq!(node.state().step, Step::Propose);
    node.prevote(&OTHERS, 0, first.id());
    assert!(node.saw("CompleteProposal", 1, 2));
    assert_eq!(*node.own_prevote(2), nil());
    assert_eq!(node.lock(), lock);
}

/// TestState_PrevotePOLFromPreviousRound
#[test]
fn should_prevote_a_block_whose_majority_is_newer_than_its_lock() {
    let mut node = network(4).start(0);
    let first = node.lock_own_block();
    node.give_up_round();

    let second = node.make_block(1, "second");
    node.prevote(&OTHERS, 1, second.id());
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.give_up_round();
    assert_eq!(*node.own_precommit(1), nil());

    node.propose(2, 1, &second);
    assert!(node.saw("CompleteProposal", 1, 2));
    assert_eq!(node.own_prevote(2), second.id());
    node.prevote(&OTHERS, 2, &nil());
    assert_eq!(*node.own_precommit(2), nil());
    assert_eq!(node.lock(), (0, Some(first.id().clone())));
}

/// TestProposeValidBlock
#[test]
fn should_propose_the_valid_block_in_its_next_turn() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();

    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.precommit(&OTHERS, 1, &nil());
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));

    node.precommit(&OTHERS, 3, &nil());
    assert_eq!(node.round(), 3);
    node.time_out(Step::PrecommitWait);

    assert_eq!(node.round(), 4);
    assert!(node.saw("CompleteProposal", 1, 4));
    assert_eq!(node.block(), block);
    assert_eq!(node.valid(), (0, Some(block.id().clone())));
    assert_eq!(node.proposal().pol_round, 0);
    assert_eq!(node.proposal().block_id, *block.id());
}

/// What a node sends to its only peer.
#[derive(Default)]
struct Letters(Vec<Sum>);

impl Wire for Letters {
    fn send(&mut self, _: &str, _: u8, message: Sum) -> bool {
        self.0.push(message);
        true
    }
}

/// The others go on without a validator that lacks the block they agreed on, and with too few of
/// them the network needs it back.
#[test]
fn should_send_the_block_it_is_locked_on_to_a_peer_in_an_earlier_round() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();
    assert_eq!(node.round(), 1);

    let own = node.outside.validator;
    let member = node.outside.quorum.set.validators[1].pro_tx_hash;
    let store = Store::new(Arc::new(MemoryDatabase::default()));
    let sent_to = |header: PartSetHeader| {
        let mut gossip = Gossip::new(GossipSettings::default(), own, store.clone(), 1);
        let mut letters = Letters::default();
        gossip.follow(Arc::new(View::of(&node.machine)), 0);
        gossip.peer_up("peer".to_string(), member.to_vec(), 0);
        let from = Peer {
            id: "peer".to_string(),
            connection: 1,
        };
        let messages = [
            Sum::NewRoundStep(wire::NewRoundStep {
                height: 1,
                round: 0,
                step: Step::Precommit as u32,
                seconds_since_start_time: 0,
                last_commit_round: -1,
            }),
            Sum::NewValidBlock(wire::NewValidBlock {
                height: 1,
                round: 0,
                block_part_set_header: Some(header.to_proto()),
                block_parts: Some(BitArray::new(header.total as usize).to_proto()),
                is_commit: false,
                ..Default::default()
            }),
        ];
        for message in messages {
            let input = gossip.receive(&from, message, GENESIS, 0, &mut letters);
            input.expect("an honest peer");
        }
        for now in [0, 1000, 2000] {
            gossip.tick(GENESIS, now, &mut letters).expect("a store");
        }
        let parts = letters.0.into_iter();
        parts
            .filter(|message| matches!(message, Sum::BlockPart(_)))
            .count()
    };
    let header = block.parts.header().clone();
    assert_eq!(sent_to(header.clone()), header.total as usize);
    let other = PartSetHeader {
        hash: vec![9; 32],
        ..header
    };
    assert_eq!(sent_to(other), 0);
}

/// TestSetValidBlockOnDelayedPrevote
#[test]
fn should_take_a_valid_block_from_a_late_prevote() {
    let mut node = network(4).start(0);
    let block = node.block();
    assert_eq!(node.own_prevote(0), block.id());
    node.prevote(&[1], 0, block.id());
    node.prevote(&[2], 0, &nil());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(0), nil());
    assert_eq!(node.lock(), UNLOCKED);
    assert_eq!(node.valid(), (-1, None));

    node.outputs.clear();
    node.prevote(&[3], 0, block.id());
    assert_eq!(node.valid(), (0, Some(block.id().clone())));
    assert_eq!(node.state().valid, Some(block.clone()));
    assert_announced(&node, 0, block.id());
    assert_eq!(node.lock(), UNLOCKED);
}

fn assert_announced(node: &Node, in_round: i32, id: &BlockId) {
    assert!(node.outputs.iter().any(|output| matches!(
        output,
        Output::NewValidBlock { round, part_set_header, .. }
            if *round == in_round && *part_set_header == id.part_set_header
    )));
}

/// TestSetValidBlockOnDelayedProposal
#[test]
fn should_take_a_valid_block_from_a_late_block() {
    let mut node = network(4).start(1);
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    let block = node.make_block(1, "late");
    node.prevote(&OTHERS, 1, block.id());
    assert_announced(&node, 1, block.id());
    node.time_out(Step::PrevoteWait);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), UNLOCKED);

    // The proposal is for another round, so only the block counts.
    node.propose(2, -1, &block);
    assert!(node.saw("CompleteProposal", 1, 1));
    assert_eq!(node.state().proposal, None);
    assert_eq!(node.block(), block);
    assert_eq!(node.round(), 1);
    assert_eq!(node.valid(), (1, Some(block.id().clone())));
}

/// TestProcessProposalAccept
#[test]
fn should_prevote_a_block_only_when_the_application_accepts_it() {
    for refused_rounds in [vec![], vec![0]] {
        let is_refused = !refused_rounds.is_empty();
        let mut node = network(4).node();
        node.outside.refused_rounds = refused_rounds;
        node.start(0);
        assert!(node.saw("CompleteProposal", 1, 0));
        let id = if is_refused {
            nil()
        } else {
            node.block().id().clone()
        };
        assert_eq!(*node.own_prevote(0), id);
        assert_eq!(node.calls(), [(Prepare, 0), (Process, 0)]);
    }
}

/// TestFinalizeBlockCalled
#[test]
fn should_finalize_a_block_only_when_it_is_decided() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.precommit(&OTHERS, 0, block.id());
    assert_eq!((node.height(), node.round()), (2, 0));
    assert_eq!(node.outside.finalized.len(), 1);

    let mut node = network(4).start(0);
    node.prevote(&OTHERS, 0, &nil());
    node.give_up_round();
    assert_eq!((node.height(), node.round()), (1, 1));
    assert!(node.outside.finalized.is_empty());
    assert!(node.outside.verified.is_empty());
}

/// TestExtendVote
#[test]
fn should_ask_the_application_for_the_extensions_of_the_block_it_precommits() {
    let extensions = [threshold_extension("extension")];
    let mut node = network(4).node();
    node.outside.expected = extensions.to_vec();
    node.start(0);
    assert!(node.outside.extend_requests.is_empty());
    let block = node.lock_own_block();
    let hash = &block.id().hash;
    let request = RequestExtendVote {
        hash: hash.clone(),
        height: 1,
        round: 0,
    };
    assert_eq!(node.outside.extend_requests, [request]);

    node.vote(&OTHERS, VoteType::Precommit, 0, block.id(), &extensions);
    assert_eq!(node.height(), 2);
    let verified = &node.outside.verified;
    let voters: Vec<_> = verified
        .iter()
        .map(|request| request.validator_pro_tx_hash.clone())
        .collect();
    assert_eq!(
        voters,
        [node.member(1).to_vec(), node.member(2).to_vec(), vec![]]
    );
    assert!(verified.iter().all(|request| request.hash == *hash
        && (request.height, request.round) == (1, 0)
        && request.vote_extensions == extensions));
}

/// TestCorrectABCIRound
#[test]
fn should_name_the_round_to_the_application() {
    let mut node = network(4).start(0);
    for round in 0..4 {
        assert_eq!(node.round(), round);
        if round > 0 {
            node.time_out(Step::Propose);
        }
        node.give_up_round();
    }
    assert!(node.saw("CompleteProposal", 1, 4));
    let block = node.block();
    node.prevote(&OTHERS, 4, block.id());
    assert_eq!(node.own_prevote(4), block.id());
    assert_eq!(node.own_precommit(4), block.id());
    node.precommit(&OTHERS, 4, block.id());
    assert_eq!((node.height(), node.round()), (2, 0));
    assert_eq!(
        node.calls(),
        [
            (Prepare, 0),
            (Process, 0),
            (Prepare, 4),
            (Process, 4),
            (Extend, 4),
            (VerifyPrecommit, 4),
            (VerifyPrecommit, 4),
            (VerifyCommit, 4),
            (Save, 4),
            (Finalize, 4),
        ]
    );
}

/// TestVerifyVoteExtensionNotCalledOnAbsentPrecommit
#[test]
fn should_not_verify_the_extensions_of_a_precommit_that_never_came() {
    let extensions = [threshold_extension("extension")];
    let mut node = network(4).node();
    node.outside.expected = extensions.to_vec();
    node.start(0);
    let block = node.lock_own_block();
    node.vote(&[2, 3], VoteType::Precommit, 0, block.id(), &extensions);
    assert_eq!(node.height(), 2);
    let absent = node.member(1);
    assert_eq!(node.outside.verified.len(), 3);
    assert!(node
        .outside
        .verified
        .iter()
        .all(|request| request.validator_pro_tx_hash != absent));
}

/// TestPrepareProposalReceivesVoteExtensions
#[test]
fn should_give_the_last_extensions_to_the_application_that_makes_a_block() {
    let raw = ExtendVoteExtension {
        sign_request_id: None,
        ..withdrawal("raw")
    };
    let extensions = [raw, threshold_extension("deterministic")];
    let contents: Vec<_> = extensions
        .iter()
        .map(|extension| extension.extension.clone())
        .collect();
    let contents_of = |commit: &Option<CommitInfo>| {
        let commit = commit.as_ref().expect("a commit");
        let extensions = commit.threshold_vote_extensions.iter();
        extensions
            .map(|extension| extension.extension.clone())
            .collect::<Vec<_>>()
    };
    let mut node = network(4).node();
    node.outside.expected = extensions.to_vec();
    node.start(0);
    assert!(contents_of(&node.outside.prepared[0].local_last_commit).is_empty());

    let block = node.lock_own_block();
    node.vote(&OTHERS, VoteType::Precommit, 0, block.id(), &extensions);
    assert_eq!((node.height(), node.round()), (2, 0));
    assert_eq!(contents_of(&node.outside.finalized[0].commit), contents);

    node.precommit(&OTHERS, 3, &nil());
    assert_eq!((node.height(), node.round()), (2, 3));
    assert!(node.saw("CompleteProposal", 2, 3));
    let request = node.outside.prepared.last().expect("a request");
    assert_eq!((request.height, request.round), (2, 3));
    assert_eq!(contents_of(&request.local_last_commit), contents);
}

/// TestWaitingTimeoutOnNilPolka
#[test]
fn should_wait_for_more_precommits_before_the_next_round() {
    let mut node = network(4).start(0);
    node.precommit(&OTHERS, 0, &nil());
    assert_eq!(node.round(), 0);
    node.time_out(Step::PrecommitWait);
    assert!(node.saw("TimeoutWait", 1, 0));
    assert_eq!(node.round(), 1);
}

/// TestWaitingTimeoutProposeOnNewRound
#[test]
fn should_follow_prevotes_to_a_later_round_and_wait_for_its_proposal() {
    let mut node = network(4).start(0);
    assert_eq!(node.state().step, Step::Prevote);
    node.prevote(&OTHERS, 1, &nil());
    assert_eq!(node.place(), (1, 1, Step::Propose));
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
}

/// TestRoundSkipOnNilPolkaFromHigherRound
#[test]
fn should_follow_precommits_to_a_later_round_and_wait_for_more() {
    let mut node = network(4).start(0);
    assert_eq!(node.state().step, Step::Prevote);
    node.precommit(&OTHERS, 1, &nil());
    assert_eq!(node.round(), 1);
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), UNLOCKED);
    node.time_out(Step::PrecommitWait);
    assert_eq!(node.round(), 2);
}

/// TestWaitTimeoutProposeOnNilPolkaForTheCurrentRound
#[test]
fn should_wait_for_the_proposal_although_a_majority_prevoted_nil() {
    let mut node = network(4).start(1);
    node.prevote(&OTHERS, 1, &nil());
    assert_eq!(node.place(), (1, 1, Step::Propose));
    assert!(node.cast.is_empty());
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
}

/// TestEmitNewValidBlockEventOnCommitWithoutBlock
#[test]
fn should_announce_a_decided_block_it_does_not_have() {
    let mut node = network(4).start(1);
    let block = node.make_block(1, "decided");
    node.precommit(&OTHERS, 1, block.id());
    assert_announced(&node, 1, block.id());
    assert_eq!(node.place(), (1, 1, Step::ApplyCommit));
    assert_eq!(node.state().proposal_block, None);
    assert!(node.state().proposal_parts.as_ref().is_some_and(|parts| {
        *parts.header() == block.id().part_set_header && !parts.is_complete()
    }));
}

/// TestCommitFromPreviousRound
#[test]
fn should_decide_on_precommits_of_an_earlier_round() {
    let mut node = network(4).start(1);
    let block = node.make_block(0, "decided");
    node.outputs.clear();
    node.precommit(&OTHERS, 0, block.id());
    assert_announced(&node, 1, block.id());
    let position =
        |wanted: fn(&Output) -> bool| node.outputs.iter().position(wanted).expect("an output");
    let announced = position(|output| matches!(output, Output::NewValidBlock { .. }));
    let decided = position(|output| {
        matches!(
            output,
            Output::NewRoundStep {
                step: Step::ApplyCommit,
                ..
            }
        )
    });
    assert!(
        announced < decided,
        "the block is announced while proposing"
    );
    assert_eq!(node.state().proposal_block, None);
    assert_eq!(node.state().commit_round, 0);

    node.propose(0, -1, &block);
    assert!(node.saw("CompleteProposal", 1, 1));
    assert_eq!((node.height(), node.round()), (2, 0));
    let last_commit = node.state().last_commit.as_ref().expect("a commit");
    assert_eq!((last_commit.round, &last_commit.block_id), (0, block.id()));
}

/// TestStartNextHeightCorrectlyAfterTimeout
#[test]
fn should_start_the_next_height_after_a_precommit_that_came_late() {
    let mut config = network(4).config;
    config.create_empty_blocks = false;
    let mut node = Network {
        config,
        ..network(4)
    }
    .start(0);
    let block = node.lock_own_block();
    node.precommit(&[1], 0, &nil());
    node.precommit(&[2], 0, block.id());
    assert!(node.state().triggered_precommit_wait);
    node.time_out(Step::PrecommitWait);
    assert_eq!(node.round(), 1);

    node.precommit(&[3], 0, block.id());
    assert_eq!(node.place(), (2, 0, Step::NewRound));
    assert_eq!(node.outside.saved[0].0.id, *block.id());
    node.input(Input::TransactionsAvailable);
    assert_eq!(node.place(), (2, 0, Step::Propose));
    node.time_out(Step::Propose);
    assert!(node.saw("TimeoutPropose", 2, 0));
    assert!(!node.state().triggered_precommit_wait);
}

/// TestResetTimeoutPrecommitUponNewHeight
#[test]
fn should_forget_the_wait_for_precommits_at_the_next_height() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.precommit(&[1], 0, &nil());
    node.precommit(&[2], 0, block.id());
    assert!(node.state().triggered_precommit_wait);
    node.precommit(&[3], 0, block.id());
    assert_eq!((node.height(), node.round()), (2, 0));

    // A block must be younger than the last one.
    node.outside.now = node.outside.now.plus(SECOND);
    let second = node.make_block(1, "second");
    node.propose(0, -1, &second);
    assert!(node.saw("CompleteProposal", 2, 0));
    assert_eq!(node.own_prevote(0), second.id());
    assert!(!node.state().triggered_precommit_wait);
}

/// TestStateHalt1
#[test]
fn should_decide_on_a_precommit_that_comes_in_the_next_round() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.precommit(&[1], 0, &nil());
    node.precommit(&[2], 0, block.id());
    let late = node.make_vote(3, VoteType::Precommit, 0, block.id(), &[]);
    node.time_out(Step::PrecommitWait);

    assert_eq!(node.round(), 1);
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.deliver(Message::Vote(late));
    assert_eq!((node.height(), node.round()), (2, 0));
    assert_eq!(node.outside.saved[0].0.id, *block.id());
}

/// TestSignSameVoteTwice: that a signer gives the same signature again is its own affair. The
/// machine counts the vote once and sees no second vote in it.
#[test]
fn should_count_the_same_vote_once() {
    let mut node = network(4).start(0);
    let vote = node.make_vote(1, VoteType::Precommit, 0, &unknown_block(), &[]);
    let again = node.make_vote(1, VoteType::Precommit, 0, &unknown_block(), &[]);
    assert_eq!(vote, again);
    node.outputs.clear();
    node.deliver(Message::Vote(vote.clone()));
    node.deliver(Message::Vote(again));
    let counted: Vec<_> = node
        .outputs
        .iter()
        .filter(|output| !matches!(output, Output::Useful(_)))
        .collect();
    assert_eq!(counted, [&Output::HasVote(vote)]);
}

/// TestStateTimestamp_ProposalNotMatch
#[test]
fn should_prevote_nil_when_the_proposal_has_another_time_than_its_block() {
    let mut node = network(4).start(1);
    let block = node.make_block(1, "block");
    let time = block.block.time().plus(MILLISECOND);
    let proposal = node.make_proposal(1, -1, block.id(), time);
    node.deliver(Message::Proposal(proposal));
    node.deliver_parts(&block);
    assert!(node.saw("CompleteProposal", 1, 1));
    node.prevote(&OTHERS, 1, block.id());
    assert_eq!(*node.own_prevote(1), nil());
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), UNLOCKED);
}

/// TestStateTimestamp_ProposalMatch
#[test]
fn should_prevote_when_the_proposal_has_the_time_of_its_block() {
    let mut node = network(4).start(1);
    let block = node.make_block(1, "block");
    node.propose(1, -1, &block);
    assert!(node.saw("CompleteProposal", 1, 1));
    node.prevote(&OTHERS, 1, block.id());
    assert_eq!(node.own_prevote(1), block.id());
    assert_eq!(node.own_precommit(1), block.id());
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
}

/// The second of two validators, with a block the application has not run, and its commit.
fn node_with_unprocessed_block() -> (Node, Commit) {
    let mut node = Network {
        own: Some(1),
        ..network(2)
    }
    .start(0);
    node.time_out(Step::Propose);
    let block = node.make_block(0, "block");
    node.propose(0, -1, &block);
    assert_eq!(node.block(), block);
    assert_eq!(node.state().step, Step::Prevote);
    assert_eq!(node.calls(), []);
    let commit = node.make_commit(0, block.id(), &[]);
    (node, commit)
}

/// TestStateTryAddCommitCallsProcessProposal
#[test]
fn should_have_the_application_run_a_block_before_it_applies_a_commit() {
    let (mut node, commit) = node_with_unprocessed_block();
    node.send_commit(&commit, "peer");
    node.assert_committed(&commit);
    assert_eq!(
        node.calls(),
        [(Process, 0), (VerifyCommit, 0), (Save, 0), (Finalize, 0)]
    );
}

/// TestStateTryAddCommitPanicsOnClientError
#[test]
fn should_halt_when_the_application_is_gone() {
    let (mut node, commit) = node_with_unprocessed_block();
    node.outside.is_gone = true;
    let halted = node.step(Input::Message {
        message: Message::Commit(Arc::new(commit)),
        from: Some(Peer {
            id: "peer".to_string(),
            connection: 1,
        }),
        received: node.outside.now,
    });
    assert_eq!(halted, Err(Halt("the application is gone".to_string())));
    assert!(node.outside.saved.is_empty());
}

/// A node that is locked on its block of round 0, and that prevotes of the others for the block
/// took to round 1 before a proposal.
fn node_ahead_of_the_proposal() -> (Node, BlockAndParts) {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.prevote(&OTHERS, 1, block.id());
    assert_eq!(node.place(), (1, 1, Step::Propose));
    (node, block)
}

/// TestStateLock_RelockPolkaBeforeProposal
#[test]
fn should_lock_again_only_when_the_late_proposal_is_for_the_whole_block_id() {
    let (mut node, block) = node_ahead_of_the_proposal();
    let different = node.make_block(1, "different");
    let mut header_change = block.block.to_proto();
    let header = header_change.header.as_mut().expect("a header");
    header.core_chain_locked_height += 1;
    let same_hash = complete(&header_change);
    assert_eq!(same_hash.id().hash, block.id().hash);
    assert_ne!(same_hash.id(), block.id());

    node.propose(1, -1, &different);
    assert_not_locked_again(&node, &block);

    let (mut node, block) = node_ahead_of_the_proposal();
    node.propose(1, 0, &same_hash);
    assert_not_locked_again(&node, &block);

    let (mut node, block) = node_ahead_of_the_proposal();
    node.propose(1, 0, &block);
    assert_eq!(node.own_prevote(1), block.id());
    assert!(node.saw("Relock", 1, 1));
    assert_eq!(node.own_precommit(1), block.id());
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
    assert_eq!(node.valid(), (1, Some(block.id().clone())));
    assert_eq!(Node::rounds_of(&node.calls(), Extend), [0, 1]);
}

fn assert_not_locked_again(node: &Node, block: &BlockAndParts) {
    assert!(node.saw("CompleteProposal", 1, 1));
    assert_eq!(*node.own_prevote(1), nil());
    assert_eq!(*node.own_precommit(1), nil());
    assert_eq!(node.lock(), (0, Some(block.id().clone())));
    assert!(!node.saw("Relock", 1, 1));
    assert_eq!(node.outside.extend_requests.len(), 1);
}

/// TestStateLock_RelockLateProposalProcessesBeforeExtending
#[test]
fn should_have_a_late_proposal_run_before_it_locks_again() {
    let mut node = network(4).start(0);
    let block = node.lock_own_block();
    node.give_up_round();
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    node.calls();

    node.propose(1, 0, &block);
    assert_eq!(node.calls(), []);
    node.prevote(&OTHERS, 1, block.id());
    assert!(node.saw("Relock", 1, 1));
    assert_eq!(node.own_precommit(1), block.id());
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
    assert_eq!(node.valid(), (1, Some(block.id().clone())));
    assert_eq!(node.calls(), [(Process, 1), (Extend, 1)]);
}

/// TestStateLock_ReplacementProcessesExactBlock
#[test]
fn should_have_the_block_of_the_majority_run_in_place_of_another() {
    let mut node = network(4).start(0);
    node.outside.replaces_blocks = true;
    let block = node.lock_own_block();
    node.give_up_round();
    node.calls();

    let mut other = block.block.to_proto();
    let header = other.header.as_mut().expect("a header");
    header.proposer_pro_tx_hash = node.member(1).to_vec();
    let other = complete(&other);
    assert_ne!(other.id().hash, block.id().hash);
    assert_eq!(other.block.header.app_hash, block.block.header.app_hash);
    assert_eq!(
        other.block.header.results_hash,
        block.block.header.results_hash
    );
    node.propose(1, -1, &other);
    assert_eq!(*node.own_prevote(1), nil());
    assert_eq!(node.calls(), [(Process, 1)]);

    node.prevote(&OTHERS, 1, block.id());
    assert_eq!(node.state().proposal, None);
    assert_eq!(node.state().proposal_block, None);
    node.propose(1, 0, &block);
    assert_eq!(node.block(), block);
    node.time_out(Step::PrevoteWait);
    assert_eq!(node.calls(), [(Process, 1), (Extend, 1)]);
    assert_eq!(
        node.outside.extend_requests.last().map(|last| &last.hash),
        Some(&block.id().hash)
    );
    assert_eq!(node.own_precommit(1), block.id());
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
}

/// TestStateLock_SameHashDifferentPartsTakesNewLock
#[test]
fn should_take_a_new_lock_on_the_same_block_in_other_parts() {
    let mut node = network(4).start(0);
    let old = node.lock_own_block();
    node.give_up_round();

    let block = cut(&old, 64);
    assert!(block.parts.count() > 1);
    assert_eq!(block.id().hash, old.id().hash);
    assert_ne!(block.id().part_set_header, old.id().part_set_header);
    node.propose(1, -1, &block);
    assert_eq!(*node.own_prevote(1), nil());
    node.prevote(&OTHERS, 1, block.id());
    let majority = node.machine.votes().prevote_majority(1);
    assert_eq!(majority, Some(block.id()));
    assert!(node.saw("Lock", 1, 1));
    assert_eq!(node.lock(), (1, Some(block.id().clone())));
    let locked = node.state().locked.as_ref();
    assert_eq!(
        locked.and_then(|locked| locked.block.as_ref()),
        Some(&block)
    );
    assert_eq!(node.valid(), (1, Some(block.id().clone())));
}

/// A node that waits for the block of round 0, of which others may have commits. The application
/// wants a withdrawal in those.
struct CommitCase {
    node: Node,
    block: BlockAndParts,
    /// A commit the application accepts.
    good: Commit,
    /// The same commit without its extensions, which no signature covers.
    bad: Commit,
}

fn stripped(commit: &Commit) -> Commit {
    Commit {
        threshold_vote_extensions: Vec::new(),
        ..commit.clone()
    }
}

fn commit_case() -> CommitCase {
    commit_case_in(0)
}

/// The node is the last of four validators, whose turns are rounds 3, 7 and so on. It starts in
/// `round`, whose proposer has made the block.
fn commit_case_in(round: i32) -> CommitCase {
    let mut node = Network {
        own: Some(3),
        ..network(4)
    }
    .start(round);
    node.outside.expected = vec![withdrawal("withdrawal")];
    let block = node.make_block(node.proposer(round), "block");
    let good = node.make_commit(0, block.id(), &[withdrawal("withdrawal")]);
    let bad = stripped(&good);
    assert!(node.is_authentic(&bad));
    CommitCase {
        node,
        block,
        good,
        bad,
    }
}

impl CommitCase {
    /// A node that has the block already, and the application has run it.
    fn held() -> Self {
        let mut case = commit_case();
        let Self { node, block, .. } = &mut case;
        node.propose(0, -1, block);
        assert_eq!(node.own_prevote(0), block.id());
        assert_eq!(node.calls(), [(Process, 0)]);
        node.outputs.clear();
        case
    }

    fn commit(&self, round: i32) -> Commit {
        let extensions = [withdrawal("withdrawal")];
        self.node.make_commit(round, self.block.id(), &extensions)
    }

    fn complete_block(&mut self) {
        self.node.deliver_parts(&self.block);
    }

    /// Has the others decide, whose precommits have no extensions, before the block is here.
    fn deliver_own_quorum(&mut self) {
        self.node.precommit(&[0, 1, 2], 0, self.block.id());
        assert_eq!(self.node.state().step, Step::ApplyCommit);
        let calls = self.node.calls();
        assert_eq!(calls, [(VerifyPrecommit, 0); 3]);
    }
}

/// The calls for a commit that is refused while the application's extensions are not known yet,
/// and those for one that is accepted.
fn refused_first(round: i32) -> Vec<(Call, i32)> {
    vec![(VerifyCommit, round), (Extend, round)]
}

fn applied(round: i32) -> Vec<(Call, i32)> {
    vec![(VerifyCommit, round), (Save, round), (Finalize, round)]
}

fn run(round: i32) -> Vec<(Call, i32)> {
    vec![(Process, round)]
}

/// TestCommitExtensionsRejectedBeforeSave
#[test]
fn should_save_nothing_of_a_commit_whose_extensions_are_refused() {
    for (is_held, round) in [(true, 0), (false, 0), (false, 2), (true, 2)] {
        for change in ["strip", "duplicate", "other height"] {
            let mut case = if is_held {
                CommitCase::held()
            } else {
                commit_case()
            };
            let good = case.commit(round);
            let mut bad = stripped(&good);
            match change {
                "duplicate" => {
                    let extension = &good.threshold_vote_extensions[0];
                    bad.threshold_vote_extensions = vec![extension.clone(); 2];
                }
                "other height" => {
                    let id = case.block.id();
                    let old = case
                        .node
                        .make_commit_at(11, round, id, &[withdrawal("previous")]);
                    bad.threshold_vote_extensions = old.threshold_vote_extensions;
                }
                _ => {}
            }
            assert!(case.node.is_authentic(&bad));

            case.node.send_commit(&bad, "sender");
            if !is_held {
                assert_eq!(case.node.calls(), []);
                assert_eq!(case.node.state().commit.as_deref(), Some(&bad));
                case.complete_block();
            }
            let expected = if is_held && round == 0 {
                refused_first(0)
            } else {
                [run(round), refused_first(round)].concat()
            };
            assert_eq!(case.node.calls(), expected);
            case.node.assert_nothing_committed();
            assert_eq!(case.node.round(), if is_held { 0 } else { round });

            case.node.send_commit(&good, "sender");
            case.node.assert_committed(&good);
            assert_eq!(case.node.calls(), applied(round));
            assert_eq!(case.node.relayed_commits(), [good]);
        }
    }
}

/// TestRepeatedRejectedCommitKeepsRound
#[test]
fn should_stay_in_its_round_however_often_a_refused_commit_comes() {
    let mut case = CommitCase::held();
    let future = stripped(&case.commit(2));
    let place = case.node.place();
    let rounds: Vec<_> = case.node.machine.votes().rounds().collect();
    for _ in 0..50 {
        case.node.send_commit(&case.bad, "attacker");
        case.node.send_commit(&future, "attacker");
    }
    case.node.assert_nothing_committed();
    assert_eq!(case.node.place(), place);
    let rounds_after: Vec<_> = case.node.machine.votes().rounds().collect();
    assert_eq!(rounds_after, rounds);
    assert!(case.node.outputs.is_empty());

    case.node.calls();
    case.node.send_commit(&case.good, "honest");
    case.node.assert_committed(&case.good);
    // The later round's commits had the block run for their round.
    assert_eq!(case.node.calls(), [run(0), applied(0)].concat());
}

/// TestCommitRejectKeepsProcessedBlock
#[test]
fn should_keep_the_round_as_it_is_when_it_refuses_a_commit() {
    for is_proposer in [false, true] {
        let mut node = if is_proposer {
            let mut node = network(4).start(0);
            node.outside.expected = vec![withdrawal("withdrawal")];
            node
        } else {
            CommitCase::held().node
        };
        let block = node.block();
        let good = node.make_commit(0, block.id(), &[withdrawal("withdrawal")]);
        node.calls();
        node.outputs.clear();
        let before = node.state().clone();

        node.send_commit(&stripped(&good), "attacker");
        assert_eq!(*node.state(), before);
        assert!(node.outputs.is_empty(), "nothing is scheduled or proposed");
        node.send_commit(&good, "honest");
        node.assert_committed(&good);
        assert_eq!(node.calls(), [refused_first(0), applied(0)].concat());
    }
}

/// TestParkedCommitRejectTriesQueuedCommits
#[test]
fn should_try_the_commits_that_came_after_a_refused_one() {
    let attackers: Vec<_> = (0..40).map(|number| format!("attacker {number}")).collect();
    let honest_first = vec!["attacker", "honest"];
    let resends = vec!["attacker", "honest", "attacker", "attacker"];
    let mut many = vec!["attacker"];
    many.extend(attackers.iter().map(String::as_str));
    many.push("honest");
    for senders in [honest_first, resends, many] {
        let mut case = commit_case();
        for sender in senders {
            let commit = if sender == "honest" {
                &case.good
            } else {
                &case.bad
            };
            case.node.send_commit(commit, sender);
        }
        assert_eq!(case.node.state().commit.as_deref(), Some(&case.bad));
        assert_eq!(case.node.calls(), []);

        case.complete_block();
        case.node.assert_committed(&case.good);
        assert_eq!(
            case.node.calls(),
            [run(0), refused_first(0), applied(0)].concat()
        );
        assert_eq!(case.node.relayed_commits(), [case.good]);
        assert!(case.node.reported_peers().is_empty());
    }
}

/// TestQueuedCommitsAreAuthenticatedOnArrival, without the budget for signature checks, which the
/// machine does not have.
#[test]
fn should_check_the_signature_of_a_waiting_commit_when_it_comes() {
    let mut case = commit_case();
    let mut forged = case.good.clone();
    forged.threshold_block_signature[0] ^= 0xff;
    case.node.send_commit(&case.bad, "attacker");
    case.node.send_commit(&forged, "forger");
    assert_eq!(case.node.reported_peers(), ["forger"]);
    case.node.send_commit(&case.good, "honest");
    let checked = case.node.checked_signatures.load(Ordering::Relaxed);

    case.complete_block();
    case.node.assert_committed(&case.good);
    assert_eq!(
        case.node.calls(),
        [run(0), refused_first(0), applied(0)].concat()
    );
    assert_eq!(
        case.node.checked_signatures.load(Ordering::Relaxed),
        checked,
        "the commits are not checked again"
    );
    assert_eq!(case.node.reported_peers(), ["forger"]);
}

/// TestParkedCommitRejectAppliesQueuedFutureRound
#[test]
fn should_apply_a_waiting_commit_of_a_later_round() {
    let mut case = commit_case();
    let future = case.commit(2);
    case.node.send_commit(&case.bad, "attacker");
    case.node.send_commit(&future, "honest");
    case.complete_block();
    case.node.assert_committed(&future);
    assert_eq!(
        case.node.calls(),
        [run(0), refused_first(0), run(2), applied(2)].concat()
    );
    assert!(!case.node.saw("NewRound", 1, 2));
}

/// TestParkedCommitRejectWithoutReplacement
#[test]
fn should_go_on_with_the_round_when_every_waiting_commit_is_refused() {
    let mut case = commit_case();
    case.node.send_commit(&case.bad, "attacker");
    case.node.send_commit(&case.bad, "another attacker");
    case.node.outputs.clear();
    case.complete_block();
    case.node.assert_nothing_committed();
    assert_eq!(case.node.place(), (1, 0, Step::Propose));
    // A step to the decision would keep peers from sending their commits.
    assert!(!case
        .node
        .outputs
        .iter()
        .any(|output| matches!(output, Output::NewRoundStep { .. })));
    assert_eq!(case.node.block(), case.block);

    case.node.send_commit(&case.good, "honest");
    case.node.assert_committed(&case.good);
    assert_eq!(
        case.node.calls(),
        [run(0), refused_first(0), applied(0)].concat()
    );
}

/// TestParkedCommitRejectFallsBackToOwnPrecommits
#[test]
fn should_decide_with_its_own_precommits_when_a_waiting_commit_is_refused() {
    let mut case = commit_case();
    case.node.outside.expected = Vec::new();
    case.node.send_commit(&case.good, "attacker");
    case.deliver_own_quorum();
    case.complete_block();
    case.node.assert_committed(&case.bad);
    assert_eq!(
        case.node.calls(),
        [run(0), refused_first(0), applied(0)].concat()
    );
}

/// TestOwnPrecommitsCommitRejected
#[test]
fn should_wait_for_a_peers_commit_when_that_of_its_own_precommits_is_refused() {
    let mut case = commit_case();
    case.deliver_own_quorum();
    case.complete_block();
    assert_eq!(case.node.calls(), [run(0), refused_first(0)].concat());
    assert_eq!(case.node.height(), 1);
    assert_eq!(case.node.state().commit, None);
    assert!(case.node.outside.saved.is_empty());

    case.node.send_commit(&case.bad, "relayer");
    assert_eq!(case.node.calls(), [(VerifyCommit, 0)]);
    assert_eq!(case.node.height(), 1);
    case.node.send_commit(&case.good, "honest");
    case.node.assert_committed(&case.good);
    assert_eq!(case.node.calls(), applied(0));
}

/// TestAcceptedCommitDiscardsQueuedCandidates
#[test]
fn should_not_try_waiting_commits_after_an_accepted_one() {
    let mut case = commit_case();
    case.node.send_commit(&case.good, "honest");
    case.node.send_commit(&case.bad, "attacker");
    case.complete_block();
    case.node.assert_committed(&case.good);
    assert_eq!(case.node.calls(), [run(0), applied(0)].concat());
}

/// TestParkedCommitsAreTriedRoundByRound
#[test]
fn should_try_waiting_commits_one_round_after_the_other() {
    let cases = [
        (0, false, vec![0]),
        (1, false, vec![0, 1]),
        (1, true, vec![]),
    ];
    for (honest_round, is_processed, processed_rounds) in cases {
        let mut case = commit_case_in(i32::from(is_processed));
        if is_processed {
            case.node.propose(1, -1, &case.block);
            case.node.give_up_round();
            assert_eq!(case.node.calls(), run(1));
        }
        let honest = case.commit(honest_round);
        let later = stripped(&case.commit(1));
        for (commit, sender) in [
            (&case.bad, "attacker 0"),
            (&later, "attacker 1"),
            (&case.bad, "attacker 2"),
            (&later, "attacker 3"),
            (&honest, "honest"),
        ] {
            case.node.send_commit(commit, sender);
        }
        assert_eq!(case.node.calls(), []);
        case.complete_block();
        case.node.assert_committed(&honest);
        let calls = case.node.calls();
        assert_eq!(Node::rounds_of(&calls, Process), processed_rounds);
    }
}

/// TestOwnQuorumAfterCommitsRejectedInTwoRounds
#[test]
fn should_decide_with_its_own_precommits_after_commits_of_two_rounds_are_refused() {
    let mut case = commit_case();
    case.node.outside.expected = Vec::new();
    let later = case.commit(1);
    case.node.send_commit(&case.good, "attacker 0");
    case.node.send_commit(&later, "attacker 1");
    case.deliver_own_quorum();
    case.complete_block();
    case.node.assert_committed(&case.bad);
    let calls = case.node.calls();
    assert_eq!(Node::rounds_of(&calls, Process), [0, 1, 0]);
}

/// TestQueuedCommitCopies
#[test]
fn should_keep_each_peers_copy_of_a_waiting_commit() {
    for disconnects in [false, true] {
        let mut case = commit_case();
        let id = case.block.id();
        let other = case.node.make_commit(0, id, &[withdrawal("other")]);
        case.node.send_commit(&case.bad, "attacker");
        case.node.send_commit(&case.good, "attacker");
        let checked = case.node.checked_signatures.load(Ordering::Relaxed);
        case.node.send_commit(&case.good, "honest");
        assert!(case.node.checked_signatures.load(Ordering::Relaxed) > checked);
        if disconnects {
            let peer = "attacker".to_string();
            case.node.input(Input::PeerDisconnected(peer));
            case.node.send_commit(&other, "another attacker");
        } else {
            case.node.send_commit(&other, "attacker");
        }
        case.complete_block();
        case.node.assert_committed(&case.good);
    }

    let mut case = commit_case();
    case.node.send_commit(&case.bad, "attacker");
    case.node.send_commit(&case.good, "honest");
    let checked = case.node.checked_signatures.load(Ordering::Relaxed);
    case.node.send_commit(&case.bad, "another attacker");
    case.node.send_commit(&case.good, "honest");
    assert_eq!(
        case.node.checked_signatures.load(Ordering::Relaxed),
        checked,
        "a copy costs nothing"
    );
    case.complete_block();
    case.node.assert_committed(&case.good);
    assert_eq!(
        case.node.calls(),
        [run(0), refused_first(0), applied(0)].concat()
    );
}

/// TestSameRoundReprocessedAfterHandover
#[test]
fn should_have_a_block_run_again_that_was_run_before_consensus_took_over() {
    let mut case = commit_case();
    case.node.outside.processed = Some((1, 0, case.block.id().hash.clone()));
    case.node.send_commit(&case.good, "honest");
    case.complete_block();
    case.node.assert_committed(&case.good);
    assert_eq!(case.node.calls(), [run(0), applied(0)].concat());
}

/// Commits with the good signatures of a genuine one, but other lists of extensions: no signature
/// covers the list, the request ID of a threshold extension, or the height of a raw one.
fn authentic_variants(node: &Node, genuine: &Commit) -> Vec<Commit> {
    let [raw, threshold] = genuine.threshold_vote_extensions.as_slice() else {
        panic!("a raw and a threshold extension");
    };
    let earlier = [withdrawal("earlier")];
    let height = genuine.height + 10;
    let foreign = node.make_commit_at(height, genuine.round, &genuine.block_id, &earlier);
    let foreign = &foreign.threshold_vote_extensions[0];
    let mut lists = vec![
        vec![],
        vec![raw],
        vec![threshold],
        vec![threshold, raw],
        vec![raw, threshold, raw],
        vec![foreign, threshold],
        vec![raw, threshold, foreign],
    ];
    lists.extend((2..=32).map(|count| vec![raw; count]));
    let renamed: Vec<_> = (0..20)
        .map(|number| pb::VoteExtension {
            sign_request_id: Some(format!("junk {number}").into_bytes()),
            ..threshold.clone()
        })
        .collect();
    lists.extend(renamed.iter().map(|threshold| vec![raw, threshold]));
    lists
        .into_iter()
        .map(|list| {
            let variant = Commit {
                threshold_vote_extensions: list.into_iter().cloned().collect(),
                ..genuine.clone()
            };
            assert!(node.is_authentic(&variant));
            variant
        })
        .collect()
}

/// TestForeignRoundCommitsCannotForceReprocessing
#[test]
fn should_run_a_block_once_for_each_round_whatever_commits_come() {
    let mut case = CommitCase::held();
    let extensions = [withdrawal("withdrawal"), threshold_extension("threshold")];
    let id = case.block.id().clone();
    let node = &mut case.node;
    node.outside.expected = extensions.to_vec();
    node.outside.accepted_precommits = Precommits::None;
    let genuine = node.make_commit(1, &id, &extensions);
    let first = authentic_variants(node, &genuine);
    let second = authentic_variants(node, &node.make_commit(2, &id, &extensions));
    assert!(first.len() + second.len() > 66);
    // The application refuses this precommit, so each copy is judged again, in the node's round.
    let precommit = node.make_vote(0, VoteType::Precommit, 0, &id, &[]);

    for commit in first.iter().zip(&second).flat_map(|(a, b)| [a, b]) {
        node.send_commit(commit, "attacker");
        node.deliver(Message::Vote(precommit.clone()));
        assert!(node.outside.has_processed(1, 0, &id.hash));
    }
    let restored = [run(0), vec![(VerifyPrecommit, 0)]].concat();
    let copies = vec![(VerifyPrecommit, 0); 2 * first.len() - 2];
    let expected = [
        run(1),
        refused_first(1),
        restored.clone(),
        run(2),
        refused_first(2),
        restored,
        copies,
    ];
    assert_eq!(node.calls(), expected.concat());
    assert_eq!(node.round(), 0);
    node.assert_nothing_committed();

    node.send_commit(&genuine, "honest");
    node.assert_committed(&genuine);
    assert_eq!(node.calls(), [run(1), applied(1)].concat());
}

/// TestRejectedExpectedVectorIsRemembered
#[test]
fn should_remember_that_the_application_refuses_its_own_extensions() {
    let mut case = CommitCase::held();
    case.node.outside.expected = Vec::new();
    case.node.outside.extended = Some(vec![withdrawal("withdrawal")]);
    let (first, second) = (case.commit(1), case.commit(2));
    for _ in 0..3 {
        case.node.send_commit(&first, "attacker");
        case.node.send_commit(&second, "attacker");
    }
    case.node.assert_nothing_committed();
    let expected = [run(1), refused_first(1), run(2), refused_first(2)];
    assert_eq!(case.node.calls(), expected.concat());
}

/// TestOwnRoundRestoredAfterForeignCommitRejected, for a precommit of another validator
#[test]
fn should_go_back_to_its_round_before_it_judges_a_precommit() {
    let mut case = CommitCase::held();
    case.node.outside.accepted_precommits = Precommits::LastProcessed;
    let foreign = stripped(&case.commit(2));
    case.node.send_commit(&foreign, "attacker");
    assert_eq!(case.node.round(), 0);
    assert_eq!(case.node.calls(), [run(2), refused_first(2)].concat());

    case.node.precommit(&[0], 0, case.block.id());
    assert_eq!(case.node.calls(), [(Process, 0), (VerifyPrecommit, 0)]);
    let precommits = case.node.machine.votes().precommits(0);
    assert!(precommits.is_some_and(|precommits| precommits.get(0).is_some()));
}

/// TestOwnRoundRestoredAfterForeignCommitRejected, for a second lock on the same block
#[test]
fn should_go_back_to_its_round_before_it_locks_again() {
    let mut case = CommitCase::held();
    let id = case.block.id().clone();
    case.node.prevote(&[0, 1, 2], 0, &id);
    assert_eq!(case.node.lock(), (0, Some(id.clone())));
    case.node.give_up_round();
    case.node.propose(1, 0, &case.block);
    assert_eq!(*case.node.own_prevote(1), id);
    case.node.calls();
    let foreign = stripped(&case.commit(2));
    case.node.send_commit(&foreign, "attacker");
    assert_eq!(case.node.round(), 1);
    assert_eq!(case.node.calls(), [run(2), refused_first(2)].concat());

    case.node.prevote(&[0, 1, 2], 1, &id);
    assert_eq!(case.node.state().step, Step::Precommit);
    assert_eq!(*case.node.own_precommit(1), id);
    assert_eq!(case.node.lock(), (1, Some(id)));
    assert_eq!(case.node.calls(), [(Process, 1), (Extend, 1)]);
}

/// TestFailedProcessProposalForgetsProcessedRound, where running a block for a commit fails. The
/// failure is a refusal by the application, as any other answer or error halts the machine.
#[test]
fn should_forget_what_was_run_when_a_commits_block_fails() {
    let mut case = CommitCase::held();
    let foreign = stripped(&case.commit(2));
    case.node.outside.refused_rounds = vec![2];
    case.node.send_commit(&foreign, "peer");
    assert_eq!(case.node.calls(), run(2));
    assert_eq!(case.node.round(), 0);

    case.node.send_commit(&case.bad, "attacker");
    assert_eq!(case.node.calls(), [run(0), refused_first(0)].concat());
    case.node.assert_nothing_committed();
    case.node.send_commit(&case.good, "honest");
    case.node.assert_committed(&case.good);
    assert_eq!(case.node.calls(), applied(0));
}

/// TestFailedProcessProposalForgetsProcessedRound, where the way back to the node's round fails
#[test]
fn should_forget_what_was_run_when_its_own_block_fails() {
    let mut case = CommitCase::held();
    let foreign = stripped(&case.commit(2));
    case.node.send_commit(&foreign, "peer");
    case.node.calls();
    case.node.outside.refused_rounds = vec![0];
    case.node.precommit(&[0], 0, case.block.id());
    assert_eq!(case.node.calls(), run(0));
    case.node.outside.refused_rounds.clear();

    // What the application wants in that round is known, so it is not asked.
    case.node.send_commit(&foreign, "attacker");
    assert_eq!(case.node.calls(), []);
    case.node.assert_nothing_committed();
    case.node.send_commit(&case.good, "honest");
    case.node.assert_committed(&case.good);
    assert_eq!(case.node.calls(), [run(0), applied(0)].concat());
}

/// TestFailedOwnRoundRestoreIsNotRetried
#[test]
fn should_go_back_to_its_round_only_once() {
    let mut case = CommitCase::held();
    case.node.outside.accepted_precommits = Precommits::LastProcessed;
    let foreign = stripped(&case.commit(2));
    case.node.send_commit(&foreign, "attacker");
    case.node.calls();
    case.node.outside.refused_rounds = vec![0];
    let id = case.block.id();
    let precommit = case.node.make_vote(0, VoteType::Precommit, 0, id, &[]);
    for _ in 0..11 {
        case.node.deliver(Message::Vote(precommit.clone()));
    }
    let calls = case.node.calls();
    assert_eq!(Node::rounds_of(&calls, Process), [0]);
    let precommits = case.node.machine.votes().precommits(0);
    assert!(precommits.is_some_and(|precommits| precommits.is_empty()));
}

/// TestHeldFutureCommitSkipsOwnProposal
#[test]
fn should_apply_a_commit_of_its_own_round_instead_of_proposing() {
    let mut case = CommitCase::held();
    let own = Some(case.node.member(case.node.proposer(3)));
    assert_eq!(own, case.node.outside.validator);
    let future = case.commit(3);
    case.node.send_commit(&future, "honest");
    case.node.assert_committed(&future);
    assert_eq!(case.node.calls(), [run(3), applied(3)].concat());
}

/// The first of four validators that skip the rounds of silent proposers, waiting for
/// transactions at height 2. Rounds 0 to 2 are the others' turns there, and round 3 is its own.
fn waiting_node() -> Node {
    let mut params = genesis_params(2);
    params.proposer_heartbeat = 50 * MILLISECOND;
    params.proposer_silence = 300 * MILLISECOND;
    let mut config = network(4).config;
    config.create_empty_blocks = false;
    let mut node = Network {
        params,
        config,
        ..network(4)
    }
    .start(0);
    let block = node.block();
    node.precommit(&OTHERS, 0, block.id());
    assert_eq!(node.place(), (2, 0, Step::NewRound));
    node.outputs.clear();
    node
}

impl Node {
    /// Lets the proposer be silent for too long.
    fn wait_in_silence(&mut self) {
        let (silence, duration) = self.watch.take().expect("the proposer is watched");
        assert_eq!((silence.height, silence.round), (2, self.round()));
        let params = &self.machine.chain().params;
        assert_eq!(duration, params.silence_timeout(silence.round));
        self.outside.now = self.outside.now.plus(duration);
        self.input(Input::ProposerSilent(silence));
    }

    /// Answers the request to sign a vote to skip a round.
    fn sign_skip(&mut self) {
        let silence = self.signing.take().expect("a vote is to be signed");
        let vote = self.make_skip_vote(0, silence.round);
        let signature = SkipSignature::Signed(vote.signature);
        self.input(Input::RoundSkipSigned { silence, signature });
    }

    fn make_skip_vote(&self, voter: usize, round: i32) -> RoundSkipVote {
        let mut vote = RoundSkipVote {
            height: self.height(),
            round,
            pro_tx_hash: self.member(voter),
            index: voter as i32,
            signature: Vec::new(),
        };
        let item = vote.sign_item(&self.outside.chain_id);
        let signature = self.outside.quorum.sign(&vote.pro_tx_hash, &item);
        vote.signature = signature.expect("a signature");
        vote
    }

    /// The votes to skip a round the node sent, since the outputs were cleared.
    fn own_skip_votes(&self) -> Vec<RoundSkipVote> {
        self.outputs
            .iter()
            .filter_map(|output| match output {
                Output::Broadcast(Message::RoundSkipVote(vote)) => Some(vote.clone()),
                _ => None,
            })
            .collect()
    }

    fn vote_to_skip(&mut self, round: i32) {
        assert_eq!(self.round(), round);
        self.wait_in_silence();
        self.sign_skip();
        let vote = self.make_skip_vote(0, round);
        assert_eq!(self.own_skip_votes().last(), Some(&vote));
    }

    fn deliver_skip_votes(&mut self, voters: &[usize], round: i32) {
        for voter in voters {
            let vote = self.make_skip_vote(*voter, round);
            self.deliver(Message::RoundSkipVote(vote));
        }
    }

    /// Has the validators other than a silent one join the node's vote to skip a round.
    fn complete_skip(&mut self, round: i32, silent: usize) {
        let voters: Vec<_> = (1..4).filter(|voter| *voter != silent).collect();
        self.deliver_skip_votes(&voters, round);
        assert_eq!(self.round(), round + 1);
        let skip = self.state().round_skip.as_ref();
        assert_eq!(skip.map(|skip| skip.round), Some(round));
    }

    fn make_heartbeat(&self, round: i32) -> ProposerHeartbeat {
        let mut heartbeat = ProposerHeartbeat {
            height: self.height(),
            round,
            sequence: 1,
            pro_tx_hash: self.member(self.proposer(round)),
            timestamp: self.outside.now,
            signature: Vec::new(),
        };
        let item = heartbeat.sign_item(&self.outside.chain_id);
        let signature = self.outside.quorum.sign(&heartbeat.pro_tx_hash, &item);
        heartbeat.signature = signature.expect("a signature");
        heartbeat
    }
}

/// TestStateRoundSkip
#[test]
fn should_skip_the_rounds_of_silent_proposers_until_its_own() {
    let mut node = waiting_node();
    for (round, silent) in [(0, 1), (1, 2), (2, 3)] {
        node.vote_to_skip(round);
        node.complete_skip(round, silent);
        assert_eq!(node.state().step, Step::NewRound);
    }

    assert_eq!(node.proposer(3), 0);
    let announcement = node.outputs.iter().find_map(|output| match output {
        Output::Announce(announcement) => Some(*announcement),
        _ => None,
    });
    let announcement = announcement.expect("the node announces itself");
    assert_eq!((announcement.height, announcement.round), (2, 3));
    let heartbeat = node.make_heartbeat(3);
    node.outputs.clear();
    node.input(Input::HeartbeatSigned {
        generation: announcement.generation,
        heartbeat: heartbeat.clone(),
    });
    let sent = Output::Broadcast(Message::ProposerHeartbeat(heartbeat));
    assert_eq!(node.outputs, [sent]);
    assert_eq!(node.place(), (2, 3, Step::NewRound));

    node.input(Input::TransactionsAvailable);
    assert!(node.saw("CompleteProposal", 2, 3));
}

/// TestStateRoundSkipAfterTxsReported
#[test]
fn should_not_wait_after_a_skipped_round_for_transactions_that_came_already() {
    let mut node = waiting_node();
    node.vote_to_skip(0);
    node.input(Input::TransactionsAvailable);
    assert_eq!(node.place(), (2, 0, Step::Propose));
    node.complete_skip(0, 1);
    assert_eq!(node.place(), (2, 1, Step::Propose));
}

/// TestStateRoundSkipAfterAPolkaWithoutItsBlock
#[test]
fn should_not_wait_after_a_skipped_round_that_has_a_majority_for_a_block() {
    for is_skipped_first in [false, true] {
        let mut node = waiting_node();
        node.vote_to_skip(0);
        if is_skipped_first {
            node.complete_skip(0, 1);
            assert_eq!(node.state().step, Step::NewRound);
        }
        node.prevote(&OTHERS, 0, &unknown_block());
        let votes = node.machine.votes();
        assert_eq!(votes.last_majority_round(), Some(0));
        assert_eq!(votes.prevote_majority(0), Some(&unknown_block()));
        assert_eq!(node.valid(), (-1, None));
        if !is_skipped_first {
            node.complete_skip(0, 1);
        }
        assert_eq!(node.place(), (2, 1, Step::Propose));
    }
}

/// TestStateWaitingRoundTakesAProposalWithoutItsBlock
#[test]
fn should_stop_waiting_for_transactions_when_a_proposal_comes_without_its_block() {
    let mut node = waiting_node();
    node.vote_to_skip(0);
    node.complete_skip(0, 1);
    assert_eq!(node.state().step, Step::NewRound);

    let proposal = node.make_proposal(1, -1, &unknown_block(), node.outside.now);
    node.deliver(Message::Proposal(proposal.clone()));
    assert_eq!(*node.proposal(), proposal);
    node.time_out(Step::Propose);
    assert_eq!(node.place(), (2, 1, Step::Prevote));
    assert_eq!(*node.own_prevote(1), nil());
}

/// TestStateRoundAfterASkipFollowsAValidatorThatPrevotes
#[test]
fn should_stop_waiting_after_a_skipped_round_when_another_validator_prevotes() {
    let mut node = waiting_node();
    node.vote_to_skip(0);
    node.complete_skip(0, 1);
    assert_eq!(node.state().step, Step::NewRound);
    node.prevote(&[3], 1, &nil());
    assert_eq!(node.place(), (2, 1, Step::Propose));

    let mut node = waiting_node();
    node.vote_to_skip(0);
    node.prevote(&[3], 1, &nil());
    let prevotes = node.machine.votes().prevotes(1);
    assert!(prevotes.is_some_and(|prevotes| !prevotes.is_empty()));
    assert_eq!(node.place(), (2, 0, Step::NewRound));
    node.complete_skip(0, 1);
    assert_eq!(node.place(), (2, 1, Step::Propose));

    let mut node = waiting_node();
    node.prevote(&[3], 0, &nil());
    let prevotes = node.machine.votes().prevotes(0);
    assert!(prevotes.is_some_and(|prevotes| !prevotes.is_empty()));
    node.vote_to_skip(0);
    assert_eq!(node.place(), (2, 0, Step::NewRound));
}

/// TestStateRoundZeroTakesAProposalFromBeforeItBegan
#[test]
fn should_not_wait_for_transactions_when_the_proposal_came_before_the_round() {
    let mut node = waiting_node().restart();
    assert_eq!(node.place(), (2, 0, Step::NewHeight));
    node.input(Input::Start);
    let proposal = node.make_proposal(0, -1, &unknown_block(), node.outside.now);
    node.deliver(Message::Proposal(proposal.clone()));
    assert_eq!(*node.proposal(), proposal);
    assert_eq!(node.state().step, Step::NewHeight);

    node.time_out(Step::NewHeight);
    assert_eq!(node.place(), (2, 0, Step::Propose));
    node.time_out(Step::Propose);
    assert_eq!(node.place(), (2, 0, Step::Prevote));
}

/// TestStateRoundSkipVoteNotSignedTwice
#[test]
fn should_send_the_same_skip_vote_after_another_heartbeat() {
    let mut node = waiting_node();
    node.vote_to_skip(0);
    let heartbeat = node.make_heartbeat(0);
    node.watch = None;
    node.deliver(Message::ProposerHeartbeat(heartbeat));
    node.wait_in_silence();
    let vote = node.make_skip_vote(0, 0);
    assert_eq!(node.own_skip_votes(), [vote.clone(), vote]);
    assert_eq!(node.signing, None);
}

/// TestStateRoundSkipVoteSentAgainWhileSilent
#[test]
fn should_send_its_skip_vote_again_while_the_proposer_is_silent() {
    let mut node = waiting_node();
    node.vote_to_skip(0);
    for _ in 0..2 {
        node.wait_in_silence();
        assert_eq!(node.signing, None);
    }
    let vote = node.make_skip_vote(0, 0);
    assert_eq!(node.own_skip_votes(), [vote.clone(), vote.clone(), vote]);

    node.complete_skip(0, 1);
    node.outputs.clear();
    node.vote_to_skip(1);
    assert_eq!(node.own_skip_votes(), [node.make_skip_vote(0, 1)]);
}

/// TestStateLivenessMessagesFromPeers
#[test]
fn should_pass_on_heartbeats_and_skip_votes_that_are_news() {
    let mut node = waiting_node();
    let vote = Message::RoundSkipVote(node.make_skip_vote(2, 0));
    let heartbeat = Message::ProposerHeartbeat(node.make_heartbeat(0));
    for (message, peer) in [(heartbeat, "peer a"), (vote, "peer b")] {
        for _ in 0..2 {
            node.deliver_at(message.clone(), peer, node.outside.now);
        }
        let relayed: Vec<_> = node
            .outputs
            .drain(..)
            .filter(|output| matches!(output, Output::Relay(..)))
            .collect();
        let sender = Peer {
            id: peer.to_string(),
            connection: 1,
        };
        assert_eq!(relayed, [Output::Relay(message, Some(sender))]);
    }
    let tallies: Vec<_> = node.machine.round_skip_votes().collect();
    assert_eq!(tallies, [(0, 1, false)]);
}

/// TestStateRoundSkipVoteRetriedAfterSigningFails
#[test]
fn should_ask_for_a_skip_vote_again_when_signing_failed() {
    let mut node = waiting_node();
    node.wait_in_silence();
    let silence = node.signing.take().expect("a vote is to be signed");
    node.input(Input::RoundSkipSigned {
        silence,
        signature: SkipSignature::Failed,
    });
    assert_eq!(node.own_skip_votes(), []);
    node.vote_to_skip(0);
}

/// TestStateRoundSkipVoteSignedOffTheConsensusGoroutine
#[test]
fn should_drop_a_skip_vote_that_is_signed_after_the_round() {
    let mut node = waiting_node();
    node.wait_in_silence();
    node.deliver_skip_votes(&OTHERS, 0);
    assert_eq!(node.round(), 1);

    // The harness fails when a second vote is to be signed meanwhile.
    for _ in 0..3 {
        node.wait_in_silence();
    }
    node.sign_skip();
    assert_eq!(node.own_skip_votes(), []);
    node.vote_to_skip(1);
    assert_eq!(node.own_skip_votes(), [node.make_skip_vote(0, 1)]);
}

/// The part of witnesses that a peer gives.
fn witness_part(parts: &PartSet) -> Message {
    Message::WitnessPart {
        height: 1,
        round: 1,
        part: parts.get(0).expect("a part").clone(),
    }
}

/// A node in round 1 with the proposal of a block whose transaction has a witness, and the parts
/// of that.
fn proposed_with_witness(
    consensus_version: i32,
    transaction: &[u8],
) -> (Node, BlockAndParts, PartSet) {
    let mut node = Network {
        params: genesis_params(consensus_version),
        ..network(4)
    }
    .start(1);
    let block = node.make_block_of(1, transaction.to_vec(), GENESIS);
    let witnesses = witness_parts(&block.block.transactions).expect("a witness");
    let mut proposal = node.make_proposal(1, -1, block.id(), block.block.time());
    proposal.witnesses = block.block.witnesses.clone();
    let proposer = node.proposer(1);
    node.sign_proposal(proposer, &mut proposal);
    node.deliver(Message::Proposal(proposal));
    (node, block, witnesses)
}

#[test]
fn should_vote_for_a_block_once_its_witnesses_are_there_too() {
    for are_witnesses_first in [false, true] {
        let (mut node, block, witnesses) = proposed_with_witness(3, &with_witness(b"small"));
        assert_eq!(block.block.witnesses.as_ref(), Some(witnesses.header()));
        if are_witnesses_first {
            node.deliver(witness_part(&witnesses));
            assert!(node.cast.is_empty());
            node.deliver_parts(&block);
        } else {
            node.deliver_parts(&block);
            assert!(node.cast.is_empty(), "the block alone cannot be run");
            assert_eq!(node.witness_verdict(), None);
            node.deliver(witness_part(&witnesses));
        }
        assert_eq!(node.witness_verdict(), Some(true));
        assert_eq!(node.own_prevote(1), block.id());
        assert_eq!(node.calls(), [(Process, 1)]);
        node.prevote(&OTHERS, 1, block.id());
        node.precommit(&OTHERS, 1, block.id());
        assert_eq!(node.height(), 2);
        assert_eq!(
            node.outside.saved_witnesses,
            [Some(witnesses.header().clone())]
        );
    }
}

#[test]
fn should_prevote_nil_when_witnesses_never_come() {
    let (mut node, block, _) = proposed_with_witness(3, &with_witness(b"small"));
    node.deliver_parts(&block);
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    // The others have them. This node waits for the block that they decide on.
    node.prevote(&OTHERS, 1, block.id());
    node.precommit(&OTHERS, 1, block.id());
    assert_eq!(node.place(), (1, 1, Step::ApplyCommit));
    let witnesses = witness_parts(&block.block.transactions).expect("a witness");
    node.deliver(witness_part(&witnesses));
    assert_eq!(node.height(), 2);
}

#[test]
fn should_refuse_a_block_whose_witnesses_are_not_its_transactions() {
    // The hash in this transaction is that of another witness.
    let mut transaction = with_witness(b"small");
    transaction[5] ^= 1;
    let (mut node, block, witnesses) = proposed_with_witness(3, &transaction);
    node.deliver_parts(&block);
    node.deliver(witness_part(&witnesses));
    assert_eq!(node.witness_verdict(), Some(false));
    assert!(node.cast.is_empty());
    node.time_out(Step::Propose);
    assert_eq!(*node.own_prevote(1), nil());
    assert!(node.calls().is_empty(), "the application does not see it");

    // Such a block must not be decided on, so this node cannot go on when it is.
    node.prevote(&OTHERS, 1, block.id());
    let mut result = Ok(());
    for voter in OTHERS {
        let vote = node.make_vote(voter, VoteType::Precommit, 1, block.id(), &[]);
        result = result.and(node.step(Input::Message {
            message: Message::Vote(vote),
            from: None,
            received: GENESIS,
        }));
    }
    assert!(result.is_err());
    assert!(node.outside.saved.is_empty());
}

#[test]
fn should_log_nothing_that_it_has_already() {
    let (mut node, block, witnesses) = proposed_with_witness(3, &with_witness(b"small"));
    let vote = node.make_vote(OTHERS[0], VoteType::Prevote, 1, block.id(), &[]);
    let send = |node: &mut Node| {
        let before = node.outside.logged.len();
        node.deliver_parts(&block);
        node.deliver(witness_part(&witnesses));
        node.deliver(Message::Vote(vote.clone()));
        node.outside.logged.len() - before
    };
    // The block, its witnesses and the vote, and this node's own prevote.
    assert_eq!(send(&mut node), 4);
    assert_eq!(send(&mut node), 0);

    // The log alone leads to the same state.
    let mut again = Network {
        params: genesis_params(3),
        ..network(4)
    }
    .node();
    again.outside.now = node.outside.now;
    for input in &node.outside.logged {
        let result = again.machine.step(input.clone(), &mut again.outside);
        result.expect("the node goes on");
    }
    assert_eq!(again.state(), node.state());
}

#[test]
fn should_log_nothing_that_is_forged_or_of_no_use() {
    let mut node = network(4).start(1);
    let block = node.make_block(1, "block");
    let proposal = node.make_proposal(1, -1, block.id(), block.block.time());
    let vote = |node: &Node, vote_type, round| {
        Vote::clone(&node.make_vote(OTHERS[0], vote_type, round, block.id(), &[]))
    };
    let part = block.parts.get(0).expect("a part").to_proto().clone();
    let part_message = |part: pb::Part| Message::BlockPart {
        height: 1,
        round: 1,
        part: Arc::new(Part::from_proto(part).expect("a part")),
    };
    let claim = |peer: &str, round| Input::PeerMajority {
        peer: peer.to_string(),
        height: 1,
        round,
        vote_type: VoteType::Prevote,
        block_id: block.id().clone(),
    };

    let mut forged_proposal = proposal.clone();
    forged_proposal.signature[0] ^= 1;
    let mut later_proposal = proposal.clone();
    later_proposal.round = 2;
    let mut forged_vote = vote(&node, VoteType::Prevote, 1);
    forged_vote.signature[0] ^= 1;
    let mut misplaced_vote = vote(&node, VoteType::Prevote, 1);
    misplaced_vote.index = 2;
    let mut extended_vote = vote(&node, VoteType::Precommit, 1);
    extended_vote.extensions = unsigned(&[threshold_extension("forged")]);
    let mut damaged_part = part.clone();
    damaged_part.bytes[0] ^= 1;
    let mut forged_commit = node.make_commit(1, block.id(), &[]);
    forged_commit.threshold_block_signature[0] ^= 1;
    let next_commit = node.make_commit_at(2, 1, block.id(), &[]);
    let useless = [
        Message::Proposal(forged_proposal),
        Message::Proposal(later_proposal),
        Message::Vote(Arc::new(forged_vote)),
        Message::Vote(Arc::new(misplaced_vote)),
        Message::Vote(Arc::new(extended_vote)),
        part_message(damaged_part),
        Message::Commit(Arc::new(forged_commit)),
        Message::Commit(Arc::new(next_commit)),
    ];
    let assert_useless = |node: &mut Node| {
        let before = (node.outside.logged.len(), node.state().clone());
        let votes = node.machine.votes().clone();
        for message in &useless {
            node.deliver(message.clone());
        }
        assert_eq!((node.outside.logged.len(), node.state().clone()), before);
        assert_eq!(*node.machine.votes(), votes);
    };
    // No proposal says yet which block a part belongs to.
    node.deliver(part_message(part.clone()));
    assert_useless(&mut node);
    let before = node.outside.logged.len();
    node.deliver(Message::Proposal(proposal));
    assert_eq!(node.outside.logged.len(), before + 1);
    assert_useless(&mut node);

    // A validator may be ahead by two rounds that nobody else is in, and a peer claims once.
    let before = node.outside.logged.len();
    for round in 5..8 {
        let vote = vote(&node, VoteType::Prevote, round);
        node.deliver(Message::Vote(Arc::new(vote)));
    }
    assert_eq!(node.outside.logged.len(), before + 2);
    for (peer, round) in [("a", 1), ("a", 1), ("b", 1), ("b", 9), ("c", 1)] {
        node.input(claim(peer, round));
    }
    assert_eq!(node.outside.logged.len(), before + 5);
}

#[test]
fn should_take_marked_transactions_like_any_other_before_there_are_witnesses() {
    let (mut node, block, witnesses) = proposed_with_witness(2, &with_witness(b"small"));
    assert_eq!(block.block.witnesses, None);
    node.deliver_parts(&block);
    assert_eq!(node.own_prevote(1), block.id());
    node.deliver(witness_part(&witnesses));
    assert!(node.state().witnesses.is_none());
}

#[test]
fn should_send_the_witnesses_of_its_own_block() {
    let mut node = Network {
        params: genesis_params(3),
        ..network(4)
    }
    .node();
    node.outside.transactions = vec![b"plain".to_vec(), with_witness(b"large")];
    node.start(0);
    let block = node.block();
    let witnesses = witness_parts(&block.block.transactions).expect("witnesses");
    assert!(witnesses.count() > 1);
    assert_eq!(block.block.witnesses.as_ref(), Some(witnesses.header()));
    let proposal = node.proposal();
    assert_eq!(proposal.witnesses, block.block.witnesses);
    assert_eq!(node.witness_verdict(), Some(true));
    assert_eq!(node.own_prevote(0), block.id());
}

/// From version 5 on, validators vote whose turn to propose never comes. When one of them has the
/// lock, the others have to bring its block back.
#[test]
fn should_propose_a_block_whose_prevotes_came_after_their_round() {
    for (version, is_taken_up) in [(4, false), (5, true)] {
        let mut setup = network(4);
        setup.params = genesis_params(version);
        let mut node = setup.start(1);
        node.time_out(Step::Propose);
        let block = node.make_block(1, "locked");
        node.prevote(&OTHERS, 1, &nil());
        node.precommit(&OTHERS, 1, &nil());
        node.time_out(Step::PrecommitWait);
        assert_eq!(node.round(), 2);

        // Two rounds later the node hears that enough others had prevoted a block in round 0.
        node.time_out(Step::Propose);
        node.prevote(&OTHERS, 0, block.id());
        assert_eq!(node.valid(), (-1, None));
        assert_eq!(node.state().proposal_parts.is_some(), is_taken_up);
        if !is_taken_up {
            continue;
        }
        assert_announced(&node, 2, block.id());
        node.deliver_parts(&block);
        assert_eq!(node.valid(), (0, Some(block.id().clone())));
        assert_eq!(node.lock(), UNLOCKED);

        // It proposes that block when its turn comes.
        node.precommit(&OTHERS, 3, &nil());
        node.time_out(Step::PrecommitWait);
        assert_eq!(node.round(), 4);
        assert_eq!(node.proposal().block_id, *block.id());
        assert_eq!(node.proposal().pol_round, 0);
    }
}

/// The votes of a round can be lost with the logs of those who cast them.
#[test]
fn should_follow_enough_others_to_a_later_round_from_version_5_on() {
    for (version, last) in [(4, 0), (5, 3)] {
        let mut setup = network(4);
        setup.params = genesis_params(version);
        let mut node = setup.start(0);
        node.prevote(&[1], 3, &nil());
        assert_eq!(node.round(), 0);
        // Of two validators one is honest, and it got there with enough others.
        node.precommit(&[2], 3, &nil());
        assert_eq!(node.round(), last);
    }
}
