use anyhow::{bail, ensure, Context, Result};
use dapi_grpc::core::v0::{MasternodeListRequest, MasternodeListResponse};
use dash_sdk::{RequestSettings, Sdk};
use dpp::dashcore::{BlockHash, ProTxHash};
use futures::{stream, Stream, StreamExt, TryStreamExt};
use rs_dapi_client::{DapiRequestExecutor, IntoInner};
use serde::Deserialize;
use std::time::Duration;
use tokio::time::timeout;

#[derive(Debug)]
pub struct MasternodeInfo {
    pub pro_tx_hash: ProTxHash,
    pub operator_public_key: Vec<u8>,
    pub is_valid: bool,
}

#[derive(Debug)]
pub struct MasternodeList {
    pub block_hash: BlockHash,
    pub entries: Vec<MasternodeInfo>,
}

impl MasternodeList {
    /// Cover the entire sorted range while bounding the number of Core and Platform reads.
    pub fn identity_sample(&mut self) -> Vec<&MasternodeInfo> {
        const LIMIT: usize = 20;
        self.entries.sort_unstable_by_key(|entry| entry.pro_tx_hash);
        let n = self.entries.len();
        if n <= LIMIT {
            return self.entries.iter().collect();
        }
        (0..LIMIT)
            .map(|i| &self.entries[i * (n - 1) / (LIMIT - 1)])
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
            if diff.base_block_hash.parse::<BlockHash>()? != BlockHash::all_zeros() {
                continue;
            }
            let mut entries = Vec::new();
            for entry in diff.mn_list.into_iter().filter(|entry| entry.is_valid) {
                let operator_public_key = hex::decode(entry.pub_key_operator)?;
                ensure!(
                    operator_public_key.len() == 48,
                    "Invalid operator public key length"
                );
                entries.push(MasternodeInfo {
                    pro_tx_hash: entry.pro_reg_tx_hash.parse()?,
                    operator_public_key,
                    is_valid: entry.is_valid,
                });
            }
            ensure!(!entries.is_empty(), "Snapshot has no valid masternode");
            return Ok(MasternodeList {
                block_hash: diff.block_hash.parse()?,
                entries,
            });
        }
        bail!("Stream ended before a full masternode list snapshot")
    })
    .await
    .context("No full masternode list snapshot within 30 seconds")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_sample_in_hash_order_including_both_ends() {
        for n in [1u8, 20, 39] {
            let mut list = MasternodeList {
                block_hash: BlockHash::all_zeros(),
                entries: (0..n)
                    .rev()
                    .map(|index| MasternodeInfo {
                        pro_tx_hash: ProTxHash::from_byte_array([index; 32]),
                        operator_public_key: vec![1; 48],
                        is_valid: true,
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

    fn diff(base: u8, block: u8, valid: bool) -> Result<MasternodeListResponse> {
        let json = json!({
            "baseBlockHash": hex::encode([base;32]),
            "blockHash": hex::encode([block;32]),
            "deletedMNs": [],
            "mnList": [
                {"proRegTxHash": "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f", "pubKeyOperator": "ab".repeat(48), "isValid": valid},
                {"proRegTxHash": "02".repeat(32), "pubKeyOperator": "cd".repeat(48), "isValid": false}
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
        assert!(entry.is_valid);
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
}
