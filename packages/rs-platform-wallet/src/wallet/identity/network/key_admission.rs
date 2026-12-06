//! Platform's admission rules for the keys of an identity the wallet is about to register,
//! checked before the registration costs anything.
//!
//! A registration whose keys Platform refuses costs the payer: an asset-lock-funded one locks
//! Core funds (and a key structure refusal is charged to the lock), an address-funded one is
//! charged to its input addresses. From protocol version 16 Platform refuses the classical keys
//! a new identity can no longer register, and before it the key types that start at 16. So the
//! wallet checks the keys at the protocol version the network proves now, before it funds or
//! submits a registration.

use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::types::epoch::Epoch;
use dash_sdk::Sdk;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

/// Refuses keys that an identity create at `network_version` cannot register: a key of a type
/// that does not exist there yet (`KeyType::initial_protocol_version`, the definition the
/// transitions' activation check uses), or a key set Platform's key structure check of that
/// version refuses. A version this build has no tables for is refused, as the keys cannot be
/// checked. Every refusal is marked as made before anything was dispatched.
pub(crate) fn refuse_keys_the_network_refuses<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    check_keys(network_version, keys).map_err(PlatformWalletError::before_dispatch)
}

fn check_keys<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
    })?;
    let keys: Vec<&IdentityPublicKey> = keys.into_iter().collect();
    if let Some(key) = keys
        .iter()
        .find(|key| key.key_type().initial_protocol_version() > network_version)
    {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "identity key {} is of the type {}, which exists from protocol version {}; the \
             network runs protocol version {network_version}",
            key.id(),
            key.key_type(),
            key.key_type().initial_protocol_version()
        )));
    }
    let keys: Vec<IdentityPublicKeyInCreation> = keys
        .into_iter()
        .map(IdentityPublicKeyInCreation::from)
        .collect();
    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        true,
        platform_version,
    )
    .map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("could not check the identity keys: {e}"))
    })?;
    match result.errors.first() {
        None => Ok(()),
        Some(error) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "Platform at protocol version {network_version} would refuse these identity keys: \
             {error}"
        ))),
    }
}

/// [`refuse_keys_the_network_refuses`] at the protocol version the network proves now: the SDK
/// asks for the current epoch, a proved query whose answer raises the version it has proved.
/// Refused when the query fails or proves no version (an SDK with proofs off): the version the
/// network applies is then not known, and the keys cannot be checked. Every refusal is marked
/// as made before anything was dispatched, so a caller that has not funded anything can run
/// again, and a caller holding a lock keeps it for a resume.
pub(crate) async fn refuse_keys_the_network_refuses_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    Epoch::fetch_current(sdk)
        .await
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
    let Some(network_version) = sdk.protocol_version_info().verified_version else {
        return Err(PlatformWalletError::InvalidIdentityData(
            "the network's protocol version was not proved, so the identity keys cannot be \
             checked; nothing was sent"
                .to_string(),
        )
        .before_dispatch());
    };
    refuse_keys_the_network_refuses(network_version, keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::{ecdsa_p384, ml_dsa_65};

    fn key(
        id: u32,
        key_type: KeyType,
        security_level: SecurityLevel,
        data: Vec<u8>,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    fn secp256k1_master() -> IdentityPublicKey {
        key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        )
    }

    fn assert_refused_before_dispatch(result: Result<(), PlatformWalletError>) {
        let error = result.expect_err("expected a refusal");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    /// The wallet's secp256k1 master key passes at protocol version 15 and is refused at the
    /// latest, before anything is funded. A post-quantum master key passes there.
    #[test]
    fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
        let secp256k1 = secp256k1_master();
        assert!(refuse_keys_the_network_refuses(15, [&secp256k1]).is_ok());
        let refused = refuse_keys_the_network_refuses(16, [&secp256k1]);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        let ml_dsa_65 = key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        );
        assert!(refuse_keys_the_network_refuses(16, [&ml_dsa_65]).is_ok());
    }

    /// A key of a type that starts at protocol version 16 is refused at 15, though its key set
    /// passes the key structure check there: a transition carrying it is not active before 16.
    #[test]
    fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
        let p384 = key(
            1,
            KeyType::ECDSA_P384,
            SecurityLevel::MEDIUM,
            ecdsa_p384::public_key_from_private_key(&[3; 48]).expect("expected a public key"),
        );
        let secp256k1 = secp256k1_master();
        let refused = refuse_keys_the_network_refuses(15, [&secp256k1, &p384]);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("ECDSA_P384")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    /// A version this build does not know is refused, before anything was dispatched.
    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        let refused = refuse_keys_the_network_refuses(u32::MAX, [&secp256k1_master()]);
        assert!(matches!(
            refused,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        ));
    }
}
