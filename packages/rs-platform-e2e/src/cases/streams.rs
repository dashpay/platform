use super::core::fresh_address;
use crate::{
    case,
    context::CaseContext,
    core::{
        core_client,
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
        BlockHeadersWithChainLocksResponse, BloomFilter as WireFilter, GetBlockRequest,
        GetBlockchainStatusRequest, TransactionsWithProofsRequest, TransactionsWithProofsResponse,
    },
    tonic::{transport::Channel, Code, Status},
};
use dash_sdk::RequestSettings;
use dpp::{
    dashcore::{
        consensus::deserialize, transaction::TransactionPayload, Address, Block, BlockHash,
        ChainLock, Header, InstantLock, MerkleBlock, ProTxHash, Transaction,
    },
    dashcore_rpc::RpcApi,
};
use futures::{stream::BoxStream, Stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::time::{sleep, timeout_at, Instant};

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
            steps: &["new header", "live chain lock"],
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

struct ReceivedLock {
    bytes: Vec<u8>,
    received_at: Instant,
    after_replay: bool,
}

#[derive(Default)]
struct Replay {
    hashes: Vec<BlockHash>,
    locks: Vec<ReceivedLock>,
    post_replay_tip: Option<Chain>,
    resume: Option<BlockHash>,
}

impl Replay {
    fn push(&mut self, event: HeaderEvent) -> Result<()> {
        match event {
            // Arrival order distinguishes snapshots from live locks even when the clock ties.
            HeaderEvent::ChainLock(bytes) => self.locks.push(ReceivedLock {
                bytes,
                received_at: Instant::now(),
                after_replay: self.post_replay_tip.is_some(),
            }),
            HeaderEvent::BlockHeaders(batch) => {
                for bytes in batch.headers {
                    let header: Header = deserialize(&bytes)?;
                    let hash = header.block_hash();
                    if let Some(anchor) = self.resume.take() {
                        ensure!(
                            hash == anchor,
                            "Expected to resume from {anchor}, got {hash}"
                        );
                        continue;
                    }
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

    fn progress(&self, reason: &str) -> String {
        let latest = self.locks.last().map_or_else(
            || "none".to_string(),
            |lock| format!("{:?} ago", lock.received_at.elapsed()),
        );
        format!(
            "Header stream {reason} after {} headers and {} ChainLocks (latest {latest}, live lock seen: {})",
            self.hashes.len(),
            self.locks.len(),
            self.locks.iter().any(|lock| lock.after_replay)
        )
    }

    fn live_lock_matches(&self, start: u32) -> Result<bool> {
        let Some(first) = self.locks.iter().find(|lock| lock.after_replay) else {
            return Ok(false);
        };
        let lock: ChainLock = deserialize(&first.bytes)?;
        let index = lock
            .block_height
            .checked_sub(start)
            .context("ChainLock below replay start")?;
        // The lock can precede the header it names, even after the first new header.
        let Some(hash) = self.hashes.get(index as usize) else {
            return Ok(false);
        };
        ensure!(
            *hash == lock.block_hash,
            "ChainLock for {} at {} does not match streamed header {hash}",
            lock.block_hash,
            lock.block_height
        );
        Ok(true)
    }

    fn historical(&self) -> Result<ChainLock> {
        ensure!(
            self.hashes.len() == HISTORY as usize,
            "Expected {HISTORY} headers, got {}",
            self.hashes.len()
        );
        let first = self
            .locks
            .first()
            .context("No ChainLock in historical stream")?;
        Ok(deserialize(&first.bytes)?)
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
    let deadline = stream_deadline(&ctx)?;
    let mut client = core_client(&ctx.e2e().sdk, &ctx.e2e().config).await?;
    let mut stream = client.headers(1, HISTORY).await?;
    let mut replay = Replay::default();
    while let Some(message) = timeout_at(deadline, stream.try_next())
        .await
        .with_context(|| replay.progress("timed out"))??
    {
        replay.push(message.responses.context("Empty header response")?)?;
        ensure!(
            replay.hashes.len() <= HISTORY as usize,
            "More than {HISTORY} historical headers"
        );
    }
    let lock = replay.historical()?;
    let block = client.block(lock.block_hash).await?;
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

type HeaderStream = BoxStream<'static, Result<BlockHeadersWithChainLocksResponse, Status>>;

trait HeaderSource {
    async fn tip(&mut self) -> Result<Chain>;
    async fn headers(&mut self, height: u32, count: u32) -> Result<HeaderStream, Status>;
    async fn block(&mut self, hash: BlockHash) -> Result<Block>;
}

impl HeaderSource for CoreClient<Channel> {
    async fn tip(&mut self) -> Result<Chain> {
        self.get_blockchain_status(GetBlockchainStatusRequest {})
            .await?
            .into_inner()
            .chain
            .context("Missing chain status")
    }
    async fn headers(&mut self, height: u32, count: u32) -> Result<HeaderStream, Status> {
        Ok(self
            .subscribe_to_block_headers_with_chain_locks(BlockHeadersWithChainLocksRequest {
                from_block: Some(HeaderStart::FromBlockHeight(height)),
                count,
            })
            .await?
            .into_inner()
            .boxed())
    }
    async fn block(&mut self, hash: BlockHash) -> Result<Block> {
        let reply = self
            .get_block(GetBlockRequest {
                block: Some(BlockQuery::Hash(hash.to_string())),
            })
            .await?
            .into_inner();
        Ok(deserialize(&reply.block)?)
    }
}

async fn wait_for_tip(
    client: &mut impl HeaderSource,
    height: u32,
    deadline: Instant,
) -> Result<()> {
    let mut failed_read = None;
    timeout_at(deadline, async {
        loop {
            match client.tip().await {
                Ok(chain) if chain.blocks_count >= height => return,
                Ok(_) => {}
                // A node that is catching up can also fail a read.
                Err(error) => failed_read = Some(error),
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .with_context(|| {
        let last = failed_read.map_or_else(String::new, |error| format!(": {error:#}"));
        format!("Stream node did not reach mined height {height}{last}")
    })
}

// Leave time to report what the stream delivered before the runner cancels the case.
fn stream_deadline(ctx: &CaseContext) -> Result<Instant> {
    let budget = ctx.timeout_budget()?;
    Ok(Instant::now() + (budget - Duration::from_secs(1).min(budget / 10)))
}

async fn live_headers(ctx: Arc<CaseContext>) -> Result<()> {
    let deadline = stream_deadline(&ctx)?;
    let mut client = core_client(&ctx.e2e().sdk, &ctx.e2e().config).await?;
    follow(&ctx, &mut client, deadline).await
}

fn transport_error(error: &Status) -> bool {
    matches!(
        error.code(),
        Code::Unavailable
            | Code::DeadlineExceeded
            | Code::Cancelled
            | Code::Internal
            | Code::Unknown
    )
}

async fn follow(
    ctx: &CaseContext,
    client: &mut impl HeaderSource,
    deadline: Instant,
) -> Result<()> {
    const MAX_RECONNECTS: usize = 10;
    ctx.step("new header")?;
    let initial = client.tip().await?;
    ensure!(
        initial.blocks_count >= HISTORY,
        "Need at least {HISTORY} blocks for replay"
    );
    let start = initial.blocks_count - HISTORY + 1;
    let mut replay = Replay::default();
    let mut verified_header = false;
    for attempt in 0..=MAX_RECONNECTS {
        // The start height is inclusive. Require the re-sent header to match before continuing.
        let height = start
            .checked_add(u32::try_from(replay.hashes.len().saturating_sub(1))?)
            .context("Header height overflow")?;
        replay.resume = replay.hashes.last().copied();
        if attempt > 0 {
            sleep(Duration::from_millis(500)).await;
        }
        let mut stream = match client.headers(height, 0).await {
            Ok(stream) => stream,
            Err(e) if transport_error(&e) && attempt < MAX_RECONNECTS => {
                tracing::warn!(%e, height, "Reopening header subscription");
                continue;
            }
            Err(e) => return Err(anyhow::Error::from(e).context(replay.progress("failed to open"))),
        };
        // Each subscription starts with its own snapshot. Never count that as a live lock.
        replay.post_replay_tip = None;
        loop {
            let event = match timeout_at(deadline, stream.try_next())
                .await
                .with_context(|| replay.progress("timed out"))?
            {
                Ok(Some(message)) => message.responses.context("Empty header response")?,
                Ok(None) => bail!("{}", replay.progress("ended")),
                Err(e) if transport_error(&e) && attempt < MAX_RECONNECTS => {
                    tracing::warn!(%e, "Header stream interrupted");
                    break;
                }
                Err(e) => return Err(anyhow::Error::from(e).context(replay.progress("failed"))),
            };

            replay.push(event)?;
            if replay.hashes.len() < HISTORY as usize || replay.resume.is_some() {
                continue;
            }
            match &replay.post_replay_tip {
                None => {
                    // A new subscription may replay more than ten headers. Measure its tip after replay.
                    let tip = client.tip().await?;
                    ensure!(
                        tip.blocks_count >= initial.blocks_count,
                        "Core tip regressed during replay"
                    );
                    ensure!(
                        replay.hashes.len() <= (tip.blocks_count - start + 1) as usize,
                        "Replay already extends past the reported tip at {}",
                        tip.blocks_count
                    );
                    replay.post_replay_tip = Some(tip);
                }
                Some(tip) if !verified_header => {
                    let Some(hash) = replay.successor(start, tip)? else {
                        continue;
                    };
                    let block = client.block(hash).await?;
                    verify_successor(&block, hash, tip.blocks_count)?;
                    verified_header = true;
                    ctx.step("live chain lock")?;
                }
                Some(_) => {}
            }
            if verified_header && replay.live_lock_matches(start)? {
                return Ok(());
            }
        }
    }
    bail!("Header stream exceeded {MAX_RECONNECTS} reconnects")
}

fn verify_successor(block: &Block, hash: BlockHash, height: u32) -> Result<()> {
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
        payload.height.checked_sub(1) == Some(height),
        "Block {hash} at {} does not follow height {height}",
        payload.height
    );
    Ok(())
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
    /// The block the payment was mined in.
    Historical(BlockHash),
}

#[derive(Debug, PartialEq, Eq)]
enum PaymentProof {
    InstantSend,
    Merkle,
}

async fn receive_payment(
    events: impl Stream<Item = Result<TransactionsWithProofsResponse>>,
    payment: &Transaction,
    mode: Delivery,
    deadline: Instant,
) -> Result<PaymentProof> {
    let id = payment.txid();
    let mut seen = false;
    futures::pin_mut!(events);
    while let Some(message) = timeout_at(deadline, events.try_next())
        .await
        .with_context(|| {
            format!("{mode:?} stream timed out waiting for payment {id} and proof (transaction seen: {seen})")
        })?
        .with_context(|| {
            format!("{mode:?} stream failed while waiting for payment {id} (transaction seen: {seen})")
        })?
    {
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
                        return Ok(PaymentProof::InstantSend);
                    }
                }
            }
            TxEvent::RawMerkleBlock(raw) => {
                let block: MerkleBlock = deserialize(&raw)?;
                let mut matches = Vec::new();
                block.extract_matches(&mut matches, &mut Vec::new())?;
                if seen && matches.contains(&id) {
                    if let Delivery::Historical(mined) = mode {
                        ensure!(
                            block.header.block_hash() == mined,
                            "Payment {id} was proved by block {}, not the mined block {mined}",
                            block.header.block_hash()
                        );
                    }
                    return Ok(PaymentProof::Merkle);
                }
            }
        }
    }
    bail!("{mode:?} stream ended without payment {id} followed by its proof (transaction seen: {seen})")
}

async fn transactions(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let deadline = stream_deadline(&ctx)?;
    let mut client = core_client(sdk, &ctx.e2e().config).await?;
    let address = fresh_address(&ctx)?;
    let filter = payment_filter(&address)?;
    let request = |height, count| TransactionsWithProofsRequest {
        bloom_filter: Some(filter.clone()),
        from_block: Some(TxStart::FromBlockHeight(height)),
        count,
        send_transaction_hashes: false,
    };

    ctx.step("live")?;
    let height = client.tip().await?.blocks_count;
    let live = client
        .subscribe_to_transactions_with_proofs(request(height, 0))
        .await?
        .into_inner()
        .map_err(Into::into);
    let tx = ctx.pay(&address, PAYMENT).await?;
    let proof = receive_payment(live, &tx, Delivery::Live, deadline).await?;
    println!("Live payment {} delivered with {proof:?} proof", tx.txid());

    ctx.step("historical")?;
    let id = tx.txid().to_string();
    let mined = wait::until(
        &format!("mined payment {id}"),
        // The case has one budget; mining does not get an allowance of its own.
        deadline.saturating_duration_since(Instant::now()),
        Duration::from_secs(1),
        || async {
            let placement = sdk
                .get_transaction_placement(&id, RequestSettings::default())
                .await?;
            Ok(placement.and_then(|t| Some((t.block_hash?, t)).filter(|(_, t)| t.height > 0)))
        },
    )
    .await?;
    let (block_hash, mined) = mined;
    ensure!(mined.transaction == tx, "Wrong mined transaction for {id}");
    // The SDK can read the mined height from a node ahead of this stream's node.
    wait_for_tip(&mut client, mined.height, deadline).await?;
    let history = client
        .subscribe_to_transactions_with_proofs(request(mined.height, 1))
        .await?
        .into_inner()
        .map_err(Into::into);
    receive_payment(history, &tx, Delivery::Historical(block_hash), deadline).await?;
    Ok(())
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
        .map(|entry| (entry.pro_tx_hash, entry.operator_public_key.to_vec()))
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
mod tests;
