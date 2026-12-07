//! The keys a new identity of the wallet registers, as the protocol version the network runs
//! admits them, and the check that gives a registered key its derivation breadcrumb when its
//! type alone does not.
//!
//! Where the network admits `ML_DSA_65` identity keys, a new identity registers the SDK's set
//! (`dash_sdk::platform::identity_keys::derive_new_identity_keys`). Before that the network does
//! not know the key type, so a new identity registers the classical set this module owns
//! ([`classical_new_identity_keys`]): secp256k1 keys on DIP-9's ECDSA identity path. The SDK's
//! admission rule (`check_identity_create_keys`) makes the choice, here alone: a host asks for
//! the keys of a new identity and registers what it gets.

use std::collections::BTreeSet;

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, derive_new_identity_keys, IdentityCreateKeysError,
};
use dash_sdk::Sdk;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use key_wallet::bip32::DerivationPath;
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::{identity_key_derivation, takes_a_derivation_breadcrumb};

use super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed_for_key,
    identity_key_derivation_path, master_key_from_seed, IdentityWallet,
};
use super::key_admission::{identity_create_keys_refusal, refuse_keys_the_network_refuses};

/// How many keys the classical set of a new identity holds ([`classical_new_identity_keys`]).
pub const CLASSICAL_NEW_IDENTITY_KEY_COUNT: u32 = 4;

/// A key a new identity registers, with its private key and the path the wallet derives it at.
pub struct NewIdentityKey {
    /// The key as the identity registers it, with its key id, purpose and security level.
    pub key: IdentityPublicKey,
    /// Its private key, in the form dpp signs with (`KeyType::private_key_size`): the 32 byte
    /// scalar of a secp256k1 key, the 32 byte seed of an `ML_DSA_65` key. Wiped on drop.
    pub private_key: Zeroizing<Vec<u8>>,
    /// The path the wallet derives the key at, for its type ([`identity_key_derivation_path`]):
    /// DIP-9's ECDSA identity path for a secp256k1 key, the hardened tree's path for an
    /// `ML_DSA_65` key.
    pub derivation_path: DerivationPath,
}

impl std::fmt::Debug for NewIdentityKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewIdentityKey")
            .field("key", &self.key)
            .field("derivation_path", &self.derivation_path)
            .finish_non_exhaustive()
    }
}

/// The purpose and security level of the key of the classical set at `key_id`, as
/// [`classical_new_identity_keys`] lists them.
fn classical_new_identity_key_role(key_id: KeyID) -> (Purpose, SecurityLevel) {
    match key_id {
        0 => (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        1 => (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        2 => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        3 => (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        _ => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
    }
}

/// The classical keys of the identity at `identity_index` of the wallet whose BIP39 seed is
/// `seed`: `key_count` `ECDSA_SECP256K1` keys at key ids `0..key_count`, each derived at DIP-9's
/// ECDSA identity path `m/9'/coin'/5'/0'/0'/identity_index'/key_id'` and holding the compressed
/// public key, in these roles:
///
/// | key id | purpose        | security level |
/// |--------|----------------|----------------|
/// | 0      | AUTHENTICATION | MASTER         |
/// | 1      | AUTHENTICATION | CRITICAL       |
/// | 2      | AUTHENTICATION | HIGH           |
/// | 3      | TRANSFER       | CRITICAL       |
/// | > 3    | AUTHENTICATION | HIGH           |
///
/// The MASTER key signs the identity create and identity updates. The CRITICAL authentication
/// key signs token transitions (a batch holding one needs a CRITICAL key). The HIGH key signs
/// documents. The TRANSFER key signs credit transfers and withdrawals.
///
/// A new identity registers the first [`CLASSICAL_NEW_IDENTITY_KEY_COUNT`] of them where the
/// network does not admit the SDK's set yet ([`new_identity_keys`]). An index of 2^31 or more is
/// refused.
pub fn classical_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_count: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    let master = master_key_from_seed(network, seed)?;
    (0..key_count)
        .map(|key_id| {
            let derived = derive_ecdsa_identity_auth_keypair_from_master(
                &master,
                network,
                identity_index,
                key_id,
            )?;
            let (purpose, security_level) = classical_new_identity_key_role(key_id);
            Ok(NewIdentityKey {
                key: IdentityPublicKeyV0 {
                    id: key_id,
                    purpose,
                    security_level,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_SECP256K1,
                    read_only: false,
                    data: derived.public_key.to_vec().into(),
                    disabled_at: None,
                }
                .into(),
                private_key: Zeroizing::new(derived.private_key.to_vec()),
                derivation_path: derived.derivation_path,
            })
        })
        .collect()
}

/// The SDK's keys of a new identity (`derive_new_identity_keys`), with their paths.
fn sdk_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    let derived = derive_new_identity_keys(seed, network, identity_index).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive the keys of the new identity at index {identity_index}: {e}"
        ))
    })?;
    derived
        .into_iter()
        .map(|derived| {
            let derivation_path = identity_key_derivation_path(
                network,
                derived.public_key.key_type(),
                identity_index,
                derived.public_key.id(),
            )?;
            Ok(NewIdentityKey {
                key: derived.public_key,
                private_key: derived.private_key,
                derivation_path,
            })
        })
        .collect()
}

/// The keys the identity at `identity_index` of the wallet whose BIP39 seed is `seed` registers
/// when the network runs protocol version `network_version`, each with its private key and path:
///
/// - the SDK's set (`dash_sdk::platform::identity_keys::derive_new_identity_keys`) when the SDK's
///   admission rule (`check_identity_create_keys`) takes it at `network_version`;
/// - the classical set ([`classical_new_identity_keys`], [`CLASSICAL_NEW_IDENTITY_KEY_COUNT`]
///   keys) when the rule finds the SDK's set not active there yet, once the rule takes the
///   classical set at `network_version`.
///
/// Any other refusal, a version this build has no tables for included
/// ([`PlatformWalletError::NetworkProtocolVersionUnsupported`]), is returned as the error, as is a
/// derivation that fails (an index of 2^31 or more). Every error is marked as made before anything
/// was dispatched.
pub fn new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    network_version: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    let sdk_keys =
        sdk_new_identity_keys(seed, network, identity_index).map_err(|e| e.before_dispatch())?;
    match check_identity_create_keys(network_version, sdk_keys.iter().map(|key| &key.key)) {
        Ok(()) => Ok(sdk_keys),
        Err(IdentityCreateKeysError::NotActive { .. }) => {
            drop(sdk_keys);
            let classical = classical_new_identity_keys(
                seed,
                network,
                identity_index,
                CLASSICAL_NEW_IDENTITY_KEY_COUNT,
            )
            .map_err(|e| e.before_dispatch())?;
            refuse_keys_the_network_refuses(network_version, classical.iter().map(|key| &key.key))?;
            Ok(classical)
        }
        Err(refusal) => Err(identity_create_keys_refusal(refusal)),
    }
}

/// [`new_identity_keys`] at the protocol version the network runs as of this call
/// (`Sdk::network_protocol_version_now`, one proved query). Refused, as made before anything was
/// dispatched, when that version cannot be proved: which keys the network takes is then not
/// known.
pub async fn new_identity_keys_now(
    sdk: &Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    let network_version = sdk
        .network_protocol_version_now()
        .await
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
    new_identity_keys(seed, network, identity_index, network_version)
}

impl IdentityWallet {
    /// [`new_identity_keys_now`] on this wallet's SDK and network: the keys the identity at
    /// `identity_index` registers, derived from the wallet's BIP39 `seed`, at the protocol
    /// version the network proves now.
    pub async fn new_identity_keys_now(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
        new_identity_keys_now(&self.sdk, seed, self.sdk.network, identity_index).await
    }
}

/// Produces the wallet's BIP39 seed on demand, for a registration to check the keys of the
/// identity Platform accepted against the keys the wallet derives at their slots: a key of a type
/// not stamped with a derivation breadcrumb by type alone (`ML_DSA_65` among them) takes one only
/// when it is the key the wallet derives there. It is called once Platform accepted, and only
/// when such a key was registered, so a registration that needs none never reads the seed. The
/// seed is wiped when the registration drops it.
pub type IdentityKeySeedResolver<'a> =
    &'a (dyn Fn() -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> + Send + Sync);

/// Whether a key of `key_type` takes its derivation breadcrumb at registration only once the
/// wallet derived the key of its type at the key's slot and found it equal: a type the wallet
/// derives ([`identity_key_derivation`]) that is not stamped by type alone
/// ([`takes_a_derivation_breadcrumb`], the secp256k1 family). `ML_DSA_65` and the other types of
/// the hardened tree and the P-384 tree.
fn takes_a_breadcrumb_once_checked(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && !takes_a_derivation_breadcrumb(key_type)
}

/// The ids of the keys among `keys` that take their derivation breadcrumb only once checked
/// ([`takes_a_breadcrumb_once_checked`]) and that the wallet whose BIP39 seed is `seed` derives at
/// `(identity_index, key_id)` (`derive_identity_key_from_seed_for_key`, the rule the hosts check
/// a key's private key with). A key the derived one is not, and a key the check cannot decide or
/// derive (a key id of 2^31 or more), are left out and logged under `flow`; no key material is
/// logged.
pub(crate) fn seed_verified_key_ids<'a>(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    flow: &str,
) -> BTreeSet<KeyID> {
    keys.into_iter()
        .filter(|key| takes_a_breadcrumb_once_checked(key.key_type()))
        .filter_map(|key| {
            match derive_identity_key_from_seed_for_key(
                seed,
                network,
                key.key_type(),
                identity_index,
                key.id(),
                key.data().as_slice(),
            ) {
                Ok(Some(_)) => Some(key.id()),
                Ok(None) => {
                    tracing::warn!(
                        flow,
                        identity_index,
                        key_id = key.id(),
                        key_type = %key.key_type(),
                        "the new identity's key is not the key the wallet derives at its slot; \
                         it is stored without a derivation breadcrumb"
                    );
                    None
                }
                Err(e) => {
                    tracing::warn!(
                        flow,
                        identity_index,
                        key_id = key.id(),
                        key_type = %key.key_type(),
                        error = %e,
                        "could not check the new identity's key against the wallet's seed; it \
                         is stored without a derivation breadcrumb"
                    );
                    None
                }
            }
        })
        .collect()
}

/// [`seed_verified_key_ids`] with the seed `key_seed` produces, asked for only when one of `keys`
/// needs the check. With no `key_seed`, or one that fails (logged under `flow`), no key is
/// checked: the keys that need the check take no breadcrumb.
pub(crate) fn seed_verified_key_ids_from<'a>(
    key_seed: Option<IdentityKeySeedResolver<'_>>,
    network: Network,
    identity_index: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey> + Clone,
    flow: &str,
) -> BTreeSet<KeyID> {
    let Some(resolve_seed) = key_seed else {
        return BTreeSet::new();
    };
    if !keys
        .clone()
        .into_iter()
        .any(|key| takes_a_breadcrumb_once_checked(key.key_type()))
    {
        return BTreeSet::new();
    }
    match resolve_seed() {
        Ok(seed) => seed_verified_key_ids(&seed, network, identity_index, keys, flow),
        Err(e) => {
            tracing::warn!(
                flow,
                identity_index,
                error = %e,
                "could not read the wallet's seed to check the new identity's keys; the keys \
                 that need the check are stored without a derivation breadcrumb"
            );
            BTreeSet::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaymentDelivery;
    use dash_sdk::platform::identity_keys::{
        derive_identity_key, NEW_IDENTITY_KEYS, NEW_IDENTITY_KEY_TYPE,
    };
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::version::PlatformVersion;
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};

    use crate::wallet::identity::network::identity_auth_derivation_path_for_type;

    const SEED: [u8; 64] = [0x5A; 64];
    const NETWORK: Network = Network::Testnet;
    const IDENTITY_INDEX: u32 = 7;

    /// The newest protocol version this build knows.
    fn latest() -> u32 {
        PlatformVersion::latest().protocol_version
    }

    /// The protocol version before the first one an identity create carrying the SDK's set is
    /// active at, by dpp's activation rule.
    fn before_post_quantum_keys() -> u32 {
        let keys: Vec<IdentityPublicKeyInCreation> =
            derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX)
                .expect("the SDK's keys")
                .iter()
                .map(|key| IdentityPublicKeyInCreation::from(&key.public_key))
                .collect();
        let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&keys);
        active.start() - 1
    }

    /// The key ids of `keys`.
    fn key_ids(keys: &[NewIdentityKey]) -> BTreeSet<KeyID> {
        keys.iter().map(|key| key.key.id()).collect()
    }

    fn assert_refused_before_dispatch(error: &PlatformWalletError) {
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    /// Where the network admits them, a new identity registers the SDK's `ML_DSA_65` keys
    /// exactly as the SDK derives them, at the paths the SDK derives them at, and they pass the
    /// SDK's admission rule there.
    #[test]
    fn should_return_the_sdks_post_quantum_keys_where_the_network_admits_them() {
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest()).expect("keys");
        let expected =
            derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX).expect("the SDK's keys");

        assert_eq!(keys.len(), expected.len());
        assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
        for (key, expected) in keys.iter().zip(&expected) {
            assert_eq!(key.key, expected.public_key);
            assert_eq!(key.key.key_type(), NEW_IDENTITY_KEY_TYPE);
            assert_eq!(key.key.key_type(), KeyType::ML_DSA_65);
            assert_eq!(*key.private_key, *expected.private_key);
            assert_eq!(key.private_key.len(), 32);
            let sdk_path = derive_identity_key(
                &SEED,
                NETWORK,
                key.key.key_type(),
                IDENTITY_INDEX,
                key.key.id(),
            )
            .expect("the SDK's key")
            .path;
            assert_eq!(key.derivation_path.to_string(), sdk_path);
        }
        check_identity_create_keys(latest(), keys.iter().map(|key| &key.key))
            .expect("the network takes them");
    }

    /// Before the network admits `ML_DSA_65` keys, a new identity registers the classical set:
    /// byte for byte the keys, roles and paths the iOS derive-and-persist export derived from a
    /// master key built from the seed, and they pass the admission rule there.
    #[test]
    fn should_return_the_classical_set_before_the_network_admits_post_quantum_keys() {
        let before = before_post_quantum_keys();
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before).expect("keys");

        let master = ExtendedPrivKey::new_master(NETWORK, &SEED).expect("a master key");
        let roles = [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ];
        assert_eq!(keys.len(), roles.len());
        for (key_id, (key, (purpose, security_level))) in (0u32..).zip(keys.iter().zip(roles)) {
            let path = identity_auth_derivation_path_for_type(
                NETWORK,
                KeyDerivationType::ECDSA,
                IDENTITY_INDEX,
                key_id,
            )
            .expect("a path");
            let derived = master.derive_priv(&path).expect("a derived key");
            let public_key = ExtendedPubKey::from_priv(&derived)
                .public_key
                .to_compressed();

            assert_eq!(key.key.id(), key_id);
            assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
            assert_eq!(key.key.purpose(), purpose);
            assert_eq!(key.key.security_level(), security_level);
            assert_eq!(key.key.data().as_slice(), public_key.as_slice());
            assert_eq!(
                key.private_key.as_slice(),
                &derived.private_key.to_bytes()[..]
            );
            assert_eq!(key.derivation_path, path);
            assert_eq!(
                key.derivation_path.to_string(),
                format!("m/9'/1'/5'/0'/0'/{IDENTITY_INDEX}'/{key_id}'")
            );
            assert!(!key.key.read_only());
            assert!(key.key.contract_bounds().is_none());
        }
        check_identity_create_keys(before, keys.iter().map(|key| &key.key))
            .expect("the network takes them");
    }

    /// The classical set's table goes on past the keys a new identity registers: a further
    /// key is a HIGH authentication key.
    #[test]
    fn should_give_classical_keys_past_the_set_the_high_authentication_role() {
        let keys = classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 6).expect("keys");
        assert_eq!(keys.len(), 6);
        for key in &keys[4..] {
            assert_eq!(key.key.purpose(), Purpose::AUTHENTICATION);
            assert_eq!(key.key.security_level(), SecurityLevel::HIGH);
        }
        assert!(
            classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 0)
                .expect("no keys")
                .is_empty()
        );
    }

    /// A version this build has no tables for is refused, before anything was dispatched.
    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        let error = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, u32::MAX)
            .expect_err("an unknown version is refused");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                    if *network == u32::MAX
            ),
            "{error:?}"
        );
        assert_refused_before_dispatch(&error);
    }

    /// An identity index the derivation refuses is refused, before anything was dispatched.
    #[test]
    fn should_refuse_an_identity_index_the_derivation_refuses() {
        let error = new_identity_keys(&SEED, NETWORK, 1 << 31, latest())
            .expect_err("a hardened index is refused");
        assert_refused_before_dispatch(&error);
    }

    /// At the version a mock SDK takes as the network's, the keys are the set that version
    /// admits.
    #[tokio::test]
    async fn should_return_the_keys_of_the_version_the_network_proves() {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(latest())
            .expect("a mock SDK");
        let keys = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
            .await
            .expect("keys");
        assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
        assert!(keys
            .iter()
            .all(|key| key.key.key_type() == KeyType::ML_DSA_65));

        let sdk = dash_sdk::SdkBuilder::new_mock()
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(before_post_quantum_keys())
            .expect("a mock SDK");
        let keys = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
            .await
            .expect("keys");
        assert_eq!(keys.len(), CLASSICAL_NEW_IDENTITY_KEY_COUNT as usize);
        assert!(keys
            .iter()
            .all(|key| key.key.key_type() == KeyType::ECDSA_SECP256K1));
    }

    /// A network whose version cannot be proved gets no keys: the refusal is made before
    /// anything was dispatched.
    #[tokio::test]
    async fn should_refuse_when_the_networks_version_cannot_be_proved() {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .build()
            .expect("a mock SDK");
        let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
            .await
            .expect_err("no version was proved");
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::Sdk(_)),
            "{error:?}"
        );
        assert_refused_before_dispatch(&error);
    }

    /// The SDK's keys verify against the seed that derived them and not against another; the
    /// classical keys take their breadcrumb by type, so they are never checked.
    #[test]
    fn should_verify_the_post_quantum_keys_against_the_seed_that_derived_them() {
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest()).expect("keys");
        let verified = seed_verified_key_ids(
            &SEED,
            NETWORK,
            IDENTITY_INDEX,
            keys.iter().map(|key| &key.key),
            "test",
        );
        assert_eq!(verified, key_ids(&keys));

        let other_seed = [0x11; 64];
        assert!(seed_verified_key_ids(
            &other_seed,
            NETWORK,
            IDENTITY_INDEX,
            keys.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());
        assert!(seed_verified_key_ids(
            &SEED,
            NETWORK,
            IDENTITY_INDEX + 1,
            keys.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());

        let classical =
            new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before_post_quantum_keys())
                .expect("keys");
        assert!(seed_verified_key_ids(
            &SEED,
            NETWORK,
            IDENTITY_INDEX,
            classical.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());
    }

    /// The seed is asked for only when a key needs the check, and a seed that cannot be read
    /// verifies nothing.
    #[test]
    fn should_ask_for_the_seed_only_when_a_key_needs_the_check() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let asked = AtomicUsize::new(0);
        let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(Zeroizing::new(SEED))
        };
        let classical =
            new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before_post_quantum_keys())
                .expect("keys");
        assert!(seed_verified_key_ids_from(
            Some(&resolve),
            NETWORK,
            IDENTITY_INDEX,
            classical.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());
        assert_eq!(asked.load(Ordering::SeqCst), 0, "no key needs the seed");

        let post_quantum =
            new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest()).expect("keys");
        assert_eq!(
            seed_verified_key_ids_from(
                Some(&resolve),
                NETWORK,
                IDENTITY_INDEX,
                post_quantum.iter().map(|key| &key.key),
                "test",
            ),
            key_ids(&post_quantum)
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        let unreadable = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
            Err(PlatformWalletError::KeyDerivation("locked".to_string()))
        };
        assert!(seed_verified_key_ids_from(
            Some(&unreadable),
            NETWORK,
            IDENTITY_INDEX,
            post_quantum.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());
        assert!(seed_verified_key_ids_from(
            None,
            NETWORK,
            IDENTITY_INDEX,
            post_quantum.iter().map(|key| &key.key),
            "test",
        )
        .is_empty());
    }
}
