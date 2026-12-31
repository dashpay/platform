//! Runs small networks that order blocks ahead, over real connections and in real time.

use std::time::{Duration, Instant};

use platform_consensus_sim::cluster::ahead_live::{AheadNetwork, Settings};
use sha2::{Digest, Sha256};

/// How long the slowest node may complete no block.
const PATIENCE: Duration = Duration::from_secs(120);

async fn network(quorums: &[u64]) -> AheadNetwork {
    network_that_waits(quorums, Duration::ZERO).await
}

async fn network_that_waits(quorums: &[u64], idle: Duration) -> AheadNetwork {
    let settings = Settings {
        seed: 7,
        validators: 4,
        threshold: 3,
        quorums: quorums.to_vec(),
        pace: Duration::from_millis(5),
        idle,
    };
    AheadNetwork::new(settings).await.expect("a network")
}

async fn start_all(network: &mut AheadNetwork) {
    for index in 0..network.size() {
        network.start(index, 1).await.expect("the node starts");
    }
    network.reach(1, PATIENCE).await.expect("a block");
    network.submit(0, b"ahead").await.expect("it is good");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_order_blocks_ahead_and_go_back_and_forward() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(12, PATIENCE).await.expect("blocks");
    assert!(network.is_ahead(0));
    for number in 0..100 {
        let transaction = format!("plain {number}");
        let sent = network.submit(number % 4, transaction.as_bytes()).await;
        sent.expect("it is good");
    }
    let height = network.height(0) + 8;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.submit(1, b"serial").await.expect("it is good");
    let height = network.height(0) + 10;
    network.reach(height, PATIENCE).await.expect("blocks");
    assert!(!network.is_ahead(0));
    network.check().expect("one chain");
    let transactions = network.transactions(2);
    let plain = transactions.iter().filter(|one| one.starts_with(b"plain"));
    assert_eq!(plain.count(), 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_while_nodes_that_order_ahead_crash() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(8, PATIENCE).await.expect("blocks");
    for index in 0..4 {
        network.stop(index, true).await.expect("it stops");
        let height = (0..4).map(|index| network.height(index)).max();
        let height = height.expect("some nodes") + 3;
        network.reach(height, PATIENCE).await.expect("blocks");
        network.start(index, 1).await.expect("the node starts");
        network.reach(height + 3, PATIENCE).await.expect("blocks");
    }
    // All at once.
    for index in 0..4 {
        network.stop(index, true).await.expect("it stops");
    }
    let height = network.height(0) + 5;
    for index in 0..4 {
        network.start(index, 1).await.expect("the node starts");
    }
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_let_a_node_without_blocks_vote_on_orders_again() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(10, PATIENCE).await.expect("blocks");
    network.stop(3, false).await.expect("it stops");
    network.forget(3);
    let height = network.height(0) + 80;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.start(3, 1).await.expect("the node starts");
    network.reach(height + 5, PATIENCE).await.expect("blocks");
    // Now it is needed.
    network.stop(0, false).await.expect("it stops");
    let height = network.height(1) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.start(0, 1).await.expect("the node starts");
    network.reach(height + 5, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
}

/// The others keep only the last orders.
#[tokio::test(flavor = "multi_thread")]
async fn should_let_a_node_vote_on_orders_again_that_stood_still_for_long() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(10, PATIENCE).await.expect("blocks");
    network.hold(3, true);
    let height = network.height(0) + 90;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.hold(3, false);
    network.reach(height + 5, PATIENCE).await.expect("blocks");
    // Now it is needed.
    network.stop(0, false).await.expect("it stops");
    let height = network.height(1) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_let_a_node_vote_on_orders_whose_signer_answers_late() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(10, PATIENCE).await.expect("blocks");
    network.stop(3, false).await.expect("it stops");
    network.mute(3, true);
    network.start(3, 1).await.expect("the node starts");
    // The others keep the orders of 64 completed heights, so by then they have forgotten the next one
    // that it needs. Its signer has to answer within two minutes.
    let height = network.height(0) + 70;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.mute(3, false);
    network.reach(height + 8, PATIENCE).await.expect("blocks");
    // Now it is needed.
    network.stop(0, false).await.expect("it stops");
    let height = network.height(1) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_hand_over_to_another_quorum_while_blocks_are_ordered_ahead() {
    let mut network = network(&[0, 4]).await;
    start_all(&mut network).await;
    network.reach(60, PATIENCE).await.expect("blocks");
    assert!(network.handovers() >= 2, "{}", network.handovers());
    network.check().expect("one chain");
}

/// Offers a transaction and waits until a block has it.
async fn send(network: &AheadNetwork, to: usize, transaction: &str) {
    let sent = network.submit(to, transaction.as_bytes()).await;
    sent.expect("it is good");
    let start = Instant::now();
    let is_there = || {
        let mut blocks = network.transactions(1).into_iter();
        blocks.any(|one| one == transaction.as_bytes())
    };
    while !is_there() {
        assert!(start.elapsed() < PATIENCE, "{transaction} is lost");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_order_blocks_after_a_power_cut_when_nobody_makes_empty_ones() {
    let mut network = network_that_waits(&[0], Duration::from_secs(600)).await;
    start_all(&mut network).await;
    for number in 0..5 {
        send(&network, number % 4, &format!("plain {number}")).await;
        for index in 0..4 {
            network.stop(index, true).await.expect("it stops");
        }
        for index in 0..4 {
            network.start(index, 1).await.expect("the node starts");
        }
    }
    send(&network, 0, "plain 5").await;
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_make_the_next_block_when_the_application_needs_it() {
    let mut network = network_that_waits(&[0], Duration::from_secs(600)).await;
    start_all(&mut network).await;
    send(&network, 0, "plain 1").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let height = network.height(0);
    send(&network, 1, "next 1").await;
    network.reach(height + 2, PATIENCE).await.expect("a block");
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_make_blocks_only_for_transactions() {
    let mut network = network_that_waits(&[0], Duration::from_secs(600)).await;
    start_all(&mut network).await;
    for number in 0..5 {
        send(&network, number % 4, &format!("plain {number}")).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    // At 300 ms, more than thirty would be there by now.
    assert!(network.is_ahead(0));
    assert!(network.height(0) < 15, "{}", network.height(0));
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_without_a_transaction_that_most_nodes_keep_out() {
    let directory = tempfile::tempdir().expect("a directory");
    let transaction: [u8; 32] = Sha256::digest(b"deadly").into();
    let note = serde_json::json!({
        "height": 0, "deaths": 0, "is_running": false,
        "quarantined": [{
            "transaction": transaction,
            "until": u64::MAX,
            "program": env!("CARGO_PKG_VERSION"),
        }],
    });
    let mut network = network(&[0]).await;
    for index in 1..4 {
        let path = directory.path().join(format!("run{index}.json"));
        std::fs::write(&path, note.to_string()).expect("it writes");
        network.note_deaths(index, path);
    }
    start_all(&mut network).await;
    network.reach(8, PATIENCE).await.expect("blocks");
    let refused = network.submit(1, b"deadly").await;
    refused.expect_err("it keeps it out");
    network
        .submit(0, b"deadly")
        .await
        .expect("this one does not");
    send(&network, 1, "plain").await;
    let height = network.height(1) + 6;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
    let blocks = network.transactions(0);
    assert!(!blocks.contains(&b"deadly".to_vec()));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_draw_from_the_seed_of_each_block_while_nodes_crash_and_quorums_change() {
    let mut network = network(&[0, 4]).await;
    start_all(&mut network).await;
    network.reach(5, PATIENCE).await.expect("blocks");
    for number in 0..24 {
        send(&network, number % 4, &format!("draw {number}")).await;
        if number % 6 == 5 {
            let index = number / 6;
            network.stop(index, true).await.expect("it stops");
            network.start(index, 1).await.expect("the node starts");
        }
    }
    let height = network.height(0) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    assert!(network.is_ahead(0));
    assert!(network.seeds(0) >= 12, "{}", network.seeds(0));
    network.check().expect("one chain");
}

/// The votes that got no signature are missing until the nodes ask for them again.
#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_once_the_signers_answer_again() {
    let mut network = network(&[0]).await;
    start_all(&mut network).await;
    network.reach(10, PATIENCE).await.expect("blocks");
    assert!(network.is_ahead(0));
    network.darken(true);
    tokio::time::sleep(Duration::from_secs(6)).await;
    let height = network.height(0) + 12;
    network.darken(false);
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
}
