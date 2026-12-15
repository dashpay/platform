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
mod tests;
