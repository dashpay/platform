use crate::{case, context::CaseContext, preflight::node_status, runner::Case};
use anyhow::{ensure, Context, Result};
use dash_sdk::{
    platform::{types::epoch::Epoch, FetchMany},
    query_types::{ExtendedEpochInfos, MasternodeProtocolVote, ProtocolVersionUpgrades},
};
use dpp::{
    block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters, dashcore::ProTxHash,
    version::ProtocolVersionVoteCount,
};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "platform::should_return_node_status",
            Smoke,
            ["getStatus#1"],
            status
        ),
        case!(
            "platform::should_return_the_genesis_epoch",
            Smoke,
            ["Epoch#1"],
            genesis
        ),
        case!(
            "platform::should_return_the_protocol_version_upgrade_state",
            Smoke,
            ["ProtocolVersion#1"],
            upgrade
        ),
        case!(
            "platform::should_return_the_protocol_version_upgrade_vote_status",
            Full,
            ["ProtocolVersion#2"],
            votes
        ),
    ]
}

async fn status(ctx: Arc<CaseContext>) -> Result<()> {
    let version = node_status(&ctx.e2e().sdk).await?.version;
    let software = version.software.context("Missing software versions")?;
    ensure!(
        software.drive.is_some_and(|s| !s.is_empty())
            && software.tenderdash.is_some_and(|s| !s.is_empty()),
        "Missing Drive or Tenderdash version"
    );
    let protocol = version
        .protocol
        .and_then(|p| p.drive)
        .context("Missing Drive protocol")?;
    ensure!(
        protocol.current > 0 && protocol.next_epoch > 0 && protocol.latest > 0,
        "Invalid protocol versions {protocol:?}"
    );
    Ok(())
}

async fn genesis(ctx: Arc<CaseContext>) -> Result<()> {
    let epochs: ExtendedEpochInfos = Epoch::fetch_many_with_limit(&ctx.e2e().sdk, 0u16, 1).await?;
    ensure!(epochs.len() == 1, "Expected one genesis epoch");
    let epoch = epochs
        .get(&0)
        .and_then(Option::as_ref)
        .context("Missing epoch 0")?;
    ensure!(
        epoch.index() == 0 && epoch.first_block_height() == 1,
        "Unexpected genesis epoch {epoch:?}"
    );
    Ok(())
}

async fn upgrade(ctx: Arc<CaseContext>) -> Result<()> {
    let votes: ProtocolVersionUpgrades =
        ProtocolVersionVoteCount::fetch_many(&ctx.e2e().sdk, ()).await?;
    tracing::info!(entries = votes.len(), "Verified upgrade state");
    Ok(())
}

async fn votes(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let first = MasternodeProtocolVote::fetch_many_with_limit(sdk, None::<ProTxHash>, 1).await?;
    ensure!(first.len() <= 1, "Vote limit exceeded");
    if let Some(bytes) = node_status(sdk).await?.node.pro_tx_hash {
        let hash = ProTxHash::from_slice(&bytes)?;
        let votes = MasternodeProtocolVote::fetch_many_with_limit(sdk, hash, 1).await?;
        ensure!(votes.len() <= 1, "Vote limit exceeded at node hash");
    }
    Ok(())
}
