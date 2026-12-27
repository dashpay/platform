//! Networks whose quorums release the seeds of their blocks, over real connections.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use platform_consensus::{BlockSeed, Bls, ChainState, Changes, Time, ValidatorSet};
use platform_consensus_node::Store;
use platform_consensus_rpc::serve;
use platform_consensus_sim::cluster::live::{LateStart, LiveNetwork, LiveSettings};
use platform_consensus_sim::rpc::post;
use platform_consensus_sim::world::{genesis_params, World};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;
use tokio::time::sleep;

const PATIENCE: Duration = Duration::from_secs(60);

async fn network(validators: usize, others: usize, consensus_version: i32) -> LiveNetwork {
    let settings = LiveSettings {
        seed: 7,
        validators,
        others,
        consensus_version,
        tenderdash: 0,
        program: PathBuf::new(),
        directory: PathBuf::new(),
        late_start: LateStart::Blocks,
    };
    let mut network = LiveNetwork::new(settings).await.expect("a network");
    for index in 0..validators + others {
        network.start(index).await.expect("the node starts");
    }
    network.reach(2, PATIENCE).await.expect("blocks");
    network
}

fn store(network: &LiveNetwork, index: usize) -> Store {
    network.node(index).expect("it runs").store().clone()
}

/// The height of the block with a transaction, once a node has it.
async fn height_of(store: &Store, transaction: &[u8]) -> i64 {
    let start = Instant::now();
    loop {
        let (first, last) = store.range().expect("no damage").unwrap_or((1, 0));
        let has_it = |height: &i64| {
            let block = store.block(*height).expect("no damage");
            block.is_some_and(|(block, _)| block.transactions.iter().any(|one| one == transaction))
        };
        if let Some(height) = (first..=last).rev().find(has_it) {
            return height;
        }
        assert!(start.elapsed() < PATIENCE, "no block has it");
        sleep(Duration::from_millis(5)).await;
    }
}

/// The seed of a height, once a node has it.
async fn seed_of(store: &Store, height: i64) -> BlockSeed {
    let start = Instant::now();
    loop {
        if let Some(seed) = store.block_seed(height).expect("no damage") {
            return seed;
        }
        assert!(start.elapsed() < PATIENCE, "no seed of {height}");
        sleep(Duration::from_millis(5)).await;
    }
}

fn verify(network: &LiveNetwork, store: &Store, seed: &BlockSeed) {
    let commit = store.seen_commit(seed.height).expect("no damage");
    let validators: ValidatorSet = store
        .validators(&Bls, seed.height)
        .expect("no damage")
        .expect("they are known");
    let chain_id = &network.genesis().chain.chain_id;
    let block_id = commit.expect("a commit").block_id;
    seed.verify(&Bls, chain_id, &block_id, &validators)
        .expect("the quorum signed it");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_release_the_seeds_that_the_application_asks_for() {
    let network = network(5, 1, 4).await;
    for number in 0..5 {
        let transaction = format!("seed {number}");
        let index = number % 5;
        network
            .submit(index, transaction.as_bytes())
            .await
            .expect("it is good");
        let height = height_of(&store(&network, 0), transaction.as_bytes()).await;
        let mut seeds = Vec::new();
        // The last node is no member, and takes the seed from the others.
        for index in 0..6 {
            let store = store(&network, index);
            let seed = seed_of(&store, height).await;
            verify(&network, &store, &seed);
            seeds.push(seed);
        }
        assert!(seeds.windows(2).all(|pair| pair[0] == pair[1]));
        let without = store(&network, 0).block_seed(height + 1);
        assert_eq!(without.expect("no damage"), None);
    }
    network.check().expect("one chain, and nobody signed twice");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let server = listener.local_addr().expect("an address").to_string();
    tokio::spawn(serve(network.rpc(0).expect("it runs"), listener));
    network.submit(0, b"seed 9").await.expect("it is good");
    let store = store(&network, 0);
    let height = height_of(&store, b"seed 9").await;
    let seed = seed_of(&store, height).await;
    let ask = |height: i64| {
        let params = json!({"height": height.to_string()});
        let question = json!({"jsonrpc": "2.0", "id": 1, "method": "block_seed", "params": params});
        let server = server.clone();
        async move {
            let answer = spawn_blocking(move || post(&server, &question).expect("an answer"));
            answer.await.expect("no panic")
        }
    };
    let answer = ask(height).await;
    let signature = hex::encode_upper(seed.signature);
    assert_eq!(answer["result"]["signature"], signature, "{answer}");
    assert_eq!(answer["result"]["quorum_type"], 100);
    let commit = store.seen_commit(height).expect("no damage");
    let signed = commit.expect("a commit").block_id.signed_hash();
    let signed = hex::encode_upper(signed);
    assert_eq!(answer["result"]["block_id_hash"], signed);
    for height in [1, height + 1_000_000] {
        assert_eq!(ask(height).await["error"]["code"], -32011);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_get_the_seed_after_all_nodes_crash() {
    let mut network = network(5, 0, 4).await;
    for turn in 0..5u64 {
        let transaction = format!("seed {turn}");
        network
            .submit(0, transaction.as_bytes())
            .await
            .expect("it is good");
        let height = height_of(&store(&network, 0), transaction.as_bytes()).await;
        // Somewhere between the block and its seed, or just after.
        sleep(Duration::from_millis(3 * turn)).await;
        for index in 0..5 {
            network.stop(index, true).await.expect("the node stops");
        }
        for index in 0..5 {
            network.start(index).await.expect("the node starts");
        }
        let height = match store(&network, 0).block(height).expect("no damage") {
            Some(_) => height,
            // The block was not on that disk yet, and may come at another height.
            None => height_of(&store(&network, 0), transaction.as_bytes()).await,
        };
        let mut seeds = Vec::new();
        for index in 0..5 {
            seeds.push(seed_of(&store(&network, index), height).await);
        }
        assert!(seeds.windows(2).all(|pair| pair[0] == pair[1]));
        verify(&network, &store(&network, 0), &seeds[0]);
    }
    network.check().expect("one chain, and nobody signed twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_sign_no_seed_before_version_4() {
    let mut network = network(5, 0, 3).await;
    network.submit(0, b"seed 1").await.expect("it is good");
    let height = height_of(&store(&network, 0), b"seed 1").await;
    network.reach(height + 5, PATIENCE).await.expect("blocks");
    for index in 0..5 {
        let seed = store(&network, index).block_seed(height);
        assert_eq!(seed.expect("no damage"), None);
    }
    assert_eq!(network.signed_seeds(), 0);
}

#[test]
fn should_refuse_a_seed_in_a_block_that_hands_over() {
    let mut world = World::new(7, 100, 5);
    let (own, other) = (world.quorum(0).unwrap(), world.quorum(1).unwrap());
    for (version, is_same, is_good) in [(4, false, false), (4, true, true), (3, false, true)] {
        let chain = ChainState {
            chain_id: "chain".to_string(),
            initial_height: 1,
            last_height: 0,
            last_block_id: Default::default(),
            last_block_time: Time(0).into(),
            last_core_chain_locked_height: 1,
            last_validators: own.set.clone(),
            validators: own.set.clone(),
            params: genesis_params(version),
            last_app_version: 0,
            last_app_hash: Vec::new(),
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        };
        let next = if is_same { &own } else { &other };
        let changes = Changes {
            app_hash: &[1; 32],
            tx_results: &[],
            params: None,
            validators: Some(&next.set.to_update()),
            seed_required: true,
        };
        assert_eq!(chain.outcome(&Bls, changes).is_ok(), is_good, "{version}");
    }
}
