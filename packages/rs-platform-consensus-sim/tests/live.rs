//! Runs small networks over real connections.

use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use platform_consensus_rpc::serve;
use platform_consensus_sim::cluster::live::{LateStart, LiveNetwork, LiveSettings};
use platform_consensus_sim::rpc::post;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;
use tokio::time;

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
    let again = network.submit(5, b"transaction 1").await;
    assert!(again.is_err_and(|error| error.contains("already committed")));

    // What it did stays known when the block goes.
    let store = network.node(5).expect("it runs").store().clone();
    let (_, last) = store.range().expect("no damage").expect("some blocks");
    store.prune(last).expect("it prunes");
    let kept = (1..last).filter_map(|height| store.kept_transactions(height).expect("no damage"));
    let kept: Vec<_> = kept.flat_map(|kept| kept.transactions).collect();
    assert!(kept.contains(&b"transaction 1".to_vec()));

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

/// Asks the server until the answer is good.
async fn ask(
    server: &str,
    method: &str,
    params: Value,
    is_good: impl Fn(&Value) -> bool + Send + 'static,
) -> Value {
    let question = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let server = server.to_string();
    let answer = spawn_blocking(move || {
        (0..100).find_map(|_| {
            sleep(Duration::from_millis(50));
            let answer = post(&server, &question).expect("an answer");
            is_good(&answer["result"]).then(|| answer["result"].clone())
        })
    });
    answer
        .await
        .expect("no panic")
        .unwrap_or_else(|| panic!("no good answer to {method}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn should_tell_of_its_rounds() {
    let mut network = network(4, 0, 2, LateStart::Blocks).await;
    for index in 0..4 {
        network.start(index).await.expect("the node starts");
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let server = listener.local_addr().expect("an address").to_string();
    tokio::spawn(serve(network.rpc(0).expect("it runs"), listener));
    network.reach(3, PATIENCE).await.expect("blocks");
    let has_items = |answer: &Value| {
        answer["items"]
            .as_array()
            .is_some_and(|all| !all.is_empty())
    };
    for (name, kind, field) in [
        ("NewRound", "NewRound", "/proposer/pro_tx_hash"),
        ("NewRoundStep", "RoundState", "/step"),
        ("CompleteProposal", "CompleteProposal", "/block_id/hash"),
        ("Polka", "RoundState", "/step"),
        ("Lock", "RoundState", "/step"),
        ("Vote", "Vote", "/Vote/block_signature"),
        ("NewBlock", "NewBlock", "/block/header/height"),
    ] {
        let filter = json!({"filter": {"query": format!("tm.event = '{name}'")}});
        let answer = ask(&server, "events", filter, has_items).await;
        let item = &answer["items"][0];
        assert_eq!(item["event"], name);
        assert_eq!(item["data"]["type"], format!("tendermint/event/{kind}"));
        let value = item["data"]["value"].pointer(field);
        assert!(value.is_some_and(Value::is_string), "{item}");
    }
    let by_height = json!({"filter": {"query": "block.height = 5"}});
    let answer = ask(&server, "events", by_height, has_items).await;
    let name = answer["items"][0]["event"].as_str();
    assert!(name.is_some_and(|name| name.starts_with("NewBlock")));

    let has_votes = |answer: &Value| {
        let state = &answer["round_state"];
        let votes = state["votes"][0]["prevotes"].as_array();
        votes.is_some_and(|votes| votes.len() == 4 && votes.iter().any(|one| one != "Vote{absent}"))
            && answer["peers"]
                .as_array()
                .is_some_and(|peers| peers.len() == 3)
    };
    ask(&server, "dump_consensus_state", json!({}), has_votes).await;
    ask(&server, "consensus_state", json!({}), |answer| {
        let state = &answer["round_state"];
        state["proposer"]["pro_tx_hash"].is_string() && state["height_vote_set"].is_array()
    })
    .await;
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
        let mut height = network.height((index + 1) % 5) + 2;
        network.reach(height, PATIENCE).await.expect("blocks");
        // The node that has the transaction is the next one to go.
        while network.transactions((index + 1) % 5).len() <= index {
            height += 1;
            network.reach(height, PATIENCE).await.expect("blocks");
        }
        network.start(index).await.expect("the node starts");
        network.reach(height, PATIENCE).await.expect("blocks");
    }
    network.check().expect("one chain");
    assert_eq!(network.transactions(0).len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_go_on_after_no_signer_gave_an_answer() {
    let mut network = network(3, 0, 2, LateStart::Blocks).await;
    for index in 0..3 {
        network.start(index).await.expect("the node starts");
    }
    network.reach(3, PATIENCE).await.expect("blocks");
    for _ in 0..3 {
        network.silence_signers(true);
        time::sleep(Duration::from_secs(4)).await;
        let height = (0..3).map(|index| network.height(index)).max();
        network.silence_signers(false);
        let height = height.unwrap_or_default() + 3;
        network.reach(height, PATIENCE).await.expect("blocks");
    }
    network.check().expect("one chain");
}

/// Waits until a node that started later has the headers since the first one.
async fn first_header(network: &LiveNetwork, node: usize) {
    let store = network.node(node).expect("it runs").store().clone();
    let headers = async {
        while store.meta(1).expect("no damage").is_none() {
            time::sleep(Duration::from_millis(100)).await;
        }
    };
    let result = time::timeout(PATIENCE, headers).await;
    result.expect("the first header");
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

    // Its headers come to go back to the first one, for evidence.
    let store = network.node(5).expect("it runs").store().clone();
    first_header(&network, 5).await;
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
        first_header(&network, 5).await;
    }
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_start_from_a_snapshot_whose_seed_the_next_block_needs() {
    let mut network = network(5, 1, 4, LateStart::Snapshot).await;
    for index in 0..5 {
        network.start(index).await.expect("the node starts");
    }
    // Every block asks for its seed, and so does the one of the snapshot.
    for number in 0..40 {
        let transaction = format!("seed {number}");
        let sent = network.submit(number % 5, transaction.as_bytes()).await;
        sent.expect("it is good");
        let height = network.height(1) + 1;
        network.reach(height, PATIENCE).await.expect("blocks");
        if number == 15 {
            network.start(5).await.expect("the node starts");
        }
    }
    let blocks = network.node(5).expect("it runs").store().range();
    let (first, _) = blocks.expect("no damage").expect("some blocks");
    assert!(first > 1, "it fetched the first blocks");
    network.check().expect("one chain");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_start_from_a_snapshot_after_the_threshold_changed() {
    let mut network = network(5, 1, 3, LateStart::Snapshot).await;
    for index in 0..5 {
        network.start(index).await.expect("the node starts");
    }
    network.reach(3, PATIENCE).await.expect("blocks");
    // The quorum's own threshold is 400 as well, but now the parameters name it.
    network.submit(1, b"threshold400").await.expect("it waits");
    let named = |network: &LiveNetwork, node: usize, height: i64| {
        let store = network.node(node).expect("it runs").store().clone();
        let validators = store.stored_validators(height).expect("no damage");
        validators.expect("validators").voting_power_threshold
    };
    let height = network.height(1) + 12;
    network.reach(height, PATIENCE).await.expect("blocks");
    assert_eq!(
        (named(&network, 1, 1), named(&network, 1, height)),
        (0, 400)
    );

    network.start(5).await.expect("the node starts");
    let height = network.height(1) + 5;
    network.reach(height, PATIENCE).await.expect("blocks");
    let blocks = network.node(5).expect("it runs").store().range();
    let (first, _) = blocks.expect("no damage").expect("some blocks");
    assert!(first > 2, "it fetched the first blocks");
    first_header(&network, 5).await;
    // The state is from after the last header, and older ones name no threshold.
    assert_eq!(named(&network, 5, first), 400);
    assert_eq!(named(&network, 5, first - 1), 400);
    assert_eq!(named(&network, 5, 1), 0);
    assert_eq!(named(&network, 5, first - 2), 0);
    network.check().expect("one chain");
}
