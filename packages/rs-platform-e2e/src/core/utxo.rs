use super::rpc::with_core;
use crate::config::CoreRpcConfig;
use anyhow::{Context, Result};
use async_trait::async_trait;
use dash_sdk::Sdk;
use dpp::{
    dashcore::{Address, OutPoint, ScriptBuf, Txid},
    dashcore_rpc::RpcApi,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
};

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
            // Core can be ahead of the DAPI node. Until that node knows the
            // transaction we cannot rule out an immature coinbase.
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
        mature(confirmed, |id| async move {
            Ok(self
                .sdk
                .get_transaction(&id.to_string())
                .await?
                .map(|tx| tx.transaction.is_coin_base()))
        })
        .await
    }
}
