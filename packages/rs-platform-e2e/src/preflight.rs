use crate::{config::E2eConfig, context::NetworkFacts, sdk::first_live};
use anyhow::{ensure, Context, Result};
use dash_sdk::{
    platform::{
        fetch_current_no_parameters::FetchCurrent,
        types::{epoch::Epoch, evonode::EvoNode},
        FetchUnproved,
    },
    query_types::evonode_status::EvoNodeStatus,
    Sdk,
};
use dpp::version::PlatformVersion;

pub(crate) async fn node_status(sdk: &Sdk) -> Result<EvoNodeStatus> {
    first_live(
        sdk.address_list().get_live_addresses(),
        |address| async move {
            let scoped = sdk.scoped_to_address(address.clone());
            Ok(EvoNodeStatus::fetch_unproved(&scoped, EvoNode::new(address)).await?)
        },
    )
    .await?
    .context("Missing node status")
}

pub async fn preflight(sdk: &Sdk, config: &E2eConfig) -> Result<NetworkFacts> {
    let status = node_status(sdk).await?;
    let software = status.version.software.context("No software versions")?;
    let drive = status
        .version
        .protocol
        .and_then(|p| p.drive)
        .context("No Drive protocol versions")?;
    ensure!(sdk.prove(), "Proof verification disabled");
    Epoch::fetch_current(sdk)
        .await
        .context("Verifying current epoch")?;
    let protocol_version = sdk
        .protocol_version_info()
        .verified_version
        .context("No verified protocol version")?;
    let latest = PlatformVersion::latest().protocol_version;
    let core_block_seconds = config.core_block_seconds;
    println!(
        "DAPI {} Drive {} Tenderdash {} protocol {protocol_version} next {} SDK latest {latest} Core block interval {core_block_seconds}s",
        software.dapi,
        software.drive.as_deref().unwrap_or("unknown"),
        software.tenderdash.as_deref().unwrap_or("unknown"),
        drive.next_epoch
    );
    ensure!(
        protocol_version <= latest,
        "Network protocol {protocol_version} is newer than client {latest}"
    );
    if protocol_version < latest {
        eprintln!("Warning: network protocol {protocol_version} is older than client {latest}");
    }
    Ok(NetworkFacts {
        protocol_version,
        core_block_seconds,
    })
}
