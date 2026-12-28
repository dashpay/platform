//! Asks the engine and Tenderdash the same over RPC.

use std::error::Error;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::machine::{Config, Witnessed};
use platform_consensus::proto::abci::ResponseCheckTx;
use platform_consensus::{Bls, SignatureScheme};
use platform_consensus_node::{
    start, AnyOrder, Checker, Deaths, Follower, Genesis, GossipSettings, MemoryDatabase,
    MemoryLogs, MempoolSettings, NoSnapshots, RuntimeParts, Store, SEED_WINDOW,
};
use platform_consensus_p2p::{NodeInfo, NodeKey, RouterSettings, P2P_VERSION};
use platform_consensus_rpc::{serve, AppVersion, RpcParts, RpcSettings};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::recorded::{RecordedApp, RecordedChain};

struct AcceptNone;

impl Checker for AcceptNone {
    fn check(&self, _: &Witnessed, _: bool) -> Result<ResponseCheckTx, String> {
        Err("a recorded chain takes no transactions".to_string())
    }
}

/// Follows a recorded chain to its end and answers calls about it until the future is dropped.
pub async fn serve_recorded(
    chain: Arc<RecordedChain>,
    listener: TcpListener,
) -> Result<(), Box<dyn Error>> {
    let database = Arc::new(MemoryDatabase::default());
    let bls: Arc<dyn SignatureScheme> = Arc::new(Bls);
    let genesis = chain.genesis();
    let app = RecordedApp::new(chain.clone(), 0);
    let store = Store::new(database.clone());
    let mut follower = Follower::open(Box::new(app.clone()), store.clone(), bls.clone(), &genesis)?;
    for record in &chain.records {
        follower.apply(&record.block, &record.commit, None)?;
    }
    drop(follower);
    let key = NodeKey::generate();
    let info = NodeInfo {
        id: key.id(),
        p2p_version: P2P_VERSION,
        block_version: 14,
        app_version: 1,
        listen_address: String::new(),
        network: genesis.chain.chain_id.clone(),
        version: "3.0.0-dev.1".to_string(),
        channels: Vec::new(),
        moniker: "recorded".to_string(),
        pro_tx_hash: Vec::new(),
        rpc_address: String::new(),
    };
    let (node, running) = start(
        RuntimeParts {
            config: Config {
                create_empty_blocks: true,
                create_empty_blocks_interval: 0,
                proposed_app_version: 1,
                times_repeated_blocks: false,
            },
            gossip: GossipSettings::default(),
            router: RouterSettings::default(),
            key,
            info,
            genesis: genesis.clone(),
            app: Box::new(app),
            store,
            logs: Box::new(MemoryLogs::default()),
            validator: None,
            orders: None,
            order_rules: Arc::new(AnyOrder),
            deaths: Deaths::default(),
            seed_guard: None,
            seed_window: SEED_WINDOW,
            mempool: MempoolSettings::default(),
            checker: Arc::new(AcceptNone),
            snapshots: Arc::new(NoSnapshots),
            state_sync: None,
            trusted: None,
            witness_archives: Vec::new(),
            bls: bls.clone(),
        },
        None,
    )?;
    let server = serve(
        RpcParts {
            settings: RpcSettings::default(),
            node,
            // The records do not tell which height of Dash Core the file named, and the application
            // named the validators.
            genesis: Genesis {
                core_height: 0,
                validators: None,
                ..genesis
            },
            app: AppVersion {
                version: "recorded".to_string(),
                app_version: 1,
            },
            queries: None,
            pro_tx_hash: None,
            database,
            bls,
        },
        listener,
    );
    tokio::select! {
        result = running => Ok(result?),
        result = server => Ok(result?),
    }
}

/// Drops what differs between nodes that have the same chain: how far they are, when they
/// started, which stands in for a genesis time that the file does not name, the validators' own
/// keys, which Dash Core only tells the members of a quorum, and a version that newer versions of
/// Drive leave out.
fn drop_own(answer: &mut Value) {
    fn drop_keys(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.remove("pub_key");
                fields.remove("app_version");
                fields.values_mut().for_each(drop_keys);
            }
            Value::Array(values) => values.iter_mut().for_each(drop_keys),
            _ => {}
        }
    }
    drop_keys(answer);
    let result = answer.get_mut("result").and_then(Value::as_object_mut);
    if let Some(result) = result {
        result.remove("last_height");
        if let Some(genesis) = result.get_mut("genesis").and_then(Value::as_object_mut) {
            genesis.remove("genesis_time");
        }
    }
}

/// Posts a request and gives the body of the answer.
pub fn post(server: &str, request: &Value) -> Result<Value, Box<dyn Error>> {
    let body = request.to_string();
    let mut stream = TcpStream::connect(server)?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    write!(
        stream,
        "POST / HTTP/1.0\r\nHost: {server}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let start = answer
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .ok_or("an odd answer")?;
    let mut answer = serde_json::from_slice(&answer[start + 4..])?;
    drop_own(&mut answer);
    Ok(answer)
}

/// Where two answers differ first, and what each has there.
pub fn difference(path: &str, ours: &Value, theirs: &Value) -> Option<String> {
    if ours == theirs {
        return None;
    }
    let nothing = Value::Null;
    let found = match (ours, theirs) {
        (Value::Object(ours), Value::Object(theirs)) => {
            let mut names: Vec<_> = ours.keys().chain(theirs.keys()).collect();
            names.sort();
            names.dedup();
            names.into_iter().find_map(|name| {
                let path = format!("{path}.{name}");
                match (ours.get(name), theirs.get(name)) {
                    (Some(ours), Some(theirs)) => difference(&path, ours, theirs),
                    (Some(_), None) => Some(format!("{path} is only in the engine's")),
                    _ => Some(format!("{path} is only in Tenderdash's")),
                }
            })
        }
        (Value::Array(ours), Value::Array(theirs)) => {
            (0..ours.len().max(theirs.len())).find_map(|at| {
                let [ours, theirs] = [ours, theirs].map(|all| all.get(at).unwrap_or(&nothing));
                difference(&format!("{path}[{at}]"), ours, theirs)
            })
        }
        _ => None,
    };
    let short = |value: &Value| value.to_string().chars().take(80).collect::<String>();
    Some(found.unwrap_or_else(|| format!("{path}: {} against {}", short(ours), short(theirs))))
}

/// The questions about one height, given what Tenderdash has there.
pub fn questions(height: i64, block: &Value, has_index: bool) -> Vec<Value> {
    let hash = &block["result"]["block_id"]["hash"];
    let transactions = block["result"]["block"]["data"]["txs"].as_array();
    let at = json!({"height": height.to_string()});
    let mut calls = vec![
        ("block", at.clone()),
        ("header", at.clone()),
        ("commit", at.clone()),
        ("block_results", at.clone()),
        ("validators", at.clone()),
        (
            "validators",
            json!({"height": height, "per_page": 7, "page": 1}),
        ),
        ("consensus_params", at),
        ("block_by_hash", json!({"hash": hash})),
        ("header_by_hash", json!([hash])),
        (
            "blockchain",
            json!({"minHeight": (height - 5).max(1), "maxHeight": height}),
        ),
    ];
    if has_index {
        let hashes = transactions.into_iter().flatten().filter_map(|encoded| {
            let bytes = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                encoded.as_str()?,
            );
            Some(hex::encode_upper(Sha256::digest(bytes.ok()?)))
        });
        for hash in hashes {
            calls.extend([
                ("tx", json!({"hash": hash, "prove": true})),
                ("tx_search", json!({"query": format!("tx.hash = '{hash}'")})),
            ]);
        }
        // Tenderdash repeats one result when several fit.
        if transactions.is_some_and(|all| all.len() < 2) {
            let of_height = format!("tx.height = {height}");
            let query = json!({"query": of_height, "order_by": "asc", "per_page": 5});
            calls.push(("tx_search", query));
        }
        calls.push((
            "block_search",
            json!({"query": format!("block.height = {height}")}),
        ));
    }
    calls
        .into_iter()
        .map(|(method, params)| {
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        })
        .collect()
}

/// Questions that have no good answer, and those about the whole chain.
pub fn odd_questions() -> Vec<Value> {
    [
        ("health", json!({})),
        ("genesis", json!(null)),
        ("block", json!({"height": "0"})),
        ("block", json!({"height": -3})),
        ("blockchain", json!({"minHeight": -1})),
        ("blockchain", json!({"minHeight": 5, "maxHeight": 4})),
        ("block_by_hash", json!({"hash": "AB".repeat(32)})),
        ("header_by_hash", json!({"hash": "AB".repeat(32)})),
        ("validators", json!({"height": 1, "page": 99})),
        ("no_such_method", json!({})),
        ("health", json!({"more": 1})),
        ("block", json!([1, 2])),
        ("unconfirmed_tx", json!({"hash": "AB"})),
    ]
    .into_iter()
    .map(
        |(method, params)| json!({"jsonrpc": "2.0", "id": "x", "method": method, "params": params}),
    )
    .collect()
}
