use crate::sdk::live_address;
use anyhow::Result;
use dapi_grpc::{
    core::v0::core_client::CoreClient,
    tonic::transport::{Channel, Endpoint},
};
use dash_sdk::Sdk;
use std::time::Duration;

pub async fn core_client(sdk: &Sdk) -> Result<CoreClient<Channel>> {
    let address = live_address(sdk)?;
    let endpoint = Endpoint::from(address.uri().clone())
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(30));
    Ok(CoreClient::new(endpoint.connect().await?))
}
