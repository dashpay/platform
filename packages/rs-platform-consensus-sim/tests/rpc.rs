//! Asks a server with testnet's first blocks what Tenderdash was asked.

use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use platform_consensus_sim::recorded::RecordedChain;
use platform_consensus_sim::rpc::{difference, post, serve_recorded};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

async fn start() -> SocketAddr {
    let chain = RecordedChain::read(Path::new(FIXTURES), usize::MAX).expect("fixtures");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        let served = serve_recorded(Arc::new(chain), listener).await;
        panic!(
            "the server ends: {:?}",
            served.map_err(|error| error.to_string())
        );
    });
    // The index comes after the server.
    let server = address.to_string();
    let waited = spawn_blocking(move || {
        let search = call("tx_search", json!({"query": "tx.height = 1"}));
        while !post(&server, &search).is_ok_and(|answer| answer["result"].is_object()) {
            sleep(Duration::from_millis(50));
        }
    });
    waited.await.expect("no panic");
    address
}

fn call(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

#[tokio::test(flavor = "multi_thread")]
async fn should_answer_as_tenderdash_does() {
    let server = start().await.to_string();
    let recorded = fs::read_to_string(format!("{FIXTURES}/rpc.jsonl")).expect("a fixture");
    let asked = spawn_blocking(move || {
        for line in recorded.lines() {
            let [question, theirs]: [Value; 2] = serde_json::from_str(line).expect("a line");
            let ours = post(&server, &question).expect("an answer");
            assert_eq!(difference("", &ours, &theirs), None, "{question}");
        }
        recorded.lines().count()
    });
    assert!(asked.await.expect("no panic") > 40);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_find_what_is_indexed() {
    let server = start().await.to_string();
    let asked = spawn_blocking(move || {
        let mut transactions = 0;
        for height in 1.. {
            let block = post(&server, &call("block", json!([height]))).expect("a block");
            let Some(all) = block["result"]["block"]["data"]["txs"].as_array() else {
                break;
            };
            let query = json!({"query": format!("tx.height = {height}"), "order_by": "asc"});
            let found = post(&server, &call("tx_search", query)).expect("transactions");
            let found = found["result"]["txs"].as_array().expect("a list").clone();
            let bytes: Vec<_> = found.iter().map(|found| found["tx"].clone()).collect();
            assert_eq!(&bytes, all);
            for expected in &found {
                let hash = json!({"hash": expected["hash"]});
                let by_hash = post(&server, &call("tx", hash)).expect("a transaction");
                assert_eq!(&by_hash["result"], expected);
            }
            transactions += found.len();
        }
        transactions
    });
    assert!(asked.await.expect("no panic") > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_take_calls_and_subscriptions_over_a_websocket() {
    let address = start().await;
    let url = format!("ws://{address}/websocket");
    let (mut socket, _) = connect_async(url).await.expect("a connection");
    let query = json!({"query": "tm.event = 'Tx'"});
    for (request, answer) in [
        (call("health", json!({})), json!({"result": {}})),
        (call("subscribe", query.clone()), json!({"result": {}})),
        (
            call("subscribe", query.clone()),
            json!({"error": {"code": -32603, "message": "Internal error",
                "data": "already subscribed"}}),
        ),
        (call("unsubscribe", query.clone()), json!({"result": {}})),
        (
            call("unsubscribe", query),
            json!({"error": {"code": -32603, "message": "Internal error",
                "data": "subscription not found"}}),
        ),
    ] {
        let text = Message::Text(request.to_string().into());
        socket.send(text).await.expect("it is sent");
        let got = loop {
            match socket.next().await.expect("an answer").expect("no error") {
                Message::Text(text) => break text,
                _ => continue,
            }
        };
        let mut got: Value = serde_json::from_str(&got).expect("JSON");
        let envelope = got.as_object_mut().expect("an object");
        envelope.remove("jsonrpc");
        envelope.remove("id");
        assert_eq!(got, answer, "{request}");
    }
}
