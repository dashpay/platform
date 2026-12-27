//! Sends real state transitions to the nodes of a local devnet: it locks coins of a Dash Core
//! wallet, creates identities with them, and lets the identities pay each other.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use clap::Parser;
use dashcore_rpc::{Auth, Client, RpcApi};
use dpp::dashcore::consensus::encode::serialize_hex;
use dpp::dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
use dpp::dashcore::transaction::special_transaction::TransactionPayload;
use dpp::dashcore::{
    Network, OutPoint, PrivateKey, PublicKey, ScriptBuf, Transaction, TxIn, TxOut, Txid,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use platform_consensus_sim::rpc::post;
use rand::{rngs::StdRng, Rng, SeedableRng};
use serde_json::{json, Value};
use simple_signer::signer::SimpleSigner;
use strategy_tests::transitions::{
    create_identities_state_transitions, create_identity_credit_transfer_transition,
};
use tokio::time::sleep;

#[derive(Parser)]
#[command(about = "Sends state transitions to a local devnet")]
struct Arguments {
    /// Dash Core with a wallet that has coins, as `<host>:<port>`.
    #[arg(long)]
    core: String,
    #[arg(long)]
    core_user: String,
    #[arg(long)]
    core_password: String,
    /// The RPC servers of the nodes, as `<host>:<port>`, which take turns.
    #[arg(required = true)]
    nodes: Vec<String>,
    /// How many identities to create.
    #[arg(long, default_value_t = 4)]
    identities: u16,
    /// How many transfers to send.
    #[arg(long, default_value_t = 100)]
    transfers: usize,
    /// How many milliseconds to wait between transfers.
    #[arg(long, default_value_t = 200)]
    interval: u64,
    /// Waits for each transfer before the next one, and tells how long they took: from the call
    /// that sends it until a node has its result.
    #[arg(long)]
    latency: bool,
    /// Where the random choices start.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

const LOCKED: u64 = 100_000_000;
const FEE: u64 = 10_000;
const PATIENCE: Duration = Duration::from_secs(180);

struct Load {
    core: Client,
    nodes: Vec<String>,
    turn: usize,
}

impl Load {
    fn ask(&self, node: &str, method: &str, params: Value) -> Result<Value, Box<dyn Error>> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut answer = post(node, &request)?;
        match answer.get_mut("result") {
            Some(result) => Ok(result.take()),
            None => Err(answer["error"].to_string().into()),
        }
    }

    /// Locks coins for a new key, and gives the proof once the network has it.
    async fn lock(&self, key: &PrivateKey) -> Result<AssetLockProof, Box<dyn Error>> {
        let own = PublicKey::from_private_key(key).pubkey_hash();
        let coins: Vec<Value> = self.core.call("listunspent", &[])?;
        let coin = coins
            .iter()
            .find(|coin| coin["amount"].as_f64().is_some_and(|amount| amount > 1.5))
            .ok_or("the wallet has no coin that is large enough")?;
        let value = (coin["amount"].as_f64().unwrap_or_default() * 1e8).round() as u64;
        let txid: Txid = coin["txid"].as_str().unwrap_or_default().parse()?;
        let vout = u32::try_from(coin["vout"].as_u64().unwrap_or_default())?;
        let change = ScriptBuf::from(hex::decode(
            coin["scriptPubKey"].as_str().unwrap_or_default(),
        )?);
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(txid, vout),
                script_sig: ScriptBuf::new(),
                sequence: u32::MAX,
                witness: Default::default(),
            }],
            output: vec![
                TxOut {
                    value: LOCKED,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                },
                TxOut {
                    value: value - LOCKED - FEE,
                    script_pubkey: change,
                },
            ],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload {
                    version: 1,
                    credit_outputs: vec![TxOut {
                        value: LOCKED,
                        script_pubkey: ScriptBuf::new_p2pkh(&own),
                    }],
                },
            )),
        };
        let unsigned = json!(serialize_hex(&transaction));
        let signed: Value = self
            .core
            .call("signrawtransactionwithwallet", &[unsigned])?;
        if signed["complete"] != true {
            return Err(format!("the wallet does not sign: {signed}").into());
        }
        let sent: Txid = self
            .core
            .call("sendrawtransaction", &[signed["hex"].clone()])?;
        let start = Instant::now();
        loop {
            if start.elapsed() > PATIENCE {
                return Err("the network does not confirm the coins".into());
            }
            sleep(Duration::from_millis(500)).await;
            let found: Value = self
                .core
                .call("gettransaction", &[json!(sent.to_string())])?;
            let Some(height) = found["blockheight"].as_u64() else {
                continue;
            };
            let mut every = true;
            for node in &self.nodes {
                let header = self.ask(node, "header", json!({}))?;
                let locked = header["header"]["core_chain_locked_height"].as_u64();
                every &= locked.is_some_and(|locked| locked >= height);
            }
            if every {
                return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: u32::try_from(height)?,
                    out_point: OutPoint::new(sent, 0),
                }));
            }
        }
    }

    /// Sends a transition to the next node. Gives its hash.
    fn send(&mut self, transition: &StateTransition) -> Result<String, Box<dyn Error>> {
        let bytes = transition.serialize_to_bytes()?;
        self.turn += 1;
        let node = &self.nodes[self.turn % self.nodes.len()];
        let answer = self.ask(node, "broadcast_tx", json!({"tx": BASE64.encode(bytes)}))?;
        if answer["code"] != 0 {
            return Err(format!("{node} refuses {}: {answer}", transition.name()).into());
        }
        Ok(answer["hash"].as_str().unwrap_or_default().to_string())
    }

    /// How long it takes until the node that got a transition has its result.
    async fn time(&mut self, transition: &StateTransition) -> Result<Duration, Box<dyn Error>> {
        let start = Instant::now();
        let hash = self.send(transition)?;
        let node = &self.nodes[self.turn % self.nodes.len()];
        while self.ask(node, "tx", json!({"hash": hash})).is_err() {
            if start.elapsed() > PATIENCE {
                return Err(format!("{hash} is in no block").into());
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok(start.elapsed())
    }

    /// Waits until a node has a transition in a block. Gives the height and the code.
    async fn wait(&self, hash: &str) -> Result<(String, u64), Box<dyn Error>> {
        let start = Instant::now();
        loop {
            match self.ask(&self.nodes[0], "tx", json!({"hash": hash})) {
                Ok(found) => {
                    let height = found["height"].as_str().unwrap_or_default().to_string();
                    let code = found["tx_result"]["code"].as_u64().unwrap_or_default();
                    return Ok((height, code));
                }
                Err(error) if start.elapsed() > PATIENCE => return Err(error),
                Err(_) => sleep(Duration::from_millis(500)).await,
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments = Arguments::parse();
    let credentials = Auth::UserPass(arguments.core_user, arguments.core_password);
    let mut load = Load {
        core: Client::new(&format!("http://{}", arguments.core), credentials)?,
        nodes: arguments.nodes,
        turn: 0,
    };
    let header = load.ask(&load.nodes[0], "header", json!({}))?;
    let version = header["header"]["version"]["app"].as_str().unwrap_or("1");
    let version = PlatformVersion::get(version.parse()?)?;
    let mut rng = StdRng::seed_from_u64(arguments.seed);

    let mut proofs = Vec::new();
    for _ in 0..arguments.identities {
        let (_, secret) =
            KeyType::ECDSA_SECP256K1.random_public_and_private_key_data(&mut rng, version)?;
        let key = PrivateKey::from_byte_array(&secret, Network::Regtest)?;
        proofs.push((load.lock(&key).await?, key));
    }
    println!("{} proofs of locked coins", proofs.len());

    let mut signer = SimpleSigner::default();
    let transfer_key = BTreeMap::from([(
        Purpose::TRANSFER,
        BTreeMap::from([(SecurityLevel::CRITICAL, vec![KeyType::ECDSA_SECP256K1])]),
    )]);
    let created = create_identities_state_transitions(
        arguments.identities,
        2,
        &transfer_key,
        0,
        &mut signer,
        &mut rng,
        &mut proofs,
        version,
    )
    .await?;
    let mut identities: Vec<Identity> = Vec::new();
    for (identity, transition) in created {
        let hash = load.send(&transition)?;
        let (height, code) = load.wait(&hash).await?;
        println!("identity {} at height {height}, code {code}", identity.id());
        identities.push(identity);
    }

    let mut nonces = BTreeMap::new();
    let (mut sent, mut refused, mut times) = (Vec::new(), 0, Vec::new());
    let start = Instant::now();
    let seen = watch(load.nodes[0].clone());
    for number in 0..arguments.transfers {
        let sender = &identities[number % identities.len()];
        let recipient = &identities[(number + 1) % identities.len()];
        let transition = create_identity_credit_transfer_transition(
            sender,
            recipient,
            &mut nonces,
            &mut signer,
            1_000_000,
        )
        .await;
        if arguments.latency {
            times.push(load.time(&transition).await?);
            sleep(Duration::from_millis(rng.gen_range(0..=arguments.interval))).await;
            continue;
        }
        match load.send(&transition) {
            Ok(hash) => sent.push((hash, Instant::now())),
            Err(error) => {
                refused += 1;
                println!("transfer {number}: {error}");
            }
        }
        sleep(Duration::from_millis(arguments.interval)).await;
    }
    if arguments.latency {
        times.sort();
        let at = |part: usize| times.get(times.len() * part / 100).copied();
        println!(
            "{} transfers one after the other: 10% {:?}, half {:?}, 90% {:?}, 99% {:?}",
            times.len(),
            at(10),
            at(50),
            at(90),
            at(99)
        );
        return Ok(());
    }
    let mut codes: BTreeMap<u64, usize> = BTreeMap::new();
    let mut heights: BTreeMap<String, usize> = BTreeMap::new();
    let mut last = start;
    for (hash, sending) in &sent {
        let (height, code) = load.wait(hash).await?;
        let height_seen = height.parse().ok().and_then(|height| when(&seen, height));
        if let Some(at) = height_seen {
            times.push(at.saturating_duration_since(*sending));
            last = last.max(at);
        }
        *codes.entry(code).or_default() += 1;
        *heights.entry(height).or_default() += 1;
    }
    println!(
        "{} transfers in {} blocks, by their codes: {codes:?}; {refused} were refused",
        sent.len(),
        heights.len()
    );
    times.sort();
    let at = |part: usize| times.get(times.len() * part / 100).copied();
    println!(
        "{:.0} a second, from sending to the result: half {:?}, 90% {:?}, 99% {:?}",
        sent.len() as f64 / (last - start).as_secs_f64(),
        at(50),
        at(90),
        at(99)
    );
    Ok(())
}

type Seen = Arc<Mutex<Vec<(u64, Instant)>>>;

/// Notes when a node comes to each height.
fn watch(node: String) -> Seen {
    let seen = Seen::default();
    let noted = seen.clone();
    thread::spawn(move || loop {
        let answer = post(
            &node,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "status"}),
        );
        let height = answer.ok().and_then(|status| {
            let height = &status["result"]["sync_info"]["latest_block_height"];
            height.as_str().and_then(|height| height.parse().ok())
        });
        if let (Some(height), Ok(mut noted)) = (height, noted.lock()) {
            if noted.last().is_none_or(|(last, _)| *last < height) {
                noted.push((height, Instant::now()));
            }
        }
        thread::sleep(Duration::from_millis(5));
    });
    seen
}

/// When a node had a block.
fn when(seen: &Seen, height: u64) -> Option<Instant> {
    let seen = seen.lock().ok()?;
    let first = seen.iter().find(|(last, _)| *last >= height);
    first.map(|(_, at)| *at)
}
