//! Starts nodes on testnet's first blocks, with an application that answers what Drive did.

use std::path::Path;
use std::sync::{Arc, Mutex};

use platform_consensus::machine::Config;
use platform_consensus::proto::abci::{
    response_verify_vote_extension::VerifyStatus, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::{
    decode, Block, BlockId, Bls, ChainState, Commit, ConsensusParams, PartSet, Time, Vote, VoteType,
};
use platform_consensus_node::{
    AppInfo, Application, ApplyError, Chain, EvidencePool, Follower, Genesis, MemoryDatabase,
    MemoryLogs, MemoryPool, Node, NodeError, Parts, Store,
};
use platform_consensus_sim::{corpus, history};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Testnet's first blocks, and the state before each of them and after the last.
struct History {
    records: Vec<corpus::Record>,
    states: Vec<ChainState>,
}

impl History {
    fn read() -> Self {
        let files = corpus::files(Path::new(FIXTURES)).expect("fixtures");
        let records = corpus::read(&files[0]).expect("records");
        let mut states = vec![history::genesis(&records[0]).expect("genesis")];
        for record in &records {
            let next = history::advance(states.last().expect("a state"), record);
            states.push(next.expect("the same digests"));
        }
        Self { records, states }
    }

    fn genesis(&self) -> Genesis {
        let state = &self.states[0];
        Genesis {
            chain: Chain {
                chain_id: state.chain_id.clone(),
                initial_height: state.initial_height,
            },
            time: Time::from(state.last_block_time),
            core_height: state.last_core_chain_locked_height,
            params: state.params.clone(),
            quorum_type: state.validators.quorum_type,
            validators: Some(state.validators.clone()),
            app_state: Vec::new(),
        }
    }

    fn save_block(&self, store: &Store, height: usize, change: impl FnOnce(&mut Commit)) {
        let record = &self.records[height - 1];
        let block = Block::decode(&record.block).expect("a block");
        let mut commit = Commit::decode(&record.commit).expect("a commit");
        change(&mut commit);
        let parts = PartSet::from_bytes(&record.block);
        store.save_block(&block, &parts, &commit).expect("it saves");
    }

    /// A store with blocks and states up to these heights.
    fn store(&self, blocks: usize, state: usize) -> Arc<MemoryDatabase> {
        let database = Arc::new(MemoryDatabase::default());
        let store = Store::new(database.clone());
        for height in 1..=blocks {
            self.save_block(&store, height, |_| ());
            store
                .save_response(height as i64, &self.response(height))
                .expect("it saves");
        }
        // The first state is stored before the first block.
        if blocks > 0 || state > 0 {
            for state in &self.states[..=state] {
                store.save_state(state).expect("it saves");
            }
        }
        database
    }

    fn response(&self, height: usize) -> ResponseProcessProposal {
        decode(&self.records[height - 1].response).expect("a response")
    }
}

/// Drive, as far as the records tell. The mutex holds the height it committed.
struct Replayed {
    history: Arc<History>,
    height: Arc<Mutex<usize>>,
}

impl Application for Replayed {
    fn info(&mut self) -> Result<AppInfo, String> {
        let height = *self.height.lock().expect("a height");
        let app_hash = match height {
            0 => Vec::new(),
            height => self.history.response(height).app_hash,
        };
        Ok(AppInfo {
            height: height as i64,
            app_hash,
            app_version: 1,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        Ok(ResponseInitChain {
            app_hash: vec![7; 32],
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        _: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        Err("this node proposes nothing".to_string())
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let committed = *self.height.lock().expect("a height");
        assert_eq!(request.height, committed as i64 + 1);
        Ok(self.history.response(committed + 1))
    }

    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Err("this node does not vote".to_string())
    }

    fn verify_vote_extension(
        &mut self,
        _: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        Ok(ResponseVerifyVoteExtension {
            status: VerifyStatus::Accept.into(),
        })
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        let mut height = self.height.lock().expect("a height");
        assert_eq!(request.height, *height as i64 + 1);
        *height += 1;
        Ok(ResponseFinalizeBlock::default())
    }
}

/// Opens a node on what is stored, with an application at a height. Gives the node and the height
/// the application is at then.
fn open(
    history: &Arc<History>,
    genesis: Genesis,
    database: Arc<MemoryDatabase>,
    app: usize,
) -> Result<(Node, usize), NodeError> {
    let height = Arc::new(Mutex::new(app));
    let (node, outputs) = Node::open(Parts {
        config: Config {
            create_empty_blocks: true,
            create_empty_blocks_interval: 0,
            proposed_app_version: 1,
        },
        genesis,
        app: Box::new(Replayed {
            history: history.clone(),
            height: height.clone(),
        }),
        database,
        logs: Box::new(MemoryLogs::default()),
        validator: None,
        transactions: Box::new(MemoryPool::default()),
        bls: Arc::new(Bls),
        clock: Box::new(|| Time(1_800_000_000_000_000_000)),
    })?;
    assert!(!outputs.is_empty(), "the node does something next");
    let height = *height.lock().expect("a height");
    Ok((node, height))
}

#[test]
fn should_bring_application_blocks_and_state_together() {
    let history = Arc::new(History::read());
    for blocks in 0..=4 {
        for state in [blocks, blocks - 1.min(blocks)] {
            for app in 0..=blocks {
                let database = history.store(blocks, state);
                let (node, height) = open(&history, history.genesis(), database, app)
                    .unwrap_or_else(|error| panic!("{blocks} {state} {app}: {error}"));
                assert_eq!(height, blocks);
                if blocks > 0 {
                    assert_eq!(**node.machine().chain(), history.states[blocks]);
                }
            }
        }
    }
}

#[test]
fn should_follow_the_chain_by_its_blocks() {
    let history = Arc::new(History::read());
    let height = Arc::new(Mutex::new(0));
    let app = Box::new(Replayed {
        history: history.clone(),
        height: height.clone(),
    });
    let database = Arc::new(MemoryDatabase::default());
    let mut follower = Follower::open(app, database.clone(), Arc::new(Bls), &history.genesis())
        .expect("the follower starts");
    for (index, record) in history.records.iter().enumerate() {
        // The next block does not do, nor does this one with another commit.
        if let Some(next) = history.records.get(index + 1) {
            for (block, commit) in [(&next.block, &next.commit), (&record.block, &next.commit)] {
                let result = follower.apply(block, commit);
                assert!(matches!(result, Err(ApplyError::Refused(_))), "{result:?}");
            }
        }
        follower
            .apply(&record.block, &record.commit)
            .expect("the block fits");
        assert_eq!(**follower.chain(), history.states[index + 1]);
    }
    let blocks = history.records.len();
    assert_eq!(*height.lock().expect("a height"), blocks);
    open(&history, history.genesis(), database, blocks).expect("the node takes over");
}

#[test]
fn should_not_start_on_stores_that_contradict_each_other() {
    let history = Arc::new(History::read());
    for (blocks, state, app) in [
        // The application is ahead of the blocks, and blocks are missing on either side.
        (3, 3, 4),
        (4, 2, 2),
        (2, 3, 3),
        // Without blocks there is nothing to bring the application forward with.
        (0, 3, 2),
    ] {
        let database = history.store(blocks, state);
        let result = open(&history, history.genesis(), database, app);
        assert!(result.is_err(), "{blocks} {state} {app}");
    }
    // After a snapshot there is a state and its commit, without blocks.
    let database = history.store(0, 3);
    let commit = Commit::decode(&history.records[2].commit).expect("a commit");
    Store::new(database.clone())
        .save_seen_commit(&commit)
        .expect("it saves");
    let (node, _) = open(&history, history.genesis(), database, 3).expect("the node starts");
    assert_eq!(node.machine().chain().last_height, 3);
}

#[test]
fn should_not_take_over_a_commit_that_does_not_verify() {
    let history = Arc::new(History::read());
    for app in 1..=2 {
        let database = history.store(3, 2);
        let store = Store::new(database.clone());
        history.save_block(&store, 3, |commit| commit.round += 1);
        assert!(open(&history, history.genesis(), database, app).is_err());
    }
}

#[test]
fn should_give_the_first_validators_the_threshold_the_parameters_name() {
    let history = Arc::new(History::read());
    let genesis = history.genesis();
    let total = genesis
        .validators
        .as_ref()
        .map_or(0, |set| set.total_power());
    let genesis = Genesis {
        params: ConsensusParams {
            voting_power_threshold: Some(total as u64),
            ..genesis.params.clone()
        },
        ..genesis
    };
    let (node, _) = open(&history, genesis, history.store(0, 0), 0).expect("the node starts");
    assert_eq!(node.machine().chain().validators.threshold_power(), total);
}

#[test]
fn should_keep_the_last_block_when_all_are_to_go() {
    let history = Arc::new(History::read());
    let database = history.store(4, 4);
    let store = Store::new(database.clone());
    store.prune(3).expect("it prunes");
    assert_eq!(store.range().expect("a range"), Some((3, 4)));
    assert!(store.block(2).expect("no damage").is_none());
    store.prune(100).expect("it prunes");
    assert_eq!(store.range().expect("a range"), Some((4, 4)));
    open(&history, history.genesis(), database, 4).expect("the node starts");
}

#[test]
fn should_keep_the_evidence_of_the_last_height_that_took_any() {
    let history = History::read();
    let store = Store::new(history.store(3, 3));
    let chain = |state: usize, evidence_max_bytes: i64| {
        let mut chain = history.states[state].clone();
        chain.params.evidence_max_bytes = evidence_max_bytes;
        Arc::new(chain)
    };
    let mut pool = EvidencePool::new(store, Arc::new(Bls), chain(2, 10_000));
    let voter = &history.states[2].validators.validators[0];
    let vote = |block_id: BlockId| {
        Arc::new(Vote {
            vote_type: VoteType::Prevote,
            height: 3,
            round: 0,
            block_id,
            pro_tx_hash: voter.pro_tx_hash,
            index: 0,
            signature: vec![1; 96],
            extensions: Vec::new(),
        })
    };
    let block_id = history.states[3].last_block_id.clone();
    pool.report(vote(block_id), vote(BlockId::default()));
    pool.follow(chain(3, 0), &[]).expect("it follows");
    let waiting = pool.list(10).expect("a list");
    assert_eq!(waiting.len(), 1);

    // Once it is in a block, the same votes are no news.
    pool.follow(chain(3, 10_000), &waiting).expect("it follows");
    assert!(pool.list(10).expect("a list").is_empty());
}
