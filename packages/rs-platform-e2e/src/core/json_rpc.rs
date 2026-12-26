use crate::{context::E2eContext, sdk::first_live};
use rs_dapi_client::Address;
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use thiserror::Error;
use tokio::task::spawn_blocking;
use ureq::tls::{parse_pem, Certificate, PemItem, RootCerts, TlsConfig};
use webpki_root_certs::TLS_SERVER_ROOT_CERTS;

#[derive(Debug, Error)]
pub enum JsonRpcError {
    #[error("JSON-RPC {code}: {message}")]
    Response { code: i64, message: String },
    #[error("{0:#}")]
    Transport(#[from] anyhow::Error),
    #[error("Malformed JSON-RPC response")]
    InvalidResponse,
}

fn gateway_roots(pem: &[u8]) -> anyhow::Result<Vec<Certificate<'static>>> {
    let mut roots = Vec::new();
    for item in parse_pem(pem) {
        if let PemItem::Certificate(cert) = item? {
            roots.push(cert);
        }
    }
    anyhow::ensure!(
        !roots.is_empty(),
        "No certificates in DASH_E2E_DAPI_CA_CERT"
    );
    // ureq replaces its WebPKI roots when given an explicit list.
    roots.extend(
        TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|cert| Certificate::from_der(cert.as_ref())),
    );
    Ok(roots)
}

pub async fn json_rpc(
    ctx: &E2eContext,
    method: &str,
    params: Value,
) -> Result<Value, JsonRpcError> {
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let addresses = ctx.sdk.address_list().get_live_addresses();
    call_gateways(addresses, ctx.config.dapi_ca_cert.clone(), body).await
}

async fn call_gateways(
    addresses: Vec<Address>,
    ca_cert: Option<PathBuf>,
    body: String,
) -> Result<Value, JsonRpcError> {
    first_live(addresses, |address| {
        let ca = ca_cert.clone();
        let body = body.clone();
        async move {
            spawn_blocking(move || -> anyhow::Result<_> {
                let mut config = ureq::Agent::config_builder()
                    .timeout_connect(Some(Duration::from_secs(5)))
                    .timeout_global(Some(Duration::from_secs(30)));
                if let Some(path) = ca {
                    let certs = gateway_roots(&std::fs::read(path)?)?;
                    config = config.tls_config(
                        TlsConfig::builder()
                            .root_certs(RootCerts::from(certs))
                            .build(),
                    );
                }
                let mut response = config
                    .build()
                    .new_agent()
                    .post(address.uri().to_string())
                    .header("content-type", "application/json")
                    .send(&body)?;
                // An error object is the node's answer. Anything else that does
                // not parse came from the wrong service.
                match parse_response(&response.body_mut().read_to_vec()?) {
                    Err(JsonRpcError::InvalidResponse) => {
                        anyhow::bail!("Malformed JSON-RPC response")
                    }
                    answer => Ok(answer),
                }
            })
            .await?
        }
    })
    .await?
}

fn parse_response(bytes: &[u8]) -> Result<Value, JsonRpcError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| JsonRpcError::InvalidResponse)?;
    if value["id"] != 1 {
        return Err(JsonRpcError::InvalidResponse);
    }
    if let Some(err) = value.get("error").filter(|e| !e.is_null()) {
        return Err(JsonRpcError::Response {
            code: err["code"].as_i64().ok_or(JsonRpcError::InvalidResponse)?,
            message: err["message"]
                .as_str()
                .ok_or(JsonRpcError::InvalidResponse)?
                .to_owned(),
        });
    }
    value
        .get("result")
        .cloned()
        .ok_or(JsonRpcError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_return_the_result_of_a_matching_response() {
        let body = br#"{"jsonrpc":"2.0","id":1,"result":{"height":7}}"#;
        assert_eq!(parse_response(body).unwrap()["height"], 7);
    }

    #[test]
    fn should_report_the_code_and_message_of_an_error_object() {
        let body = br#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad"}}"#;
        assert!(matches!(
            parse_response(body),
            Err(JsonRpcError::Response { code: -32602, message }) if message == "bad"
        ));
    }

    #[test]
    fn should_refuse_a_response_of_the_wrong_shape() {
        for body in [
            &br#"{"jsonrpc":"2.0","id":2,"result":1}"#[..],
            br#"{"jsonrpc":"2.0","id":1}"#,
            br#"{"jsonrpc":"2.0","id":1,"error":{"code":"x","message":"bad"}}"#,
            b"<html>bad gateway</html>",
        ] {
            assert!(
                matches!(parse_response(body), Err(JsonRpcError::InvalidResponse)),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn should_include_all_gateway_certificates_and_public_roots() {
        let bundle = b"-----BEGIN CERTIFICATE-----
AQID
-----END CERTIFICATE-----
-----BEGIN CERTIFICATE-----
BAUG
-----END CERTIFICATE-----";
        let roots = gateway_roots(bundle).unwrap();
        assert!(roots.iter().any(|c| c.der() == [1, 2, 3]));
        assert!(roots.iter().any(|c| c.der() == [4, 5, 6]));
        assert_eq!(roots.len(), TLS_SERVER_ROOT_CERTS.len() + 2);
        assert!(gateway_roots(b"no certificates").is_err());
    }

    async fn web_server(body: &'static str) -> Address {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        address.parse().unwrap()
    }

    #[tokio::test]
    async fn should_move_past_a_gateway_that_answers_something_else() {
        let good = r#"{"jsonrpc":"2.0","id":1,"result":7}"#;
        for bad in [
            "<html>proxy</html>",
            r#"{"jsonrpc":"2.0","id":9,"result":1}"#,
        ] {
            let addresses = vec![web_server(bad).await, web_server(good).await];
            let value = call_gateways(addresses, None, "{}".into()).await.unwrap();
            assert_eq!(value, 7);
        }
    }
}
