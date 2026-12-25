use crate::{config::E2eConfig, sdk::first_live};
use anyhow::Result;
use dapi_grpc::{
    core::v0::core_client::CoreClient,
    tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint},
};
use dash_sdk::Sdk;
use std::time::Duration;

pub async fn core_client(sdk: &Sdk, config: &E2eConfig) -> Result<CoreClient<Channel>> {
    let pem = match &config.dapi_ca_cert {
        Some(path) => Some(tokio::fs::read(path).await?),
        None => None,
    };
    first_live(sdk.address_list().get_live_addresses(), |address| {
        let pem = &pem;
        async move {
            let mut endpoint = Endpoint::from(address.uri().clone())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(30));
            if address.uri().scheme_str() == Some("https") {
                let mut tls = ClientTlsConfig::new()
                    .assume_http2(true)
                    .with_webpki_roots()
                    .with_native_roots();
                if let Some(cert) = pem {
                    tls = tls.ca_certificate(Certificate::from_pem(cert));
                }
                endpoint = endpoint.tls_config(tls)?;
            }
            Ok(CoreClient::new(endpoint.connect().await?))
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::E2eConfig, sdk::build_sdk};
    use std::collections::HashMap;
    use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};

    #[tokio::test]
    async fn should_send_a_tls_client_hello_to_an_https_gateway() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let vars = HashMap::from([
            ("DASH_E2E_NETWORK", "testnet".to_owned()),
            (
                "DASH_E2E_DAPI_ADDRESSES",
                format!("https://{}", listener.local_addr().unwrap()),
            ),
            ("DASH_E2E_CORE_RPC_HOST", "127.0.0.1".into()),
            ("DASH_E2E_CORE_RPC_PORT", "1".into()),
            ("DASH_E2E_CORE_RPC_USER", "local".into()),
            ("DASH_E2E_CORE_RPC_PASSWORD", "test".into()),
        ]);
        let config = E2eConfig::from_lookup(&|key| vars.get(key).cloned()).unwrap();
        let sdk = build_sdk(&config).unwrap();
        let peer = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 6];
            socket.read_exact(&mut bytes).await.unwrap();
            // TLS handshake record, followed by a ClientHello.
            assert_eq!((bytes[0], bytes[5]), (22, 1));
        };
        timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(core_client(&sdk, &config), peer);
            assert!(result.is_err(), "the test peer never sends a certificate");
        })
        .await
        .unwrap();
    }
}
