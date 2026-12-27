use super::rpc::with_core;
use crate::config::{CoreRpcConfig, E2eConfig, FundingSource};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use dash_sdk::Sdk;
use dpp::{
    dashcore::{Address, OutPoint, ScriptBuf, Transaction, Txid},
    dashcore_rpc::RpcApi,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    time::Duration,
};
use tokio::task::spawn_blocking;
use ureq::Body;

#[derive(Clone, Debug)]
pub struct Utxo {
    pub outpoint: OutPoint,
    pub value: u64,
    pub script_pubkey: ScriptBuf,
    pub confirmations: u32,
}

#[async_trait]
pub trait UtxoSource: Send + Sync {
    async fn confirmed(&self, address: &Address) -> Result<Vec<Utxo>>;

    /// Check the coins chosen for spending against a source this one does not
    /// control. A node's own index needs no second opinion.
    async fn verify(&self, _inputs: &[Utxo]) -> Result<()> {
        Ok(())
    }
}

pub struct CoreRpcUtxoSource<'a> {
    pub rpc: &'a CoreRpcConfig,
    pub sdk: &'a Sdk,
}

pub fn merge_confirmed(utxos: Vec<Utxo>, mempool_spent: &HashSet<OutPoint>) -> Vec<Utxo> {
    utxos
        .into_iter()
        .filter(|u| u.confirmations > 0 && !mempool_spent.contains(&u.outpoint))
        .collect()
}

pub(super) async fn mature<F: Future<Output = Result<Option<bool>>>>(
    coins: Vec<Utxo>,
    lookup: impl Fn(Txid) -> F,
) -> Result<Vec<Utxo>> {
    let mut coinbases = HashMap::new();
    let mut result = Vec::new();
    for coin in coins {
        if coin.confirmations < 101 {
            let id = coin.outpoint.txid;
            let coinbase = match coinbases.get(&id) {
                Some(v) => *v,
                None => {
                    let v = lookup(id).await?;
                    coinbases.insert(id, v);
                    v
                }
            };
            // Insight or Core can be ahead of the DAPI node. Until that node
            // knows the transaction we cannot rule out an immature coinbase.
            if coinbase != Some(false) {
                continue;
            }
        }
        result.push(coin)
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    txid: String,
    output_index: u32,
    satoshis: u64,
    script: String,
    height: u32,
}

#[derive(Deserialize)]
struct Delta {
    satoshis: i64,
    prevtxid: Option<String>,
    prevout: Option<u32>,
}

#[async_trait]
impl UtxoSource for CoreRpcUtxoSource<'_> {
    async fn confirmed(&self, address: &Address) -> Result<Vec<Utxo>> {
        let params = [json!({"addresses":[address.to_string()]})];
        let confirmed = with_core(self.rpc, move |core| {
            let outputs: Vec<Output> = core.call("getaddressutxos", &params)?;
            let deltas: Vec<Delta> = core.call("getaddressmempool", &params)?;
            let tip: u32 = core.call("getblockcount", &[])?;
            let mut spent = HashSet::new();
            for d in deltas.into_iter().filter(|d| d.satoshis < 0) {
                spent.insert(OutPoint::new(
                    d.prevtxid.context("Missing prevtxid")?.parse()?,
                    d.prevout.context("Missing prevout")?,
                ));
            }
            let mut coins = Vec::new();
            for o in outputs {
                coins.push(Utxo {
                    outpoint: OutPoint::new(o.txid.parse()?, o.output_index),
                    value: o.satoshis,
                    script_pubkey: ScriptBuf::from_bytes(hex::decode(o.script)?),
                    confirmations: tip.saturating_add(1).saturating_sub(o.height),
                });
            }
            Ok(merge_confirmed(coins, &spent))
        })
        .await?;
        spendable(self.sdk, confirmed).await
    }
}

// An indexer's report of a coin, held against the transaction that created it.
fn check_output(coin: &Utxo, transaction: &Transaction) -> Result<()> {
    let output = transaction
        .output
        .get(coin.outpoint.vout as usize)
        .with_context(|| format!("Transaction has no output {}", coin.outpoint))?;
    ensure!(
        output.value == coin.value && output.script_pubkey == coin.script_pubkey,
        "Indexed output {} reports {} duffs, the transaction pays {}",
        coin.outpoint,
        coin.value,
        output.value
    );
    Ok(())
}

async fn spendable(sdk: &Sdk, confirmed: Vec<Utxo>) -> Result<Vec<Utxo>> {
    mature(confirmed, |id| async move {
        Ok(sdk
            .get_transaction(&id.to_string())
            .await?
            .map(|tx| tx.transaction.is_coin_base()))
    })
    .await
}

pub fn source<'a>(config: &'a E2eConfig, sdk: &'a Sdk) -> Result<Box<dyn UtxoSource + 'a>> {
    Ok(match config.funding_source()? {
        FundingSource::CoreRpc(rpc) => Box::new(CoreRpcUtxoSource { rpc, sdk }),
        FundingSource::Insight(base) => Box::new(InsightUtxoSource { base, sdk }),
    })
}

pub struct InsightUtxoSource<'a> {
    base: &'a str,
    sdk: &'a Sdk,
}

#[async_trait]
impl UtxoSource for InsightUtxoSource<'_> {
    async fn confirmed(&self, address: &Address) -> Result<Vec<Utxo>> {
        let outputs = insight_outputs(format!("{}/addr/{address}/utxo", self.base)).await?;
        spendable(self.sdk, outputs).await
    }

    async fn verify(&self, inputs: &[Utxo]) -> Result<()> {
        for coin in inputs {
            let found = self
                .sdk
                .get_transaction(&coin.outpoint.txid.to_string())
                .await?
                .with_context(|| format!("DAPI does not know the coin {}", coin.outpoint))?;
            check_output(coin, &found.transaction)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InsightOutput {
    txid: String,
    vout: u32,
    satoshis: u64,
    script_pub_key: String,
    confirmations: u32,
}

fn read_insight_body(body: &mut Body) -> Result<Vec<InsightOutput>> {
    // A miner paying the faucet can accumulate over 40,000 outputs in a few months.
    let bytes = body.with_config().limit(64 * 1024 * 1024).read_to_vec()?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn insight_outputs(url: String) -> Result<Vec<Utxo>> {
    let endpoint = url.clone();
    spawn_blocking(move || -> Result<Vec<Utxo>> {
        let mut response = ureq::get(endpoint)
            .config()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .call()?;
        let records = read_insight_body(response.body_mut())?;
        records
            .into_iter()
            .filter(|o| o.confirmations > 0)
            .map(|o| {
                Ok(Utxo {
                    outpoint: OutPoint::new(o.txid.parse()?, o.vout),
                    value: o.satoshis,
                    script_pubkey: ScriptBuf::from_bytes(hex::decode(o.script_pub_key)?),
                    confirmations: o.confirmations,
                })
            })
            .collect()
    })
    .await?
    .with_context(|| format!("Reading Insight outputs from {url}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn should_read_insight_confirmations_and_report_http_or_body_errors() {
        // One output from the public testnet Insight address endpoint.
        let mut records: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../fixtures/insight-utxo.json")).unwrap();
        let mut pending = records[0].clone();
        pending["confirmations"] = json!(0);
        pending["vout"] = json!(1);
        records.push(pending);
        for (status, body) in [
            ("200 OK", json!(records).to_string()),
            ("503 Unavailable", "[]".into()),
            ("200 OK", "not JSON".into()),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/addr/test/utxo", listener.local_addr().unwrap());
            let peer = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = String::new();
                BufReader::new(&mut socket)
                    .read_line(&mut request)
                    .await
                    .unwrap();
                assert!(request.starts_with("GET /addr/test/utxo "));
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(insight_outputs(url.clone()), peer)
            })
            .await
            .unwrap();
            if status != "200 OK" || body == "not JSON" {
                assert!(result.unwrap_err().to_string().contains(&url));
                continue;
            }
            let coins = result.unwrap();
            assert_eq!(coins.len(), 1);
            let coin = &coins[0];
            assert_eq!(coin.outpoint.txid.to_string(), records[0]["txid"]);
            assert_eq!(
                (coin.outpoint.vout, coin.confirmations, coin.value),
                (0, 2, 1_000_010_000)
            );
            assert_eq!(
                hex::encode(coin.script_pubkey.as_bytes()),
                records[0]["scriptPubKey"]
            );
        }
    }

    #[test]
    fn should_read_large_insight_responses_from_a_mining_faucet() {
        let record = include_str!("../fixtures/insight-utxo.json")
            .trim()
            .trim_matches(['[', ']']);
        let body = format!("[{}]", vec![record; 40_000].join(","));
        assert!(body.len() > 10 * 1024 * 1024);
        assert_eq!(
            read_insight_body(&mut Body::builder().data(body))
                .unwrap()
                .len(),
            40_000
        );
    }

    #[test]
    fn should_reject_a_coin_that_differs_from_its_transaction() {
        let script = ScriptBuf::from_bytes(vec![0x51]);
        let transaction = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![dpp::dashcore::TxOut {
                value: 500,
                script_pubkey: script.clone(),
            }],
            special_transaction_payload: None,
        };
        let coin = Utxo {
            outpoint: OutPoint::new(transaction.txid(), 0),
            value: 500,
            script_pubkey: script,
            confirmations: 2,
        };
        check_output(&coin, &transaction).unwrap();
        // The signature does not commit to the amount, so an understated value
        // would be paid away as fee.
        let understated = Utxo {
            value: 400,
            ..coin.clone()
        };
        assert!(check_output(&understated, &transaction).is_err());
        let other_script = Utxo {
            script_pubkey: ScriptBuf::from_bytes(vec![0x52]),
            ..coin.clone()
        };
        assert!(check_output(&other_script, &transaction).is_err());
        let missing = Utxo {
            outpoint: OutPoint::new(transaction.txid(), 1),
            ..coin
        };
        assert!(check_output(&missing, &transaction).is_err());
    }
}
