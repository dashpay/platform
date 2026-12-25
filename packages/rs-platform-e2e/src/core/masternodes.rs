use anyhow::{anyhow, bail, ensure, Context, Result};
use dapi_grpc::core::v0::{MasternodeListRequest, MasternodeListResponse};
use dash_sdk::{RequestSettings, Sdk};
use dpp::dashcore::{address::NetworkUnchecked, Address, BlockHash, ProTxHash};
use futures::{stream, Stream, StreamExt, TryStreamExt};
use rs_dapi_client::{DapiRequestExecutor, IntoInner};
use serde::Deserialize;
use std::time::Duration;
use tokio::time::timeout;

#[derive(Debug)]
pub struct MasternodeInfo {
    pub pro_tx_hash: ProTxHash,
    pub operator_public_key: [u8; 48],
    /// The current voting key hash, which may differ from the registered one.
    pub voting_key_hash: [u8; 20],
}

#[derive(Debug)]
pub struct MasternodeList {
    pub block_hash: BlockHash,
    pub entries: Vec<MasternodeInfo>,
}

impl MasternodeList {
    /// Cover the entire sorted range while bounding the number of Core and Platform reads.
    pub fn identity_sample(&self) -> Vec<&MasternodeInfo> {
        const LIMIT: usize = 20;
        let mut sorted: Vec<_> = self.entries.iter().collect();
        sorted.sort_unstable_by_key(|entry| entry.pro_tx_hash);
        let n = sorted.len();
        if n <= LIMIT {
            return sorted;
        }
        (0..LIMIT)
            .map(|i| sorted[i * (n - 1) / (LIMIT - 1)])
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diff {
    base_block_hash: String,
    block_hash: String,
    mn_list: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    pro_reg_tx_hash: String,
    pub_key_operator: String,
    voting_address: String,
    is_valid: bool,
}

pub async fn list(sdk: &Sdk) -> Result<MasternodeList> {
    // Include opening the subscription in the snapshot deadline.
    let subscription = stream::once(async {
        let stream = sdk
            .execute(MasternodeListRequest {}, RequestSettings::default())
            .await
            .into_inner()?;
        Ok::<_, anyhow::Error>(stream.map_err(anyhow::Error::from))
    });
    snapshot(subscription.try_flatten()).await
}

async fn snapshot(
    stream: impl Stream<Item = Result<MasternodeListResponse>>,
) -> Result<MasternodeList> {
    timeout(Duration::from_secs(30), async {
        futures::pin_mut!(stream);
        while let Some(message) = stream.next().await {
            let diff: Diff = ciborium::from_reader(message?.masternode_list_diff.as_slice())
                .context("Invalid masternode list diff")?;
            // DAPI subscribes before sending the snapshot, so a live diff can arrive first.
            let base: BlockHash = diff
                .base_block_hash
                .parse()
                .context("Invalid baseBlockHash in masternode list diff")?;
            // DAPI subscribes before sending the snapshot, so a live diff can arrive first.
            if base != BlockHash::all_zeros() {
                continue;
            }
            let entries = diff
                .mn_list
                .into_iter()
                .filter(|entry| entry.is_valid)
                .map(|entry| {
                    let hash = entry.pro_reg_tx_hash.clone();
                    decode_entry(entry).with_context(|| format!("Masternode {hash}"))
                })
                .collect::<Result<Vec<_>>>()?;
            ensure!(!entries.is_empty(), "Snapshot has no valid masternode");
            return Ok(MasternodeList {
                block_hash: diff
                    .block_hash
                    .parse()
                    .context("Invalid blockHash in masternode list diff")?,
                entries,
            });
        }
        bail!("Stream ended before a full masternode list snapshot")
    })
    .await
    .context("No full masternode list snapshot within 30 seconds")?
}

fn decode_entry(entry: Entry) -> Result<MasternodeInfo> {
    let operator_public_key = hex::decode(&entry.pub_key_operator)
        .context("Invalid pubKeyOperator hex")?
        .try_into()
        .map_err(|_| anyhow!("Invalid pubKeyOperator length"))?;
    let voting_key_hash = entry
        .voting_address
        .parse::<Address<NetworkUnchecked>>()
        .context("Invalid votingAddress")?
        .assume_checked()
        .payload()
        .as_pubkey_hash()
        .context("votingAddress is not a key address")?
        .to_byte_array();
    Ok(MasternodeInfo {
        pro_tx_hash: entry
            .pro_reg_tx_hash
            .parse()
            .context("Invalid proRegTxHash")?,
        operator_public_key,
        voting_key_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dashcore::{address::Payload, Network, PubkeyHash};
    use serde_json::json;

    #[test]
    fn should_sample_in_hash_order_including_both_ends() {
        for n in [1u8, 20, 39] {
            let list = MasternodeList {
                block_hash: BlockHash::all_zeros(),
                entries: (0..n)
                    .rev()
                    .map(|index| MasternodeInfo {
                        pro_tx_hash: ProTxHash::from_byte_array([index; 32]),
                        operator_public_key: [1; 48],
                        voting_key_hash: [0; 20],
                    })
                    .collect(),
            };
            let sample: Vec<_> = list
                .identity_sample()
                .iter()
                .map(|entry| entry.pro_tx_hash.to_byte_array()[0])
                .collect();
            let step = if n > 20 { 2 } else { 1 };
            assert_eq!(sample, (0..n).step_by(step).collect::<Vec<_>>());
        }
    }

    fn voting_address() -> String {
        Address::new(
            Network::Regtest,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([9; 20])),
        )
        .to_string()
    }

    fn diff(base: u8, block: u8, valid: bool) -> Result<MasternodeListResponse> {
        let json = json!({
            "baseBlockHash": hex::encode([base;32]),
            "blockHash": hex::encode([block;32]),
            "deletedMNs": [],
            "mnList": [
                {"proRegTxHash": "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f", "pubKeyOperator": "ab".repeat(48), "votingAddress": voting_address(), "isValid": valid},
                {"proRegTxHash": "02".repeat(32), "pubKeyOperator": "cd".repeat(48), "votingAddress": voting_address(), "isValid": false}
            ]
        });
        let mut masternode_list_diff = Vec::new();
        ciborium::into_writer(&json, &mut masternode_list_diff)?;
        Ok(MasternodeListResponse {
            masternode_list_diff,
        })
    }

    #[tokio::test]
    async fn should_decode_only_valid_entries_from_a_full_snapshot() {
        let list = snapshot(stream::iter([diff(0, 2, true)])).await.unwrap();
        assert_eq!(list.block_hash.to_string(), "02".repeat(32));
        assert_eq!(list.entries.len(), 1);
        let entry = &list.entries[0];
        assert_eq!(entry.voting_key_hash, [9; 20]);
        assert_eq!(
            entry.pro_tx_hash.to_byte_array(),
            std::array::from_fn(|i| i as u8)
        );
        assert_eq!(entry.operator_public_key, [0xab; 48]);
    }

    #[tokio::test]
    async fn should_skip_an_incremental_diff_before_the_snapshot() {
        let list = snapshot(stream::iter([diff(1, 3, true), diff(0, 2, true)]))
            .await
            .unwrap();
        assert_eq!(list.block_hash.to_string(), "02".repeat(32));
    }

    #[tokio::test(start_paused = true)]
    async fn should_fail_if_no_snapshot_arrives() {
        let error = snapshot(stream::iter([diff(1, 3, true)]).chain(stream::pending()))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("No full masternode list snapshot within 30 seconds"));
    }

    #[tokio::test]
    async fn should_fail_if_no_masternode_is_valid() {
        let error = snapshot(stream::iter([diff(0, 1, false)]))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Snapshot has no valid masternode"));
    }

    #[tokio::test]
    async fn should_fail_if_the_stream_ends_before_a_full_snapshot() {
        let error = snapshot(stream::iter([diff(1, 3, true)]))
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Stream ended before a full masternode list snapshot")
        );
    }

    #[tokio::test]
    async fn should_name_the_field_and_masternode_of_a_malformed_entry() {
        let mut masternode_list_diff = Vec::new();
        let json = json!({
            "baseBlockHash": hex::encode([0;32]),
            "blockHash": hex::encode([1;32]),
            "mnList": [{"proRegTxHash": "02".repeat(32), "pubKeyOperator": "ab".repeat(47), "votingAddress": voting_address(), "isValid": true}]
        });
        ciborium::into_writer(&json, &mut masternode_list_diff).unwrap();
        let error = snapshot(stream::iter([Ok(MasternodeListResponse {
            masternode_list_diff,
        })]))
        .await
        .unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.contains("pubKeyOperator") && error.contains(&"02".repeat(32)),
            "{error}"
        );
    }
}
