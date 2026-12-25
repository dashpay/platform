//! Starts a validator with what another program was told at the height in progress.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use platform_consensus::machine::{Config, Input, Peer, Step};
use platform_consensus::proto::abci::{
    RequestApplySnapshotChunk, RequestExtendVote, RequestFinalizeBlock, RequestInitChain,
    RequestOfferSnapshot, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseApplySnapshotChunk, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::{BlockId, Message, PartSetHeader, Time, Vote, VoteType};
use platform_consensus_node::{
    read_log, write_log, AppInfo, Application, Chain, FileLogs, Genesis, Logged, MemoryDatabase,
    MemoryPool, Node, Parts, Store, Validator,
};
use platform_consensus_safety::{
    FileRecord, Guard, Position, QuorumSigner, Record, RecordStep, RecordStore, SignerError,
    SigningRequest,
};
use platform_consensus_sim::world::{genesis_params, App, Pretend, World};
use tempfile::TempDir;

/// The application, and a validator of its chain, mostly the only one.
#[derive(Clone)]
struct Shared {
    world: Arc<Mutex<World>>,
    me: [u8; 32],
}

const APP: App = App {
    extends_votes: false,
    is_picky: false,
};

impl Shared {
    fn with<T>(&self, call: impl FnOnce(&mut World) -> T) -> T {
        call(&mut self.world.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Application for Shared {
    fn info(&mut self) -> Result<AppInfo, String> {
        Ok(AppInfo::default())
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        Ok(ResponseInitChain {
            app_hash: vec![5; 32],
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let answer = self.with(|world| APP.prepare(world, &request));
        answer.map_err(|error| error.to_string())
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let answer = self.with(|world| APP.process(world, &request));
        answer.map_err(|error| error.to_string())
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Ok(APP.extend(&request))
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        Ok(APP.verify(&request))
    }

    fn offer_snapshot(&mut self, _: RequestOfferSnapshot) -> Result<ResponseOfferSnapshot, String> {
        Err("there are no snapshots".to_string())
    }

    fn apply_snapshot_chunk(
        &mut self,
        _: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        Err("there are no snapshots".to_string())
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        Ok(APP.finalize(&request))
    }
}

impl QuorumSigner for Shared {
    fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
        let signature = self.with(|world| {
            let quorum = world.quorum_with(request.quorum_hash())?;
            quorum.sign(&self.me, request.item())
        });
        signature.ok_or_else(|| SignerError::Failed("not a member".to_string()))
    }
}

const NOW: Time = Time(1_700_000_001_000_000_000);

struct Home {
    directory: TempDir,
    shared: Shared,
    genesis: Genesis,
}

impl Home {
    fn new() -> Self {
        Self::with_validators(1)
    }

    fn with_validators(count: usize) -> Self {
        let mut world = World::new(1, 100, count).pretending();
        let quorum = world.quorum(0).expect("a quorum");
        let me = world.masternode(0);
        Self {
            directory: tempfile::tempdir().expect("a directory"),
            shared: Shared {
                world: Arc::new(Mutex::new(world)),
                me,
            },
            genesis: Genesis {
                chain: Chain {
                    chain_id: "handover".to_string(),
                    initial_height: 1,
                },
                time: Time(1_700_000_000_000_000_000),
                core_height: 1000,
                params: genesis_params(2),
                quorum_type: 100,
                validators: Some(quorum.set.clone()),
                app_state: Vec::new(),
            },
        }
    }

    fn logs(&self) -> &Path {
        self.directory.path()
    }

    fn record(&self) -> FileRecord {
        FileRecord::open(&self.directory.path().join("record.json")).expect("it opens")
    }

    /// Hands inputs over, after another program can have signed at a step of the first round.
    fn hand_over(&self, inputs: &[Input], step: RecordStep) {
        let path = FileLogs::handover_path(self.logs(), 1);
        std::fs::write(path, write_log(inputs)).expect("it writes");
        let record = Record {
            chain_id: self.genesis.chain.chain_id.clone(),
            pro_tx_hash: self.shared.me,
            position: Position {
                height: 1,
                round: 0,
                step,
            },
            digest: [0; 32],
            lock: None,
            stopped: None,
        };
        self.record().save(&record).expect("it writes");
    }

    /// Starts the node. It handles its own messages until it has to wait, or decided.
    fn open(&self) -> Node {
        let record = self.record();
        let mut guard = Guard::open(
            Box::new(record) as Box<dyn RecordStore + Send>,
            Box::new(self.shared.clone()) as Box<dyn QuorumSigner + Send>,
            &self.genesis.chain.chain_id,
            self.shared.me,
            NOW,
        )
        .expect("it opens");
        if guard.record().is_none() {
            guard.start_new_chain(1, 0).expect("it writes");
        }
        let (node, _) = Node::open(Parts {
            config: Config {
                create_empty_blocks: true,
                create_empty_blocks_interval: 0,
                proposed_app_version: 7,
            },
            genesis: self.genesis.clone(),
            app: Box::new(self.shared.clone()),
            store: Store::new(Arc::new(MemoryDatabase::default())),
            logs: Box::new(FileLogs::open(self.logs()).expect("it opens")),
            validator: Some(Validator {
                pro_tx_hash: self.shared.me,
                guard,
            }),
            transactions: Box::new(MemoryPool::default()),
            other: None,
            bls: Arc::new(Pretend),
            clock: Box::new(|| NOW),
        })
        .expect("it starts");
        node
    }
}

/// Lets a node handle its next message, or else its next timeout.
fn go_on(node: &mut Node) {
    match node.machine().timeout() {
        Some(timeout) if !node.has_own() => node.handle(Input::Timeout(timeout)),
        _ => node.go_on(),
    }
    .expect("it goes on");
}

/// Lets a node decide its first block. Gives the hash and the round.
fn decide(mut node: Node) -> (Vec<u8>, i32) {
    while node.machine().state().height == 1 {
        go_on(&mut node);
    }
    let block = node.store().meta(1).expect("it reads").expect("a block");
    (block.block_id.expect("an ID").hash, block.round)
}

/// What a node was told up to its own vote of a type, and the block it proposed.
fn told_until(vote_type: VoteType) -> (Vec<Input>, Vec<u8>) {
    let home = Home::new();
    let node = home.open();
    // The node deletes the log of a height that is over.
    let log = home.logs().join(format!("{:020}.log", 1));
    let kept = home.logs().join("kept");
    std::fs::hard_link(log, &kept).expect("it links");
    decide(node);
    let logged = read_log(&std::fs::read(kept).expect("it reads"));
    let told = logged.into_iter().filter_map(|logged| match logged {
        Logged::Input(input) => Some(*input),
        Logged::NotSigned => None,
    });
    let is_vote = |input: &Input| {
        matches!(input, Input::Message { message: Message::Vote(vote), .. }
            if vote.vote_type == vote_type)
    };
    let told: Vec<_> = told.take_while(|input| !is_vote(input)).collect();
    let hash = told.iter().find_map(|input| match input {
        Input::Message {
            message: Message::Proposal(proposal),
            ..
        } => Some(proposal.block_id.hash.clone()),
        _ => None,
    });
    (told, hash.expect("its proposal"))
}

#[test]
fn should_go_on_with_the_block_that_another_program_proposed() {
    let (told, hash) = told_until(VoteType::Prevote);
    let home = Home::new();
    home.hand_over(&told, RecordStep::Proposal);
    assert_eq!(decide(home.open()), (hash, 0));
}

#[test]
fn should_leave_a_round_when_its_own_vote_there_may_be_lost() {
    for (vote_type, step) in [
        (VoteType::Prevote, RecordStep::Prevote),
        (VoteType::Precommit, RecordStep::Precommit),
    ] {
        let (told, hash) = told_until(vote_type);
        let home = Home::new();
        home.hand_over(&told, step);
        // Nobody else is there to end the round.
        let (decided, round) = decide(home.open());
        assert_eq!(round, 1, "{vote_type:?}");
        // After its prevote it is locked on the block.
        assert!(vote_type == VoteType::Prevote || decided == hash);
    }
}

#[test]
fn should_notice_that_its_validator_votes_ahead_of_it() {
    let home = Home::new();
    let quorum = home.shared.with(|world| world.quorum(0));
    let quorum = quorum.expect("a quorum");
    let vote = quorum.vote(
        &home.genesis.chain.chain_id,
        &home.shared.me,
        VoteType::Prevote,
        (4, 0),
        &Default::default(),
        Vec::new(),
    );
    let mut vote = vote.expect("a vote");
    let mut node = home.open();
    let hear = |node: &mut Node, vote: &Vote| {
        let peer = Peer {
            id: "peer".to_string(),
            connection: 1,
        };
        node.handle(Input::Message {
            message: Message::Vote(Arc::new(vote.clone())),
            from: Some(peer),
            received: NOW,
        })
        .expect("it goes on");
        // The node has the file for itself.
        let record = std::fs::read_to_string(home.directory.path().join("record.json"));
        record.expect("it reads").contains("is not from here")
    };
    vote.signature[0] ^= 1;
    assert!(!hear(&mut node, &vote));
    vote.signature[0] ^= 1;
    assert!(hear(&mut node, &vote));
}

#[test]
fn should_keep_the_lock_that_an_old_vote_of_its_validator_shows() {
    let home = Home::with_validators(4);
    home.hand_over(&[], RecordStep::Precommit);
    let mut node = home.open();
    let id = BlockId {
        hash: vec![4; 32],
        part_set_header: PartSetHeader {
            total: 1,
            hash: vec![4; 32],
        },
        state_id: vec![4; 32],
    };
    let quorum = home.shared.with(|world| world.quorum(0));
    let vote = quorum.expect("a quorum").vote(
        &home.genesis.chain.chain_id,
        &home.shared.me,
        VoteType::Precommit,
        (1, 0),
        &id,
        Vec::new(),
    );
    assert_eq!(node.machine().state().locked_round, -1);
    node.handle(Input::Message {
        message: Message::Vote(Arc::new(vote.expect("a vote"))),
        from: Some(Peer {
            id: "peer".to_string(),
            connection: 1,
        }),
        received: NOW,
    })
    .expect("it goes on");
    let state = node.machine().state();
    let locked = state.locked.as_ref().map(|locked| &locked.id);
    assert_eq!(
        (state.height, state.locked_round, locked),
        (1, 0, Some(&id))
    );
}

#[test]
fn should_stay_in_its_round_or_decision_when_it_learns_its_old_lock() {
    let id = |byte| BlockId {
        hash: vec![byte; 32],
        part_set_header: PartSetHeader {
            total: 1,
            hash: vec![byte; 32],
        },
        state_id: vec![byte; 32],
    };
    for others_decide in [false, true] {
        let home = Home::with_validators(4);
        home.hand_over(&[], RecordStep::Precommit);
        let mut node = home.open();
        let place = |node: &Node| {
            let state = node.machine().state();
            (state.round, state.step)
        };
        while place(&node) < (1, Step::Prevote) || node.has_own() {
            go_on(&mut node);
        }
        let quorum = home.shared.with(|world| world.quorum(0));
        let quorum = quorum.expect("a quorum");
        let members = home
            .shared
            .with(|world| [0, 1, 2, 3].map(|number| world.masternode(number)));
        let precommit = |node: &mut Node, member: &[u8; 32], round, byte| {
            let chain_id = &home.genesis.chain.chain_id;
            let vote = quorum.vote(
                chain_id,
                member,
                VoteType::Precommit,
                (1, round),
                &id(byte),
                Vec::new(),
            );
            let peer = Peer {
                id: "peer".to_string(),
                connection: 1,
            };
            node.handle(Input::Message {
                message: Message::Vote(Arc::new(vote.expect("a vote"))),
                from: Some(peer),
                received: NOW,
            })
            .expect("it goes on");
        };
        if others_decide {
            for member in members.iter().filter(|member| **member != home.shared.me) {
                precommit(&mut node, member, 1, 7);
            }
            assert_eq!(place(&node), (1, Step::ApplyCommit));
        }
        let before = place(&node);
        precommit(&mut node, &home.shared.me, 0, 4);
        assert_eq!(node.machine().state().locked_round, 0);
        assert_eq!(place(&node), before);
    }
}
