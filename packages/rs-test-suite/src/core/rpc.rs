use crate::config::CoreRpcConfig;
use anyhow::Result;
use dpp::dashcore_rpc::{Auth, Client};
use tokio::task::spawn_blocking;

pub async fn with_core<T: Send + 'static>(
    config: &CoreRpcConfig,
    call: impl FnOnce(Client) -> Result<T> + Send + 'static,
) -> Result<T> {
    let url = format!("http://{}:{}", config.host, config.port);
    let auth = Auth::UserPass(config.user.clone(), config.password.expose().clone());
    spawn_blocking(move || call(Client::new(&url, auth)?)).await?
}
