//! Runs small networks over real connections.

use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use platform_consensus_rpc::serve;
use platform_consensus_sim::cluster::live::{LateStart, LiveNetwork, LiveSettings};
use platform_consensus_sim::rpc::post;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;

const PATIENCE: Duration = Duration::from_secs(60);

async fn network(
    validators: usize,
    others: usize,
    consensus_version: i32,
    late_start: LateStart,
) -> LiveNetwork {
    let settings = LiveSettings {
        seed: 7,
        validators,
        others,
        consensus_version,
        tenderdash: 0,
        program: PathBuf::new(),
        directory: PathBuf::new(),
        late_start,
    };
    LiveNetwork::new(settings).await.expect("a network")
}

#[tokio::test(flavor = "multi_thread")]
async fn should_decide_blocks_and_let_a_late_node_catch_up() {
    let mut network = network(5, 1, 1, LateStart::Blocks).await;
    for index in 0..5 {
        network.start(index).await.expect("the node starts");
    }
    network.reach(5, PATIENCE).await.expect("blocks");
    network
        .submit(0, b"transaction 1")
        .await
        .expect("it is good");
    // A node that does not vote gets the blocks so far, and then the new ones.
    network.start(5).await.expect("the node starts");
    let height = network.height(0) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
    assert_eq!(network.transactions(5), [b"transaction 1"]);

    // The late node joins the quorum, and the first one leaves it.
    network.submit(5, b"quorum1").await.expect("it is good");
    let height = network.height(0) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    network.check().expect("one chain");
    let view = network.node(0).expect("it runs").view();
    let validators = view
        .borrow()
        .as_ref()
        .map(|view| view.chain.validators.clone());
    let late = network
        .node(5)
        .expect("it runs")
        .router()
        .info()
        .pro_tx_hash;
    assert!(validators.is_some_and(|set| set.index_of(&late).is_some()));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_decide_blocks_alone() {
    let mut network = network(1, 0, 2, LateStart::Blocks).await;
    network.start(0).await.expect("the node starts");
    network.reach(3, PATIENCE).await.expect("blocks");
    network.submit(0, b"transaction").await.expect("it is good");
    let height = network.height(0) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    assert_eq!(network.transactions(0), [b"transaction"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_index_a_chain_from_its_first_block() {
    let mut network = network(1, 0, 2, LateStart::Blocks).await;
    network.start(0).await.expect("the node starts");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address").to_string();
    tokio::spawn(serve(network.rpc(0).expect("it runs"), listener));
    let transaction = b"transaction";
    network.submit(0, transaction).await.expect("it is good");
    let height = network.height(0) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    let hash = hex::encode(Sha256::digest(transaction));
    let question = json!({"jsonrpc": "2.0", "id": 1, "method": "tx", "params": {"hash": hash}});
    let answer = spawn_blocking(move || {
        (0..100).find_map(|_| {
            sleep(Duration::from_millis(50));
            let answer = post(&address, &question).expect("an answer");
            answer["result"]["height"].as_str().map(str::to_string)
        })
    });
    assert!(answer.await.expect("no panic").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_while_nodes_crash_and_come_back() {
    let mut network = network(5, 0, 2, LateStart::Blocks).await;
    for index in 0..5 {
        network.start(index).await.expect("the node starts");
    }
    network.reach(1, PATIENCE).await.expect("a block");
    for index in 0..5 {
        network.stop(index, true).await.expect("the node stops");
        let transaction = format!("transaction {index}");
        network
            .submit((index + 1) % 5, transaction.as_bytes())
            .await
            .expect("it is good");
        let height = network.height((index + 1) % 5) + 2;
        network.reach(height, PATIENCE).await.expect("blocks");
        network.start(index).await.expect("the node starts");
        network.reach(height, PATIENCE).await.expect("blocks");
    }
    network.check().expect("one chain");
    assert_eq!(network.transactions(0).len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_start_from_a_snapshot_or_from_what_the_application_has() {
    let mut network = network(5, 1, 2, LateStart::Snapshot).await;
    for index in 0..5 {
        network.start(index).await.expect("the node starts");
    }
    network.reach(12, PATIENCE).await.expect("blocks");
    network.start(5).await.expect("the node starts");
    let height = network.height(1) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    let blocks = network.node(5).expect("it runs").store().range();
    let (first, _) = blocks.expect("no damage").expect("some blocks");
    assert!(first > 1, "it fetched the first blocks");

    // Its headers go back to the first one, for evidence.
    let store = network.node(5).expect("it runs").store().clone();
    assert!(store.meta(1).expect("no damage").is_some());
    assert!(store.block(1).expect("no damage").is_none());

    // It loses its blocks and its state, but the application goes on, first where the others
    // are and then behind them.
    for behind in [0, 5] {
        network.stop(5, false).await.expect("the node stops");
        network.forget_blocks(5);
        let height = network.height(1) + behind;
        network.reach(height, PATIENCE).await.expect("blocks");
        network.start(5).await.expect("the node starts");
        let height = height + 5;
        network.reach(height, PATIENCE).await.expect("blocks");
    }
    network.check().expect("one chain");
}
