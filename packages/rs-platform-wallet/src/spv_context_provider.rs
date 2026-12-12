//! SPV-based Context Provider.
//!
//! Thin quorum source resolving Platform proof quorum public keys live from
//! [`SpvRuntime::get_quorum_public_key`]. Bridges the sync [`ContextProvider`]
//! trait to the async runtime lookup via [`tokio::task::block_in_place`] on
//! the ambient multi-threaded Tokio runtime.

use std::fmt::Write;
use std::future::Future;
use std::sync::Arc;

use dash_context_provider::{
    is_platform_quorum_type, platform_activation_height, ContextProvider, ContextProviderError,
};
use dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dashcore::Network;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
use dpp::version::PlatformVersion;
use tokio::runtime::{Handle, RuntimeFlavor};

use crate::spv::SpvRuntime;

fn hex_prefix(bytes: &[u8; 32]) -> String {
    bytes[..8].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Context provider backed by an SPV client's synced masternode data.
pub struct SpvQuorumSource {
    spv: Arc<SpvRuntime>,
    network: Network,
}

impl SpvQuorumSource {
    /// Create a new SPV quorum source for `network`.
    pub(crate) fn new(spv: Arc<SpvRuntime>, network: Network) -> Self {
        Self { spv, network }
    }

    fn block_on_runtime<F, T>(&self, future: F) -> Result<T, ContextProviderError>
    where
        F: Future<Output = T>,
    {
        // Local-process errors report `QuorumSourceUnavailable` so the SDK does
        // not ban a node for them.
        let handle = Handle::try_current().map_err(|_| {
            ContextProviderError::QuorumSourceUnavailable(
                "SPV context provider called outside a Tokio runtime".to_string(),
            )
        })?;
        if handle.runtime_flavor() == RuntimeFlavor::CurrentThread {
            return Err(ContextProviderError::QuorumSourceUnavailable(
                "SPV context provider requires a multi-threaded Tokio runtime".to_string(),
            ));
        }
        Ok(tokio::task::block_in_place(|| handle.block_on(future)))
    }

    /// Query dash-spv's readiness snapshot.
    pub fn is_ready(&self) -> Result<bool, ContextProviderError> {
        self.block_on_runtime(self.spv.is_ready())
    }
}

impl ContextProvider for SpvQuorumSource {
    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        // Pin to the network's Platform quorum type so a lower-threshold quorum
        // cannot vouch for forged Platform state.
        if !is_platform_quorum_type(self.network, quorum_type) {
            let platform_type = self.network.platform_type();
            return Err(ContextProviderError::InvalidQuorum(format!(
                "quorum type {quorum_type} is not the Platform quorum for {:?} \
                 (expected {platform_type:?})",
                self.network
            )));
        }

        let result = self
            .block_on_runtime(self.spv.get_quorum_public_key(
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
            ))?
            .map_err(|e| {
                if self.spv.is_running() {
                    e.quorum_lookup_context_error()
                } else {
                    ContextProviderError::QuorumSourceUnavailable(e.to_string())
                }
            });

        match &result {
            Ok(_) => tracing::debug!(
                quorum_type,
                height = core_chain_locked_height,
                quorum_hash = %hex_prefix(&quorum_hash),
                "SPV context provider served quorum public key",
            ),
            Err(e) => tracing::debug!(
                quorum_type,
                height = core_chain_locked_height,
                quorum_hash = %hex_prefix(&quorum_hash),
                error = %e,
                "SPV context provider quorum lookup missed",
            ),
        }

        result
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(platform_activation_height(self.network))
    }

    fn network(&self) -> Option<Network> {
        Some(self.network)
    }

    fn get_data_contract(
        &self,
        _data_contract_id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(None)
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_context_provider::{ContextProvider, ContextProviderError};
    use dashcore::sml::llmq_type::network::NetworkLLMQExt;
    use dashcore::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use super::SpvQuorumSource;
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::wallet::platform_wallet::PlatformWalletInfo;

    const NETWORK: Network = Network::Testnet;

    fn unstarted_source() -> SpvQuorumSource {
        let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
            NETWORK,
        )));
        let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));
        SpvQuorumSource::new(Arc::new(runtime), NETWORK)
    }

    fn platform_quorum_type() -> u32 {
        u32::from(u8::from(NETWORK.platform_type()))
    }

    #[test]
    fn should_refuse_a_lookup_outside_a_tokio_runtime() {
        let error = unstarted_source().is_ready().unwrap_err();
        assert!(
            matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("outside a Tokio runtime")),
            "{error}"
        );
    }

    #[test]
    fn should_refuse_a_lookup_on_a_current_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime");
        let source = unstarted_source();
        let error = runtime.block_on(async { source.is_ready() }).unwrap_err();
        assert!(
            matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("multi-threaded Tokio runtime")),
            "{error}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reach_the_spv_runtime_from_a_multi_thread_runtime() {
        let source = unstarted_source();
        assert!(!source.is_ready().expect("readiness"));
        let error = source
            .get_quorum_public_key(platform_quorum_type(), [7; 32], 1)
            .unwrap_err();
        assert!(
            matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("not started")),
            "{error}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reject_a_quorum_type_other_than_the_platform_one() {
        let other_type = platform_quorum_type() + 1;
        let error = unstarted_source()
            .get_quorum_public_key(other_type, [7; 32], 1)
            .unwrap_err();
        assert!(
            matches!(error, ContextProviderError::InvalidQuorum(ref message)
                if message.contains("not the Platform quorum")),
            "{error}"
        );
    }
}
