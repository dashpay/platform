//! Networks that order blocks while the application runs earlier ones, over real connections.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_consensus::Bls;
use platform_consensus_node::{Follower, MemoryDatabase, Store, LAG};
use platform_consensus_sim::cluster::live::{LateStart, LiveNetwork, LiveSettings};
use tokio::time::sleep;

const PATIENCE: Duration = Duration::from_secs(60);

async fn network(validators: usize, others: usize, work: Duration) -> LiveNetwork {
    let settings = LiveSettings {
        seed: 7,
        validators,
        others,
        consensus_version: 2,
        tenderdash: 0,
        program: PathBuf::new(),
        directory: PathBuf::new(),
        late_start: LateStart::Blocks,
        interleaved: Some(work),
    };
    let mut network = LiveNetwork::new(settings).await.expect("a network");
    for index in 0..validators + others {
        network.start(index).await.expect("the node starts");
    }
    network
}

/// A new node that knows nothing of orders follows the completed blocks as those of any chain, and
/// its application gets to the same state.
fn follow_as_ordinary_chain(network: &LiveNetwork, index: usize) -> i64 {
    let blocks = network.completed(index);
    let (first, last) = blocks.range().expect("no damage").expect("some blocks");
    let store = Store::new(Arc::new(MemoryDatabase::default()));
    let mut follower = Follower::open(
        network.new_application(),
        store,
        Arc::new(Bls),
        network.genesis(),
    )
    .expect("a new node");
    for height in first..=last {
        let (_, parts) = blocks.block(height).expect("no damage").expect("a block");
        let commit = blocks.seen_commit(height).expect("no damage");
        let commit = prost::Message::encode_to_vec(&commit.expect("a commit").to_proto());
        let block: Vec<u8> = (0..parts.count())
            .filter_map(|part| parts.get(part as usize))
            .flat_map(|part| part.to_proto().bytes.clone())
            .collect();
        follower
            .apply(&block, &commit, None)
            .unwrap_or_else(|error| panic!("height {height}: {error}"));
    }
    assert_eq!(follower.chain().last_height, last);
    last
}

#[tokio::test(flavor = "multi_thread")]
async fn should_order_blocks_while_earlier_ones_run() {
    let mut network = network(5, 0, Duration::from_millis(120)).await;
    network.reach(3, PATIENCE).await.expect("blocks");
    for number in 0..10 {
        let transaction = format!("transaction {number}");
        network
            .submit(number % 5, transaction.as_bytes())
            .await
            .expect("it is good");
    }
    // Nobody pays for this one. It is ordered, and no client ever sees it.
    network.submit(0, b"drop it").await.expect("it is good");
    network.reach(15, PATIENCE).await.expect("blocks");
    network.check().expect("one chain, and nobody signed twice");
    let progress: Vec<_> = (0..5).map(|index| network.progress(index)).collect();
    for progress in &progress {
        assert!(progress.overlaps > 3, "{progress:?}");
        assert!(progress.ordered - progress.completed <= LAG, "{progress:?}");
        assert_eq!(progress.left_out, 1);
        assert_eq!(progress.failure, None);
    }
    let blocks = network.completed(2);
    let seen: Vec<_> = (1..=15)
        .flat_map(|height| {
            blocks
                .block(height)
                .unwrap()
                .unwrap()
                .0
                .transactions
                .clone()
        })
        .filter(|transaction| !transaction.starts_with(b"added"))
        .collect();
    assert_eq!(seen.len(), 10, "{seen:?}");
    assert!(follow_as_ordinary_chain(&network, 2) >= 15);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_complete_the_same_blocks_after_crashes_while_they_run() {
    let mut network = network(5, 0, Duration::from_millis(80)).await;
    network.reach(3, PATIENCE).await.expect("blocks");
    let mut in_between = 0;
    for turn in 0..10u64 {
        let index = turn as usize % 5;
        // Somewhere in the 80 ms that a block runs, or in the votes that complete it.
        sleep(Duration::from_millis(13 * (turn % 9))).await;
        let is_open = |network: &LiveNetwork| {
            let progress = network.progress(index);
            progress.ordered > progress.completed
        };
        while !is_open(&network) {
            sleep(Duration::from_millis(1)).await;
        }
        network.stop(index, true).await.expect("the node stops");
        let before = network.progress(index);
        in_between += u64::from(before.ordered > before.completed);
        let transaction = format!("transaction {turn}");
        let other = (index + 1) % 5;
        network
            .submit(other, transaction.as_bytes())
            .await
            .expect("it is good");
        let height = network.height(other) + 2;
        network.reach(height, PATIENCE).await.expect("blocks");
        network.start(index).await.expect("the node starts");
        network.reach(height, PATIENCE).await.expect("blocks");
    }
    assert!(
        in_between >= 5,
        "only {in_between} stops with an open order"
    );
    network.check().expect("one chain, and nobody signed twice");
    let last = follow_as_ordinary_chain(&network, 0);
    for index in 1..5 {
        let (own, other) = (network.completed(0), network.completed(index));
        for height in 1..=last.min(network.height(index)) {
            let hash = |store: &Store| store.meta(height).unwrap().unwrap().block_id;
            assert_eq!(hash(&own), hash(&other), "height {height}, node {index}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_after_all_nodes_crash_at_once() {
    let mut network = network(5, 0, Duration::from_millis(100)).await;
    for turn in 0..4 {
        network
            .reach(network.height(0) + 3, PATIENCE)
            .await
            .expect("blocks");
        sleep(Duration::from_millis(30 * turn)).await;
        for index in 0..5 {
            network.stop(index, true).await.expect("the node stops");
        }
        for index in 0..5 {
            network.start(index).await.expect("the node starts");
        }
    }
    let height = network.height(0) + 3;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain, and nobody signed twice");
    follow_as_ordinary_chain(&network, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_a_quorum_and_still_stop_at_once() {
    let mut network = network(5, 0, Duration::from_millis(100)).await;
    network.reach(3, PATIENCE).await.expect("blocks");
    for turn in 0..3 {
        for index in 0..2 {
            network.stop(index, true).await.expect("the node stops");
        }
        // The others order what they can, and wait for votes on a block that they ran.
        sleep(Duration::from_secs(2)).await;
        let height = network.height(2);
        if turn == 1 {
            let start = Instant::now();
            for index in 2..5 {
                network.stop(index, true).await.expect("the node stops");
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{:?}",
                start.elapsed()
            );
            for index in 2..5 {
                network.start(index).await.expect("the node starts");
            }
        }
        for index in 0..2 {
            network.start(index).await.expect("the node starts");
        }
        network.reach(height + 3, PATIENCE).await.expect("blocks");
    }
    network.check().expect("one chain, and nobody signed twice");
    follow_as_ordinary_chain(&network, 1);
}

async fn hand_over(others: usize, transaction: &[u8]) {
    let mut network = network(5, others, Duration::from_millis(40)).await;
    network.reach(3, PATIENCE).await.expect("blocks");
    network.submit(0, transaction).await.expect("it is good");
    let height = network.height(0) + 10;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain, and nobody signed twice");
    let blocks = network.completed(0);
    let orders = network.node(0).expect("it runs").store().clone();
    let quorum = |store: &Store, height| store.seen_commit(height).unwrap().unwrap().quorum_hash;
    let quorums: std::collections::BTreeSet<_> =
        (1..=height).map(|height| quorum(&blocks, height)).collect();
    assert_eq!(quorums.len(), 2);
    for height in 1..=height {
        assert_eq!(quorum(&blocks, height), quorum(&orders, height), "{height}");
    }
    follow_as_ordinary_chain(&network, 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_hand_over_to_a_quorum_with_most_of_the_members() {
    hand_over(1, b"quorum1").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn should_hand_over_to_a_quorum_of_other_members() {
    hand_over(5, b"quorum5").await;
}
