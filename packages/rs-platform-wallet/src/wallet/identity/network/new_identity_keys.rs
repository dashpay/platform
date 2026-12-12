//! New-identity key derivation, funding minimums, and seed-verified breadcrumb checks.

use std::collections::BTreeSet;

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, derive_new_identity_keys, IdentityCreateKeysError,
};
use dash_sdk::Sdk;
use dpp::data_contracts::SystemDataContract;
use dpp::fee::Credits;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPrivKey};
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::{identity_key_derivation, takes_a_derivation_breadcrumb};

use super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed_for_key,
    identity_key_derivation_path, master_key_from_seed, IdentityWallet,
};
use super::key_admission::{
    identity_create_keys_refusal, refuse_keys_the_network_refuses, refuse_keys_the_sdk_cannot_build,
};

/// Number of keys in the classical new-identity set.
pub const CLASSICAL_NEW_IDENTITY_KEY_COUNT: u32 = 4;

const DASHPAY_KEYS_DOCUMENT_TYPE: &str = "contactRequest";
const FUNDING_MINIMUM_SEED: [u8; 64] = [0; 64];

/// A derived key for a new identity, with its zeroizing private key and derivation path.
pub struct NewIdentityKey {
    pub key: IdentityPublicKey,
    pub private_key: Zeroizing<Vec<u8>>,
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

/// Keys a new identity registers and the estimated funding minimum at `network_version`.
#[derive(Debug)]
pub struct NewIdentityKeys {
    pub keys: Vec<NewIdentityKey>,
    pub network_version: u32,
    pub funding_minimum_credits: Credits,
}

/// A persisted new-identity key after its private key has been wiped.
#[derive(Debug, Clone)]
pub struct PersistedNewIdentityKey {
    pub key: IdentityPublicKey,
    pub derivation_path: DerivationPath,
}

fn classical_new_identity_key_role(key_id: KeyID) -> (Purpose, SecurityLevel) {
    match key_id {
        0 => (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        1 => (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        2 => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        3 => (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        _ => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
    }
}

fn ecdsa_new_identity_key(
    master: &ExtendedPrivKey,
    network: Network,
    identity_index: u32,
    key_id: KeyID,
    purpose: Purpose,
    security_level: SecurityLevel,
    contract_bounds: Option<ContractBounds>,
) -> Result<NewIdentityKey, PlatformWalletError> {
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(master, network, identity_index, key_id)?;
    Ok(NewIdentityKey {
        key: IdentityPublicKeyV0 {
            id: key_id,
            purpose,
            security_level,
            contract_bounds,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: derived.public_key.to_vec().into(),
            disabled_at: None,
        }
        .into(),
        private_key: Zeroizing::new(derived.private_key.to_vec()),
        derivation_path: derived.derivation_path,
    })
}

/// Derive `key_count` classical `ECDSA_SECP256K1` keys at DIP-9 paths for `identity_index`.
pub fn classical_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_count: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    if let Some(last_key_index) = key_count.checked_sub(1) {
        ChildIndex::new(last_key_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid key index: {key_count} keys reach key index {last_key_index}, and a \
                 hardened key index is below 2^31: {e}"
            ))
        })?;
    }
    let master = master_key_from_seed(network, seed)?;
    (0..key_count)
        .map(|key_id| {
            let (purpose, security_level) = classical_new_identity_key_role(key_id);
            ecdsa_new_identity_key(
                &master,
                network,
                identity_index,
                key_id,
                purpose,
                security_level,
                None,
            )
        })
        .collect()
}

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
        .map(|d| {
            let derivation_path = identity_key_derivation_path(
                network,
                d.public_key.key_type(),
                identity_index,
                d.public_key.id(),
            )?;
            Ok(NewIdentityKey {
                key: d.public_key,
                private_key: d.private_key,
                derivation_path,
            })
        })
        .collect()
}

/// Derive the keys a new identity registers at `network_version` (SDK post-quantum set when
/// admitted, classical set before that) together with the funding minimum.
pub fn new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    network_version: u32,
) -> Result<NewIdentityKeys, PlatformWalletError> {
    let sdk_keys = sdk_new_identity_keys(seed, network, identity_index)
        .map_err(PlatformWalletError::before_dispatch)?;
    let keys = match check_identity_create_keys(network_version, sdk_keys.iter().map(|k| &k.key)) {
        Ok(()) => sdk_keys,
        Err(IdentityCreateKeysError::NotActive { .. }) => {
            drop(sdk_keys);
            let classical = classical_new_identity_keys(
                seed,
                network,
                identity_index,
                CLASSICAL_NEW_IDENTITY_KEY_COUNT,
            )
            .map_err(PlatformWalletError::before_dispatch)?;
            refuse_keys_the_network_refuses(network_version, classical.iter().map(|k| &k.key))?;
            classical
        }
        Err(refusal) => return Err(identity_create_keys_refusal(refusal)),
    };
    let funding_minimum_credits = funding_minimum_for(&keys, network_version)?;
    Ok(NewIdentityKeys {
        keys,
        network_version,
        funding_minimum_credits,
    })
}

pub(crate) fn funding_minimum_for(
    keys: &[NewIdentityKey],
    network_version: u32,
) -> Result<Credits, PlatformWalletError> {
    identity_funding_minimum(keys.iter().map(|k| &k.key), network_version, 0)
}

pub(crate) fn identity_funding_minimum<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> Result<Credits, PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
    IdentityCreateTransition::estimated_funding_for_keys(keys, user_fee_increase, platform_version)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "could not estimate the credits the identity's keys need: {e}"
            ))
            .before_dispatch()
        })
}

/// [`new_identity_keys`] at the proved current network protocol version, checked against `sdk`.
pub async fn new_identity_keys_now(
    sdk: &Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<NewIdentityKeys, PlatformWalletError> {
    let network_version = sdk
        .network_protocol_version_now()
        .await
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
    let keys = new_identity_keys(seed, network, identity_index, network_version)?;
    refuse_keys_the_sdk_cannot_build(
        sdk.version().protocol_version,
        network_version,
        keys.keys.iter().map(|k| &k.key),
    )?;
    Ok(keys)
}

/// Seedless funding minimum for a new identity at `network_version`, optionally including the
/// DashPay contact-request encryption/decryption key pair.
pub fn new_identity_funding_minimum(
    network: Network,
    include_dashpay_keys: bool,
    network_version: u32,
) -> Result<Credits, PlatformWalletError> {
    let keys = new_identity_keys(&FUNDING_MINIMUM_SEED, network, 0, network_version)?;
    funding_minimum_with_dashpay_keys(keys, network, include_dashpay_keys)
}

/// [`new_identity_funding_minimum`] at the proved current network protocol version.
pub async fn new_identity_funding_minimum_now(
    sdk: &Sdk,
    network: Network,
    include_dashpay_keys: bool,
) -> Result<Credits, PlatformWalletError> {
    let keys = new_identity_keys_now(sdk, &FUNDING_MINIMUM_SEED, network, 0).await?;
    funding_minimum_with_dashpay_keys(keys, network, include_dashpay_keys)
}

fn funding_minimum_with_dashpay_keys(
    keys: NewIdentityKeys,
    network: Network,
    include_dashpay_keys: bool,
) -> Result<Credits, PlatformWalletError> {
    if !include_dashpay_keys {
        return Ok(keys.funding_minimum_credits);
    }
    let first_key_id = keys
        .keys
        .iter()
        .map(|k| k.key.id())
        .max()
        .map_or(0, |last| last.saturating_add(1));
    let master = master_key_from_seed(network, &FUNDING_MINIMUM_SEED)
        .map_err(PlatformWalletError::before_dispatch)?;
    let bounds = ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: DASHPAY_KEYS_DOCUMENT_TYPE.to_string(),
    };
    let mut public_keys: Vec<IdentityPublicKey> = keys.keys.into_iter().map(|k| k.key).collect();
    for (purpose, key_id) in [Purpose::ENCRYPTION, Purpose::DECRYPTION]
        .into_iter()
        .zip(first_key_id..)
    {
        let key = ecdsa_new_identity_key(
            &master,
            network,
            0,
            key_id,
            purpose,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        )
        .map_err(PlatformWalletError::before_dispatch)?;
        public_keys.push(key.key);
    }
    identity_funding_minimum(&public_keys, keys.network_version, 0)
}

impl IdentityWallet {
    /// [`new_identity_keys_now`] on this wallet's SDK/network after verifying `seed` belongs to
    /// this wallet.
    pub async fn new_identity_keys_now(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> Result<NewIdentityKeys, PlatformWalletError> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        new_identity_keys_now(&self.sdk, seed, self.sdk.network, identity_index).await
    }

    /// [`new_identity_funding_minimum_now`] on this wallet's SDK and network.
    pub async fn new_identity_funding_minimum_now(
        &self,
        include_dashpay_keys: bool,
    ) -> Result<Credits, PlatformWalletError> {
        new_identity_funding_minimum_now(&self.sdk, self.sdk.network, include_dashpay_keys).await
    }

    /// Hand each derived key to `persist` under the lifecycle gate while this wallet remains
    /// current, wiping each private key immediately after `persist` returns.
    pub async fn persist_new_identity_keys(
        &self,
        keys: Vec<NewIdentityKey>,
        mut persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> Result<Vec<PersistedNewIdentityKey>, PlatformWalletError> {
        let _gate = self.generation.payment_guard().await;
        let mut persisted = Vec::with_capacity(keys.len());
        for key in keys {
            self.refuse_if_wallet_replaced().await?;
            persist(&key)?;
            let NewIdentityKey {
                key,
                private_key,
                derivation_path,
            } = key;
            drop(private_key);
            persisted.push(PersistedNewIdentityKey {
                key,
                derivation_path,
            });
        }
        Ok(persisted)
    }

    /// Refuse with [`PlatformWalletError::WalletRemovedBeforeKeysStored`] if this handle's
    /// wallet was removed or re-created.
    pub async fn refuse_if_wallet_replaced(&self) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm).map(|_| ()).map_err(|_| {
            PlatformWalletError::WalletRemovedBeforeKeysStored(hex::encode(self.wallet_id))
        })
    }
}

/// On-demand BIP39 seed resolver used after registration acceptance to verify non-secp256k1 key
/// derivation breadcrumbs.
pub type IdentityKeySeedResolver<'a> =
    &'a (dyn Fn() -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> + Send + Sync);

fn takes_a_breadcrumb_once_checked(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && !takes_a_derivation_breadcrumb(key_type)
}

/// Return the IDs of keys requiring seed verification whose derived public key matches `seed`.
pub(crate) fn seed_verified_key_ids<'a>(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    flow: &str,
) -> BTreeSet<KeyID> {
    keys.into_iter()
        .filter(|k| takes_a_breadcrumb_once_checked(k.key_type()))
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

impl IdentityWallet {
    /// Resolve the wallet's seed on demand (only when a key needs verification and the seed
    /// matches this wallet) and return the verified key IDs.
    pub(crate) async fn seed_verified_key_ids_from<'a>(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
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
            .any(|k| takes_a_breadcrumb_once_checked(k.key_type()))
        {
            return BTreeSet::new();
        }
        let seed = match resolve_seed() {
            Ok(seed) => seed,
            Err(e) => {
                tracing::warn!(
                    flow,
                    identity_index,
                    error = %e,
                    "could not read the wallet's seed to check the new identity's keys; the keys \
                     that need the check are stored without a derivation breadcrumb"
                );
                return BTreeSet::new();
            }
        };
        if let Err(e) = self.refuse_a_seed_of_another_wallet(&seed).await {
            tracing::warn!(
                flow,
                identity_index,
                error = %e,
                "the seed given to check the new identity's keys is not shown to be this \
                 wallet's; the keys that need the check are stored without a derivation \
                 breadcrumb"
            );
            return BTreeSet::new();
        }
        seed_verified_key_ids(&seed, self.sdk.network, identity_index, keys, flow)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use dash_sdk::platform::identity_keys::{
        derive_identity_key, NEW_IDENTITY_KEYS, NEW_IDENTITY_KEY_TYPE,
    };
    use dash_sdk::SdkBuilder;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::version::PlatformVersion;
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    use super::*;
    use crate::test_support::{
        test_platform_wallet_manager_on, NoopTestPersister, TEST_PLATFORM_WALLET_MNEMONIC,
    };
    use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
    use crate::wallet::identity::network::signing_key::tests::wallet_with_signing_keys_on;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::PlatformWallet;
    use crate::{seed_for_mnemonic, PaymentDelivery, PlatformWalletManager};

    const SEED: [u8; 64] = [0x5A; 64];
    const NETWORK: Network = Network::Testnet;
    const IDENTITY_INDEX: u32 = 7;

    fn latest() -> u32 {
        PlatformVersion::latest().protocol_version
    }

    fn before_post_quantum_keys() -> u32 {
        let keys: Vec<IdentityPublicKeyInCreation> =
            derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX)
                .expect("SDK keys")
                .iter()
                .map(|k| IdentityPublicKeyInCreation::from(&k.public_key))
                .collect();
        IdentityPublicKeyInCreation::identity_create_active_version_range(&keys).start() - 1
    }

    fn key_ids(keys: &[NewIdentityKey]) -> BTreeSet<KeyID> {
        keys.iter().map(|k| k.key.id()).collect()
    }

    fn sdk_at(sdk_version: u32, network_version: u32) -> Sdk {
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(sdk_version).expect("version"))
            .build()
            .expect("mock SDK");
        sdk.mock_verified_protocol_version(network_version)
            .expect("mock SDK");
        sdk
    }

    fn assert_refused_before_dispatch(error: &PlatformWalletError) {
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    async fn wallet_at_the_latest_version() -> (
        Arc<PlatformWalletManager<NoopTestPersister>>,
        Arc<PlatformWallet>,
    ) {
        let (manager, wallet_id) = test_platform_wallet_manager_on(
            sdk_at(latest(), latest()),
            Arc::new(NoopTestPersister),
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        (manager, wallet)
    }

    #[test]
    fn should_derive_post_quantum_and_classical_keys_and_validate_bounds() {
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
            .unwrap()
            .keys;
        let expected = derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX).unwrap();
        assert_eq!(
            (keys.len(), expected.len()),
            (NEW_IDENTITY_KEYS.len(), NEW_IDENTITY_KEYS.len())
        );
        for (k, exp) in keys.iter().zip(&expected) {
            assert_eq!(
                (
                    &k.key,
                    k.key.key_type(),
                    &*k.private_key,
                    k.private_key.len()
                ),
                (
                    &exp.public_key,
                    NEW_IDENTITY_KEY_TYPE,
                    &*exp.private_key,
                    32
                )
            );
            assert_eq!(k.key.key_type(), KeyType::ML_DSA_65);
            assert_eq!(
                k.derivation_path.to_string(),
                derive_identity_key(&SEED, NETWORK, k.key.key_type(), IDENTITY_INDEX, k.key.id())
                    .unwrap()
                    .path
            );
        }
        check_identity_create_keys(latest(), keys.iter().map(|k| &k.key)).unwrap();

        let before = before_post_quantum_keys();
        let classical = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before)
            .unwrap()
            .keys;
        let master = ExtendedPrivKey::new_master(NETWORK, &SEED).unwrap();
        let roles = [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ];
        assert_eq!(classical.len(), roles.len());
        for (kid, (k, (purpose, level))) in (0u32..).zip(classical.iter().zip(roles)) {
            let path = identity_auth_derivation_path_for_type(
                NETWORK,
                KeyDerivationType::ECDSA,
                IDENTITY_INDEX,
                kid,
            )
            .unwrap();
            let derived = master.derive_priv(&path).unwrap();
            let pubkey = ExtendedPubKey::from_priv(&derived)
                .public_key
                .to_compressed();
            assert_eq!(
                (
                    k.key.id(),
                    k.key.key_type(),
                    k.key.purpose(),
                    k.key.security_level()
                ),
                (kid, KeyType::ECDSA_SECP256K1, purpose, level)
            );
            assert_eq!(
                (k.key.data().as_slice(), k.private_key.as_slice()),
                (pubkey.as_slice(), &derived.private_key.to_bytes()[..])
            );
            assert_eq!(k.derivation_path, path);
            assert_eq!(
                k.derivation_path.to_string(),
                format!("m/9'/1'/5'/0'/0'/{IDENTITY_INDEX}'/{kid}'")
            );
            assert!(!k.key.read_only() && k.key.contract_bounds().is_none());
        }
        check_identity_create_keys(before, classical.iter().map(|k| &k.key)).unwrap();

        let six = classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 6).unwrap();
        assert_eq!(six.len(), 6);
        assert!(six[4..]
            .iter()
            .all(|k| k.key.purpose() == Purpose::AUTHENTICATION
                && k.key.security_level() == SecurityLevel::HIGH));
        assert!(
            classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 3)
                .unwrap()
                .len(),
            3
        );
        assert!(ChildIndex::new((1 << 31) - 1).is_ok());

        for count in [u32::MAX, (1 << 31) + 1] {
            assert!(
                matches!(classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, count).unwrap_err(), PlatformWalletError::InvalidIdentityData(m) if m.contains("Invalid key index"))
            );
        }
        let err = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, u32::MAX).unwrap_err();
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network: u32::MAX,
                ..
            }
        ));
        assert_refused_before_dispatch(&err);
        assert_refused_before_dispatch(
            &new_identity_keys(&SEED, NETWORK, 1 << 31, latest()).unwrap_err(),
        );

        // Seed verification
        assert_eq!(
            seed_verified_key_ids(
                &SEED,
                NETWORK,
                IDENTITY_INDEX,
                keys.iter().map(|k| &k.key),
                "test"
            ),
            key_ids(&keys)
        );
        assert!(seed_verified_key_ids(
            &[0x11; 64],
            NETWORK,
            IDENTITY_INDEX,
            keys.iter().map(|k| &k.key),
            "test"
        )
        .is_empty());
        assert!(seed_verified_key_ids(
            &SEED,
            NETWORK,
            IDENTITY_INDEX + 1,
            keys.iter().map(|k| &k.key),
            "test"
        )
        .is_empty());
        assert!(seed_verified_key_ids(
            &SEED,
            NETWORK,
            IDENTITY_INDEX,
            classical.iter().map(|k| &k.key),
            "test"
        )
        .is_empty());

        // Funding minimum matches estimate with & without DashPay pair
        for version in [latest(), before] {
            let pv = PlatformVersion::get(version).unwrap();
            let set = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).unwrap();
            assert_eq!(set.network_version, version);
            let mut pks: Vec<IdentityPublicKey> = set.keys.iter().map(|k| k.key.clone()).collect();
            assert_eq!(
                set.funding_minimum_credits,
                IdentityCreateTransition::estimated_funding_for_keys(&pks, 0, pv).unwrap()
            );
            assert!(
                set.funding_minimum_credits
                    >= IdentityCreateTransition::estimated_fee_for_keys(&pks, 0, pv).unwrap()
            );
            assert_eq!(
                new_identity_funding_minimum(NETWORK, false, version).unwrap(),
                set.funding_minimum_credits
            );
            let bounds = ContractBounds::SingleContractDocumentType {
                id: SystemDataContract::Dashpay.id(),
                document_type_name: "contactRequest".into(),
            };
            for (id, purpose) in
                (pks.len() as KeyID..).zip([Purpose::ENCRYPTION, Purpose::DECRYPTION])
            {
                pks.push(
                    IdentityPublicKeyV0 {
                        id,
                        purpose,
                        security_level: SecurityLevel::MEDIUM,
                        contract_bounds: Some(bounds.clone()),
                        key_type: KeyType::ECDSA_SECP256K1,
                        data: vec![2; 33].into(),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            let with_dp = new_identity_funding_minimum(NETWORK, true, version).unwrap();
            assert_eq!(
                with_dp,
                IdentityCreateTransition::estimated_funding_for_keys(&pks, 0, pv).unwrap()
            );
            assert!(with_dp > set.funding_minimum_credits);
        }
    }

    #[tokio::test]
    async fn should_resolve_network_version_verify_seed_and_fence_key_persistence() {
        let keys =
            new_identity_keys_now(&sdk_at(latest(), latest()), &SEED, NETWORK, IDENTITY_INDEX)
                .await
                .unwrap()
                .keys;
        assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
        assert!(keys.iter().all(|k| k.key.key_type() == KeyType::ML_DSA_65));

        let before = before_post_quantum_keys();
        let keys = new_identity_keys_now(&sdk_at(latest(), before), &SEED, NETWORK, IDENTITY_INDEX)
            .await
            .unwrap()
            .keys;
        assert_eq!(keys.len(), CLASSICAL_NEW_IDENTITY_KEY_COUNT as usize);
        assert!(keys
            .iter()
            .all(|k| k.key.key_type() == KeyType::ECDSA_SECP256K1));

        let err = new_identity_keys_now(
            &SdkBuilder::new_mock().build().unwrap(),
            &SEED,
            NETWORK,
            IDENTITY_INDEX,
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::Sdk(_)
        ));
        assert_refused_before_dispatch(&err);

        // Pinned SDK below network version refused
        let pinned_sdk = sdk_at(before, latest());
        let err = new_identity_keys_now(&pinned_sdk, &SEED, NETWORK, IDENTITY_INDEX)
            .await
            .unwrap_err();
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::IdentityKeysNeedNewerSdkVersion { sdk_version, network_version, active_from } if *sdk_version == before && *network_version == latest() && *active_from == before + 1)
        );
        assert_refused_before_dispatch(&err);
        assert!(matches!(
            new_identity_funding_minimum_now(&pinned_sdk, NETWORK, true)
                .await
                .unwrap_err()
                .dispatched_source(),
            PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. }
        ));

        // Lazy seed check only runs when PQ keys present
        const WALLET_SEED: [u8; 64] = [7; 64];
        let wallet = wallet_with_signing_keys_on(
            SdkBuilder::new_mock().build().unwrap(),
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let iw = wallet.identity();
        let asked = AtomicUsize::new(0);
        let resolve = || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(Zeroizing::new(WALLET_SEED))
        };
        let cl = new_identity_keys(&WALLET_SEED, iw.sdk.network, IDENTITY_INDEX, before)
            .unwrap()
            .keys;
        assert!(iw
            .seed_verified_key_ids_from(
                Some(&resolve),
                IDENTITY_INDEX,
                cl.iter().map(|k| &k.key),
                "test"
            )
            .await
            .is_empty());
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        let pq = new_identity_keys(&WALLET_SEED, iw.sdk.network, IDENTITY_INDEX, latest())
            .unwrap()
            .keys;
        assert_eq!(
            iw.seed_verified_key_ids_from(
                Some(&resolve),
                IDENTITY_INDEX,
                pq.iter().map(|k| &k.key),
                "test"
            )
            .await,
            key_ids(&pq)
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let unreadable = || Err(PlatformWalletError::KeyDerivation("locked".into()));
        assert!(iw
            .seed_verified_key_ids_from(
                Some(&unreadable),
                IDENTITY_INDEX,
                pq.iter().map(|k| &k.key),
                "test"
            )
            .await
            .is_empty());
        assert!(iw
            .seed_verified_key_ids_from(None, IDENTITY_INDEX, pq.iter().map(|k| &k.key), "test")
            .await
            .is_empty());
        let foreign = new_identity_keys(&SEED, iw.sdk.network, IDENTITY_INDEX, latest())
            .unwrap()
            .keys;
        let foreign_seed = || Ok(Zeroizing::new(SEED));
        assert!(iw
            .seed_verified_key_ids_from(
                Some(&foreign_seed),
                IDENTITY_INDEX,
                foreign.iter().map(|k| &k.key),
                "test"
            )
            .await
            .is_empty());

        // Seed mismatch refused; own seed succeeds; persistence stops on first error & fences removed/replaced wallet
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
        let (_m, w) = wallet_at_the_latest_version().await;
        let err = w
            .identity()
            .new_identity_keys_now(&[0x11; 64], 0)
            .await
            .unwrap_err();
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::SeedMismatch { .. }
        ));
        assert_refused_before_dispatch(&err);

        let keys = w.identity().new_identity_keys_now(&seed, 0).await.unwrap();
        assert_eq!(keys.keys.len(), NEW_IDENTITY_KEYS.len());
        let expected: Vec<_> = keys
            .keys
            .iter()
            .map(|k| (k.key.id(), k.derivation_path.clone()))
            .collect();
        let mut stored = Vec::new();
        let persisted = w
            .identity()
            .persist_new_identity_keys(keys.keys, |k| {
                stored.push(k.key.id());
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            stored,
            expected.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        );
        assert_eq!(
            persisted
                .iter()
                .map(|k| (k.key.id(), k.derivation_path.clone()))
                .collect::<Vec<_>>(),
            expected
        );

        let keys2 = w.identity().new_identity_keys_now(&seed, 0).await.unwrap();
        let mut calls = 0;
        let err = w
            .identity()
            .persist_new_identity_keys(keys2.keys, |_| {
                calls += 1;
                Err(PlatformWalletError::Persistence("refused".into()))
            })
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::Persistence(_)) && calls == 1);

        for recreate in [false, true] {
            let (manager, wallet) = wallet_at_the_latest_version().await;
            let iw = wallet.identity().clone();
            let keys = iw.new_identity_keys_now(&seed, 0).await.unwrap();
            manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
            if recreate {
                manager
                    .create_wallet_from_seed_bytes(
                        NETWORK,
                        &seed,
                        WalletAccountCreationOptions::Default,
                        Some(0),
                    )
                    .await
                    .unwrap();
            }
            let mut calls = 0;
            let err = iw
                .persist_new_identity_keys(keys.keys, |_| {
                    calls += 1;
                    Ok(())
                })
                .await
                .unwrap_err();
            assert!(
                matches!(err, PlatformWalletError::WalletRemovedBeforeKeysStored(_)) && calls == 0
            );
            assert_refused_before_dispatch(&err);
            if recreate {
                assert!(iw.refuse_if_wallet_replaced().await.is_err());
            }
        }
    }
}
