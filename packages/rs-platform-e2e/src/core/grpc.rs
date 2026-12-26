use crate::{config::E2eConfig, sdk::first_live};
use anyhow::Result;
use dapi_grpc::{
    core::v0::{core_client::CoreClient, GetBlockchainStatusRequest},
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
            let mut client = CoreClient::new(endpoint.connect().await?);
            // A gateway can accept the connection while its Core backend is down.
            client
                .get_blockchain_status(GetBlockchainStatusRequest {})
                .await?;
            Ok(client)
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

    // A gRPC server that answers every call with the given status.
    async fn gateway(status: &'static str) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut connection = h2::server::handshake(socket).await.unwrap();
                    while let Some(Ok((_, mut respond))) = connection.accept().await {
                        let headers =
                            http::Response::builder().header("content-type", "application/grpc");
                        if status == "0" {
                            let response = headers.body(()).unwrap();
                            let mut stream = respond.send_response(response, false).unwrap();
                            // An empty message, then an OK trailer.
                            stream.send_data(vec![0; 5].into(), false).unwrap();
                            let mut trailers = http::HeaderMap::new();
                            trailers.insert("grpc-status", "0".parse().unwrap());
                            stream.send_trailers(trailers).unwrap();
                        } else {
                            let response = headers.header("grpc-status", status).body(()).unwrap();
                            respond.send_response(response, true).unwrap();
                        }
                    }
                });
            }
        });
        address
    }

    async fn client_for(address: String) -> Result<CoreClient<Channel>> {
        let vars = HashMap::from([
            ("DASH_E2E_NETWORK", "testnet".to_owned()),
            ("DASH_E2E_DAPI_ADDRESSES", address),
        ]);
        let config = E2eConfig::from_lookup(&|key| vars.get(key).cloned()).unwrap();
        let sdk = build_sdk(&config).unwrap();
        timeout(Duration::from_secs(10), core_client(&sdk, &config))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn should_refuse_a_gateway_whose_core_does_not_answer() {
        client_for(format!("http://{}", gateway("0").await))
            .await
            .unwrap();
        let error = client_for(format!("http://{}", gateway("14").await))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("unavailable"), "{error:#}");
    }

    #[tokio::test]
    async fn should_send_a_tls_client_hello_to_an_ipv6_literal() {
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let address = format!("https://{}", listener.local_addr().unwrap());
        let peer = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 6];
            socket.read_exact(&mut bytes).await.unwrap();
            assert_eq!((bytes[0], bytes[5]), (22, 1));
        };
        timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(client_for(address), peer);
            assert!(result.is_err(), "the test peer never sends a certificate");
        })
        .await
        .unwrap();
    }
}
