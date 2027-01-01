//! The key types an identity update may add for a purpose and security level, for a client to
//! offer and to take its default from before it asks for a key.

use dash_sdk::platform::identity_keys::NEW_IDENTITY_MASTER_KEY_TYPE;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel, TimestampMillis};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::Network;

use super::update::refuse_added_keys_the_network_refuses;
use super::*;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::orchestration::verified_network_version;
use crate::wallet::identity::crypto::signs_with_derived_identity_key;
use crate::WalletResult;

/// A key type an identity update may add, as [`IdentityWallet::addable_key_types`] reports it.
/// At least one of `lasting` and `temporary` is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddableKeyType {
    pub key_type: KeyType,
    /// The network takes such a key without an expiry and without a budget.
    pub lasting: bool,
    /// The network takes such a key with an expiry and a total budget, within the bounds of
    /// [`IdentityWallet::temporary_classical_key_bounds`] where they apply.
    pub temporary: bool,
}

/// The key types [`IdentityWallet::addable_key_types`] reports, at `platform_version`.
///
/// Whether a type may be added is the verdict on a sample key of it, given by the check every
/// identity update makes before it signs, so no rule is repeated here.
fn addable_key_types_at(
    purpose: Purpose,
    security_level: SecurityLevel,
    platform_version: &PlatformVersion,
) -> WalletResult<Vec<AddableKeyType>> {
    let mut addable = Vec::new();
    for key_type in KeyType::all_key_types() {
        if !signs_with_derived_identity_key(key_type) {
            continue;
        }
        let key = sample_key(key_type, purpose, security_level)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
        let entry = AddableKeyType {
            key_type,
            lasting: may_be_added(&key, platform_version)?,
            temporary: may_be_added(
                &key.with_limits(Some(1), Some(SAMPLE_BLOCK_TIME + 1)),
                platform_version,
            )?,
        };
        if entry.lasting || entry.temporary {
            addable.push(entry);
        }
    }
    // Stable, so each part keeps dpp's order, but for the first entry at MASTER, which a client
    // preselects: the type the wallet registers a new identity's MASTER key with. Where the
    // network holds new classical keys to exceptions (from protocol version 16), the classical
    // types it still takes come after the post-quantum ones, so a client never preselects a
    // classical type where a post-quantum one serves.
    let classical_last = IdentityPublicKey::new_classical_keys_are_refused(platform_version);
    addable.sort_by_key(|entry| {
        let registered_at_master = security_level == SecurityLevel::MASTER
            && entry.key_type == NEW_IDENTITY_MASTER_KEY_TYPE;
        (
            classical_last && !entry.key_type.is_post_quantum(),
            !entry.lasting,
            !registered_at_master,
        )
    });
    Ok(addable)
}

/// The block time a sample key is judged at. Its expiry is the next millisecond, so it is
/// neither expired nor beyond any lifetime.
const SAMPLE_BLOCK_TIME: TimestampMillis = 0;

/// A key of `key_type` without limits, whose data is a public key of the type.
fn sample_key(
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
) -> Result<IdentityPublicKey, ProtocolError> {
    let private_key = vec![5; key_type.private_key_size()];
    // Key data is the same on every network.
    let data = key_type.public_key_data_from_private_key_slice(&private_key, Network::Mainnet)?;
    Ok(IdentityPublicKeyV0 {
        id: 0,
        purpose,
        security_level,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into())
}

/// Whether an identity update at `platform_version` may add `key`: the network knows its type
/// and its format, and [`refuse_added_keys_the_network_refuses`] does not refuse it.
fn may_be_added(key: &IdentityPublicKey, platform_version: &PlatformVersion) -> WalletResult<bool> {
    // The range is that of every transition carrying the key, an identity update too.
    let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&[key.into()]);
    if !active.contains(&platform_version.protocol_version) {
        return Ok(false);
    }
    match refuse_added_keys_the_network_refuses(
        std::slice::from_ref(key),
        Some(SAMPLE_BLOCK_TIME),
        platform_version,
    ) {
        Ok(()) => Ok(true),
        Err(PlatformWalletError::IdentityKeysUpdateRefused(_)) => Ok(false),
        Err(failed) => Err(failed),
    }
}

impl IdentityWallet {
    /// The key types an identity update may add for `purpose` at `security_level`, among those
    /// the wallet derives and signs with, as of this call: judged at the protocol version the
    /// network runs now (`Sdk::network_protocol_version_now`, one proved query), whatever
    /// version the SDK builds at. Nothing is signed or sent.
    ///
    /// The types that make a lasting key come first, then the temporary ones, each part in
    /// dpp's order (`KeyType::all_key_types`), but at MASTER the type a new identity's MASTER
    /// key has comes first. From protocol version 16 the classical types the network still
    /// takes come after all the post-quantum ones (`KeyType::is_post_quantum`). The first entry
    /// is the type a client preselects.
    /// Empty where no key of the wallet's may be added for `purpose` at `security_level`.
    ///
    /// What depends on more than the key's type, purpose, level and limits is not judged: the
    /// contract bounds an ENCRYPTION or DECRYPTION key needs, the keys the identity already
    /// holds, and a key type an emergency switch stops.
    ///
    /// Fails when the network's version cannot be proved, or is one this build has no tables
    /// for: the types are then not known, and none are guessed.
    pub async fn addable_key_types(
        &self,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> WalletResult<Vec<AddableKeyType>> {
        let network =
            verified_network_version(|| self.core.sdk.network_protocol_version_now()).await?;
        addable_key_types_at(purpose, security_level, network)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::prelude::*;
    use crate::test_support::signing::wallet_with_signing_keys_on;

    /// `(type, lasting, temporary)` of each entry, in order.
    fn types_at(
        purpose: Purpose,
        security_level: SecurityLevel,
        platform_version: &PlatformVersion,
    ) -> Vec<(KeyType, bool, bool)> {
        addable_key_types_at(purpose, security_level, platform_version)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.key_type, entry.lasting, entry.temporary))
            .collect()
    }

    fn before_post_quantum_keys() -> &'static PlatformVersion {
        PlatformVersion::get(KeyType::ML_DSA_65.initial_protocol_version() - 1).unwrap()
    }

    #[test]
    fn should_offer_post_quantum_types_first_at_the_latest_protocol_version() {
        assert_eq!(
            types_at(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                PlatformVersion::latest()
            ),
            [
                (KeyType::ML_DSA_65, true, true),
                (KeyType::SLH_DSA_SHA2_128S, true, true),
                (KeyType::ML_DSA_65_HASH256, true, true),
                (KeyType::ML_DSA_65_ECDSA_P384, true, true),
                (KeyType::ML_DSA_44, true, true),
                (KeyType::ML_DSA_65_ECDSA_P384_HASH256, true, true),
                // Still taken as a lasting key while identities move to post-quantum keys.
                (KeyType::ECDSA_SECP256K1, true, true),
                (KeyType::ECDSA_P384, false, true),
            ]
        );
    }

    /// The types Platform takes at MASTER: the three post-quantum ones, the one a new identity
    /// registers first, then ECDSA_SECP256K1, still taken while identities move to post-quantum
    /// keys. None before the post-quantum types exist but the classical ones.
    #[test]
    fn should_offer_only_the_types_platform_takes_at_master() {
        assert_eq!(
            types_at(
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                PlatformVersion::latest()
            ),
            [
                (KeyType::ML_DSA_65_ECDSA_P384, true, false),
                (KeyType::SLH_DSA_SHA2_128S, true, false),
                (KeyType::ML_DSA_65_ECDSA_P384_HASH256, true, false),
                (KeyType::ECDSA_SECP256K1, true, false),
            ]
        );
        assert_eq!(
            types_at(
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                before_post_quantum_keys()
            ),
            [
                (KeyType::ECDSA_SECP256K1, true, false),
                (KeyType::ECDSA_HASH160, true, false),
            ]
        );
    }

    #[test]
    fn should_offer_a_lasting_p384_key_at_medium_at_the_latest_protocol_version() {
        let types = types_at(
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            PlatformVersion::latest(),
        );
        assert!(types.contains(&(KeyType::ECDSA_P384, true, true)));
        assert!(types.contains(&(KeyType::ECDSA_SECP256K1, true, true)));
    }

    /// Platform takes no expiry on a TRANSFER key, so none is temporary. An ECDSA_SECP256K1 key
    /// is the one classical type still taken, after the post-quantum ones.
    #[test]
    fn should_offer_secp256k1_last_for_transfer_at_the_latest_protocol_version() {
        assert_eq!(
            types_at(
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                PlatformVersion::latest()
            ),
            [
                (KeyType::ML_DSA_65, true, false),
                (KeyType::SLH_DSA_SHA2_128S, true, false),
                (KeyType::ML_DSA_65_HASH256, true, false),
                (KeyType::ML_DSA_65_ECDSA_P384, true, false),
                (KeyType::ML_DSA_44, true, false),
                (KeyType::ML_DSA_65_ECDSA_P384_HASH256, true, false),
                (KeyType::ECDSA_SECP256K1, true, false),
            ]
        );
    }

    #[test]
    fn should_offer_secp256k1_alone_for_encryption_at_the_latest_protocol_version() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            assert_eq!(
                types_at(purpose, SecurityLevel::MEDIUM, PlatformVersion::latest()),
                [(KeyType::ECDSA_SECP256K1, true, false)],
                "{purpose}"
            );
        }
    }

    #[test]
    fn should_offer_only_classical_types_before_the_post_quantum_ones_exist() {
        assert_eq!(
            types_at(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                before_post_quantum_keys()
            ),
            [
                (KeyType::ECDSA_SECP256K1, true, true),
                (KeyType::ECDSA_HASH160, true, true),
            ]
        );
    }

    #[test]
    fn should_offer_nothing_for_a_level_the_purpose_does_not_take() {
        assert_eq!(
            types_at(
                Purpose::TRANSFER,
                SecurityLevel::HIGH,
                PlatformVersion::latest()
            ),
            []
        );
    }

    async fn types_on_network_at(network: Option<u32>) -> WalletResult<Vec<AddableKeyType>> {
        let sdk = fixtures::latest_sdk();
        if let Some(network) = network {
            sdk.mock_verified_protocol_version(network).unwrap();
        }
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        wallet
            .identity()
            .addable_key_types(Purpose::AUTHENTICATION, SecurityLevel::HIGH)
            .await
    }

    #[tokio::test]
    async fn should_judge_at_the_version_the_network_runs() {
        // The SDK builds at the latest version in both cases.
        for (platform_version, first) in [
            (PlatformVersion::latest(), KeyType::ML_DSA_65),
            (before_post_quantum_keys(), KeyType::ECDSA_SECP256K1),
        ] {
            let types = types_on_network_at(Some(platform_version.protocol_version))
                .await
                .unwrap();
            assert_eq!(types[0].key_type, first);
        }
    }

    #[tokio::test]
    async fn should_fail_when_the_network_version_cannot_be_proved() {
        assert_matches!(
            types_on_network_at(None).await,
            Err(PlatformWalletError::Sdk(_))
        );
        assert_matches!(
            types_on_network_at(Some(u32::MAX)).await,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        );
    }
}
