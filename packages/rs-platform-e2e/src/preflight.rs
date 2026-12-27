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
use rs_dapi_client::Address;
use std::future::Future;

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

// The first gateway whose answer has what preflight reads.
async fn first_complete<F: Future<Output = Result<Option<EvoNodeStatus>>>>(
    addresses: Vec<Address>,
    mut fetch: impl FnMut(Address) -> F,
) -> Result<EvoNodeStatus> {
    first_live(addresses, |address| {
        let status = fetch(address);
        async move {
            let status = status.await?.context("Missing node status")?;
            // DAPI still answers when its Drive backend is down, with these empty.
            ensure!(status.version.software.is_some(), "No software versions");
            ensure!(
                status
                    .version
                    .protocol
                    .as_ref()
                    .is_some_and(|p| p.drive.is_some()),
                "No Drive protocol versions"
            );
            Ok(status)
        }
    })
    .await
}

pub async fn preflight(sdk: &Sdk, config: &E2eConfig) -> Result<NetworkFacts> {
    let status = first_complete(sdk.address_list().get_live_addresses(), |address| async {
        let scoped = sdk.scoped_to_address(address.clone());
        Ok(EvoNodeStatus::fetch_unproved(&scoped, EvoNode::new(address)).await?)
    })
    .await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn should_move_past_a_gateway_whose_drive_does_not_answer() {
        let addresses = [1, 2]
            .map(|port| format!("http://127.0.0.1:{port}").parse().unwrap())
            .to_vec();
        let status = first_complete(addresses, |address| async move {
            // DAPI answers with empty Drive fields when its backend is down.
            let mut status = EvoNodeStatus::default();
            status.version.software = Some(Default::default());
            if address.uri().port_u16() == Some(2) {
                status.version.protocol = Some(dash_sdk::query_types::evonode_status::Protocol {
                    drive: Some(Default::default()),
                    ..Default::default()
                });
            }
            Ok(Some(status))
        })
        .await
        .unwrap();
        assert!(status.version.protocol.is_some());
    }
}
