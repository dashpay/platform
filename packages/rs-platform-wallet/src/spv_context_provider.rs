//! SPV-based Context Provider

use std::future::Future;
use std::sync::Arc;

use dash_context_provider::{
    is_platform_quorum_type, ContextProviderError, SpvQuorumRead, SpvQuorumReader, SpvReadiness,
};
use dash_spv::error::MasternodeListResult;
use dash_spv::MasternodeListNotCurrentError::{BehindTip, Disabled, NotRunning, Syncing, TipStale};
use dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dashcore::Network;
use tokio::runtime::RuntimeFlavor;

use crate::spv::SpvRuntime;

fn quorum_readiness(check: MasternodeListResult<()>) -> SpvReadiness {
    match check {
        Ok(()) => SpvReadiness::Ready,
        Err(TipStale { .. }) => SpvReadiness::TipStale,
        Err(Disabled | NotRunning | Syncing | BehindTip { .. }) => SpvReadiness::NotReady,
    }
}

fn check_quorum_type(network: Network, quorum_type: u32) -> Result<(), ContextProviderError> {
    // Reject any quorum type other than this network's Platform quorum. The
    // proof's `quorum_type` is attacker-controlled and is folded into the
    // signature digest, so without this check a malicious DAPI endpoint plus
    // a compromised threshold of a lower-threshold quorum (e.g. LLMQ 50/60,
    // which needs only 30 signers, vs Platform's 100/67) could authenticate
    // forged Platform state. Pin the lookup to `network.platform_type()`.
    if !is_platform_quorum_type(network, quorum_type) {
        let platform_type = network.platform_type();
        return Err(ContextProviderError::InvalidQuorum(format!(
            "quorum type {quorum_type} is not the Platform quorum for {network:?} \
                 (expected {platform_type:?})"
        )));
    }

    Ok(())
}

fn read_at(readiness: SpvReadiness, key: Result<[u8; 48], ContextProviderError>) -> SpvQuorumRead {
    match readiness {
        SpvReadiness::NotReady => SpvQuorumRead::NotReady,
        SpvReadiness::Ready | SpvReadiness::TipStale => SpvQuorumRead::Answered {
            tip_is_stale: readiness == SpvReadiness::TipStale,
            key,
        },
    }
}

fn hex_prefix(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
    bytes[..8].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Quorum reader backed by an SPV client's synced masternode data.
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
}

impl SpvQuorumReader for SpvQuorumSource {
    fn network(&self) -> Option<Network> {
        Some(self.network)
    }

    fn readiness(&self) -> Result<SpvReadiness, ContextProviderError> {
        self.block_on_runtime(self.spv.check_masternode_list())
            .map(quorum_readiness)
    }

    fn read_quorum_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<SpvQuorumRead, ContextProviderError> {
        // Readiness and the slot's stale-tip policy take precedence over a
        // type refusal, even though this path needs no key.
        if let Err(refusal) = check_quorum_type(self.network, quorum_type) {
            return Ok(read_at(self.readiness()?, Err(refusal)));
        }
        let checked = match self.block_on_runtime(self.spv.checked_quorum_public_key(
            quorum_type,
            quorum_hash,
            core_chain_locked_height,
        ))? {
            Ok(checked) => checked,
            Err(reason) => {
                tracing::debug!(quorum_type, height = core_chain_locked_height, %reason,
                    "SPV masternode list is not ready for quorum lookup");
                return Ok(SpvQuorumRead::NotReady);
            }
        };
        let key = checked
            .key
            .map_err(|error| error.quorum_lookup_context_error());
        match &key {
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

        Ok(SpvQuorumRead::Answered {
            tip_is_stale: checked.tip_is_stale,
            key,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_context_provider::{ContextProviderError, SpvQuorumRead, SpvQuorumReader};
    use dashcore::sml::llmq_type::network::NetworkLLMQExt;
    use dashcore::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use super::{
        check_quorum_type, quorum_readiness, read_at, BehindTip, Disabled, NotRunning,
        SpvQuorumSource, SpvReadiness, Syncing, TipStale,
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
        let source = unstarted_source();
        std::assert_matches!(
            source.read_quorum_key(platform_quorum_type(), [7; 32], 1),
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        );
        let error = source.readiness().unwrap_err();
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
        std::assert_matches!(
            runtime.block_on(async { source.read_quorum_key(platform_quorum_type(), [7; 32], 1) }),
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        );
        let error = runtime.block_on(async { source.readiness() }).unwrap_err();
        std::assert_matches!(error, ContextProviderError::QuorumSourceUnavailable(ref message)
                if message.contains("multi-threaded Tokio runtime"),
            "{error}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reach_the_spv_runtime_from_a_multi_thread_runtime() {
        let source = unstarted_source();
        assert_eq!(source.readiness().unwrap(), SpvReadiness::NotReady);
        std::assert_matches!(
            source.read_quorum_key(platform_quorum_type(), [7; 32], 1),
            Ok(SpvQuorumRead::NotReady)
        );
    }

    #[test]
    fn should_check_the_full_platform_quorum_type() {
        let platform = platform_quorum_type();
        check_quorum_type(NETWORK, platform).unwrap();
        for kind in [platform + 1, platform + 256, u32::MAX] {
            std::assert_matches!(check_quorum_type(NETWORK, kind),
                Err(ContextProviderError::InvalidQuorum(message)) if message.contains("not the Platform quorum"));
        }
    }

    #[test]
    fn should_only_report_a_type_refusal_with_a_synced_list() {
        let refused = || Err(check_quorum_type(NETWORK, platform_quorum_type() + 1).unwrap_err());
        std::assert_matches!(
            read_at(SpvReadiness::NotReady, refused()),
            SpvQuorumRead::NotReady
        );
        for (readiness, stale) in [(SpvReadiness::Ready, false), (SpvReadiness::TipStale, true)] {
            std::assert_matches!(read_at(readiness, refused()), SpvQuorumRead::Answered {
                tip_is_stale, key: Err(ContextProviderError::InvalidQuorum(_))
            } if tip_is_stale == stale);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_report_an_unstarted_client_even_for_a_wrong_quorum_type() {
        std::assert_matches!(
            unstarted_source().read_quorum_key(platform_quorum_type() + 1, [7; 32], 1),
            Ok(SpvQuorumRead::NotReady)
        );
    }
}
