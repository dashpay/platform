//! The bounds the network holds a temporary classical key to (protocol version 16), for a
//! client to show and to check a request against before it asks for a key.

use dpp::fee::Credits;
use dpp::version::PlatformVersion;

use super::*;
use crate::wallet::asset_lock::orchestration::verified_network_version;
use crate::WalletResult;

/// The bounds a temporary classical key is held to at one protocol version, read from that
/// version's `SystemLimits`. Which keys are temporary classical keys is dpp's decision
/// (`IdentityPublicKeyInCreation::is_temporary_classical_key`: a key with an expiry, of a
/// classical type that could not be added without one), not repeated here.
///
/// Each bound is `None` where the version has none (before protocol version 16): the network
/// then holds such a key to no bound of that kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemporaryClassicalKeyBounds {
    /// Longest the key may last, in milliseconds: the furthest its expiry may be from the time
    /// of the block that adds the key or moves its expiry
    /// (`SystemLimits::max_temporary_classical_key_lifetime_ms`).
    pub max_lifetime_ms: Option<u64>,
    /// Most credits the key may carry as its total budget
    /// (`SystemLimits::max_temporary_classical_key_budget`).
    pub max_total_budget: Option<Credits>,
}

impl TemporaryClassicalKeyBounds {
    /// The bounds at `platform_version`.
    pub fn at(platform_version: &PlatformVersion) -> Self {
        let limits = &platform_version.system_limits;
        Self {
            max_lifetime_ms: limits.max_temporary_classical_key_lifetime_ms,
            max_total_budget: limits.max_temporary_classical_key_budget,
        }
    }
}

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
    use crate::wallet::identity::network::signing_key::tests::wallet_with_signing_keys_on;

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
