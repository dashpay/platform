//! Starts nodes on testnet's first blocks, with an application that answers what Drive did.

use std::path::Path;
use std::sync::Arc;

use platform_consensus::machine::Config;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{
    digest, duplicate_vote_evidence, Block, BlockId, Bls, ChainState, Commit, ConsensusParams,
    LightBlock, Message as ConsensusMessage, PartSet, QuorumKey, Time, Vote, VoteType,
};
use platform_consensus_node::{
    describe_log, ApplyError, EvidencePool, Follower, Genesis, LogStore, MemoryDatabase,
    MemoryLogs, MemoryPool, Node, NodeError, Parts, Store, TrustAnchor, Verdict,
};
use platform_consensus_sim::history;
use platform_consensus_sim::recorded::{RecordedApp, RecordedChain};
use platform_consensus_sim::world::genesis_params;
use prost::Message;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Testnet's first blocks, and the state before each of them and after the last.
struct History {
    chain: Arc<RecordedChain>,
    states: Vec<ChainState>,
}

impl History {
    fn read() -> Self {
        let chain = RecordedChain::read(Path::new(FIXTURES), usize::MAX).expect("fixtures");
        let mut states = vec![chain.first.clone()];
        for record in &chain.records {
            let next = history::advance(states.last().expect("a state"), record);
            states.push(next.expect("the same digests"));
        }
        Self {
            chain: Arc::new(chain),
            states,
        }
    }

    fn genesis(&self) -> Genesis {
        self.chain.genesis()
    }

    fn save_block(&self, store: &Store, height: usize, change: impl FnOnce(&mut Commit)) {
        let record = &self.chain.records[height - 1];
        let block = Block::decode(&record.block).expect("a block");
        let mut commit = Commit::decode(&record.commit).expect("a commit");
        change(&mut commit);
        let parts = PartSet::from_bytes(&record.block);
        store
            .save_block(&block, &parts, &commit, None)
            .expect("it saves");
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
        self.chain.response(height).expect("a response")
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
    open_with(history, genesis, (database, MemoryLogs::default()), app)
}

fn open_with(
    history: &Arc<History>,
    genesis: Genesis,
    (database, logs): (Arc<MemoryDatabase>, MemoryLogs),
    app: usize,
) -> Result<(Node, usize), NodeError> {
    let app = RecordedApp::new(history.chain.clone(), app);
    let (node, outputs) = Node::open(Parts {
        config: Config {
            create_empty_blocks: true,
            create_empty_blocks_interval: 0,
            proposed_app_version: 1,
            times_repeated_blocks: false,
        },
        genesis,
        app: Box::new(app.clone()),
        store: Store::new(database),
        logs: Box::new(logs),
        validator: None,
        transactions: Box::new(MemoryPool::default()),
        other: None,
        bls: Arc::new(Bls),
        clock: Box::new(|| Time(1_800_000_000_000_000_000)),
    })?;
    assert!(!outputs.is_empty(), "the node does something next");
    Ok((node, app.height()))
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

/// A message as the log keeps it.
#[derive(Clone, PartialEq, Message)]
struct LoggedMessage {
    #[prost(uint32, tag = "1")]
    kind: u32,
    #[prost(bytes = "vec", tag = "2")]
    message: Vec<u8>,
    #[prost(string, optional, tag = "3")]
    peer: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
struct LogEntry {
    #[prost(message, optional, tag = "2")]
    input: Option<LoggedMessage>,
}

#[test]
fn should_replay_a_log_that_holds_what_the_node_had_already() {
    let history = Arc::new(History::read());
    let (database, mut logs) = (history.store(4, 4), MemoryLogs::default());
    let restart = |logs: &MemoryLogs| {
        let on_disk = (database.clone(), logs.clone());
        let opened = open_with(&history, history.genesis(), on_disk, 4);
        opened.expect("the node starts").0.machine().state().clone()
    };
    let before = restart(&logs);

    // Earlier versions logged votes of other heights, too.
    let vote = Vote {
        vote_type: VoteType::Prevote,
        height: 1,
        round: 0,
        block_id: BlockId::default(),
        pro_tx_hash: [1; 32],
        index: 0,
        signature: vec![1; 96],
        extensions: Vec::new(),
    };
    let entry = LogEntry {
        input: Some(LoggedMessage {
            kind: 3,
            message: ConsensusMessage::Vote(Arc::new(vote))
                .to_proto()
                .encode_to_vec(),
            peer: Some("peer".to_string()),
        }),
    };
    let content = entry.encode_to_vec();
    let length = content.len() as u32;
    let checksum = crc32fast::hash(&content);
    let frame = [
        &checksum.to_le_bytes(),
        &length.to_le_bytes(),
        content.as_slice(),
    ]
    .concat();
    let log = logs.read(5).expect("no damage").expect("a log");
    logs.resume(5, log.len()).expect("it goes on");
    logs.append(&frame).expect("it writes");
    logs.sync().expect("it writes");
    assert_eq!(
        describe_log(&logs.read(5).expect("no damage").expect("a log")).len(),
        describe_log(&log).len() + 1
    );
    assert_eq!(restart(&logs), before);
}

#[test]
fn should_follow_the_chain_by_its_blocks() {
    let history = Arc::new(History::read());
    let app = RecordedApp::new(history.chain.clone(), 0);
    let database = Arc::new(MemoryDatabase::default());
    let mut follower = Follower::open(
        Box::new(app.clone()),
        Store::new(database.clone()),
        Arc::new(Bls),
        &history.genesis(),
    )
    .expect("the follower starts");
    for (index, record) in history.chain.records.iter().enumerate() {
        // The next block does not do, nor does this one with another commit.
        if let Some(next) = history.chain.records.get(index + 1) {
            for (block, commit) in [(&next.block, &next.commit), (&record.block, &next.commit)] {
                let result = follower.apply(block, commit, None);
                assert!(matches!(result, Err(ApplyError::Refused(_))), "{result:?}");
            }
        }
        // A peer can change the extensions of a good commit. Another one gives the right ones.
        app.refuse_extensions(true);
        let result = follower.apply(&record.block, &record.commit, None);
        assert!(matches!(result, Err(ApplyError::Refused(_))), "{result:?}");
        app.refuse_extensions(false);
        follower
            .apply(&record.block, &record.commit, None)
            .expect("the block fits");
        assert_eq!(app.runs(), index + 1);
        assert_eq!(**follower.chain(), history.states[index + 1]);
    }
    let blocks = history.chain.records.len();
    assert_eq!(app.height(), blocks);
    open(&history, history.genesis(), database, blocks).expect("the node takes over");
}

#[test]
fn should_refuse_blocks_that_are_larger_than_the_parameters_allow() {
    let mut chain = History::read().states[2].clone();
    chain.params = genesis_params(3);
    chain.params.block_max_bytes = 1000;
    let refusal = |size| {
        let refused = chain.verify(&Bls, &vec![0; size], &[]);
        refused.expect_err("no block").to_string()
    };
    assert!(refusal(1001).contains("it is too large"));
    assert!(!refusal(1000).contains("it is too large"));
}

#[test]
fn should_check_the_commit_before_the_block() {
    let history = History::read();
    let record = &history.chain.records[2];
    let refusal = |block: &[u8], commit: &Commit| {
        let commit = commit.to_proto().encode_to_vec();
        let refused = history.states[2].verify(&Bls, block, &commit);
        refused.expect_err("no block").to_string()
    };
    let good = Commit::decode(&record.commit).expect("a commit");
    let mut forged = good.clone();
    forged.block_id.part_set_header = PartSet::from_bytes(b"no block").header().clone();
    assert!(refusal(b"no block", &forged).contains("signature"));
    assert!(refusal(b"no block", &good).contains("commit block ID"));
}

#[test]
fn should_not_trust_a_block_before_the_first_one() {
    let history = Arc::new(History::read());
    let trusting = |height| {
        let app = RecordedApp::new(history.chain.clone(), 0);
        let store = Store::new(Arc::new(MemoryDatabase::default()));
        let genesis = history.genesis();
        let follower = Follower::open(Box::new(app), store, Arc::new(Bls), &genesis);
        let hash = vec![1; 32];
        let follower = follower.expect("it starts");
        follower.trusting(TrustAnchor { height, hash }).is_ok()
    };
    assert!(trusting(1));
    assert!(!trusting(0));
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
    let commit = Commit::decode(&history.chain.records[2].commit).expect("a commit");
    Store::new(database.clone())
        .save_seen_commit(&commit)
        .expect("it saves");
    let (node, _) = open(&history, history.genesis(), database, 3).expect("the node starts");
    assert_eq!(node.machine().chain().last_height, 3);
}

#[test]
fn should_not_go_on_with_stored_parameters_that_it_cannot_follow() {
    let state = &History::read().states[2];
    let stored = |consensus_version, voting_power_threshold| {
        let store = Store::new(Arc::new(MemoryDatabase::default()));
        let state = ChainState {
            params: ConsensusParams {
                consensus_version,
                voting_power_threshold,
                ..state.params.clone()
            },
            ..state.clone()
        };
        store.save_state(&state).expect("it saves");
        let (read, params) = (store.state(&Bls), store.params(state.next_height()));
        assert_eq!(read.is_ok(), params.is_ok());
        read.is_ok()
    };
    assert!(stored(2, None) && stored(3, Some(0)));
    // From version 3 on, headers commit to the threshold.
    assert!(!stored(3, None));
    // A later version has rules that this engine does not know.
    assert!(stored(5, Some(0)) && !stored(6, Some(0)) && !stored(-1, None));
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
fn should_load_the_state_of_a_snapshot_from_where_the_threshold_rises() {
    let history = History::read();
    let light = |height: usize| {
        let record = &history.chain.records[height - 1];
        let commit = Commit::decode(&record.commit).expect("a commit");
        LightBlock {
            header: Block::decode(&record.block).expect("a block").header,
            id: commit.block_id.clone(),
            commit,
            validators: history.states[height - 1].validators.clone(),
        }
    };
    let (mut last, next) = (light(2), light(3));
    let small = &mut last.validators;
    small.has_public_keys = false;
    small.validators.pop();
    for validator in &mut small.validators {
        validator.public_key = None;
    }
    let threshold = next.validators.total_power();
    let params = ConsensusParams {
        voting_power_threshold: Some(threshold as u64),
        ..history.states[2].params.clone()
    };
    let state = last.state(&next, params, 1).expect("the headers fit");
    assert_eq!(state.validators.threshold_power(), threshold);

    let store = Store::new(Arc::new(MemoryDatabase::default()));
    store.save_state(&state).expect("it saves");
    assert_eq!(store.state(&Bls).expect("it loads"), Some(state));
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

/// A store of the first three blocks, a state in which this node knows a voter's key, and the proof
/// that it voted twice at height 3.
fn double_vote(history: &History) -> (Store, ChainState, DuplicateVoteEvidence) {
    let store = Store::new(history.store(3, 3));
    let key = QuorumKey::from_seed(&[1; 32]).expect("a key");
    let mut chain = history.states[2].clone();
    chain.params.evidence_max_bytes = 10_000;
    chain.validators.validators.truncate(1);
    chain.validators.validators[0].public_key = Some(key.public_key().to_vec());
    chain.validators.threshold_public_key = key.public_key().to_vec();
    chain.validators.voting_power_threshold = 100;
    chain.validators.has_public_keys = true;
    store.save_state(&chain).expect("it is stored");
    let voter = chain.validators.validators[0].pro_tx_hash;
    let vote = |block_id: BlockId| {
        let mut vote = Vote {
            vote_type: VoteType::Prevote,
            height: 3,
            round: 0,
            block_id,
            pro_tx_hash: voter,
            index: 0,
            signature: Vec::new(),
            extensions: Vec::new(),
        };
        let item = vote.sign_item(&chain.chain_id);
        vote.signature = key.sign(&chain.validators.sign_hash(&item)).to_vec();
        vote
    };
    let time = store
        .meta(3)
        .expect("no damage")
        .and_then(|meta| meta.header);
    let time = time.and_then(|header| header.time).expect("a time");
    let block_id = history.states[3].last_block_id.clone();
    let (first, second) = (vote(block_id), vote(BlockId::default()));
    let good = duplicate_vote_evidence(&first, &second, time, &chain.validators);
    let good = good.expect("the voter is a validator");
    (store, chain, good)
}

#[test]
fn should_take_one_proof_of_each_vote_that_was_cast_twice() {
    let (store, mut chain, good) = double_vote(&History::read());
    let mut pool = EvidencePool::new(store.clone(), Arc::new(Bls), Arc::new(chain.clone()));
    let mut turned = good.clone();
    std::mem::swap(&mut turned.vote_a, &mut turned.vote_b);
    let mut forged = good.clone();
    if let Some(vote) = &mut forged.vote_a {
        vote.block_signature = vec![1; 96];
    }
    for bad in [turned, forged] {
        let verdict = pool.take(&bad).expect("no damage");
        assert!(matches!(verdict, Verdict::Bad(_)), "{verdict:?}");
    }
    let mut early = good.clone();
    for vote in [&mut early.vote_a, &mut early.vote_b].into_iter().flatten() {
        vote.height = 9;
    }
    let verdict = pool.take_from_peer(&early).expect("no damage");
    assert!(matches!(verdict, Verdict::Useless(_)), "{verdict:?}");
    assert!(pool.list(10).expect("a list").is_empty());

    // The votes are good, so the proof waits as it should be.
    let mut stronger = good.clone();
    stronger.validator_power += 1;
    let verdict = pool.take_from_peer(&stronger).expect("no damage");
    assert!(matches!(verdict, Verdict::Useless(_)), "{verdict:?}");
    assert_eq!(pool.list(10).expect("a list"), std::slice::from_ref(&good));
    for again in [&good, &stronger] {
        let verdict = pool.take_from_peer(again).expect("no damage");
        assert_eq!(verdict, Verdict::Pending);
    }

    // No more of it goes into a block than fits.
    let size = pool.pending(10_000).expect("no damage").1;
    assert_eq!(
        pool.pending(size).expect("no damage"),
        (vec![good.clone()], size)
    );
    assert_eq!(pool.pending(size - 1).expect("no damage"), (Vec::new(), 0));

    // Written in another way, it is still the same, also after a start.
    let mut other = good.clone();
    if let Some(vote) = &mut other.vote_a {
        vote.validator_index = 5;
    }
    let mut again = EvidencePool::new(store.clone(), Arc::new(Bls), Arc::new(chain.clone()));
    for pool in [&mut pool, &mut again] {
        assert_eq!(pool.take(&other).expect("no damage"), Verdict::Pending);
        assert_eq!(pool.list(10).expect("a list").len(), 1);
    }

    // A node outside the voter's quorum cannot check what peers say.
    chain.validators.validators[0].public_key = None;
    chain.validators.has_public_keys = false;
    store.save_state(&chain).expect("it is stored");
    let verdict = pool.take_from_peer(&good).expect("no damage");
    assert!(matches!(verdict, Verdict::Useless(_)), "{verdict:?}");
}

#[test]
fn should_take_the_evidence_of_an_order_whose_block_is_completed_already() {
    let history = History::read();
    let (completed, chain, good) = double_vote(&history);
    let at = |last_height| {
        Arc::new(ChainState {
            last_height,
            ..chain.clone()
        })
    };
    // The block of height 4 has the evidence.
    let record = &history.chain.records[3];
    let mut block = Block::decode(&record.block).expect("a block");
    block.evidence = vec![good.clone()];
    let mut block = block.to_proto();
    if let Some(header) = &mut block.header {
        header.evidence_hash = digest::evidence_hash(&[good.encode_to_vec()]).to_vec();
    }
    let parts = PartSet::from_bytes(&block.encode_to_vec());
    let block = Block::from_stored_parts(&parts).expect("a block");
    let commit = Commit::empty();
    let saved = completed.save_block(&block, &parts, &commit, None);
    saved.expect("it saves");
    let mut blocks = EvidencePool::new(completed.clone(), Arc::new(Bls), at(3));
    blocks.follow(at(4), &block.evidence).expect("it follows");
    assert!(!blocks.check(&block.evidence).expect("no damage"));

    // This node follows the orders later than the blocks.
    let check = |last_height| {
        let orders = Store::new(Arc::new(MemoryDatabase::default()));
        let mut pool = EvidencePool::new(orders, Arc::new(Bls), at(last_height));
        pool.look_at(completed.clone());
        pool.check(&block.evidence).expect("no damage")
    };
    assert!(check(3), "it cannot take the order of height 4");
    assert!(!check(4), "it takes the evidence twice");
}

#[test]
fn should_forget_evidence_that_was_used_while_the_node_was_away() {
    let history = History::read();
    let (completed, chain, good) = double_vote(&history);
    let at = |last_height| {
        Arc::new(ChainState {
            last_height,
            ..chain.clone()
        })
    };
    let orders = Store::new(Arc::new(MemoryDatabase::default()));
    let open = |last_height| {
        let mut pool = EvidencePool::new(orders.clone(), Arc::new(Bls), at(last_height));
        pool.look_at(completed.clone());
        pool
    };
    assert_eq!(open(3).take(&good).expect("no damage"), Verdict::New);
    let mut blocks = EvidencePool::new(completed.clone(), Arc::new(Bls), at(3));
    let used = std::slice::from_ref(&good);
    blocks.follow(at(4), used).expect("it follows");

    let mut back = open(5);
    assert!(!back.check(used).expect("no damage"));
    assert!(back.list(10).expect("a list").is_empty());
}

#[test]
fn should_neither_offer_nor_take_evidence_that_only_some_can_check() {
    let history = History::read();
    for (version, stranger_takes, later_offered) in [(4, true, 1), (5, false, 0)] {
        let (store, mut chain, good) = double_vote(&history);
        chain.params.consensus_version = version;
        let mut forged = good.clone();
        for vote in [&mut forged.vote_a, &mut forged.vote_b]
            .into_iter()
            .flatten()
        {
            vote.block_signature = vec![1; 96];
        }
        let forged = std::slice::from_ref(&forged);
        let pool = |chain: &ChainState| {
            EvidencePool::new(store.clone(), Arc::new(Bls), Arc::new(chain.clone()))
        };
        let offered = |chain: &ChainState| pool(chain).pending(1 << 20).expect("a list").0.len();
        store.save_state(&chain).expect("it is stored");
        assert!(!pool(&chain).check(forged).expect("no damage"));
        assert_eq!(pool(&chain).take(&good).expect("no damage"), Verdict::New);
        assert_eq!(offered(&chain), 1);
        let mut later = chain.clone();
        later.validators.quorum_hash = [7; 32];
        assert_eq!(offered(&later), later_offered, "version {version}");

        // The chain beside it hears of the keys earlier or later.
        let beside = Store::new(Arc::new(MemoryDatabase::default()));
        beside.save_state(&chain).expect("it is stored");
        chain.validators.validators[0].public_key = None;
        chain.validators.has_public_keys = false;
        store.save_state(&chain).expect("it is stored");
        let taken = pool(&chain).check(forged).expect("no damage");
        assert_eq!(taken, stranger_takes, "version {version}");

        let (fresh, ..) = double_vote(&history);
        fresh.save_state(&chain).expect("it is stored");
        let mut both = EvidencePool::new(fresh, Arc::new(Bls), Arc::new(chain));
        both.look_at(beside);
        assert!(!both.check(forged).expect("no damage"));
        assert!(both.check(std::slice::from_ref(&good)).expect("no damage"));
    }
}

/// What is passed over does not keep what comes after it out of the block.
#[test]
fn should_offer_evidence_behind_a_piece_that_it_passes_over() {
    use platform_consensus_node::{Database, Write};
    let history = History::read();
    for (version, expected) in [(3, 2), (4, 2), (5, 1)] {
        let database = Arc::new(MemoryDatabase::default());
        let (source, mut chain, good) = double_vote(&history);
        for (key, value) in source.database().scan(&[], &[255], usize::MAX).unwrap() {
            database.write(vec![Write::Put(key, value)], false).unwrap();
        }
        chain.params.consensus_version = version;
        let store = Store::new(database.clone());
        store.save_state(&chain).expect("it is stored");
        let mut pool = EvidencePool::new(store, Arc::new(Bls), Arc::new(chain));
        assert_eq!(pool.take(&good).expect("no damage"), Verdict::New);
        let mut old = good.clone();
        for vote in [&mut old.vote_a, &mut old.vote_b].into_iter().flatten() {
            vote.height = 1;
        }
        let key = [&b"ep"[..], &1_i64.to_be_bytes(), &[0; 32]].concat();
        database
            .write(vec![Write::Put(key, old.encode_to_vec())], false)
            .unwrap();
        assert_eq!(pool.list(10).unwrap(), [old, good.clone()]);
        let offered = pool.pending(1 << 20).unwrap().0;
        assert_eq!(offered.len(), expected, "version {version}");
        assert_eq!(offered.last(), Some(&good));
    }
}
