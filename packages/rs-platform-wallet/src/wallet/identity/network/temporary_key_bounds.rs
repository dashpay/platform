//! The bounds the network holds a temporary classical key to (protocol version 16), for a
//! client to show and to check a request against before it asks for a key.

pub use dpp::state_transition::public_key_in_creation::TemporaryClassicalKeyBounds;

use super::*;
use crate::wallet::asset_lock::orchestration::verified_network_version;
use crate::WalletResult;

impl IdentityWallet {
    /// The bounds the network holds a temporary classical key to as of this call: those of the
    /// protocol version the network runs now (`Sdk::network_protocol_version_now`, one proved
    /// query), since the network judges a key by them whatever version the SDK builds at.
    /// Nothing is signed or sent.
    ///
    /// Fails when the network's version cannot be proved, or is one this build has no tables
    /// for: the bounds are then not known, and none are guessed.
    pub async fn temporary_classical_key_bounds(
        &self,
    ) -> WalletResult<TemporaryClassicalKeyBounds> {
        let network =
            verified_network_version(|| self.core.sdk.network_protocol_version_now()).await?;
        Ok(TemporaryClassicalKeyBounds::at(network))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PlatformWalletError;
    use crate::test_support::prelude::*;
    use crate::test_support::signing::wallet_with_signing_keys_on;

    async fn bounds_on_network_at(
        network: Option<u32>,
    ) -> WalletResult<TemporaryClassicalKeyBounds> {
        let sdk = fixtures::latest_sdk();
        if let Some(network) = network {
            sdk.mock_verified_protocol_version(network).unwrap();
        }
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        wallet.identity().temporary_classical_key_bounds().await
    }

    #[test]
    fn should_read_both_bounds_from_the_versions_system_limits() {
        for platform_version in dpp::version::PLATFORM_VERSIONS.iter() {
            let limits = &platform_version.system_limits;
            assert_eq!(
                TemporaryClassicalKeyBounds::at(platform_version),
                TemporaryClassicalKeyBounds {
                    max_lifetime_ms: limits.max_temporary_classical_key_lifetime_ms,
                    max_total_budget: limits.max_temporary_classical_key_budget,
                },
                "protocol version {}",
                platform_version.protocol_version
            );
        }
        let latest = TemporaryClassicalKeyBounds::at(PlatformVersion::latest());
        assert!(latest.max_lifetime_ms.is_some());
        assert!(latest.max_total_budget.is_some());
    }

    #[tokio::test]
    async fn should_give_the_bounds_of_the_version_the_network_runs() {
        let latest = PlatformVersion::latest();
        assert_eq!(
            bounds_on_network_at(Some(latest.protocol_version))
                .await
                .unwrap(),
            TemporaryClassicalKeyBounds::at(latest)
        );

        // The SDK builds at the latest version; the network it talks to is still below the
        // one that bounds these keys.
        let unbounded = dpp::version::PLATFORM_VERSIONS
            .iter()
            .rev()
            .find(|version| {
                version
                    .system_limits
                    .max_temporary_classical_key_lifetime_ms
                    .is_none()
            })
            .expect("a version without the bounds");
        assert_eq!(
            bounds_on_network_at(Some(unbounded.protocol_version))
                .await
                .unwrap(),
            TemporaryClassicalKeyBounds {
                max_lifetime_ms: None,
                max_total_budget: None,
            }
        );
    }

    #[tokio::test]
    async fn should_not_guess_the_bounds_when_the_network_version_is_not_known() {
        assert_matches!(
            bounds_on_network_at(None).await,
            Err(PlatformWalletError::Sdk(_))
        );
        assert_matches!(
            bounds_on_network_at(Some(u32::MAX)).await,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        );
    }
}
