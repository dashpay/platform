use crate::sdk::live_address;
use dash_sdk::Sdk;
use serde_json::{json, Value};
use std::time::Duration;
use thiserror::Error;
use tokio::task::spawn_blocking;

#[derive(Debug, Error)]
pub enum JsonRpcError {
    #[error("JSON-RPC {code}: {message}")]
    Response { code: i64, message: String },
    #[error(transparent)]
    Transport(#[from] anyhow::Error),
    #[error("Malformed JSON-RPC response")]
    InvalidResponse,
}

pub async fn json_rpc(sdk: &Sdk, method: &str, params: Value) -> Result<Value, JsonRpcError> {
    let address = live_address(sdk)?.uri().to_string();
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let value = spawn_blocking(move || -> anyhow::Result<Value> {
        let mut response = ureq::post(address)
            .config()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .header("content-type", "application/json")
            .send(&body)?;
        Ok(serde_json::from_slice(&response.body_mut().read_to_vec()?)?)
    })
    .await
    .map_err(anyhow::Error::from)??;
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
