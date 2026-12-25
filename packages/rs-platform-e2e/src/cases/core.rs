use crate::{
    case,
    context::CaseContext,
    core::{core_client, json_rpc, rpc::with_core, JsonRpcError},
    runner::{Case, Funding, Requirement},
};
use anyhow::{ensure, Context, Result};
use dapi_grpc::{
    core::v0::{
        get_block_request::Block as BlockQuery,
        get_blockchain_status_response::{Chain, Status},
        get_masternode_status_response::Status as MasternodeStatus,
        GetBlockRequest, GetBlockchainStatusRequest, GetBlockchainStatusResponse,
        GetMasternodeStatusRequest, GetTransactionRequest,
    },
    tonic::Code,
};
use dash_sdk::{RequestSettings, Sdk};
use dpp::{
    dashcore::{consensus::deserialize, Address, Block, BlockHash, PrivateKey},
    dashcore_rpc::RpcApi,
};
use rs_dapi_client::{transport::TransportError, DapiClientError, DapiRequestExecutor, IntoInner};
use serde_json::json;
use std::{future::Future, sync::Arc};

const PAYMENT: u64 = 10_000;

pub fn cases() -> Vec<Case> {
    vec![
        Case {
            requires: &[Requirement::Faucet],
            funding: &[Funding::Payment(PAYMENT)],
            ..case!(
                "core::should_broadcast_a_transaction",
                Full,
                ["broadcastTransaction#1"],
                broadcast
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            funding: &[Funding::Payment(PAYMENT)],
            ..case!(
                "core::should_return_a_broadcast_transaction_by_id",
                Full,
                ["getTransaction#1"],
                transaction
            )
        },
        case!(
            "core::should_return_blockchain_status",
            Smoke,
            ["getBlockchainStatus#1"],
            status
        ),
        case!(
            "core::should_return_a_block_by_hash",
            Full,
            ["getBlock#1"],
            by_hash
        ),
        case!(
            "core::should_return_a_block_by_height",
            Smoke,
            ["getBlock#2"],
            by_height
        ),
        case!(
            "core::should_refuse_a_block_at_an_unknown_height",
            Full,
            ["getBlock#3"],
            unknown_height
        ),
        case!(
            "core::should_report_no_block_for_an_unknown_hash",
            Full,
            ["getBlock#4"],
            unknown_hash
        ),
        case!(
            "core::should_return_a_block_hash_by_height",
            Full,
            ["getBlockHash#1"],
            block_hash
        ),
        case!(
            "core::should_refuse_a_block_hash_for_a_height_out_of_range",
            Full,
            ["getBlockHash#2"],
            invalid_hash_height
        ),
        case!(
            "core::should_return_masternode_status",
            Full,
            ["getMasternodeStatus#1"],
            masternode
        ),
        case!(
            "core::should_report_no_transaction_for_an_unknown_id",
            Full,
            ["getTransaction#2"],
            unknown_transaction
        ),
    ]
}

async fn blockchain(sdk: &Sdk) -> Result<GetBlockchainStatusResponse> {
    Ok(sdk
        .execute(GetBlockchainStatusRequest {}, RequestSettings::default())
        .await
        .into_inner()?)
}

async fn chain(sdk: &Sdk) -> Result<Chain> {
    blockchain(sdk)
        .await?
        .chain
        .context("Missing Core chain status")
}

async fn status(ctx: Arc<CaseContext>) -> Result<()> {
    let response = blockchain(&ctx.e2e().sdk).await?;
    response.version.context("Missing Core version")?;
    response.time.context("Missing Core time")?;
    Status::try_from(response.status)?;
    let chain = response.chain.context("Missing chain")?;
    ensure!(
        chain.best_block_hash.len() == 32 && !chain.chain_work.is_empty(),
        "Missing chain hash or work"
    );
    ensure!(
        response.sync_progress.is_finite()
            && chain.sync_progress.is_finite()
            && chain.difficulty.is_finite(),
        "Invalid blockchain status"
    );
    let fee = response
        .network
        .and_then(|n| n.fee)
        .context("Missing network fees")?;
    ensure!(
        fee.relay.is_finite() && fee.incremental.is_finite(),
        "Invalid relay fees"
    );
    Ok(())
}

async fn by_hash(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let expected = BlockHash::from_slice(&chain(sdk).await?.best_block_hash)?;
    let block = wait_for_block(&ctx, || async {
        Ok(sdk
            .get_block_by_hash(&expected, RequestSettings::default())
            .await?)
    })
    .await?;
    ensure!(block.block_hash() == expected, "Wrong block for {expected}");
    Ok(())
}

// Wait for the node serving the block to catch up with the one that reported it.
async fn wait_for_block<F, Fut>(ctx: &CaseContext, mut fetch: F) -> Result<Block>
where
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = Result<Option<Block>>> + Send,
{
    ctx.eventually("best block by hash", || {
        let answer = fetch();
        async {
            Ok(match answer.await {
                Ok(None) => None,
                found => Some(found),
            })
        }
    })
    .await??
    .context("Missing block")
}

async fn by_height(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let tip = chain(sdk).await?;
    let req = GetBlockRequest {
        block: Some(BlockQuery::Height(tip.blocks_count)),
    };
    let response = ctx
        .eventually("best block by height", || async {
            Ok(Some(
                sdk.execute(req.clone(), RequestSettings::default())
                    .await
                    .into_inner()?,
            ))
        })
        .await?;
    let block: Block = deserialize(&response.block)?;
    ensure!(
        block.block_hash() == BlockHash::from_slice(&tip.best_block_hash)?,
        "Unexpected block at height {}",
        tip.blocks_count
    );
    ensure!(block.check_merkle_root(), "Invalid Merkle root");
    ensure!(
        block.txdata.first().is_some_and(|tx| tx.is_coin_base()),
        "First transaction is not a coinbase"
    );
    Ok(())
}

fn expect_status(error: DapiClientError, code: Code, message: &str) -> Result<()> {
    let DapiClientError::Transport(TransportError::Grpc(status)) = error else {
        return Err(error.into());
    };
    ensure!(
        status.code() == code && status.message() == message,
        "Expected {code} {message}, got {status}"
    );
    Ok(())
}

async fn unknown_height(ctx: Arc<CaseContext>) -> Result<()> {
    let req = GetBlockRequest {
        block: Some(BlockQuery::Height(1_000_000_000)),
    };
    let err = ctx
        .e2e()
        .sdk
        .execute(req, RequestSettings::default())
        .await
        .into_inner()
        .err()
        .context("Unexpected block at unknown height")?;
    expect_status(err, Code::InvalidArgument, "Block height out of range")
}

async fn unknown_hash(ctx: Arc<CaseContext>) -> Result<()> {
    let req = GetBlockRequest {
        block: Some(BlockQuery::Hash("00".repeat(32))),
    };
    let err = ctx
        .e2e()
        .sdk
        .execute(req, RequestSettings::default())
        .await
        .into_inner()
        .err()
        .context("Unexpected block for unknown hash")?;
    expect_status(err, Code::NotFound, "Block not found")
}

async fn block_hash(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let height = chain(sdk).await?.blocks_count.saturating_sub(10);
    let hash = json_rpc(ctx.e2e(), "getBlockHash", json!({"height":height})).await?;
    let hash = hash
        .as_str()
        .context("Expected a block hash string")?
        .parse::<BlockHash>()?;
    if let Some(config) = &ctx.e2e().config.core_rpc {
        let expected = with_core(config, move |client| Ok(client.get_block_hash(height)?)).await?;
        ensure!(
            hash == expected,
            "DAPI and Core disagree at height {height}"
        );
    }
    Ok(())
}

async fn invalid_hash_height(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let height = chain(sdk).await?.blocks_count.saturating_mul(2).max(1);
    let result = json_rpc(ctx.e2e(), "getBlockHash", json!({"height":height})).await;
    ensure!(
        matches!(
            &result,
            Err(JsonRpcError::Response { code: -32602, message })
                if message.contains("Block height out of range")
        ),
        "Unexpected getBlockHash response {result:?}"
    );
    Ok(())
}

async fn masternode(ctx: Arc<CaseContext>) -> Result<()> {
    let result = core_client(&ctx.e2e().sdk, &ctx.e2e().config)
        .await?
        .get_masternode_status(GetMasternodeStatusRequest {})
        .await?
        .into_inner();
    let status = MasternodeStatus::try_from(result.status)?;
    ensure!(
        result.pro_tx_hash.len() == 32
            || (status != MasternodeStatus::Ready && result.pro_tx_hash.is_empty()),
        "Invalid ProTx hash"
    );
    ensure!(
        (0.0..=1.0).contains(&result.sync_progress),
        "Invalid sync progress"
    );
    Ok(())
}

pub(super) fn fresh_address(ctx: &CaseContext) -> Result<Address> {
    let network = ctx.e2e().config.network.core();
    let key = PrivateKey::from_byte_array(&rand::random(), network)?;
    Ok(Address::p2pkh(&key.public_key(), network))
}

async fn broadcast(ctx: Arc<CaseContext>) -> Result<()> {
    let (_, evidence) = ctx
        .pay_with_evidence(&fresh_address(&ctx)?, PAYMENT)
        .await?;
    evidence.require_reply()
}

async fn transaction(ctx: Arc<CaseContext>) -> Result<()> {
    let sent = ctx.pay(&fresh_address(&ctx)?, PAYMENT).await?;
    let id = sent.txid().to_string();
    let fetched = ctx
        .eventually("broadcast transaction", || async {
            Ok(ctx.e2e().sdk.get_transaction(&id).await?)
        })
        .await?;
    ensure!(fetched.transaction == sent, "Wrong transaction for {id}");
    Ok(())
}

async fn unknown_transaction(ctx: Arc<CaseContext>) -> Result<()> {
    let req = GetTransactionRequest {
        id: "00".repeat(32),
    };
    let err = ctx
        .e2e()
        .sdk
        .execute(req, RequestSettings::default())
        .await
        .into_inner()
        .err()
        .context("Unexpected transaction for unknown ID")?;
    expect_status(err, Code::NotFound, "Transaction not found")
}

#[cfg(test)]
mod tests {
    use dashcore::{constants::genesis_block, network::constants::NetworkExt, Network};

    #[test]
    fn should_hash_the_regtest_genesis_block_as_core_does() {
        let network = Network::Regtest;
        assert_eq!(
            genesis_block(network).block_hash(),
            network.known_genesis_block_hash()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_retry_past_a_block_that_cannot_be_read() {
        let case = super::cases().remove(0);
        let ctx = crate::context::CaseContext::new(
            crate::context::offline(16),
            case,
            &Default::default(),
        );
        let mut attempts = 0;
        let error = super::wait_for_block(&ctx, || {
            attempts += 1;
            let answer = if attempts == 1 {
                Err(anyhow::anyhow!("undecodable block"))
            } else {
                Ok(Some(genesis_block(Network::Regtest)))
            };
            std::future::ready(answer)
        })
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("undecodable block"),
            "{error:#}"
        );
    }
}
