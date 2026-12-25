use crate::config::{E2eConfig, NetworkKind};
use anyhow::{Context, Result};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::dashcore::Network;
use rs_dapi_client::{Address, AddressList};

pub fn build_sdk(config: &E2eConfig) -> Result<Sdk> {
    let network = match config.network {
        NetworkKind::Regtest => Network::Regtest,
        NetworkKind::Devnet => Network::Devnet,
        NetworkKind::Testnet => Network::Testnet,
    };
    let addresses = config
        .dapi_addresses
        .iter()
        .map(|s| s.parse::<Address>())
        .collect::<Result<AddressList, _>>()?;
    let mut builder = if addresses.is_empty() && network == Network::Testnet {
        SdkBuilder::new_testnet()
    } else {
        let single = addresses.len() == 1;
        let builder = SdkBuilder::new(addresses).with_network(network);
        if single {
            builder.with_settings(RequestSettings {
                ban_failed_address: Some(false),
                ..Default::default()
            })
        } else {
            builder
        }
    };
    let rpc = config
        .core_rpc
        .as_ref()
        .context("Core RPC required for quorum keys")?;
    builder = builder.with_core(&rpc.host, rpc.port, &rpc.user, rpc.password.expose());
    Ok(builder.build()?)
}

pub(crate) fn live_address(sdk: &Sdk) -> Result<Address> {
    sdk.address_list()
        .get_live_addresses()
        .into_iter()
        .next()
        .context("No live DAPI address")
}
