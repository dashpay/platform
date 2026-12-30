use crate::config::{E2eConfig, QuorumSource};
use anyhow::{Context, Result};
use dash_sdk::{RequestSettings, Sdk, SdkBuilder};
use dpp::dashcore::Network;
use rs_dapi_client::{Address, AddressList};
use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
use std::{future::Future, num::NonZeroUsize};

pub fn build_sdk(config: &E2eConfig) -> Result<Sdk> {
    let network = config.network.core();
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
    if let Some(path) = &config.dapi_ca_cert {
        builder = builder
            .with_ca_certificate_file(path)
            .context("Loading DASH_E2E_DAPI_CA_CERT")?;
    }
    builder = match &config.quorum_source {
        QuorumSource::CoreRpc => {
            let rpc = config
                .core_rpc
                .as_ref()
                .context("Core RPC required for quorum keys")?;
            builder.with_core(&rpc.host, rpc.port, &rpc.user, rpc.password.expose())
        }
        QuorumSource::TrustedHttp { devnet_name, url } => {
            let cache = NonZeroUsize::new(100).unwrap();
            let provider = match url {
                Some(base) => {
                    TrustedHttpContextProvider::new_with_url(network, base.clone(), cache)?
                }
                None => TrustedHttpContextProvider::new(network, devnet_name.clone(), cache)?,
            };
            // A blocking refetch would keep a cancelled or expired run waiting.
            builder.with_context_provider(provider.with_refetch_if_not_found(false))
        }
    };
    Ok(builder.build()?)
}

// Only connect or perform a read here. A broadcast must never be replayed.
pub(crate) async fn first_live<T, F: Future<Output = Result<T>>>(
    addresses: Vec<Address>,
    mut connect: impl FnMut(Address) -> F,
) -> Result<T> {
    let mut last = None;
    for address in addresses {
        match connect(address.clone()).await {
            Ok(result) => return Ok(result),
            Err(err) => {
                let endpoint = address
                    .uri()
                    .authority()
                    .context("DAPI address has no host")?;
                tracing::warn!(%endpoint, "DAPI gateway attempt failed: {err:#}");
                last = Some(err.context(format!("DAPI gateway {endpoint}")));
            }
        }
    }
    Err(last.context("No live DAPI address")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    #[tokio::test]
    async fn should_retry_live_addresses_until_one_connects() {
        let addresses = (1..4)
            .map(|i| format!("http://127.0.0.1:{i}").parse().unwrap())
            .collect();
        let mut tried = Vec::new();
        first_live(addresses, |address| {
            tried.push(address.uri().port_u16().unwrap());
            ready((tried.len() == 2).then_some(()).context("offline"))
        })
        .await
        .unwrap();
        assert_eq!(tried, [1, 2]);
    }

    #[tokio::test]
    async fn should_name_the_failed_gateway_and_keep_the_cause() {
        let addresses = ["https://example.org:1443", "https://example.net:1443"]
            .into_iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let error = first_live(addresses, |_| {
            ready(None::<()>.context("connection refused"))
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("example.net:1443"));
        assert!(format!("{error:#}").contains("connection refused"));
    }

    #[test]
    fn should_leave_a_missing_quorum_key_to_the_asynchronous_fetch() {
        use dash_sdk::platform::ContextProvider;
        let vars = std::collections::HashMap::from([
            ("DASH_E2E_NETWORK", "testnet".to_owned()),
            ("DASH_E2E_QUORUMS_URL", "https://127.0.0.1:1".to_owned()),
        ]);
        let config = E2eConfig::from_lookup(&|key| vars.get(key).cloned()).unwrap();
        let provider = build_sdk(&config).unwrap().context_provider_arc();
        assert!(provider.fetch_quorum_public_key(6, [1; 32], 1).is_some());
    }
}
