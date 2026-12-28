//! SPV-based Context Provider

use std::future::Future;
use std::sync::Arc;

use dash_context_provider::ContextProviderError;
use dash_context_provider::{is_platform_quorum_type, platform_activation_height};
use dash_context_provider::{ContextProvider, SpvReadiness};
use dash_spv::error::MasternodeListResult;
use dash_spv::MasternodeListNotCurrentError::{BehindTip, Disabled, NotRunning, Syncing, TipStale};
use dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dashcore::Network;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
use dpp::version::PlatformVersion;
use tokio::runtime::RuntimeFlavor;

use crate::spv::SpvRuntime;

fn quorum_readiness(check: MasternodeListResult<()>) -> SpvReadiness {
    match check {
        Ok(()) => SpvReadiness::Ready,
        Err(TipStale { .. }) => SpvReadiness::TipStale,
        Err(Disabled | NotRunning | Syncing | BehindTip { .. }) => SpvReadiness::NotReady,
    }
}

fn hex_prefix(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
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
    /// Create a new SPV quorum source.
    ///
    /// Only the wallet manager builds one, with its own runtime and its SDK's network: the only
    /// network that runtime starts a client for, and the network the source reports, so a provider
    /// of another network refuses to read it.
    ///
    /// # Arguments
    ///
    /// * `spv` - Shared reference to the SPV runtime, obtained from
    ///   [`PlatformWalletManager::spv_arc`](crate::manager::PlatformWalletManager::spv_arc).
    /// * `network` - The Dash network (mainnet, testnet, devnet, etc.).
    pub(crate) fn new(spv: Arc<SpvRuntime>, network: Network) -> Self {
        Self { spv, network }
    }

    fn block_on_runtime<F, T>(&self, future: F) -> Result<T, ContextProviderError>
    where
        F: Future<Output = T>,
    {
        // Both refusals are this process's state, not the node's, so they are
        // `QuorumSourceUnavailable`: the SDK must not ban a node for them.
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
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

    /// Query dash-spv's existing progress snapshot without mirroring sync
    /// state in a parallel readiness flag.
    pub fn readiness(&self) -> Result<SpvReadiness, ContextProviderError> {
        self.block_on_runtime(self.spv.check_masternode_list())
            .map(quorum_readiness)
    }
}

impl ContextProvider for SpvQuorumSource {
    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        // Reject any quorum type other than this network's Platform quorum. The
        // proof's `quorum_type` is attacker-controlled and is folded into the
        // signature digest, so without this check a malicious DAPI endpoint plus
        // a compromised threshold of a lower-threshold quorum (e.g. LLMQ 50/60,
        // which needs only 30 signers, vs Platform's 100/67) could authenticate
        // forged Platform state. Pin the lookup to `network.platform_type()`.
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

    use super::{
        quorum_readiness, BehindTip, Disabled, NotRunning, SpvQuorumSource, SpvReadiness, Syncing,
        TipStale,
    };
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::wallet::platform_wallet::PlatformWalletInfo;

    const NETWORK: Network = Network::Testnet;

    #[test]
    fn should_map_every_list_refusal_to_a_quorum_readiness() {
        assert_eq!(quorum_readiness(Ok(())), SpvReadiness::Ready);
        assert_eq!(
            quorum_readiness(Err(TipStale { tip_time: 1 })),
            SpvReadiness::TipStale
        );
        for reason in [
            NotRunning,
            Disabled,
            Syncing,
            BehindTip {
                list_height: 1,
                header_tip: 5,
            },
        ] {
            assert_eq!(quorum_readiness(Err(reason)), SpvReadiness::NotReady);
        }
    }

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
        let error = unstarted_source().readiness().unwrap_err();
        std::assert_matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("outside a Tokio runtime"),
            "{error}");
    }

    #[test]
    fn should_refuse_a_lookup_on_a_current_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let source = unstarted_source();
        let error = runtime.block_on(async { source.readiness() }).unwrap_err();
        std::assert_matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("multi-threaded Tokio runtime"),
            "{error}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reach_the_spv_runtime_from_a_multi_thread_runtime() {
        let source = unstarted_source();
        assert_eq!(source.readiness().unwrap(), SpvReadiness::NotReady);
        let error = source
            .get_quorum_public_key(platform_quorum_type(), [7; 32], 1)
            .unwrap_err();
        std::assert_matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("not started"),
            "{error}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reject_a_quorum_type_other_than_the_platform_one() {
        let other_type = platform_quorum_type() + 1;
        let error = unstarted_source()
            .get_quorum_public_key(other_type, [7; 32], 1)
            .unwrap_err();
        std::assert_matches!(error, ContextProviderError::InvalidQuorum(ref message)
                if message.contains("not the Platform quorum"),
            "{error}");
    }
}
