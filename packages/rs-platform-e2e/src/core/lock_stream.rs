use super::{asset_lock::AssetLockKind, core_client};
use crate::wait;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use bip37_bloom_filter::{BloomFilter, BloomFilterData};
use dapi_grpc::core::v0::{
    core_client::CoreClient, transactions_with_proofs_request::FromBlock,
    transactions_with_proofs_response::Responses, BloomFilter as WireFilter,
    GetBlockchainStatusRequest, TransactionsWithProofsRequest, TransactionsWithProofsResponse,
};
use dapi_grpc::tonic::transport::Channel;
use dash_sdk::{
    platform::{fetch_current_no_parameters::FetchCurrent, types::epoch::Epoch},
    Sdk,
};
use dpp::{
    dashcore::{
        consensus::Decodable, InstantLock, MerkleBlock, OutPoint, PublicKey, Transaction, Txid,
    },
    identity::state_transition::asset_lock_proof::{
        chain::ChainAssetLockProof, InstantAssetLockProof,
    },
    prelude::AssetLockProof,
};
use futures::{
    stream::{self, BoxStream},
    Stream, StreamExt,
};
use std::{
    future::{ready, Future},
    time::Duration,
};
use tokio::time::timeout;

pub enum LockEvent {
    InstantLock(InstantLock),
    MerkleBlock(MerkleBlock),
    Other,
}

#[derive(Debug)]
pub struct TxStatus {
    pub height: u32,
    pub chain_locked: bool,
    pub instant_locked: bool,
}

#[async_trait]
pub trait ChainView: Send + Sync {
    async fn transaction_status(&self, txid: &Txid) -> Result<Option<TxStatus>>;
    async fn platform_core_chain_locked_height(&self) -> Result<u32>;
}

#[async_trait]
impl ChainView for Sdk {
    async fn transaction_status(&self, txid: &Txid) -> Result<Option<TxStatus>> {
        Ok(self
            .get_transaction(&txid.to_string())
            .await?
            .map(|t| TxStatus {
                height: t.height,
                chain_locked: t.is_chain_locked,
                instant_locked: t.is_instant_locked,
            }))
    }

    async fn platform_core_chain_locked_height(&self) -> Result<u32> {
        let (_, meta) = Epoch::fetch_current_with_metadata(self).await?;
        Ok(meta.core_chain_locked_height)
    }
}

pub fn subscription(
    txid: &Txid,
    faucet_public_key: &PublicKey,
    from_height: u32,
) -> TransactionsWithProofsRequest {
    let BloomFilterData {
        v_data,
        n_hash_funcs,
        n_tweak,
        n_flags,
    } = BloomFilter::builder(2, 0.001)
        .expect("two elements fit a BIP37 filter")
        .add_element(&txid.to_byte_array())
        .add_element(&faucet_public_key.to_bytes())
        .build()
        .into();
    TransactionsWithProofsRequest {
        bloom_filter: Some(WireFilter {
            v_data,
            n_hash_funcs,
            n_tweak,
            n_flags,
        }),
        from_block: Some(FromBlock::FromBlockHeight(from_height)),
        count: 0,
        send_transaction_hashes: true,
    }
}

pub(super) fn resume_once<T, S, F, Fut>(first: S, reopen: F) -> impl Stream<Item = Result<T>>
where
    S: Stream<Item = Result<T>>,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<S>>,
{
    // Only the first transport stream is recoverable. Decode after reconnecting
    // so malformed messages always reach the case as errors.
    let next = stream::once(async move {
        tracing::debug!("Resubscribing after asset lock stream closed");
        match reopen().await {
            Ok(stream) => stream.left_stream(),
            Err(e) => stream::iter([Err(e)]).right_stream(),
        }
    })
    .flatten();
    first
        .take_while(|item| {
            if let Err(error) = item {
                tracing::warn!(%error, "Asset lock stream interrupted");
            }
            ready(item.is_ok())
        })
        .chain(next)
}

pub(super) fn decode(message: Result<TransactionsWithProofsResponse>) -> Vec<Result<LockEvent>> {
    match message.map(|m| m.responses) {
        Err(e) => vec![Err(e)],
        Ok(Some(Responses::InstantSendLockMessages(batch))) => batch
            .messages
            .into_iter()
            .map(|bytes| {
                Ok(LockEvent::InstantLock(InstantLock::consensus_decode(
                    &mut bytes.as_slice(),
                )?))
            })
            .collect(),
        Ok(Some(Responses::RawMerkleBlock(bytes))) => {
            vec![MerkleBlock::consensus_decode(&mut bytes.as_slice())
                .map(LockEvent::MerkleBlock)
                .map_err(Into::into)]
        }
        _ => vec![Ok(LockEvent::Other)],
    }
}

pub(crate) async fn open(
    sdk: &Sdk,
    request: TransactionsWithProofsRequest,
) -> Result<BoxStream<'static, Result<TransactionsWithProofsResponse>>> {
    open_on(core_client(sdk).await?, request).await
}

async fn open_on(
    mut client: CoreClient<Channel>,
    request: TransactionsWithProofsRequest,
) -> Result<BoxStream<'static, Result<TransactionsWithProofsResponse>>> {
    Ok(client
        .subscribe_to_transactions_with_proofs(request)
        .await?
        .into_inner()
        .map(|r| r.map_err(Into::into))
        .boxed())
}

pub(super) async fn subscribe<'a>(
    sdk: &'a Sdk,
    txid: &Txid,
    key: &PublicKey,
) -> Result<BoxStream<'a, Result<LockEvent>>> {
    let mut client = core_client(sdk).await?;
    let height = client
        .get_blockchain_status(GetBlockchainStatusRequest {})
        .await?
        .into_inner()
        .chain
        .context("Missing blockchain status")?
        .blocks_count;
    let req = subscription(txid, key, height);
    let first = open_on(client.clone(), req.clone()).await?;
    Ok(resume_once(first, move || open_on(client, req))
        .flat_map(|item| stream::iter(decode(item)))
        .boxed())
}

pub struct LockLimits {
    pub instant: Duration,
    pub overall: Duration,
}

impl LockLimits {
    pub fn new(block_seconds: u32) -> Self {
        Self {
            instant: Duration::from_secs(60),
            overall: Duration::from_secs(120 + 3 * u64::from(block_seconds)),
        }
    }
}

pub async fn await_proof<S>(
    mut events: S,
    transaction: &Transaction,
    kind: AssetLockKind,
    chain: &dyn ChainView,
    limits: LockLimits,
) -> Result<AssetLockProof>
where
    S: Stream<Item = Result<LockEvent>> + Send + Unpin,
{
    let id = transaction.txid();
    let mut block = false;
    let mut instant = false;
    let limit = if kind == AssetLockKind::Instant {
        limits.instant.min(limits.overall)
    } else {
        limits.overall
    };
    let result = timeout(limit, async {
        while let Some(event) = events.next().await {
            match event? {
                LockEvent::InstantLock(lock) if lock.txid == id => {
                    instant = true;
                    if kind != AssetLockKind::Chain {
                        return Ok(AssetLockProof::Instant(InstantAssetLockProof {
                            instant_lock: lock,
                            transaction: transaction.clone(),
                            output_index: 0,
                        }));
                    }
                }
                LockEvent::MerkleBlock(m) => {
                    let mut ids = vec![];
                    m.extract_matches(&mut ids, &mut vec![])?;
                    if !ids.contains(&id) {
                        continue;
                    }
                    block = true;
                    if kind == AssetLockKind::Instant {
                        continue;
                    }
                    let height =
                        wait::until("Core ChainLock", limit, Duration::from_secs(1), || async {
                            Ok(chain
                                .transaction_status(&id)
                                .await?
                                .filter(|s| s.chain_locked && s.height > 0)
                                .map(|s| s.height))
                        })
                        .await?;
                    wait::until(
                        "Platform ChainLock",
                        limit,
                        Duration::from_secs(1),
                        || async {
                            Ok((chain.platform_core_chain_locked_height().await? >= height)
                                .then_some(()))
                        },
                    )
                    .await?;
                    return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                        core_chain_locked_height: height,
                        out_point: OutPoint::new(id, 0),
                    }));
                }
                _ => {}
            }
        }
        bail!("Transaction stream closed")
    })
    .await;
    let reason = match result {
        Ok(Ok(proof)) => return Ok(proof),
        Ok(Err(e)) => format!("{e:#}"),
        Err(_) => format!("timeout after {limit:?}"),
    };
    let view = timeout(Duration::from_secs(2), chain.transaction_status(&id)).await;
    bail!("{kind:?} proof for {id}: {reason}, block={block}, instant={instant}, Core view {view:?}")
}
