//! Identity wallet for managing Platform identities + DashPay state.
//!
//! Provides methods for the full identity lifecycle: registration, discovery
//! (gap-limit scan), top-up, withdrawal, credit transfer — **plus** the
//! DashPay-contract operations that live on the same identity (contact
//! requests, contacts, payments, profile, account labels).
//!
//! Historically DashPay lived on a separate `DashPayWallet<B>` facade, but
//! both views operated on the same underlying state (a single
//! [`ManagedIdentity`](crate::wallet::identity::ManagedIdentity) carries
//! both identity fields and DashPay fields). The two facades were merged to
//! cut handle-juggling at the FFI boundary and to give the DashPay
//! operations access to the same asset-lock / signer plumbing the identity
//! lifecycle already uses.
//!
//! The `B` generic parameter picks the transaction broadcaster used by
//! DashPay payment operations (`send_payment`). It defaults to
//! [`SpvBroadcaster`] — the only production broadcaster — so the majority
//! of call sites don't need to name it. Asset-lock funding still pins to
//! `SpvBroadcaster` because the [`AssetLockManager`] itself is pinned; that
//! invariant lives in `PlatformWallet::new`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use dash_sdk::platform::identity_keys;
use dashcore::crypto::ecdsa::EcdsaPublicKey as PublicKey;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::hardened_derivation;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use key_wallet::bip32::{
    ApplicationKeyPurpose, ChildIndex, ChildNumber, DerivationPath, Error as Bip32Error,
    ExtendedPrivKey, KeyDerivationType,
};
use key_wallet::dip9::{
    FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_ENCRYPTION,
    FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_SESSION_AUTHENTICATION,
    IDENTITY_AUTHENTICATION_PATH_MAINNET, IDENTITY_AUTHENTICATION_PATH_TESTNET,
};
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::error::PlatformWalletError;
use crate::outbox::Outbox;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::{
    identity_key_derivation, identity_key_with_data, identity_private_key_match,
    signs_with_derived_identity_key, IdentityKeyDerivation, IdentityPrivateKeyMatch,
};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Default gap limit for identity discovery scanning.
///
/// Promoted to `pub` so external consumers (in particular the FFI
/// crate's identity-registration-key preview path) can align their
/// preview slot count with the scan window `discover()` walks. Keep
/// this and [`MASTER_KEY_INDEX`] as the single source of truth for
/// the discovery-scan policy. The SDK's (`identity_keys::IDENTITY_GAP_LIMIT`),
/// which the JavaScript SDK's identity search uses too.
pub const IDENTITY_GAP_LIMIT: u32 = identity_keys::IDENTITY_GAP_LIMIT;

/// Identity-authentication key index that the discovery scan probes
/// and that every identity this crate registers uses as its MASTER
/// auth key. Public so preview helpers can align on the same slot. The
/// SDK's (`identity_keys::MASTER_KEY_ID`), which its own lookups of an
/// identity index derive the MASTER key at.
pub const MASTER_KEY_INDEX: u32 = identity_keys::MASTER_KEY_ID;

/// Build the DIP-9 identity-authentication derivation path for the
/// given `(identity_index, key_index)` on `network`.
///
/// Path format: `m/9'/COIN_TYPE'/5'/0'/ECDSA'/identity_index'/key_index'`
/// where `COIN_TYPE'` picks mainnet vs testnet. ECDSA is hardcoded —
/// this is the only derivation type the discovery scan probes today.
pub(crate) fn identity_auth_derivation_path(
    network: key_wallet::Network,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        key_index,
    )
}

/// Build the DIP-9 identity-authentication derivation path for the
/// given `(key_derivation_type, identity_index, key_index)` on
/// `network`. Generalizes the ECDSA-hardcoded
/// [`identity_auth_derivation_path`] so callers building keys for
/// different key types (BLS, EdDSA) can reach the right slot.
///
/// Path format:
/// `m/9'/COIN_TYPE'/5'/0'/key_derivation_type'/identity_index'/key_index'`
///
/// Promoted to `pub` so the FFI crate's mnemonic-driven derivation
/// path can call the library version instead of duplicating the
/// path-building logic.
pub fn identity_auth_derivation_path_for_type(
    network: key_wallet::Network,
    key_derivation_type: KeyDerivationType,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let base_path: DerivationPath = match network {
        key_wallet::Network::Mainnet => IDENTITY_AUTHENTICATION_PATH_MAINNET,
        _ => IDENTITY_AUTHENTICATION_PATH_TESTNET,
    }
    .into();

    let key_type_index: u32 = key_derivation_type.into();

    Ok(base_path.extend([
        ChildIndex::new(key_type_index)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Invalid key type index: {}", e))
            })?,
        ChildIndex::new(identity_index)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Invalid identity index: {}", e))
            })?,
        ChildIndex::new(key_index)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Invalid key index: {}", e))
            })?,
    ]))
}

/// A DashPay Connect key: the DIP-13 application sub-features
/// (dashpay/dips#191), whose paths key-wallet builds. Identity, request and
/// contract ids are DIP-14 256-bit children, so two devices restored from
/// one seed derive the same key without coordination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectKey {
    /// `m/9'/coin'/5'/6'/0'/identity_id'/request_id'`; `request_id` is
    /// `hash256` of the app's ephemeral public key.
    SessionAuthentication {
        identity_id: Identifier,
        request_id: [u8; 32],
    },
    /// `m/9'/coin'/5'/7'/0'/identity_id'/contract_id'/purpose'/rotation'`:
    /// one half of the encryption pair an identity holds for a contract.
    /// `rotation` is a 31-bit hardened index, `0` for the first pair; each
    /// rotation is a fresh pair. Derive new keys with this variant.
    AppEncryption {
        identity_id: Identifier,
        contract_id: [u8; 32],
        purpose: ApplicationKeyPurpose,
        rotation: u32,
    },
    /// The pre-rotation layout
    /// `m/9'/coin'/5'/7'/0'/identity_id'/contract_id'/purpose'`, without the
    /// trailing `rotation'` level. Only for recognising keys registered on
    /// testnet/devnet before DIP-13 gained that level; never derive new keys
    /// here.
    AppEncryptionLegacy {
        identity_id: Identifier,
        contract_id: [u8; 32],
        purpose: ApplicationKeyPurpose,
    },
}

impl ConnectKey {
    /// Build a key from the raw DIP-13 levels a foreign caller (FFI, JNI)
    /// passes, validating the combination:
    ///
    /// - `sub_feature` `6` with `purpose` `0` and `rotation` `0`:
    ///   [`SessionAuthentication`](Self::SessionAuthentication), `leaf` is the
    ///   request id (the path has no purpose or rotation level);
    /// - `sub_feature` `7` with `purpose` `1` (ENCRYPTION) or `2`
    ///   (DECRYPTION) and a 31-bit `rotation`:
    ///   [`AppEncryption`](Self::AppEncryption), `leaf` is the contract id.
    ///
    /// Anything else is [`PlatformWalletError::InvalidParameter`]. The
    /// pre-rotation layout is never selected here; it has its own explicit
    /// constructor, [`legacy_app_encryption_from_parts`](Self::legacy_app_encryption_from_parts).
    pub fn from_parts(
        sub_feature: u32,
        identity_id: Identifier,
        leaf: [u8; 32],
        purpose: u32,
        rotation: u32,
    ) -> Result<Self, PlatformWalletError> {
        match (sub_feature, purpose, rotation) {
            (FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_SESSION_AUTHENTICATION, 0, 0) => {
                Ok(ConnectKey::SessionAuthentication {
                    identity_id,
                    request_id: leaf,
                })
            }
            (FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_ENCRYPTION, purpose, rotation) => {
                let purpose = app_encryption_purpose(purpose)?;
                hardened_rotation(rotation)?;
                Ok(ConnectKey::AppEncryption {
                    identity_id,
                    contract_id: leaf,
                    purpose,
                    rotation,
                })
            }
            (sub_feature, purpose, rotation) => {
                Err(PlatformWalletError::InvalidParameter(format!(
                "sub_feature {sub_feature} with purpose {purpose} and rotation {rotation} is not \
                 a DashPay Connect key (6 with purpose 0 and rotation 0, or 7 with purpose 1 \
                 or 2)"
            )))
            }
        }
    }

    /// Build a pre-rotation [`AppEncryptionLegacy`](Self::AppEncryptionLegacy)
    /// key from a raw `purpose` (`1` ENCRYPTION or `2` DECRYPTION); anything
    /// else is [`PlatformWalletError::InvalidParameter`].
    pub fn legacy_app_encryption_from_parts(
        identity_id: Identifier,
        contract_id: [u8; 32],
        purpose: u32,
    ) -> Result<Self, PlatformWalletError> {
        Ok(ConnectKey::AppEncryptionLegacy {
            identity_id,
            contract_id,
            purpose: app_encryption_purpose(purpose)?,
        })
    }

    /// The key's derivation path on `network`. Fails with
    /// [`PlatformWalletError::InvalidParameter`] when an
    /// [`AppEncryption`](Self::AppEncryption) rotation does not fit a
    /// hardened index (`rotation >= 2^31`).
    pub fn derivation_path(
        &self,
        network: key_wallet::Network,
    ) -> Result<DerivationPath, PlatformWalletError> {
        match *self {
            ConnectKey::SessionAuthentication {
                identity_id,
                request_id,
            } => Ok(DerivationPath::application_session_authentication_path(
                network,
                identity_id.to_buffer(),
                request_id,
            )),
            ConnectKey::AppEncryption {
                identity_id,
                contract_id,
                purpose,
                rotation,
            } => ChildIndex::new(rotation)
                .map(|rotation| {
                    DerivationPath::application_encryption_path(
                        network,
                        identity_id.to_buffer(),
                        contract_id,
                        purpose,
                        rotation,
                    )
                })
                .map_err(|e| invalid_rotation(rotation, e)),
            ConnectKey::AppEncryptionLegacy {
                identity_id,
                contract_id,
                purpose,
            } => Ok(
                DerivationPath::application_encryption_path_without_rotation(
                    network,
                    identity_id.to_buffer(),
                    contract_id,
                    purpose,
                ),
            ),
        }
    }
}

/// The app encryption half a raw DIP-13 `purpose` level names.
fn app_encryption_purpose(purpose: u32) -> Result<ApplicationKeyPurpose, PlatformWalletError> {
    match purpose {
        p if p == ApplicationKeyPurpose::Encryption as u32 => Ok(ApplicationKeyPurpose::Encryption),
        p if p == ApplicationKeyPurpose::Decryption as u32 => Ok(ApplicationKeyPurpose::Decryption),
        purpose => Err(PlatformWalletError::InvalidParameter(format!(
            "purpose {purpose} is not an app encryption purpose (1 ENCRYPTION or 2 DECRYPTION)"
        ))),
    }
}

/// The hardened `rotation'` level; a rotation of `2^31` or more does not fit
/// one and is refused rather than wrapped onto another key.
fn hardened_rotation(rotation: u32) -> Result<ChildNumber, PlatformWalletError> {
    ChildIndex::new(rotation)
        .map(ChildNumber::Hardened)
        .map_err(|e| invalid_rotation(rotation, e))
}

fn invalid_rotation(rotation: u32, e: Bip32Error) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(format!(
        "Invalid app encryption rotation {rotation}: {e}"
    ))
}

/// Derive the ECDSA secp256k1 keypair of `key` from a master xpriv. Pure,
/// like [`derive_ecdsa_identity_auth_keypair_from_master`], so it works for
/// watch-only wallets whose seed the FFI resolves on demand.
pub fn derive_connect_keypair_from_master(
    master: &ExtendedPrivKey,
    network: key_wallet::Network,
    key: ConnectKey,
) -> Result<DerivedIdentityAuthKey, PlatformWalletError> {
    use key_wallet::bip32::ExtendedPubKey;

    let path = key.derivation_path(network)?;
    // See `derive_ecdsa_identity_auth_keypair_from_master` for why the
    // intermediate `ExtendedPrivKey` needs no explicit wipe.
    let derived = master.derive_priv(&path).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Failed to derive connect key: {e}"))
    })?;
    let extended_pub = ExtendedPubKey::from_priv(&derived);

    Ok(DerivedIdentityAuthKey {
        derivation_path: path,
        private_key: derived.private_key.to_bytes(),
        public_key: extended_pub.public_key.to_compressed(),
    })
}

/// One ECDSA identity-authentication keypair derived from a master
/// xpriv at a specific `(identity_index, key_index)` slot. Wraps
/// the secret scalar in [`Zeroizing`] so it is wiped on drop —
/// callers that ship the bytes elsewhere (FFI, Keychain) should
/// copy what they need and let this struct fall out of scope to
/// reclaim the secret memory.
pub struct DerivedIdentityAuthKey {
    /// Full DIP-9 path used (so callers can persist the breadcrumb).
    pub derivation_path: DerivationPath,
    /// 32-byte secp256k1 secret scalar.
    pub private_key: Zeroizing<[u8; 32]>,
    /// 33-byte compressed secp256k1 public key.
    pub public_key: [u8; 33],
}

/// Derive a single ECDSA identity-authentication keypair from a
/// master xpriv at `(identity_index, key_index)`. Pure function —
/// no `Wallet` required, so this works for watch-only wallets where
/// the seed is held outside the in-memory wallet manager.
///
/// Used by the FFI's mnemonic-driven derivation paths
/// (`platform_wallet_derive_identity_key_at_slot`,
/// `dash_sdk_derive_identity_keys_from_mnemonic`) so the path
/// builder + secp256k1 derive pass aren't duplicated in the FFI
/// crate. The mnemonic-to-master step still lives in the FFI
/// because mnemonic parsing pulls `key_wallet::mnemonic`, which
/// the library doesn't otherwise need.
pub fn derive_ecdsa_identity_auth_keypair_from_master(
    master: &ExtendedPrivKey,
    network: key_wallet::Network,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivedIdentityAuthKey, PlatformWalletError> {
    use key_wallet::bip32::ExtendedPubKey;

    let path = identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        key_index,
    )?;
    // The derived scalar and its exported byte copy zeroize on drop.
    let derived = master.derive_priv(&path).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive private key at (identity={identity_index}, key={key_index}): {e}"
        ))
    })?;
    let extended_pub = ExtendedPubKey::from_priv(&derived);

    Ok(DerivedIdentityAuthKey {
        derivation_path: path,
        private_key: derived.private_key.to_bytes(),
        public_key: extended_pub.public_key.to_compressed(),
    })
}

/// Derive the DIP-9 identity-authentication keypair at
/// `(identity_index, key_index)` on `network`.
///
/// Returns the full derivation path, the extended private key (the
/// caller can wrap it in [`Zeroizing`] if the raw scalar will escape
/// the crate), and the compressed `secp256k1::PublicKey` matching
/// that private key. Kept in sync with the discovery scan and the
/// FFI-exposed preview so both code paths probe / surface identical
/// key material.
pub fn derive_identity_auth_keypair(
    wallet: &Wallet,
    network: key_wallet::Network,
    identity_index: u32,
    key_index: u32,
) -> Result<(DerivationPath, ExtendedPrivKey, PublicKey), PlatformWalletError> {
    use key_wallet::bip32::ExtendedPubKey;

    let full_path = identity_auth_derivation_path(network, identity_index, key_index)?;
    let auth_key = wallet
        .derive_extended_private_key(&full_path)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to derive authentication key: {}",
                e
            ))
        })?;

    let extended_pub = ExtendedPubKey::from_priv(&auth_key);
    Ok((full_path, auth_key, extended_pub.public_key))
}

/// Derive the 20-byte RIPEMD160(SHA256) hash of the public key at the given
/// identity authentication path.
///
/// Path format: `base_path / key_type' / identity_index' / key_index'`
/// where `base_path` is `m/9'/COIN_TYPE'/5'/0'` (mainnet or testnet).
///
/// Thin wrapper over [`derive_identity_auth_keypair`] — shares the
/// path-building + derivation so the FFI-side preview and the live
/// scan can never drift from one another.
///
/// Requires a [`Wallet`] with resident private key material. For
/// wallets whose seed lives outside the in-process wallet manager
/// (`WalletType::ExternalSignable` — the iOS Keychain-backed shape),
/// this errors with `External signable wallet has no private key`; use
/// [`derive_identity_auth_key_hash_from_master`] instead, fed by a
/// master xpriv the caller resolved from the mnemonic on demand.
pub(crate) fn derive_identity_auth_key_hash(
    wallet: &Wallet,
    network: key_wallet::Network,
    identity_index: u32,
    key_index: u32,
) -> Result<[u8; 20], PlatformWalletError> {
    use dpp::util::hash::ripemd160_sha256;

    let (_path, _priv, public_key) =
        derive_identity_auth_keypair(wallet, network, identity_index, key_index)?;
    let public_key_bytes = public_key.to_compressed();
    let key_hash = ripemd160_sha256(&public_key_bytes);

    let mut key_hash_array = [0u8; 20];
    key_hash_array.copy_from_slice(&key_hash);

    Ok(key_hash_array)
}

/// Master-xpriv sibling of [`derive_identity_auth_key_hash`]: derive the
/// 20-byte RIPEMD160(SHA256) pubkey hash for the identity-authentication
/// slot `(identity_index, key_index)` directly from a master
/// `ExtendedPrivKey` instead of from an in-memory [`Wallet`].
///
/// Pure function — no `Wallet` required — so it works for the
/// `WalletType::ExternalSignable` shape where the seed lives outside the
/// in-process wallet manager (iOS Keychain). The caller resolves the
/// mnemonic into a master xpriv on demand (see the FFI resolver path)
/// and hands it in here.
///
/// Goes through [`derive_ecdsa_identity_auth_keypair_from_master`] so the
/// rescan scan, the registration derive path, and the in-creation key #0
/// can never drift on the path shape / secp256k1 derive: it derives the
/// same compressed pubkey the wallet-internal
/// [`derive_identity_auth_key_hash`] would for a key-resident wallet at
/// the same slot, then `ripemd160_sha256`-hashes it identically.
pub fn derive_identity_auth_key_hash_from_master(
    master: &ExtendedPrivKey,
    network: key_wallet::Network,
    identity_index: u32,
    key_index: u32,
) -> Result<[u8; 20], PlatformWalletError> {
    use dpp::util::hash::ripemd160_sha256;

    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(master, network, identity_index, key_index)?;
    let key_hash = ripemd160_sha256(&derived.public_key);

    let mut key_hash_array = [0u8; 20];
    key_hash_array.copy_from_slice(&key_hash);

    Ok(key_hash_array)
}

/// The BIP32 master key of the wallet whose BIP39 seed is `seed`, on `network`. Its secret
/// scalar is wiped on drop.
pub(crate) fn master_key_from_seed(
    network: Network,
    seed: &[u8; 64],
) -> Result<ExtendedPrivKey, PlatformWalletError> {
    ExtendedPrivKey::new_master(network, seed).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Failed to make the master key: {e}"))
    })
}

/// An identity key derived from a wallet's seed at a slot.
pub struct DerivedIdentityKey {
    /// The private key, in the form dpp takes it (`KeyType::private_key_size`): a secp256k1
    /// scalar or the seed of an ML-DSA or SLH-DSA key (32 bytes), a P-384 scalar (48), the
    /// seed `d || z` of an ML-KEM key (64), or the ML-DSA-65 seed and the P-384 scalar of a
    /// composite key (80). Wiped on drop.
    pub private_key: Zeroizing<Vec<u8>>,
    /// The key's data as an identity holds it
    /// (`KeyType::public_key_data_from_private_key_slice`).
    pub public_key_data: Vec<u8>,
}

/// The private key of the identity key of `key_type` at `(identity_index, key_index)` of the
/// wallet whose BIP39 seed is `seed`, as [`identity_key_derivation`] derives it: a secp256k1
/// scalar on DIP-9's ECDSA identity path, or a key of the trees that derive from the seed alone
/// (the hardened tree and the P-384 tree) through the SDK's derivation
/// ([`derive_seed_tree_identity_key`]). A key type the wallet does not derive (BLS, a script
/// hash) is refused. For a secp256k1 key it derives the private key only; for a seed-tree key
/// the SDK computes the public key too, which this drops.
pub(crate) fn derive_identity_private_key_from_seed(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<Zeroizing<Vec<u8>>, PlatformWalletError> {
    match identity_key_derivation(key_type) {
        Some(IdentityKeyDerivation::Secp256k1Bip32) => {
            let master = master_key_from_seed(network, seed)?;
            let derived = derive_ecdsa_identity_auth_keypair_from_master(
                &master,
                network,
                identity_index,
                key_index,
            )?;
            Ok(Zeroizing::new(derived.private_key.to_vec()))
        }
        Some(IdentityKeyDerivation::Hardened(_) | IdentityKeyDerivation::P384) => {
            derive_seed_tree_identity_key(seed, network, key_type, identity_index, key_index)
                .map(|derived| derived.private_key)
        }
        None => Err(PlatformWalletError::InvalidIdentityData(format!(
            "{key_type} keys are not derived from the wallet"
        ))),
    }
}

/// The identity key of `key_type` at `(identity_index, key_index)` in the trees that derive
/// from the seed alone: the SDK's derivation (`identity_keys::derive_identity_key`), the one the
/// JavaScript SDK registers and recovers identities with, so the wallet keeps no copy of its
/// own.
fn derive_seed_tree_identity_key(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivedIdentityKey, PlatformWalletError> {
    let derived =
        identity_keys::derive_identity_key(seed, network, key_type, identity_index, key_index)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to derive the {key_type} key at (identity={identity_index}, \
                     key={key_index}): {e}"
                ))
            })?;
    Ok(DerivedIdentityKey {
        private_key: derived.private_key,
        public_key_data: derived.public_key_data,
    })
}

/// The identity key of `key_type` at `(identity_index, key_index)` of the wallet whose BIP39
/// seed is `seed`, as [`identity_key_derivation`] derives it, with its public key data. Pure, so
/// it serves wallets whose seed is resolved outside the wallet manager. A key type the wallet
/// does not derive (BLS, a script hash) is refused.
pub fn derive_identity_key_from_seed(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivedIdentityKey, PlatformWalletError> {
    if let Some(IdentityKeyDerivation::Hardened(_) | IdentityKeyDerivation::P384) =
        identity_key_derivation(key_type)
    {
        return derive_seed_tree_identity_key(seed, network, key_type, identity_index, key_index);
    }
    let private_key =
        derive_identity_private_key_from_seed(seed, network, key_type, identity_index, key_index)?;
    let public_key_data = key_type
        .public_key_data_from_private_key_slice(&private_key, network)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to compute the {key_type} public key of the derived key: {e}"
            ))
        })?;
    Ok(DerivedIdentityKey {
        private_key,
        public_key_data,
    })
}

/// [`derive_identity_key_from_seed`], keeping the derived key only when it is the identity key
/// whose data is `public_key_data` (`IdentityPublicKey::data()`): `Ok(None)` when the wallet
/// derives another key of `key_type` at the slot. A host that keeps or signs with a key it
/// derives at a breadcrumb asks this, so the slot of another key, or a breadcrumb stored
/// against a key of a type the derivation does not reproduce, never puts a private key under
/// this key's name.
///
/// Whether the derived private key is the key's is [`identity_private_key_match`]'s decision,
/// the rule the hosts check stored private keys with: an `ECDSA_SECP256K1` key matches held
/// compressed or uncompressed, as the signer accepts it. A key type the wallet does not derive
/// is refused, as [`derive_identity_key_from_seed`] refuses it, and so is a key the match cannot
/// decide.
pub fn derive_identity_key_from_seed_for_key(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
    public_key_data: &[u8],
) -> Result<Option<DerivedIdentityKey>, PlatformWalletError> {
    let private_key =
        derive_identity_private_key_from_seed(seed, network, key_type, identity_index, key_index)?;
    match identity_private_key_match(key_type, public_key_data, &private_key, network) {
        IdentityPrivateKeyMatch::Matches => Ok(Some(DerivedIdentityKey {
            private_key,
            public_key_data: public_key_data.to_vec(),
        })),
        IdentityPrivateKeyMatch::DoesNotMatch => Ok(None),
        IdentityPrivateKeyMatch::CannotCheck => Err(PlatformWalletError::InvalidIdentityData(
            format!("Could not check the derived {key_type} key against the identity key"),
        )),
    }
}

/// The derivation path of the identity key of `key_type` at `(identity_index, key_index)`, as
/// [`identity_key_derivation`] derives it: DIP-9's ECDSA identity authentication path for a
/// secp256k1 key, the hardened tree's path (the key type's number at the key type level) for a
/// post-quantum, ML-KEM or composite one, and the P-384 tree's path for an ECDSA_P384 one. The
/// same numbers name unrelated nodes in the three trees, so a path is read together with the
/// key type it was made for. A host that keeps a key's breadcrumb as a path keeps this one, and
/// signs at it with [`sign_with_identity_key_at_path_from_seed`]. A key type the wallet does
/// not derive (BLS, a script hash) has no path and is refused.
pub fn identity_key_derivation_path(
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    match identity_key_derivation(key_type) {
        Some(IdentityKeyDerivation::Secp256k1Bip32) => identity_auth_derivation_path_for_type(
            network,
            KeyDerivationType::ECDSA,
            identity_index,
            key_index,
        ),
        Some(IdentityKeyDerivation::Hardened(_)) => {
            hardened_derivation::hardened_identity_key_path(
                network,
                key_type,
                identity_index,
                key_index,
            )
            .map(|path| path.path().clone())
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
        }
        Some(IdentityKeyDerivation::P384) => {
            hardened_derivation::p384_identity_key_path(network, identity_index, key_index)
                .map(|path| path.path().clone())
                .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
        }
        None => Err(PlatformWalletError::InvalidIdentityData(format!(
            "{key_type} keys are not derived from the wallet"
        ))),
    }
}

/// The `(identity_index, key_index)` slot at which [`identity_key_derivation_path`] gives
/// `path` for `key_type` on `network`, or `None` when `path` is that path at no slot (another
/// network's, another key type's, or no identity key path at all).
pub fn identity_key_slot_from_derivation_path(
    network: Network,
    key_type: KeyType,
    path: &DerivationPath,
) -> Option<(u32, u32)> {
    let hardened_index = |child: &ChildNumber| match child {
        ChildNumber::Hardened(index) => Some(index.get()),
        _ => None,
    };
    let [.., identity_child, key_child] = path.as_ref() else {
        return None;
    };
    let identity_index = hardened_index(identity_child)?;
    let key_index = hardened_index(key_child)?;
    let expected =
        identity_key_derivation_path(network, key_type, identity_index, key_index).ok()?;
    (&expected == path).then_some((identity_index, key_index))
}

/// Signs `data` for the identity key of `key_type` whose data is `public_key_data`, with the
/// key the wallet whose BIP39 seed is `seed` derives at `path`, in the scheme of the key's type:
/// a 65 byte ECDSA signature, or an ML-DSA-44, ML-DSA-65, ML-DSA-65-HASH256 or SLH-DSA-SHA2-128s
/// one.
///
/// `path` is the key's derivation breadcrumb as [`identity_key_derivation_path`] gives it.
/// `Ok(None)`, and no signature, when the wallet derives no private key of this key there:
/// `path` is not the identity key path of `key_type` at any slot, or the key derived at it is
/// another key. dpp checks that and signs in one step (`IdentityPublicKey::sign_with_private_key`,
/// which generates an SLH-DSA key pair once for both). A key type the wallet does not sign for
/// with a key it derives ([`signs_with_derived_identity_key`]) is refused before anything is
/// derived. The derived private key is wiped before this returns.
pub fn sign_with_identity_key_at_path_from_seed(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    path: &DerivationPath,
    public_key_data: &[u8],
    data: &[u8],
) -> Result<Option<Vec<u8>>, PlatformWalletError> {
    if !signs_with_derived_identity_key(key_type) {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "{key_type} keys are not signed with a key the wallet derives"
        )));
    }
    let Some((identity_index, key_index)) =
        identity_key_slot_from_derivation_path(network, key_type, path)
    else {
        return Ok(None);
    };
    let private_key =
        derive_identity_private_key_from_seed(seed, network, key_type, identity_index, key_index)?;
    match identity_key_with_data(key_type, public_key_data).sign_with_private_key(
        &private_key,
        data,
        network,
    ) {
        Ok(signature) => Ok(Some(signature.to_vec())),
        // The key derived at the path is not this key.
        Err(
            ProtocolError::InvalidSignaturePublicKeyError(_)
            | ProtocolError::PrivateKeySizeError { .. },
        ) => Ok(None),
        Err(e) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "Failed to sign for the {key_type} key: {e}"
        ))),
    }
}

/// Identity + DashPay wallet facade.
///
/// A view onto the shared `PlatformWalletInfo` state inside the wallet
/// manager. Covers both the identity lifecycle (registration, discovery,
/// top-up, transfer, withdrawal) and the DashPay-contract operations that
/// live on the same identity (contact requests, contacts, payments,
/// profile, account labels).
///
/// Generic parameter `B` is the [`TransactionBroadcaster`] used by
/// payment paths (DashPay `send_payment`). Defaults to
/// [`SpvBroadcaster`] — the only production broadcaster. Asset-lock
/// funding uses its own pinned-to-`SpvBroadcaster` manager; the `B`
/// parameter is only for the DashPay payment broadcast surface.
pub struct IdentityWallet<B: TransactionBroadcaster + ?Sized = SpvBroadcaster> {
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    /// Shared wallet manager holding key material and wallet info.
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Identifier for the wallet within the wallet manager.
    pub(crate) wallet_id: WalletId,
    /// Shared asset lock manager for building, broadcasting, and tracking
    /// asset lock transactions. Used by funding methods that build asset
    /// locks from wallet UTXOs.
    // Pinned to `SpvBroadcaster` to match the parent `PlatformWallet`.
    // If/when the outer broadcaster choice changes, flip this line
    // and the corresponding field in `PlatformWallet`.
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    /// Per-wallet persistence handle for queuing changesets.
    pub(crate) persister: crate::wallet::persister::WalletPersister,
    /// The operations this wallet sent and does not know the outcome of
    /// (the manager's, once [`PlatformWallet`](crate::wallet::PlatformWallet)
    /// is given it). An address top-up is recorded in it before it is signed.
    pub(crate) outbox: Arc<Outbox>,
    /// The manager's persistence-fault latch (see
    /// [`PlatformWalletManager::sync_fault_detected`](crate::PlatformWalletManager::sync_fault_detected)).
    /// While it is set the wallet-event adapter holds the durable
    /// `synced_height` back at the last fully persisted height, and a
    /// direct cursor write from this side would advance it past rows that
    /// never landed. The DashPay rescan reconcile consults it before it
    /// stores a backfill record with a lowered cursor.
    pub(crate) sync_fault: Arc<std::sync::atomic::AtomicBool>,
    /// The manager's shared record of each wallet's durable sync cursor,
    /// also the lock that orders cursor writes between the wallet-event
    /// adapter and the DashPay rescan reconcile. See
    /// [`DurableCursors`](crate::changeset::DurableCursors).
    pub(crate) durable_cursors: crate::changeset::DurableCursors,
    /// The wallet generation this handle belongs to: a public contact
    /// request is sent only while it is the live one, under its lifecycle
    /// gate, so a send started on a wallet since removed and re-created under
    /// the same id never publishes or records on the replacement.
    pub(crate) generation: Arc<WalletGeneration>,
    /// Broadcaster for DashPay payment transactions. Distinct from the
    /// asset-lock broadcaster — the asset-lock manager is always
    /// `SpvBroadcaster`-pinned, while this one picks the broadcaster
    /// used by `send_payment` (static dispatch per call).
    pub(crate) broadcaster: Arc<B>,
    /// Concrete helper over the SDK's DashPay write operations
    /// (contact-request broadcast, document put), wrapping `sdk`. It
    /// erases the SDK's generic write signatures (`send_contact_request`
    /// is generic over seven type params; the document put rides the
    /// signer-generic `PutDocument` trait) behind two by-value methods
    /// so the call sites stay simple.
    pub(crate) sdk_writer: Arc<super::sdk_writer::SdkWriter>,
    /// Prevents overlapping erase attempts for a document across cloned handles.
    pub(crate) document_erase_gate: Arc<super::DocumentEraseGate>,
    /// Serializes DPNS marketplace mutations and sync reconciliation for
    /// this wallet. Every cloned handle shares the same gate.
    pub(crate) dpns_operation_gate: Arc<super::dpns_marketplace::DpnsOperationGate>,
    /// Bounded ownership-scan cursors, one per wallet identity. This is a
    /// short-lived in-memory optimization; durable marketplace rows remain
    /// the source rendered after process restart.
    pub(crate) dpns_sync_progress:
        Arc<StdMutex<BTreeMap<Identifier, super::dpns_marketplace::DpnsMarketplaceSyncProgress>>>,
    /// The platform wallet's shielded viewing keys, from which the address a contact
    /// request carries is derived
    /// ([`Self::contact_shielded_address`]).
    #[cfg(feature = "shielded")]
    pub(crate) contact_shielded_addresses: crate::wallet::shielded::ContactShieldedAddresses,
}

// Manual `Debug`: the derive would require `B: Debug`, which is not part
// of the `TransactionBroadcaster` bound.
impl<B: TransactionBroadcaster + ?Sized> std::fmt::Debug for IdentityWallet<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityWallet").finish()
    }
}

// Manual `Clone`: the derive would add `where B: Clone`, but `Arc<B>`
// clones without cloning `B` itself, so the bound would be spurious.
// `B: ?Sized` is enough.
impl<B: TransactionBroadcaster + ?Sized> Clone for IdentityWallet<B> {
    fn clone(&self) -> Self {
        Self {
            sdk: Arc::clone(&self.sdk),
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            asset_locks: Arc::clone(&self.asset_locks),
            persister: self.persister.clone(),
            outbox: Arc::clone(&self.outbox),
            sync_fault: Arc::clone(&self.sync_fault),
            durable_cursors: Arc::clone(&self.durable_cursors),
            generation: Arc::clone(&self.generation),
            broadcaster: Arc::clone(&self.broadcaster),
            sdk_writer: Arc::clone(&self.sdk_writer),
            document_erase_gate: Arc::clone(&self.document_erase_gate),
            dpns_operation_gate: Arc::clone(&self.dpns_operation_gate),
            dpns_sync_progress: Arc::clone(&self.dpns_sync_progress),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: self.contact_shielded_addresses.clone(),
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// This handle's wallet in `wm`, the wallet manager under its write lock,
    /// while it is still this handle's generation: refused, as not found, once
    /// the wallet was removed, or re-created under its id, since the handle
    /// was taken. Work that ran without the wallet's lifecycle gate (network
    /// reads, host key resolution) applies its results through this, so a
    /// replacement never receives a stale handle's state: the check and the
    /// write are under the one lock a removal takes.
    pub(crate) fn current_wallet_info_mut<'w>(
        &self,
        wm: &'w mut WalletManager<PlatformWalletInfo>,
    ) -> Result<&'w mut PlatformWalletInfo, PlatformWalletError> {
        wm.get_wallet_info_mut(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// [`Self::current_wallet_info_mut`] for reading: this handle's wallet and
    /// its info while it is still this handle's generation, else `None`.
    pub(crate) fn current_wallet_and_info<'w>(
        &self,
        wm: &'w WalletManager<PlatformWalletInfo>,
    ) -> Option<(&'w Wallet, &'w PlatformWalletInfo)> {
        wm.get_wallet_and_info(&self.wallet_id)
            .filter(|(_, info)| Arc::ptr_eq(&info.generation, &self.generation))
    }

    /// [`Self::current_wallet_info_mut`], for a read: under the manager's
    /// read lock.
    pub(crate) fn current_wallet_info<'w>(
        &self,
        wm: &'w WalletManager<PlatformWalletInfo>,
    ) -> Result<&'w PlatformWalletInfo, PlatformWalletError> {
        wm.get_wallet_info(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// [`Self::current_wallet_info_mut`], with the wallet itself.
    pub(crate) fn current_wallet_and_info_mut<'w>(
        &self,
        wm: &'w mut WalletManager<PlatformWalletInfo>,
    ) -> Result<(&'w mut Wallet, &'w mut PlatformWalletInfo), PlatformWalletError> {
        wm.get_wallet_mut_and_info_mut(&self.wallet_id)
            .filter(|(_, info)| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// Build the DIP-9 identity authentication derivation path.
    ///
    /// Path format: `m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_id'`
    pub fn identity_auth_derivation_path(
        network: Network,
        key_derivation_type: KeyDerivationType,
        identity_index: u32,
        key_id: u32,
    ) -> Result<DerivationPath, PlatformWalletError> {
        let base_path: DerivationPath = match network {
            Network::Mainnet => IDENTITY_AUTHENTICATION_PATH_MAINNET,
            _ => IDENTITY_AUTHENTICATION_PATH_TESTNET,
        }
        .into();

        let key_type_index: u32 = key_derivation_type.into();

        Ok(base_path.extend([
            ChildIndex::new(key_type_index)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Invalid key type index: {}",
                        e
                    ))
                })?,
            ChildIndex::new(identity_index)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Invalid identity index: {}",
                        e
                    ))
                })?,
            ChildIndex::new(key_id)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!("Invalid key ID: {}", e))
                })?,
        ]))
    }

    /// Derive the raw private key bytes for an identity authentication key.
    ///
    /// Follows [`identity_key_derivation`] for the public key's [`KeyType`]: an ECDSA-family
    /// key is derived at its DIP-9 path, a post-quantum or composite key in the hardened tree
    /// and an ECDSA_P384 key in the P-384 tree (both need a wallet holding its BIP39 seed). The
    /// private key has the size dpp takes for the key type (`KeyType::private_key_size`): 32
    /// bytes for a secp256k1 scalar or an ML-DSA or SLH-DSA seed, 48 for a P-384 scalar, 64
    /// for an ML-KEM seed, 80 for a composite key.
    ///
    /// Returns the bytes wrapped in [`Zeroizing`] so they are automatically
    /// wiped from memory when the value is dropped.
    pub fn derive_identity_key_bytes(
        wallet: &Wallet,
        network: Network,
        identity_index: u32,
        identity_public_key: &IdentityPublicKey,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformWalletError> {
        let key_id = identity_public_key.id();
        let key_type = identity_public_key.key_type();
        let derive_error = |e: key_wallet::Error| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to derive private key for identity key {key_id}: {e}"
            ))
        };
        match identity_key_derivation(key_type) {
            Some(IdentityKeyDerivation::Secp256k1Bip32) => {
                let path = Self::identity_auth_derivation_path(
                    network,
                    KeyDerivationType::ECDSA,
                    identity_index,
                    key_id,
                )?;
                let secret_key = wallet.derive_private_key(&path).map_err(derive_error)?;
                Ok(Zeroizing::new(secret_key.to_bytes().to_vec()))
            }
            // The trees that derive from the BIP39 seed alone, through the same dpp rule as
            // `derive_identity_key_from_seed`, so both give the same bytes in the same form.
            Some(IdentityKeyDerivation::Hardened(_) | IdentityKeyDerivation::P384) => {
                let seed = wallet.wallet_seed_bytes().ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to derive private key for identity key {key_id}: a {key_type} \
                         key derives from the BIP39 seed, which this wallet does not have"
                    ))
                })?;
                hardened_derivation::derive_seed_tree_identity_private_key(
                    &seed,
                    network,
                    key_type,
                    identity_index,
                    key_id,
                )
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to derive private key for identity key {key_id}: {e}"
                    ))
                })
            }
            None => Err(PlatformWalletError::InvalidIdentityData(format!(
                "{key_type} keys are not derived from the wallet"
            ))),
        }
    }

    /// Get a read-lock handle to the shared [`WalletManager`].
    ///
    /// Access wallet info via `wm.get_wallet_info(&wallet_id)` and key material
    /// via `wm.get_wallet(&wallet_id)` on the returned guard. The identity
    /// manager is on the wallet info: `info.identity_manager`.
    pub async fn wallet_manager_read(
        &self,
    ) -> tokio::sync::RwLockReadGuard<'_, WalletManager<PlatformWalletInfo>> {
        self.wallet_manager.read().await
    }

    /// Get a write-lock handle to the shared [`WalletManager`].
    ///
    /// Access wallet info via `wm.get_wallet_info_mut(&wallet_id)` on the
    /// returned guard. This allows callers to mutate managed identities (e.g.
    /// adding or updating identities from an external persistence layer).
    pub async fn wallet_manager_write(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, WalletManager<PlatformWalletInfo>> {
        self.wallet_manager.write().await
    }

    /// Try to acquire a write-lock on the shared [`WalletManager`] without blocking.
    ///
    /// Returns `None` if the lock is currently held by another task.
    /// Useful for synchronous callers that cannot await.
    pub fn try_wallet_manager_write(
        &self,
    ) -> Option<tokio::sync::RwLockWriteGuard<'_, WalletManager<PlatformWalletInfo>>> {
        self.wallet_manager.try_write().ok()
    }

    /// The wallet ID for this identity wallet's underlying key material.
    pub fn wallet_id(&self) -> &WalletId {
        &self.wallet_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::util::hash::ripemd160_sha256;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;

    /// English BIP-39 test vector (all-zero entropy). Same fixture the
    /// FFI-side derive tests use, so the derivations here can be
    /// cross-checked against those if a regression ever appears on one
    /// side only.
    const TEST_MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    /// Build a key-resident `WalletType::Mnemonic` wallet on `network`
    /// from [`TEST_MNEMONIC`]. `WalletAccountCreationOptions::None`
    /// skips the BLS/EdDSA provider accounts the discovery scan never
    /// touches — the identity-auth derivation walks the master xpriv,
    /// not the per-account collection, so no accounts are needed.
    fn mnemonic_wallet(network: Network) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid English test mnemonic");
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None)
            .expect("from_mnemonic should build a Mnemonic wallet")
    }

    /// The BIP-32 master node for [`TEST_MNEMONIC`] on `network` — the
    /// same node `derive_extended_private_key` reconstructs internally
    /// (`RootExtendedPrivKey::new_master(seed).to_extended_priv_key(network)`
    /// is byte-for-byte `ExtendedPrivKey::new_master(network, seed)`).
    fn master_for(network: Network) -> ExtendedPrivKey {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid English test mnemonic");
        let seed = mnemonic.to_seed("");
        ExtendedPrivKey::new_master(network, &*seed).expect("master xpriv from test seed")
    }

    /// `derive_identity_key_bytes` derives a key exactly for the key types the one derivation
    /// rule names, each of the size dpp takes for its type, and refuses every other (BLS, a
    /// script hash) without deriving an ECDSA scalar in their place.
    #[test]
    fn should_derive_identity_key_bytes_only_for_the_key_types_the_wallet_derives() {
        let network = Network::Testnet;
        let wallet = mnemonic_wallet(network);
        for key_type in KeyType::all_key_types() {
            let key = identity_key(1, key_type, vec![1; key_type.default_size()]);
            let derived = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(
                &wallet, network, 0, &key,
            );
            assert_eq!(
                derived.is_ok(),
                identity_key_derivation(key_type).is_some(),
                "{key_type}"
            );
            if let Ok(private_key) = derived {
                assert_eq!(private_key.len(), key_type.private_key_size(), "{key_type}");
            }
        }
        for key_type in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert_eq!(identity_key_derivation(key_type), None, "{key_type}");
        }
    }

    /// An AUTHENTICATION identity key of `key_type` with `data`, at key id `id`.
    fn identity_key(id: u32, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{Purpose, SecurityLevel};

        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type,
            data: data.into(),
            ..Default::default()
        }
        .into()
    }

    /// The keys of the hardened tree and the P-384 tree are derived at the identity slot: the
    /// private keys equal key-wallet's pinned vectors for the test mnemonic (and, for ML-KEM,
    /// which key-wallet pins at no identity path, dpp's in `hardened_derivation::tests`), the
    /// public key data is the key's, and the wallet and the seed derive the same key.
    #[test]
    fn should_derive_seed_tree_identity_keys_at_the_identity_slot() {
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::hash::hash_single;

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("");
        // key-wallet's `derivation_hardened` and `derivation_p384` vectors for this mnemonic:
        // the private key, and the public key (P-384) or the SHA-256 of the public key.
        for (network, key_type, identity_index, key_index, private_key, public_key) in [
            (
                Network::Testnet,
                KeyType::ML_DSA_65,
                1,
                2,
                "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf",
                "20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483",
            ),
            (
                Network::Mainnet,
                KeyType::SLH_DSA_SHA2_128S,
                0,
                0,
                "cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41",
                "dbd4be9205dfb8d14ccb40335d7bc173f5084772aec42cd503bb9af625ba1b5d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_HASH256,
                0,
                0,
                "3f16dc6a80366e55bfa8e21a87c9da00a2954eb05ee2059c5af8884904196f13",
                "af9b7dbe024de43ee6f24fbcb63d6110aef9e69786c237227c9db8c4e25b2c7d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                0,
                0,
                "691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9",
                "77e579d9cf70a599ab17567bcee87141a21c60aa641f142d16e2180e8dd6ba82",
            ),
            (
                Network::Mainnet,
                KeyType::ECDSA_P384,
                0,
                0,
                "6b2093d435d053097917a9984f633aaea89c5f7963aeca304267f4db391077e3ad7d2fe76177e3d7608480db6c7aec95",
                "029fc999543dd78e6ecb086e76d21b94c84bfa76ba06e358421b5e8e47439a351972afb5446f72ffa8e9ffffabd881e05f",
            ),
            (
                Network::Testnet,
                KeyType::ECDSA_P384,
                1,
                2,
                "7af6fe78e83ee778e6c059684480001bd0024e90e2eb567badab1abce4ff365ad75e66f7974eccb33b353fa2205dd595",
                "02f18a8354677251aa35ee6e654458893134c1cdcfd67fa0e13fa83af79a8fc16cc3252702007f1fce95ee51bf0bb3655d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_KEM_768,
                0,
                0,
                "03643915c53f9dad5c977566f76e4192be7a33cca4b17f3e13a84aa861c0d0352d4b22f6a34c8d51a9b19f9f284266c024edb46a683e47a5bcc4337dc75d831e",
                "e56c40c084b864832ee8c5847aec6e04a5692fd24bc96f258456d9430b69a573",
            ),
            (
                Network::Testnet,
                KeyType::ML_KEM_1024,
                1,
                2,
                "11014b8c4f0b9782ef93e687d5935afe91bfd19bc9321124b7fb740b4682a59c34905614e7677bff917a576bddd2a51173e0f363cf62ff3190211627817261e3",
                "6815727c287f5def757a4b5d0f183c292f0c2e035cb58c3a31a5899099be3dac",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_44,
                0,
                0,
                "eeebfe568a0e12facfe364ef6da072a4b2d40db9ee546d67a1471eea05cbf155",
                "745357017ce93e20c8910e97002b77ec0c252e324880e0afae30f203d070a5f7",
            ),
        ] {
            let derived =
                derive_identity_key_from_seed(&seed, network, key_type, identity_index, key_index)
                    .expect("the key derives from the seed");
            assert_eq!(
                hex::encode(&*derived.private_key),
                private_key,
                "{key_type}"
            );
            let derived_public_key = match key_type {
                // The compressed point, and the hash an ML_DSA_65_HASH256 key holds.
                KeyType::ECDSA_P384 | KeyType::ML_DSA_65_HASH256 => {
                    hex::encode(&derived.public_key_data)
                }
                _ => hex::encode(hash_single(&derived.public_key_data)),
            };
            assert_eq!(derived_public_key, public_key, "{key_type}");

            let key = identity_key(key_index, key_type, derived.public_key_data.clone());
            assert!(
                key.validate_private_key_slice(&derived.private_key, network)
                    .expect("checks the key"),
                "{key_type}"
            );
            let from_wallet = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(
                &mnemonic_wallet(network),
                network,
                identity_index,
                &key,
            )
            .expect("the wallet derives the key");
            assert_eq!(&from_wallet[..], &derived.private_key[..], "{key_type}");
        }
    }

    /// A wallet made from an extended private key has no BIP39 seed, so it derives no key of the
    /// hardened tree or the P-384 tree; it still derives its ECDSA keys.
    #[test]
    fn should_refuse_seed_tree_keys_in_a_wallet_without_its_seed() {
        let network = Network::Testnet;
        let wallet =
            Wallet::from_extended_key(master_for(network), WalletAccountCreationOptions::None)
                .expect("a wallet from the master key");
        for key_type in KeyType::all_key_types() {
            let key = identity_key(0, key_type, vec![1; key_type.default_size()]);
            let derived = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(
                &wallet, network, 0, &key,
            );
            assert_eq!(
                derived.is_ok(),
                identity_key_derivation(key_type) == Some(IdentityKeyDerivation::Secp256k1Bip32),
                "{key_type}"
            );
        }
    }

    /// An ECDSA key derived from the seed at a slot is the one the master-key helper derives
    /// there; BLS and the key types the wallet does not derive are refused.
    #[test]
    fn should_derive_an_ecdsa_identity_key_from_the_seed_as_the_master_helper_does() {
        let network = Network::Testnet;
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("");
        let derived = derive_identity_key_from_seed(&seed, network, KeyType::ECDSA_SECP256K1, 2, 3)
            .expect("an ECDSA key derives from the seed");
        let expected =
            derive_ecdsa_identity_auth_keypair_from_master(&master_for(network), network, 2, 3)
                .expect("the master helper derives the key");
        assert_eq!(&*derived.private_key, &expected.private_key[..]);
        assert_eq!(derived.public_key_data, expected.public_key.to_vec());
        for key_type in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert!(
                derive_identity_key_from_seed(&seed, network, key_type, 0, 0).is_err(),
                "{key_type}"
            );
        }
    }

    /// A key's derivation path is DIP-9's ECDSA identity path for a secp256k1 key, the hardened
    /// tree's path, with the key type's number at the key type level, for a post-quantum, ML-KEM
    /// or composite one, and the P-384 tree's path for an ECDSA_P384 one; the slot is read back
    /// from the path only for the key type and network it was made for. A key type the wallet
    /// does not derive has no path.
    #[test]
    fn should_give_each_derived_key_type_its_path_and_read_its_slot_back() {
        for (network, key_type, path) in [
            (
                Network::Testnet,
                KeyType::ECDSA_SECP256K1,
                "m/9'/1'/5'/0'/0'/1'/2'",
            ),
            (
                Network::Mainnet,
                KeyType::ECDSA_HASH160,
                "m/9'/5'/5'/0'/0'/1'/2'",
            ),
            (
                Network::Testnet,
                KeyType::ML_DSA_65,
                "m/9'/1'/5'/0'/5'/1'/2'",
            ),
            (
                Network::Mainnet,
                KeyType::SLH_DSA_SHA2_128S,
                "m/9'/5'/5'/0'/8'/1'/2'",
            ),
            (
                Network::Testnet,
                KeyType::ML_DSA_65_HASH256,
                "m/9'/1'/5'/0'/9'/1'/2'",
            ),
            (
                Network::Mainnet,
                KeyType::ML_KEM_768,
                "m/9'/5'/5'/0'/6'/1'/2'",
            ),
            (
                Network::Testnet,
                KeyType::ML_KEM_1024,
                "m/9'/1'/5'/0'/7'/1'/2'",
            ),
            (
                Network::Testnet,
                KeyType::ECDSA_P384,
                "m/9'/1'/5'/0'/10'/1'/2'",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                "m/9'/5'/5'/0'/11'/1'/2'",
            ),
            (
                Network::Testnet,
                KeyType::ML_DSA_44,
                "m/9'/1'/5'/0'/12'/1'/2'",
            ),
        ] {
            let derived = identity_key_derivation_path(network, key_type, 1, 2)
                .expect("the wallet derives the key type");
            assert_eq!(derived.to_string(), path, "{key_type}");
            assert_eq!(
                identity_key_slot_from_derivation_path(network, key_type, &derived),
                Some((1, 2)),
                "{key_type}"
            );
        }

        let ml_dsa = identity_key_derivation_path(Network::Testnet, KeyType::ML_DSA_65, 1, 2)
            .expect("an ML_DSA_65 path");
        // Another key type's path, another network's, and paths of no identity key.
        assert_eq!(
            identity_key_slot_from_derivation_path(
                Network::Testnet,
                KeyType::SLH_DSA_SHA2_128S,
                &ml_dsa
            ),
            None
        );
        assert_eq!(
            identity_key_slot_from_derivation_path(
                Network::Testnet,
                KeyType::ECDSA_SECP256K1,
                &ml_dsa
            ),
            None
        );
        assert_eq!(
            identity_key_slot_from_derivation_path(Network::Mainnet, KeyType::ML_DSA_65, &ml_dsa),
            None
        );
        // The P-384 tree's path is not the composite key's, which holds a P-384 half too.
        let p384 = identity_key_derivation_path(Network::Testnet, KeyType::ECDSA_P384, 1, 2)
            .expect("an ECDSA_P384 path");
        assert_eq!(
            identity_key_slot_from_derivation_path(
                Network::Testnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                &p384
            ),
            None
        );
        for other in [
            "m/9'/1'/5'/0'/5'/1/2'",
            "m/9'/1'/5'/0'/5'/1'",
            "m/1'/2'",
            "m",
        ] {
            let other: DerivationPath = other.parse().expect("a path");
            assert_eq!(
                identity_key_slot_from_derivation_path(
                    Network::Testnet,
                    KeyType::ML_DSA_65,
                    &other
                ),
                None,
                "{other}"
            );
        }

        for key_type in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert!(
                identity_key_derivation_path(Network::Testnet, key_type, 0, 0).is_err(),
                "{key_type}"
            );
        }
    }

    /// An `ECDSA_SECP256K1` identity key may hold its point uncompressed (65 bytes): the checked
    /// derive keeps the key the wallet derives at the slot for it, as the signer accepts it, and
    /// still refuses another slot's key.
    #[test]
    fn should_keep_a_derived_ecdsa_key_held_uncompressed() {
        let network = Network::Testnet;
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("");
        let derived = derive_identity_key_from_seed(&seed, network, KeyType::ECDSA_SECP256K1, 1, 2)
            .expect("the wallet derives the key");
        let uncompressed = PublicKey::from_bytes(&derived.public_key_data)
            .expect("a compressed secp256k1 key")
            .to_uncompressed();
        let kept = derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::ECDSA_SECP256K1,
            1,
            2,
            &uncompressed,
        )
        .expect("the wallet derives the key")
        .expect("the key held uncompressed is the derived key");
        assert_eq!(&kept.private_key[..], &derived.private_key[..]);
        assert_eq!(kept.public_key_data, uncompressed.to_vec());
        // Another slot's key held uncompressed is not kept.
        assert!(derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::ECDSA_SECP256K1,
            1,
            3,
            &uncompressed,
        )
        .expect("the wallet derives the key")
        .is_none());
    }

    /// The key derived for an identity key is kept only when its public key data is the key's,
    /// for every type the wallet derives, whatever the size of its private key: the slot of
    /// another key gives nothing, and so does a BLS key's data at a slot whose ECDSA key it is,
    /// because the wallet derives no BLS key.
    #[test]
    fn should_keep_a_derived_key_only_when_it_is_the_identity_key() {
        let network = Network::Testnet;
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("");
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let derived = derive_identity_key_from_seed(&seed, network, key_type, 1, 2)
                .expect("the wallet derives the key");
            let kept = derive_identity_key_from_seed_for_key(
                &seed,
                network,
                key_type,
                1,
                2,
                &derived.public_key_data,
            )
            .expect("the wallet derives the key")
            .expect("the derived key is the identity key");
            assert_eq!(
                &kept.private_key[..],
                &derived.private_key[..],
                "{key_type}"
            );
            assert!(
                derive_identity_key_from_seed_for_key(
                    &seed,
                    network,
                    key_type,
                    1,
                    3,
                    &derived.public_key_data
                )
                .expect("the wallet derives the key")
                .is_none(),
                "{key_type} at another slot"
            );
        }

        let ecdsa = derive_identity_key_from_seed(&seed, network, KeyType::ECDSA_SECP256K1, 0, 0)
            .expect("an ECDSA key");
        assert!(derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::BLS12_381,
            0,
            0,
            &ecdsa.public_key_data
        )
        .is_err());
    }

    /// Signing at a key's path gives a signature Platform accepts for the key, for every type
    /// the wallet signs for with a derived key. A path of another slot or another key type, and
    /// the data of another key, give no signature; a key type the wallet does not sign for with
    /// a derived key is refused: BLS, which it does not derive, and EdDSA, ML-KEM, ECDSA_P384
    /// and ML_DSA_65_ECDSA_P384, which it derives, each at its own path, but does not sign with.
    #[test]
    fn should_sign_at_an_identity_key_path_only_for_the_key_derived_there() {
        use dpp::serialization::PlatformMessageSignable;

        let network = Network::Testnet;
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("");
        let data = b"identity state transition bytes".as_slice();
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
        ] {
            let derived = derive_identity_key_from_seed(&seed, network, key_type, 1, 2)
                .expect("the wallet derives the key");
            let path = identity_key_derivation_path(network, key_type, 1, 2).expect("a path");
            let signature = sign_with_identity_key_at_path_from_seed(
                &seed,
                network,
                key_type,
                &path,
                &derived.public_key_data,
                data,
            )
            .expect("signing runs")
            .expect("the key derived at the path is the key");
            // dpp checks no message signature by a hash key (it would reveal the key), so a
            // HASH160 key's signature is checked against the compressed key it hashes, and an
            // ML_DSA_65_HASH256 key's (the public key, then the signature) as a state
            // transition's is.
            match key_type {
                KeyType::ML_DSA_65_HASH256 => {
                    dpp::util::ml_dsa_65::verify_data_signature_with_public_key(
                        data,
                        &signature,
                        &derived.public_key_data,
                    )
                    .expect("the signature verifies against the hashed key");
                }
                KeyType::ECDSA_HASH160 => {
                    let ecdsa = derive_identity_key_from_seed(
                        &seed,
                        network,
                        KeyType::ECDSA_SECP256K1,
                        1,
                        2,
                    )
                    .expect("the wallet derives the key");
                    let verified = data.verify_signature(
                        KeyType::ECDSA_SECP256K1,
                        &ecdsa.public_key_data,
                        &signature,
                    );
                    assert!(verified.is_valid(), "{key_type}: {:?}", verified.errors);
                }
                _ => {
                    let verified =
                        data.verify_signature(key_type, &derived.public_key_data, &signature);
                    assert!(verified.is_valid(), "{key_type}: {:?}", verified.errors);
                }
            }

            let other_slot = identity_key_derivation_path(network, key_type, 1, 3).expect("a path");
            assert_eq!(
                sign_with_identity_key_at_path_from_seed(
                    &seed,
                    network,
                    key_type,
                    &other_slot,
                    &derived.public_key_data,
                    data,
                )
                .expect("signing runs"),
                None,
                "{key_type} at another slot's path"
            );
            let other_type = if key_type == KeyType::ML_DSA_65 {
                KeyType::SLH_DSA_SHA2_128S
            } else {
                KeyType::ML_DSA_65
            };
            let other_type_path =
                identity_key_derivation_path(network, other_type, 1, 2).expect("a path");
            assert_eq!(
                sign_with_identity_key_at_path_from_seed(
                    &seed,
                    network,
                    key_type,
                    &other_type_path,
                    &derived.public_key_data,
                    data,
                )
                .expect("signing runs"),
                None,
                "{key_type} at the {other_type} path"
            );
        }

        let path =
            identity_key_derivation_path(network, KeyType::ECDSA_SECP256K1, 0, 0).expect("a path");
        for key_type in [KeyType::BLS12_381, KeyType::EDDSA_25519_HASH160] {
            assert!(
                sign_with_identity_key_at_path_from_seed(
                    &seed, network, key_type, &path, &[0; 48], data
                )
                .is_err(),
                "{key_type}"
            );
        }
        // Refused at the key's own path, with the key's own data.
        for key_type in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let derived = derive_identity_key_from_seed(&seed, network, key_type, 1, 2)
                .expect("the wallet derives the key");
            let own_path = identity_key_derivation_path(network, key_type, 1, 2).expect("a path");
            assert!(
                sign_with_identity_key_at_path_from_seed(
                    &seed,
                    network,
                    key_type,
                    &own_path,
                    &derived.public_key_data,
                    data
                )
                .is_err(),
                "{key_type}"
            );
        }
    }

    /// (a) The master-based key-hash helper must produce the SAME 20-byte
    /// hash as the wallet-internal `derive_identity_auth_key_hash` on a
    /// key-resident `WalletType::Mnemonic` wallet, for every slot the
    /// rescan probes. This is the core correctness guarantee: a rescan
    /// driven through the resolved master derives exactly what a
    /// key-resident wallet derives — same identity, same on-chain
    /// pubkey-hash lookup.
    #[test]
    fn master_hash_matches_resident_wallet_hash() {
        for network in [Network::Mainnet, Network::Testnet] {
            let wallet = mnemonic_wallet(network);
            let master = master_for(network);

            // Walk a window matching the discovery scan's MASTER slot
            // across several identity indices.
            for identity_index in 0..6u32 {
                let resident = derive_identity_auth_key_hash(
                    &wallet,
                    network,
                    identity_index,
                    MASTER_KEY_INDEX,
                )
                .expect("resident-wallet derive should succeed for a Mnemonic wallet");

                let from_master = derive_identity_auth_key_hash_from_master(
                    &master,
                    network,
                    identity_index,
                    MASTER_KEY_INDEX,
                )
                .expect("master derive should succeed");

                assert_eq!(
                    resident, from_master,
                    "master-based hash must equal resident-wallet hash \
                     (network={network:?}, identity_index={identity_index})"
                );
            }

            // Non-MASTER key indices must also agree — the helper is the
            // generic per-slot derive, not MASTER-pinned.
            let resident = derive_identity_auth_key_hash(&wallet, network, 3, 7)
                .expect("resident derive at (3,7)");
            let from_master = derive_identity_auth_key_hash_from_master(&master, network, 3, 7)
                .expect("master derive at (3,7)");
            assert_eq!(resident, from_master, "non-MASTER slot must also agree");
        }
    }

    /// (b) Pin the bug and its fix: `derive_identity_auth_key_hash` on a
    /// `WalletType::ExternalSignable` wallet ERRORS (the seed lives
    /// outside the in-process wallet — this is the exact failure the
    /// rescan UI surfaced), while the master-based helper SUCCEEDS for
    /// the same slot and yields the same hash a key-resident wallet
    /// would. Mirrors how registration derives on these wallets.
    #[test]
    fn external_signable_errors_but_master_succeeds() {
        let network = Network::Testnet;

        // Reference hash from a key-resident wallet at the probed slot.
        let resident_wallet = mnemonic_wallet(network);
        let expected =
            derive_identity_auth_key_hash(&resident_wallet, network, 0, MASTER_KEY_INDEX)
                .expect("resident derive should succeed");

        // Downgrade a clone to ExternalSignable: same wallet id, but the
        // key material is dropped — exactly the iOS Keychain-backed shape
        // loaded into the in-process `WalletManager`.
        let mut external = mnemonic_wallet(network);
        external.downgrade_to_external_signable();

        let resident_err = derive_identity_auth_key_hash(&external, network, 0, MASTER_KEY_INDEX);
        let err = resident_err
            .expect_err("ExternalSignable wallet has no resident key — derive must error");
        let msg = err.to_string();
        assert!(
            msg.contains("External signable wallet has no private key"),
            "error should be the External-signable no-private-key failure, got: {msg}"
        );

        // The master-based helper succeeds for the same slot and matches
        // the key-resident reference hash — this is the rescan fix.
        let master = master_for(network);
        let from_master =
            derive_identity_auth_key_hash_from_master(&master, network, 0, MASTER_KEY_INDEX)
                .expect("master derive must succeed where the resident derive failed");
        assert_eq!(
            from_master, expected,
            "master derive on an ExternalSignable wallet must reproduce the \
             key-resident hash for the same slot"
        );
    }

    /// (c) Parity with registration's in-creation key #0: the
    /// master-based hash at `(identity_index, MASTER_KEY_INDEX)` must
    /// equal `ripemd160_sha256` of the pubkey
    /// `derive_ecdsa_identity_auth_keypair_from_master` produces at the
    /// same slot — i.e. the rescan probes the hash of the very key
    /// registration publishes as MASTER auth key #0.
    #[test]
    fn master_hash_matches_registration_keypair_pubkey_hash() {
        let network = Network::Testnet;
        let master = master_for(network);

        for identity_index in 0..4u32 {
            let keypair = derive_ecdsa_identity_auth_keypair_from_master(
                &master,
                network,
                identity_index,
                MASTER_KEY_INDEX,
            )
            .expect("registration-shaped keypair derive should succeed");
            let expected = ripemd160_sha256(&keypair.public_key);

            let hash = derive_identity_auth_key_hash_from_master(
                &master,
                network,
                identity_index,
                MASTER_KEY_INDEX,
            )
            .expect("master hash derive should succeed");

            assert_eq!(
                hash.as_slice(),
                expected.as_slice(),
                "rescan hash must be ripemd160_sha256 of the registration \
                 keypair's pubkey (identity_index={identity_index})"
            );
        }
    }

    // ── DashPay Connect keys ──────────────────────────────────────────

    const CONNECT_IDENTITY: [u8; 32] = [0x35; 32];
    const CONNECT_LEAF: [u8; 32] = [0x6B; 32];

    fn session_key() -> ConnectKey {
        ConnectKey::SessionAuthentication {
            identity_id: Identifier::from(CONNECT_IDENTITY),
            request_id: CONNECT_LEAF,
        }
    }

    fn encryption_key(purpose: ApplicationKeyPurpose, rotation: u32) -> ConnectKey {
        ConnectKey::AppEncryption {
            identity_id: Identifier::from(CONNECT_IDENTITY),
            contract_id: CONNECT_LEAF,
            purpose,
            rotation,
        }
    }

    fn legacy_encryption_key(purpose: ApplicationKeyPurpose) -> ConnectKey {
        ConnectKey::AppEncryptionLegacy {
            identity_id: Identifier::from(CONNECT_IDENTITY),
            contract_id: CONNECT_LEAF,
            purpose,
        }
    }

    /// `00 01 .. 1f` and `ff fe .. e0`: asymmetric 256-bit children, so a
    /// swapped identity/contract level or a byte-order slip changes the key.
    fn ascending() -> [u8; 32] {
        std::array::from_fn(|i| i as u8)
    }

    fn descending() -> [u8; 32] {
        std::array::from_fn(|i| 0xFF - i as u8)
    }

    /// The keys DIP-13 pins for these inputs (BIP-39 `abandon x11 about`,
    /// empty passphrase); a change orphans every key already registered
    /// on-chain. The public key is the compressed point of the returned
    /// scalar.
    #[test]
    fn connect_keypairs_match_the_pinned_vectors() {
        use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
        use ApplicationKeyPurpose::{Decryption, Encryption};

        let rotated = |identity: [u8; 32], contract, purpose, rotation| ConnectKey::AppEncryption {
            identity_id: Identifier::from(identity),
            contract_id: contract,
            purpose,
            rotation,
        };
        let legacy = |identity: [u8; 32], contract, purpose| ConnectKey::AppEncryptionLegacy {
            identity_id: Identifier::from(identity),
            contract_id: contract,
            purpose,
        };
        let (asc, desc) = (ascending(), descending());

        for (network, key, expected) in [
            (
                Network::Testnet,
                session_key(),
                "022c8b2e806244482374b1caf8306146dc03aad3b99a5954efd5e70a0eddd37a5d",
            ),
            (
                Network::Mainnet,
                rotated(CONNECT_IDENTITY, CONNECT_LEAF, Encryption, 0),
                "031a882c119e2b1f8e0349b444d877afa2599efeef49a26930fd25518cb6e9d57a",
            ),
            (
                Network::Mainnet,
                rotated(CONNECT_IDENTITY, CONNECT_LEAF, Encryption, 1),
                "03d0f6f0f48d968b9554d8e7fe467d7135bacf29d5c4994ca593bd10ebeed696f6",
            ),
            (
                Network::Mainnet,
                rotated(asc, desc, Encryption, 0),
                "02dfed57ddaaea8c0758e8da44513520038eb8d6b0b92109953c14d6ab1087259b",
            ),
            (
                Network::Mainnet,
                rotated(asc, desc, Decryption, 0),
                "020bcde800f41ad1f924477a9502f111445224cc9ab70114ae4e5099ba02bdd034",
            ),
            (
                Network::Mainnet,
                rotated(asc, desc, Decryption, 1),
                "021b97869c21933673076a938337c28848c8bf8094bbe6883e3a4acbf33c639072",
            ),
            (
                Network::Mainnet,
                legacy(CONNECT_IDENTITY, CONNECT_LEAF, Encryption),
                "03e989de1b62f137231cc06659c810c17100becd1f5e23d5710faa7602769fe434",
            ),
            (
                Network::Mainnet,
                legacy(asc, desc, Encryption),
                "03c4e462229f176595ec17e28e9096d3cfbc42496fb8ed4d48f8f58355d6105aa9",
            ),
            (
                Network::Mainnet,
                legacy(asc, desc, Decryption),
                "031fd0a3cfc01bebb89d43c2e12a6321c37ebdacb62c09495899e5b65a24fa5c99",
            ),
        ] {
            let derived = derive_connect_keypair_from_master(&master_for(network), network, key)
                .expect("connect derive");
            assert_eq!(hex::encode(derived.public_key), expected, "{key:?}");
            assert_eq!(
                derived.derivation_path,
                key.derivation_path(network).expect("connect path")
            );

            let secret: [u8; 32] = *derived.private_key;
            let sk = SecretKey::from_bytes(&secret).expect("valid scalar");
            assert_eq!(sk.public_key().to_compressed(), derived.public_key);
        }
    }

    /// The rotated path is the legacy path plus one hardened `rotation'`
    /// level: nine levels against eight.
    #[test]
    fn app_encryption_path_appends_a_hardened_rotation_to_the_legacy_path() {
        let legacy = legacy_encryption_key(ApplicationKeyPurpose::Decryption)
            .derivation_path(Network::Testnet)
            .expect("legacy path");
        let rotated = encryption_key(ApplicationKeyPurpose::Decryption, 7)
            .derivation_path(Network::Testnet)
            .expect("rotated path");

        assert_eq!(legacy.len(), 8);
        assert_eq!(rotated.len(), 9);
        assert_eq!(rotated[..8], legacy[..]);
        assert_eq!(rotated[8], ChildNumber::Hardened(ChildIndex::new_const(7)));
    }

    /// A rotation is a 31-bit hardened index; anything wider is refused
    /// rather than wrapped onto another key.
    #[test]
    fn app_encryption_rotation_must_fit_a_hardened_index() {
        let key = |rotation| encryption_key(ApplicationKeyPurpose::Encryption, rotation);
        let master = master_for(Network::Testnet);

        assert!(
            derive_connect_keypair_from_master(&master, Network::Testnet, key(0x7FFF_FFFF)).is_ok()
        );
        for rotation in [0x8000_0000, u32::MAX] {
            let err = derive_connect_keypair_from_master(&master, Network::Testnet, key(rotation))
                .err()
                .expect("rotation >= 2^31 must be refused");
            assert!(
                matches!(err, PlatformWalletError::InvalidParameter(_)),
                "{err:?}"
            );
        }
    }

    /// The two halves of an encryption pair, each rotation, the legacy
    /// layout and the session key are all distinct.
    #[test]
    fn connect_keys_are_distinct_per_kind_purpose_and_rotation() {
        let master = master_for(Network::Testnet);
        let derive = |key| {
            derive_connect_keypair_from_master(&master, Network::Testnet, key)
                .expect("connect derive")
                .public_key
        };
        let all = [
            derive(session_key()),
            derive(encryption_key(ApplicationKeyPurpose::Encryption, 0)),
            derive(encryption_key(ApplicationKeyPurpose::Decryption, 0)),
            derive(encryption_key(ApplicationKeyPurpose::Encryption, 1)),
            derive(legacy_encryption_key(ApplicationKeyPurpose::Encryption)),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b, "connect keys collided (index {i})");
            }
        }
    }

    /// The raw-level constructors accept exactly the DIP-13 combinations
    /// and build the matching variant.
    #[test]
    fn connect_key_from_parts_builds_the_valid_combinations() {
        let identity_id = Identifier::from(CONNECT_IDENTITY);
        assert_eq!(
            ConnectKey::from_parts(6, identity_id, CONNECT_LEAF, 0, 0).expect("session"),
            session_key()
        );
        assert_eq!(
            ConnectKey::from_parts(7, identity_id, CONNECT_LEAF, 1, 0).expect("encryption"),
            encryption_key(ApplicationKeyPurpose::Encryption, 0)
        );
        assert_eq!(
            ConnectKey::from_parts(7, identity_id, CONNECT_LEAF, 2, 0x7FFF_FFFF)
                .expect("decryption at the top rotation"),
            encryption_key(ApplicationKeyPurpose::Decryption, 0x7FFF_FFFF)
        );
        assert_eq!(
            ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, 1)
                .expect("legacy encryption"),
            legacy_encryption_key(ApplicationKeyPurpose::Encryption)
        );
        assert_eq!(
            ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, 2)
                .expect("legacy decryption"),
            legacy_encryption_key(ApplicationKeyPurpose::Decryption)
        );
    }

    #[test]
    fn connect_key_from_parts_refuses_other_combinations() {
        let identity_id = Identifier::from(CONNECT_IDENTITY);
        for (sub_feature, purpose, rotation, expected) in [
            (7, 3, 0, "purpose 3"),
            (7, 0, 0, "purpose 0"),
            (7, 1, 0x8000_0000, "rotation 2147483648"),
            (7, 2, u32::MAX, "rotation 4294967295"),
            (6, 1, 0, "sub_feature 6 with purpose 1 and rotation 0"),
            (6, 0, 1, "sub_feature 6 with purpose 0 and rotation 1"),
            (5, 0, 0, "sub_feature 5 with purpose 0 and rotation 0"),
        ] {
            let err =
                ConnectKey::from_parts(sub_feature, identity_id, CONNECT_LEAF, purpose, rotation)
                    .expect_err("invalid combination must be refused");
            match err {
                PlatformWalletError::InvalidParameter(message) => {
                    assert!(message.contains(expected), "{message}")
                }
                other => panic!("expected InvalidParameter, got {other:?}"),
            }
        }
        for purpose in [0, 3] {
            let err =
                ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, purpose)
                    .expect_err("invalid legacy purpose must be refused");
            assert!(
                matches!(&err, PlatformWalletError::InvalidParameter(m) if m.contains(&format!("purpose {purpose}"))),
                "{err:?}"
            );
        }
    }
}
