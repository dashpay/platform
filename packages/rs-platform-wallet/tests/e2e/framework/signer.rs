//! Seed-backed `Signer<IdentityPublicKey>` for the e2e harness, plus the
//! keys a test identity registers or adds: [`fresh_identity_keys`] for a
//! new identity and [`added_identity_key`] for an identity update, each of
//! the types the network admits at its protocol version.
//!
//! secp256k1 identity keys use DIP-9
//! (`m/9'/coin_type'/5'/0'/ECDSA'/identity_index'/key_index'`); the
//! post-quantum ones are derived and signed by the SDK's seed helpers.
//!
//! Note: `Signer<PlatformAddress>` is provided directly by `SimpleSigner`
//! (built via `super::make_platform_signer`) and no longer needs a wrapper.

use std::collections::BTreeMap;

use async_trait::async_trait;
use dash_sdk::platform::identity_keys::{
    derive_identity_key as derive_seed_identity_key, derive_identity_signing_keys,
    sign_with_seed_identity_key, NEW_IDENTITY_KEYS,
};
use dash_sdk::Sdk;
use dpp::address_funds::AddressWitness;
use dpp::dashcore::signer as core_signer;
use dpp::fee::Credits;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::util::hash::ripemd160_sha256;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::Network;
use platform_wallet::NewIdentityKeys;
use simple_signer::signer::SimpleSigner;

use super::signer_derivation::from_seed_for_identity;
use super::{FrameworkError, FrameworkResult};

/// Default gap window pre-derived at construction
/// (matches `key-wallet`'s `DIP17_GAP_LIMIT`).
pub const DEFAULT_GAP_LIMIT: u32 = 20;

/// Seed-backed [`Signer<IdentityPublicKey>`] for one DIP-9 identity slot.
///
/// secp256k1 keys: composes [`from_seed_for_identity`], which populates
/// `inner.address_private_keys` with `(ripemd160_sha256(pubkey), secret)`
/// pairs for `key_index ∈ 0..gap_limit`; the trait impl looks up by
/// hashing the [`IdentityPublicKey::data`] field. Every other key type the
/// seed derives is signed by the SDK's `sign_with_seed_identity_key`.
#[derive(Clone)]
pub struct SeedBackedIdentitySigner {
    inner: SimpleSigner,
    seed: [u8; 64],
    network: Network,
    identity_index: u32,
}

impl std::fmt::Debug for SeedBackedIdentitySigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeedBackedIdentitySigner")
            .field("network", &self.network)
            .field("identity_index", &self.identity_index)
            .finish_non_exhaustive()
    }
}

impl SeedBackedIdentitySigner {
    /// Build a signer for the DIP-9 identity at `identity_index`,
    /// pre-deriving `key_index ∈ 0..DEFAULT_GAP_LIMIT` ECDSA auth keys.
    pub fn new(
        seed_bytes: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> FrameworkResult<Self> {
        Self::new_with_gap(seed_bytes, network, identity_index, DEFAULT_GAP_LIMIT)
    }

    /// Same as [`Self::new`] with an explicit gap window. The window
    /// counts identity-key indices, not address indices.
    pub fn new_with_gap(
        seed_bytes: &[u8; 64],
        network: Network,
        identity_index: u32,
        gap_limit: u32,
    ) -> FrameworkResult<Self> {
        let inner = from_seed_for_identity(seed_bytes, network, identity_index, gap_limit)?;
        Ok(Self {
            inner,
            seed: *seed_bytes,
            network,
            identity_index,
        })
    }

    /// DIP-9 identity index this signer is bound to.
    pub fn identity_index(&self) -> u32 {
        self.identity_index
    }

    /// Number of pre-derived identity keys currently in the cache.
    pub fn cached_key_count(&self) -> usize {
        self.inner.address_private_keys.len()
    }

    /// Insert a freshly-derived identity-key secret into the inner
    /// [`SimpleSigner`]'s `address_private_keys` cache so subsequent
    /// `Signer<IdentityPublicKey>` calls can resolve the matching
    /// [`IdentityPublicKey`].
    ///
    /// Used by the ID-004 key-rotation helper after a new auth key
    /// has been derived via [`derive_identity_key`] outside the
    /// initial gap window. `public_key` must be the 33-byte
    /// compressed `secp256k1::PublicKey` produced alongside `secret`
    /// — the cache is keyed on `ripemd160_sha256(pubkey)`, mirroring
    /// the construction-time pre-population in
    /// [`from_seed_for_identity`].
    pub fn inject_identity_key(&mut self, public_key: &[u8; 33], secret: [u8; 32]) {
        let pkh = ripemd160_sha256(public_key.as_slice());
        self.inner.add_address_key(pkh, secret);
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for SeedBackedIdentitySigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if identity_key_lookup(key).is_none() {
            return sign_with_seed_identity_key(
                &self.seed,
                self.network,
                self.identity_index,
                key,
                data,
            )
            .map_err(|err| ProtocolError::Generic(format!("SeedBackedIdentitySigner: {err}")))?
            .map(BinaryData::from)
            .ok_or_else(|| {
                ProtocolError::Generic(format!(
                    "SeedBackedIdentitySigner: the seed does not derive {} key {} of identity \
                     index {}",
                    key.key_type(),
                    key.id(),
                    self.identity_index
                ))
            });
        }
        let secret = lookup_identity_secret(&self.inner, key)?;
        let signature = core_signer::sign(data, &secret)?;
        Ok(signature.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        // Identity-key signers never produce platform-address witnesses —
        // the DPP signer trait forces both methods on a single impl.
        Err(ProtocolError::Generic(
            "SeedBackedIdentitySigner: AddressWitness is not produced by an identity signer".into(),
        ))
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        match identity_key_lookup(key) {
            Some(pkh) => self.inner.address_private_keys.contains_key(&pkh),
            None => {
                derive_identity_signing_keys(&self.seed, self.network, self.identity_index, [key])
                    .is_ok_and(|held| !held.is_empty())
            }
        }
    }
}

/// Compute the `address_private_keys` lookup key for an
/// [`IdentityPublicKey`].
///
/// `from_seed_for_identity` keys its cache by
/// `ripemd160_sha256(compressed_pubkey)` — so for `ECDSA_SECP256K1` we
/// hash `key.data()` (the raw pubkey), but for `ECDSA_HASH160`
/// `key.data()` is **already** the 20-byte hash and re-hashing would
/// produce `hash160(hash160(pubkey))`, which would never match.
/// Returns `None` for unsupported key types.
fn identity_key_lookup(key: &IdentityPublicKey) -> Option<[u8; 20]> {
    match key.key_type() {
        KeyType::ECDSA_SECP256K1 => Some(ripemd160_sha256(key.data().as_slice())),
        KeyType::ECDSA_HASH160 => key.data().as_slice().try_into().ok(),
        _ => None,
    }
}

/// Resolve an [`IdentityPublicKey`] to its pre-derived 32-byte secret,
/// or surface a [`ProtocolError`] naming the missing fingerprint.
#[allow(clippy::result_large_err)]
fn lookup_identity_secret(
    inner: &SimpleSigner,
    key: &IdentityPublicKey,
) -> Result<[u8; 32], ProtocolError> {
    let pkh = identity_key_lookup(key).ok_or_else(|| {
        ProtocolError::Generic(format!(
            "SeedBackedIdentitySigner: unsupported key type {:?}",
            key.key_type()
        ))
    })?;
    inner
        .address_private_keys
        .get(&pkh)
        .copied()
        .ok_or_else(|| {
            ProtocolError::Generic(format!(
                "SeedBackedIdentitySigner: identity key {} not in pre-derived gap window",
                hex::encode(pkh)
            ))
        })
}

/// Build a fully-formed [`IdentityPublicKey`] for a placeholder
/// identity at the DIP-9 slot
/// `m/9'/coin_type'/5'/0'/ECDSA'/identity_index'/key_index'`.
///
/// Top-level helper — not bound to a [`SeedBackedIdentitySigner`]
/// instance — so call sites can build a placeholder identity from a
/// seed without instantiating the signer first. The returned key has
/// `id = key_index as KeyID` (the canonical convention at
/// registration — DPP assigns key ids sequentially starting at 0),
/// `read_only = false`, `disabled_at = None`, `contract_bounds = None`,
/// `key_type = ECDSA_SECP256K1` (the only DIP-9 derivation type this
/// helper supports).
pub fn derive_identity_key(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_index: u32,
    purpose: Purpose,
    security_level: SecurityLevel,
) -> FrameworkResult<IdentityPublicKey> {
    use key_wallet::wallet::root_extended_keys::RootExtendedPrivKey;
    use platform_wallet::wallet::identity::network::derive_ecdsa_identity_auth_keypair_from_master;

    let root_priv = RootExtendedPrivKey::new_master(seed).map_err(|err| {
        FrameworkError::Wallet(format!(
            "derive_identity_key: invalid seed for root xpriv: {err}"
        ))
    })?;
    let master = root_priv.to_extended_priv_key(network);
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(&master, network, identity_index, key_index)
            .map_err(|err| {
                FrameworkError::Wallet(format!(
                    "derive_identity_key: derive ({identity_index}, {key_index}): {err}"
                ))
            })?;
    let v0 = IdentityPublicKeyV0 {
        id: key_index as KeyID,
        purpose,
        security_level,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(derived.public_key.to_vec()),
        disabled_at: None,
    };
    Ok(IdentityPublicKey::V0(v0))
}

/// The keys a fresh test identity registers: the base wallet's set for the
/// protocol version the network runs (`new_identity_keys_now`), classical
/// below 16 and post-quantum from 16. The two sets number their roles
/// differently, so keys are picked by role ([`Self::role`]), never by id.
#[derive(Clone, Debug)]
pub struct FreshIdentityKeys {
    /// Every key of the set, by key id: what the identity create carries.
    pub keys: BTreeMap<KeyID, IdentityPublicKey>,
    /// Credits an asset-lock-funded identity create carrying [`Self::keys`] needs.
    pub funding_minimum_credits: Credits,
    /// The protocol version the network ran when the set was picked.
    pub network_version: u32,
}

impl From<NewIdentityKeys> for FreshIdentityKeys {
    fn from(set: NewIdentityKeys) -> Self {
        Self {
            keys: set
                .keys
                .into_iter()
                .map(|new| (new.key.id(), new.key))
                .collect(),
            funding_minimum_credits: set.funding_minimum_credits,
            network_version: set.network_version,
        }
    }
}

impl FreshIdentityKeys {
    /// The key of `purpose` at `security_level` that no contract binds.
    pub fn role(
        &self,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> FrameworkResult<IdentityPublicKey> {
        self.keys
            .values()
            .find(|key| {
                key.purpose() == purpose
                    && key.security_level() == security_level
                    && key.contract_bounds().is_none()
            })
            .cloned()
            .ok_or_else(|| {
                FrameworkError::Wallet(format!(
                    "the new identity's keys have no {purpose:?} {security_level:?} key"
                ))
            })
    }

    /// Credits an address-funded create of [`Self::keys`] takes from its
    /// funding address on top of the identity's funding: dpp's estimate for
    /// one input and no output at the network's version, which errs high.
    pub fn address_registration_fee(&self) -> FrameworkResult<Credits> {
        let platform_version = PlatformVersion::get(self.network_version).map_err(|err| {
            FrameworkError::Wallet(format!(
                "protocol version {} for the registration fee: {err}",
                self.network_version
            ))
        })?;
        IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
            self.keys.values(),
            1,
            false,
            0,
            platform_version,
        )
        .map_err(|err| FrameworkError::Wallet(format!("estimating the registration fee: {err}")))
    }
}

/// [`FreshIdentityKeys`] of the identity at `identity_index` of `seed`, at
/// the protocol version `sdk`'s network runs now.
pub async fn fresh_identity_keys(
    sdk: &Sdk,
    seed: &[u8; 64],
    identity_index: u32,
) -> FrameworkResult<FreshIdentityKeys> {
    platform_wallet::new_identity_keys_now(sdk, seed, sdk.network, identity_index)
        .await
        .map(FreshIdentityKeys::from)
        .map_err(|err| {
            FrameworkError::Wallet(format!(
                "the keys of new identity index {identity_index}: {err}"
            ))
        })
}

/// A key of `purpose` at `security_level` and `key_id` for the identity at
/// `identity_index` to add with an identity update at `network_version`: of
/// the type a new identity registers in that role once the network has it
/// (`NEW_IDENTITY_KEYS`), the secp256k1 key of [`derive_identity_key`]
/// before.
pub fn added_identity_key(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_id: KeyID,
    purpose: Purpose,
    security_level: SecurityLevel,
    network_version: u32,
) -> FrameworkResult<IdentityPublicKey> {
    let Some(key_type) = NEW_IDENTITY_KEYS
        .iter()
        .find(|(role_purpose, role_level, key_type)| {
            *role_purpose == purpose
                && *role_level == security_level
                && key_type.initial_protocol_version() <= network_version
        })
        .map(|(_, _, key_type)| *key_type)
    else {
        return derive_identity_key(
            seed,
            network,
            identity_index,
            key_id,
            purpose,
            security_level,
        );
    };
    let derived = derive_seed_identity_key(seed, network, key_type, identity_index, key_id)
        .map_err(|err| {
            FrameworkError::Wallet(format!(
                "deriving {key_type} key {key_id} of identity index {identity_index}: {err}"
            ))
        })?;
    Ok(IdentityPublicKeyV0 {
        id: key_id,
        purpose,
        security_level,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: BinaryData::new(derived.public_key_data),
        disabled_at: None,
    }
    .into())
}

/// Seed-backed [`key_wallet::signer::Signer`] (Core ECDSA) for the e2e
/// harness — the Core-side analog of [`SeedBackedIdentitySigner`].
///
/// Derives the signing secret on demand from a 64-byte BIP-39 seed for
/// whatever [`DerivationPath`] the transaction builder requests, so it
/// works for funding-input P2PKH paths and asset-lock credit-output
/// paths alike without a pre-derived gap window. This is the test
/// equivalent of production's `MnemonicResolverCoreSigner` (whose key
/// material instead flows through the Keychain-resolver FFI vtable).
#[derive(Clone)]
pub struct SeedBackedCoreSigner {
    seed: [u8; 64],
    network: Network,
}

impl std::fmt::Debug for SeedBackedCoreSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeedBackedCoreSigner")
            .field("network", &self.network)
            .finish_non_exhaustive()
    }
}

impl SeedBackedCoreSigner {
    /// Build a Core signer bound to `seed` and `network`.
    pub fn new(seed: [u8; 64], network: Network) -> Self {
        Self { seed, network }
    }

    /// Derive the ECDSA secret at `path` from the bound seed. Exposed to
    /// the framework so the asset-lock bootstrap (E5) can materialise the
    /// credit-output private key `fund_from_asset_lock` requires — a
    /// test-only step (the harness owns the seed; production keeps keys
    /// inside the signer).
    pub(super) fn derive_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::dashcore::ecdsa::EcdsaSecretKey, String> {
        use key_wallet::wallet::root_extended_keys::RootExtendedPrivKey;

        let root_priv = RootExtendedPrivKey::new_master(&self.seed)
            .map_err(|e| format!("SeedBackedCoreSigner: invalid seed: {e}"))?;
        let master = root_priv.to_extended_priv_key(self.network);
        let xpriv = master
            .derive_priv(path)
            .map_err(|e| format!("SeedBackedCoreSigner: derive_priv({path}): {e}"))?;
        Ok(xpriv.private_key.clone())
    }
}

#[async_trait]
impl key_wallet::signer::Signer for SeedBackedCoreSigner {
    type Error = String;

    fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
        static METHODS: &[key_wallet::signer::SignerMethod] =
            &[key_wallet::signer::SignerMethod::Digest];
        METHODS
    }

    async fn sign_ecdsa(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        sighash: [u8; 32],
    ) -> Result<
        (
            key_wallet::dashcore::ecdsa::EcdsaSignature,
            key_wallet::dashcore::ecdsa::EcdsaPublicKey,
        ),
        Self::Error,
    > {
        let secret = self.derive_secret(path)?;
        Ok((secret.sign(&sighash), secret.public_key()))
    }

    async fn public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::dashcore::ecdsa::EcdsaPublicKey, Self::Error> {
        Ok(self.derive_secret(path)?.public_key())
    }
}

#[async_trait]
impl key_wallet::signer::ExtendedPubKeySigner for SeedBackedCoreSigner {
    /// Re-derive the xpriv at `path` (same seed-walk as [`Self::derive_secret`],
    /// but keeping the chain code) and drop the private half — the harness
    /// owns the seed, so exporting an xpub costs nothing extra here (a real
    /// HSM-backed signer would instead refuse paths it can't safely export).
    async fn extended_public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::ExtendedPubKey, Self::Error> {
        use key_wallet::bip32::ExtendedPubKey;
        use key_wallet::wallet::root_extended_keys::RootExtendedPrivKey;

        let root_priv = RootExtendedPrivKey::new_master(&self.seed)
            .map_err(|e| format!("SeedBackedCoreSigner: invalid seed: {e}"))?;
        let master = root_priv.to_extended_priv_key(self.network);
        let xpriv = master
            .derive_priv(path)
            .map_err(|e| format!("SeedBackedCoreSigner: derive_priv({path}): {e}"))?;
        Ok(ExtendedPubKey::from_priv(&xpriv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::platform::identity_keys::check_identity_create_keys;
    use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;

    const SEED: [u8; 64] = [41u8; 64];
    const IDENTITY_INDEX: u32 = 3;

    /// A mock SDK that builds at `protocol_version`, the version its network runs.
    fn mock_sdk_at(protocol_version: u32) -> Sdk {
        let version =
            dpp::version::PlatformVersion::get(protocol_version).expect("a known version");
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(protocol_version)
            .expect("a mock network version");
        sdk
    }

    /// A fresh test identity registers keys the network admits at protocol versions 15 and 16
    /// (no lasting classical key at 16), holding every role the harness signs with, and the
    /// harness signer signs each of them that signs.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_register_keys_the_network_admits_and_sign_them_at_15_and_16() {
        for version in [15, 16] {
            let sdk = mock_sdk_at(version);
            let fresh = fresh_identity_keys(&sdk, &SEED, IDENTITY_INDEX)
                .await
                .expect("the new identity's keys");
            check_identity_create_keys(version, fresh.keys.values())
                .unwrap_or_else(|err| panic!("keys refused at {version}: {err:?}"));
            assert_eq!(fresh.network_version, version);
            assert!(fresh.address_registration_fee().expect("a fee estimate") > 0);
            for (purpose, level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            ] {
                fresh
                    .role(purpose, level)
                    .unwrap_or_else(|err| panic!("{err} at {version}"));
            }
            let signer = SeedBackedIdentitySigner::new(&SEED, sdk.network, IDENTITY_INDEX)
                .expect("an identity signer");
            for key in fresh
                .keys
                .values()
                .filter(|key| key.key_type().signs_with_private_key())
            {
                assert!(signer.can_sign_with(key), "key {} at {version}", key.id());
                signer
                    .sign(key, b"payload")
                    .await
                    .unwrap_or_else(|err| panic!("key {} at {version}: {err}", key.id()));
            }
        }
    }

    /// A key added by an identity update is secp256k1 at protocol version 15 and the
    /// post-quantum type of its role at 16, and the harness signer signs it either way.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_add_a_key_of_the_type_the_network_admits_at_15_and_16() {
        for (version, transfer_type) in [(15, KeyType::ECDSA_SECP256K1), (16, KeyType::ML_DSA_65)] {
            let key = added_identity_key(
                &SEED,
                Network::Testnet,
                IDENTITY_INDEX,
                7,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                version,
            )
            .expect("an added key");
            assert_eq!((key.id(), key.key_type()), (7, transfer_type));
            let signer = SeedBackedIdentitySigner::new(&SEED, Network::Testnet, IDENTITY_INDEX)
                .expect("an identity signer");
            signer
                .sign(&key, b"payload")
                .await
                .unwrap_or_else(|err| panic!("added key at {version}: {err}"));
        }
    }

    /// An identity the harness registered before protocol version 16, with the secp256k1
    /// MASTER key of DIP-9's path, is among those its identity index is looked up by.
    #[test]
    fn should_look_a_legacy_master_key_up_by_its_identity_index() {
        let legacy_master = derive_identity_key(
            &SEED,
            Network::Testnet,
            IDENTITY_INDEX,
            0,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
        )
        .expect("the legacy MASTER key");
        let legacy_hash = legacy_master.public_key_hash().expect("a key hash");
        let hashes = dash_sdk::platform::identity_keys::master_key_hashes(
            &SEED,
            Network::Testnet,
            IDENTITY_INDEX,
        )
        .expect("the MASTER key hashes");
        assert!(hashes.iter().any(|asked| asked.hash == legacy_hash));
    }
}
