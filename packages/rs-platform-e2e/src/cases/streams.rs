use super::core::{chain, fresh_address};
use crate::{
    case,
    context::CaseContext,
    core::{
        core_client, lock_stream,
        masternodes::{self, MasternodeInfo},
        rpc::with_core,
    },
    runner::{Case, Funding, Requirement},
    wait,
};
use anyhow::{bail, ensure, Context, Result};
use bip37_bloom_filter::{BloomFilter, BloomFilterData};
use dapi_grpc::{
    core::v0::{
        block_headers_with_chain_locks_request::FromBlock as HeaderStart,
        block_headers_with_chain_locks_response::Responses as HeaderEvent, core_client::CoreClient,
        get_block_request::Block as BlockQuery, get_blockchain_status_response::Chain,
        transactions_with_proofs_request::FromBlock as TxStart,
        transactions_with_proofs_response::Responses as TxEvent, BlockHeadersWithChainLocksRequest,
        BloomFilter as WireFilter, GetBlockRequest, GetBlockchainStatusRequest,
        TransactionsWithProofsRequest, TransactionsWithProofsResponse,
    },
    tonic::transport::Channel,
};
use dash_sdk::RequestSettings;
use dpp::{
    dashcore::{
        consensus::deserialize, transaction::TransactionPayload, Address, Block, BlockHash,
        ChainLock, Header, InstantLock, MerkleBlock, ProTxHash, Transaction,
    },
    dashcore_rpc::RpcApi,
};
use futures::{Stream, TryStreamExt};
use serde::Deserialize;
use serde_json::json;
use std::{sync::Arc, time::Duration};

const HISTORY: u32 = 10;
const PAYMENT: u64 = 1_000;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "streams::should_stream_historical_block_headers_and_a_chain_lock",
            Full,
            ["subscribeToBlockHeadersWithChainLocksHandlerFactory#1"],
            historical_headers
        ),
        Case {
            core_blocks: 1,
            ..case!(
                "streams::should_stream_new_block_headers_after_the_historical_ones",
                Full,
                ["subscribeToBlockHeadersWithChainLocksHandlerFactory#2"],
                live_headers
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            funding: &[Funding::Payment(PAYMENT)],
            steps: &["live", "historical"],
            core_blocks: 1,
            ..case!(
                "streams::should_deliver_live_and_historical_transactions_matching_a_bloom_filter",
                Full,
                [],
                transactions
            )
        },
        case!(
            "streams::should_stream_the_masternode_list",
            Full,
            [],
            masternode_list
        ),
    ]
}

#[derive(Default)]
struct Replay {
    hashes: Vec<BlockHash>,
    lock: Option<ChainLock>,
}

impl Replay {
    fn push(&mut self, event: HeaderEvent) -> Result<()> {
        match event {
            HeaderEvent::ChainLock(bytes) => self.lock = Some(deserialize(&bytes)?),
            HeaderEvent::BlockHeaders(batch) => {
                for bytes in batch.headers {
                    let header: Header = deserialize(&bytes)?;
                    let hash = header.block_hash();
                    ensure!(!self.hashes.contains(&hash), "Repeated header {hash}");
                    if let Some(previous) = self.hashes.last() {
                        ensure!(
                            header.prev_blockhash == *previous,
                            "Header {hash} does not extend {previous}"
                        );
                    }
                    self.hashes.push(hash);
                }
            }
        }
        Ok(())
    }

    fn historical(&self) -> Result<&ChainLock> {
        ensure!(
            self.hashes.len() == HISTORY as usize,
            "Expected {HISTORY} headers, got {}",
            self.hashes.len()
        );
        self.lock
            .as_ref()
            .context("No ChainLock in historical stream")
    }

    fn successor(&self, start: u32, tip: &Chain) -> Result<Option<BlockHash>> {
        let index = tip
            .blocks_count
            .checked_sub(start)
            .context("Core tip below replay start")? as usize;
        if let Some(hash) = self.hashes.get(index) {
            ensure!(
                *hash == BlockHash::from_slice(&tip.best_block_hash)?,
                "Header at {} differs from Core tip",
                tip.blocks_count
            );
        }
        Ok(self.hashes.get(index + 1).copied())
    }
}

async fn historical_headers(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let mut stream = core_client(sdk)
        .await?
        .subscribe_to_block_headers_with_chain_locks(BlockHeadersWithChainLocksRequest {
            from_block: Some(HeaderStart::FromBlockHeight(1)),
            count: HISTORY,
        })
        .await?
        .into_inner();
    let mut replay = Replay::default();
    while let Some(message) = stream.message().await? {
        replay.push(message.responses.context("Empty header response")?)?;
        ensure!(
            replay.hashes.len() <= HISTORY as usize,
            "More than {HISTORY} historical headers"
        );
    }
    let lock = replay.historical()?;
    let block = sdk
        .get_block_by_hash(&lock.block_hash, RequestSettings::default())
        .await?
        .context("Unknown ChainLock block")?;
    ensure!(
        block.block_hash() == lock.block_hash,
        "getBlock returned the wrong ChainLock block"
    );
    if let Some(config) = &ctx.e2e().config.core_rpc {
        with_core(config, move |client| {
            for (height, hash) in (1..=HISTORY).zip(replay.hashes) {
                ensure!(
                    client.get_block_hash(height)? == hash,
                    "Wrong header at {height}"
                );
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

// Keep both status reads and the block lookup on the node serving the stream.
async fn tip(client: &mut CoreClient<Channel>) -> Result<Chain> {
    client
        .get_blockchain_status(GetBlockchainStatusRequest {})
        .await?
        .into_inner()
        .chain
        .context("Missing chain status")
}

async fn live_headers(ctx: Arc<CaseContext>) -> Result<()> {
    let mut client = core_client(&ctx.e2e().sdk).await?;
    let initial = tip(&mut client).await?;
    ensure!(
        initial.blocks_count >= HISTORY,
        "Need at least {HISTORY} blocks for replay"
    );
    let start = initial.blocks_count - HISTORY + 1;
    let mut stream = client
        .subscribe_to_block_headers_with_chain_locks(BlockHeadersWithChainLocksRequest {
            from_block: Some(HeaderStart::FromBlockHeight(start)),
            count: 0,
        })
        .await?
        .into_inner();
    let mut replay = Replay::default();
    while replay.hashes.len() < HISTORY as usize {
        let message = stream
            .message()
            .await?
            .context("Stream ended during replay")?;
        replay.push(message.responses.context("Empty header response")?)?;
    }

    // DAPI snapshots after subscribing. Even an eleventh header in this batch can be historical.
    let after = tip(&mut client).await?;
    ensure!(
        after.blocks_count >= initial.blocks_count,
        "Core tip regressed during replay"
    );
    ensure!(
        replay.hashes.len() <= (after.blocks_count - start + 1) as usize,
        "Replay already extends past the reported tip at {}",
        after.blocks_count
    );
    while let Some(message) = stream.message().await? {
        replay.push(message.responses.context("Empty header response")?)?;
        if let (Some(hash), Some(_)) = (replay.successor(start, &after)?, &replay.lock) {
            let reply = client
                .get_block(GetBlockRequest {
                    block: Some(BlockQuery::Hash(hash.to_string())),
                })
                .await?
                .into_inner();
            let block: Block = deserialize(&reply.block)?;
            ensure!(
                block.block_hash() == hash,
                "Wrong block for live header {hash}"
            );
            let Some(TransactionPayload::CoinbasePayloadType(payload)) = block
                .coinbase()
                .and_then(|tx| tx.special_transaction_payload.as_ref())
            else {
                bail!("Missing coinbase payload for live header {hash}");
            };
            ensure!(
                payload.height.checked_sub(1) == Some(after.blocks_count),
                "Block {hash} at {} does not follow height {}",
                payload.height,
                after.blocks_count
            );
            return Ok(());
        }
    }
    bail!(
        "Stream ended without a ChainLock and a header above {}",
        after.blocks_count
    )
}

fn payment_filter(address: &Address) -> Result<WireFilter> {
    let hash = address
        .payload()
        .as_pubkey_hash()
        .context("Expected a P2PKH recipient")?;
    let BloomFilterData {
        v_data,
        n_hash_funcs,
        n_tweak,
        n_flags,
    } = BloomFilter::builder(1, 0.001)?
        .add_element(&hash.to_byte_array())
        .build()
        .into();
    Ok(WireFilter {
        v_data,
        n_hash_funcs,
        n_tweak,
        n_flags,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery {
    Live,
    Historical,
}

async fn receive_payment(
    events: impl Stream<Item = Result<TransactionsWithProofsResponse>>,
    payment: &Transaction,
    mode: Delivery,
) -> Result<()> {
    let id = payment.txid();
    let mut seen = false;
    futures::pin_mut!(events);
    while let Some(message) = events.try_next().await? {
        match message.responses.context("Empty transaction response")? {
            TxEvent::RawTransactions(batch) => {
                for raw in batch.transactions {
                    let tx: Transaction = deserialize(&raw)?;
                    if tx.txid() == id {
                        ensure!(tx == *payment, "Stream returned different bytes for {id}");
                        seen = true;
                    }
                }
            }
            TxEvent::InstantSendLockMessages(batch) => {
                for raw in batch.messages {
                    let lock: InstantLock = deserialize(&raw)?;
                    if mode == Delivery::Live && seen && lock.txid == id {
                        return Ok(());
                    }
                }
            }
            TxEvent::RawMerkleBlock(raw) => {
                let block: MerkleBlock = deserialize(&raw)?;
                let mut matches = Vec::new();
                block.extract_matches(&mut matches, &mut Vec::new())?;
                if seen && matches.contains(&id) {
                    return Ok(());
                }
            }
        }
    }
    bail!("{mode:?} stream ended without payment {id} followed by its proof (transaction seen: {seen})")
}

async fn transactions(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let address = fresh_address(&ctx)?;
    let filter = payment_filter(&address)?;
    let request = |height, count| TransactionsWithProofsRequest {
        bloom_filter: Some(filter.clone()),
        from_block: Some(TxStart::FromBlockHeight(height)),
        count,
        send_transaction_hashes: false,
    };

    ctx.step("live")?;
    let live = lock_stream::open(sdk, request(chain(sdk).await?.blocks_count, 0)).await?;
    let tx = ctx.pay(&address, PAYMENT).await?;
    receive_payment(live, &tx, Delivery::Live).await?;

    ctx.step("historical")?;
    let id = tx.txid().to_string();
    let mined = wait::until(
        &format!("mined payment {id}"),
        Duration::from_secs(60 + 3 * u64::from(ctx.e2e().facts.core_block_seconds)),
        Duration::from_secs(1),
        || async { Ok(sdk.get_transaction(&id).await?.filter(|t| t.height > 0)) },
    )
    .await?;
    ensure!(mined.transaction == tx, "Wrong mined transaction for {id}");
    let history = lock_stream::open(sdk, request(mined.height, 1)).await?;
    receive_payment(history, &tx, Delivery::Historical).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoreEntry {
    pro_tx_hash: String,
    state: CoreState,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoreState {
    pub_key_operator: String,
}

fn compare_entries(entries: Vec<MasternodeInfo>, core: Vec<CoreEntry>) -> Result<()> {
    let mut expected = core
        .into_iter()
        .map(|entry| {
            Ok((
                entry.pro_tx_hash.parse::<ProTxHash>()?,
                hex::decode(entry.state.pub_key_operator)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut actual = entries
        .into_iter()
        .map(|entry| (entry.pro_tx_hash, entry.operator_public_key))
        .collect::<Vec<_>>();
    expected.sort_unstable();
    actual.sort_unstable();
    ensure!(
        actual == expected,
        "Masternode hashes or operator keys differ (DAPI {}, Core {})",
        actual.len(),
        expected.len()
    );
    Ok(())
}

async fn masternode_list(ctx: Arc<CaseContext>) -> Result<()> {
    let snapshot = masternodes::list(&ctx.e2e().sdk).await?;
    if let Some(config) = &ctx.e2e().config.core_rpc {
        let hash = snapshot.block_hash;
        let entries = with_core(config, move |client| {
            // protx list accepts a height. Bind it to the snapshot before and after the read.
            let height = u32::try_from(client.get_block_header_info(&hash)?.height)?;
            ensure!(
                client.get_block_hash(height)? == hash,
                "Snapshot {hash} is off the active chain"
            );
            let entries: Vec<CoreEntry> = client.call(
                "protx",
                &[json!("list"), json!("valid"), json!(true), json!(height)],
            )?;
            ensure!(
                client.get_block_hash(height)? == hash,
                "Snapshot {hash} changed at {height}"
            );
            Ok(entries)
        })
        .await?;
        compare_entries(snapshot.entries, entries)
            .with_context(|| format!("Masternode snapshot {hash}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::core::v0::{BlockHeaders, InstantSendLockMessages, RawTransactions};
    use dpp::dashcore::{
        bloom::{BloomFilter as CoreBloom, BloomFlags},
        consensus::serialize,
        constants::genesis_block,
        Network, PrivateKey, Txid,
    };
    use futures::stream;
    use serde_json::from_value;

    fn headers(batch: &[Header]) -> HeaderEvent {
        HeaderEvent::BlockHeaders(BlockHeaders {
            headers: batch.iter().map(serialize).collect(),
        })
    }

    #[test]
    fn should_require_a_linked_successor_of_the_post_replay_tip() -> Result<()> {
        let mut h = genesis_block(Network::Regtest).header;
        let mut batch = Vec::new();
        for _ in 0..12 {
            batch.push(h);
            h.prev_blockhash = h.block_hash();
        }
        let mut replay = Replay::default();
        replay.push(headers(&batch[..11]))?;
        let tip = Chain {
            blocks_count: 110,
            best_block_hash: batch[10].block_hash().to_byte_array().to_vec(),
            ..Default::default()
        };
        assert_eq!(replay.successor(100, &tip)?, None);
        replay.push(headers(&batch[11..]))?;
        assert_eq!(replay.successor(100, &tip)?, Some(batch[11].block_hash()));
        let wrong_tip = Chain {
            best_block_hash: vec![0; 32],
            ..tip
        };
        assert!(replay.successor(100, &wrong_tip).is_err());
        assert!(replay.push(headers(&batch[..1])).is_err());
        let mut broken = Replay::default();
        assert!(broken.push(headers(&[batch[0], batch[2]])).is_err());
        assert!(broken.push(HeaderEvent::ChainLock(vec![0])).is_err());
        Ok(())
    }

    #[test]
    fn should_require_ten_headers_and_a_decodable_chain_lock() -> Result<()> {
        let mut replay = Replay::default();
        let mut h = genesis_block(Network::Regtest).header;
        for _ in 0..10 {
            replay.push(headers(&[h]))?;
            h.prev_blockhash = h.block_hash();
        }
        assert!(replay.historical().is_err());
        replay.push(HeaderEvent::ChainLock(vec![1; 132]))?;
        assert_eq!(
            replay.historical()?.block_hash,
            BlockHash::from_byte_array([1; 32])
        );
        replay.push(headers(&[h]))?;
        assert!(replay.historical().is_err());
        Ok(())
    }

    fn raw(tx: &Transaction) -> TxEvent {
        TxEvent::RawTransactions(RawTransactions {
            transactions: vec![serialize(tx)],
        })
    }

    fn lock(txid: Txid) -> TxEvent {
        TxEvent::InstantSendLockMessages(InstantSendLockMessages {
            messages: vec![serialize(&InstantLock {
                txid,
                ..Default::default()
            })],
        })
    }

    fn merkle(txid: Txid) -> TxEvent {
        let mut h = genesis_block(Network::Regtest).header;
        h.merkle_root = txid.to_raw_hash().into();
        TxEvent::RawMerkleBlock(serialize(&MerkleBlock::from_header_txids_with_predicate(
            &h,
            &[txid],
            |_| true,
        )))
    }

    async fn delivered(events: Vec<TxEvent>, tx: &Transaction, mode: Delivery) -> Result<()> {
        receive_payment(
            stream::iter(events.into_iter().map(|event| {
                Ok(TransactionsWithProofsResponse {
                    responses: Some(event),
                })
            })),
            tx,
            mode,
        )
        .await
    }

    #[tokio::test]
    async fn should_require_the_payment_then_its_own_proof() -> Result<()> {
        let tx = &genesis_block(Network::Regtest).txdata[0];
        let id = tx.txid();
        let other = Txid::from_byte_array([77; 32]);
        delivered(vec![raw(tx), lock(id)], tx, Delivery::Live).await?;
        delivered(vec![raw(tx), merkle(id)], tx, Delivery::Live).await?;
        delivered(vec![raw(tx), merkle(id)], tx, Delivery::Historical).await?;
        assert!(delivered(vec![raw(tx), lock(id)], tx, Delivery::Historical)
            .await
            .is_err());
        assert!(delivered(vec![lock(id), raw(tx)], tx, Delivery::Live)
            .await
            .is_err());
        assert!(delivered(
            vec![raw(tx), lock(other), merkle(other)],
            tx,
            Delivery::Live
        )
        .await
        .is_err());
        assert!(delivered(vec![merkle(id)], tx, Delivery::Historical)
            .await
            .is_err());
        assert!(delivered(
            vec![raw(tx), TxEvent::RawMerkleBlock(vec![1]), lock(id)],
            tx,
            Delivery::Live
        )
        .await
        .is_err());
        Ok(())
    }

    #[test]
    fn should_filter_on_the_recipient_hash_in_the_output_script() -> Result<()> {
        let key = PrivateKey::from_byte_array(&[3; 32], Network::Regtest)?;
        let address = Address::p2pkh(&key.public_key(), Network::Regtest);
        let f = payment_filter(&address)?;
        let filter =
            CoreBloom::from_bytes(f.v_data, f.n_hash_funcs, f.n_tweak, BloomFlags::None).unwrap();
        assert!(filter.contains(
            address
                .script_pubkey()
                .p2pkh_public_key_hash_bytes()
                .unwrap()
        ));
        Ok(())
    }

    #[test]
    fn should_compare_every_valid_operator_at_the_snapshot() -> Result<()> {
        let entry = |n| MasternodeInfo {
            pro_tx_hash: ProTxHash::from_byte_array([n; 32]),
            operator_public_key: vec![n; 48],
            is_valid: true,
        };
        let core = || {
            from_value::<Vec<CoreEntry>>(json!([
                {"proTxHash": "02".repeat(32), "state":{"pubKeyOperator":"02".repeat(48)}},
                {"proTxHash": "01".repeat(32), "state":{"pubKeyOperator":"01".repeat(48)}}
            ]))
            .unwrap()
        };
        compare_entries(vec![entry(1), entry(2)], core())?;
        assert!(compare_entries(vec![entry(1)], core()).is_err());
        assert!(compare_entries(vec![entry(1), entry(2), entry(2)], core()).is_err());
        let mut changed = entry(2);
        changed.operator_public_key[0] = 3;
        assert!(compare_entries(vec![entry(1), changed], core()).is_err());
        Ok(())
    }
}
