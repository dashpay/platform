//! Identity + DashPay wallet handle and DIP-9 / DIP-13 / seed-tree key derivation helpers.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex};

use dash_sdk::platform::identity_keys;
use dashcore::crypto::ecdsa::EcdsaPublicKey as PublicKey;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::hardened_derivation;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::prelude::Identifier;
use dpp::util::hash::ripemd160_sha256;
use dpp::ProtocolError;
use key_wallet::bip32::{
    ApplicationKeyPurpose, ChildIndex, ChildNumber, DerivationPath, Error as Bip32Error,
    ExtendedPrivKey, ExtendedPubKey, KeyDerivationType,
};
use key_wallet::dip9::{
    FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_ENCRYPTION,
    FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_SESSION_AUTHENTICATION,
    IDENTITY_AUTHENTICATION_PATH_MAINNET, IDENTITY_AUTHENTICATION_PATH_TESTNET,
};
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use zeroize::Zeroizing;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::DurableCursors;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::{
    identity_key_derivation, identity_key_with_data, identity_private_key_match,
    signs_with_derived_identity_key, IdentityKeyDerivation, IdentityPrivateKeyMatch,
};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::ContactShieldedAddresses;

use super::dpns_marketplace::{DpnsMarketplaceSyncProgress, DpnsOperationGate};
use super::sdk_writer::SdkWriter;
use super::DocumentEraseGate;

/// Default gap limit for identity discovery scanning.
pub const IDENTITY_GAP_LIMIT: u32 = identity_keys::IDENTITY_GAP_LIMIT;

/// Key index probed by discovery and used as the MASTER authentication key.
pub const MASTER_KEY_INDEX: u32 = identity_keys::MASTER_KEY_ID;

/// Build the DIP-9 ECDSA identity-authentication derivation path `m/9'/coin'/5'/0'/0'/id'/key'`.
pub(crate) fn identity_auth_derivation_path(
    network: Network,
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

/// Build the DIP-9 identity-authentication derivation path `m/9'/coin'/5'/0'/type'/id'/key'`.
pub fn identity_auth_derivation_path_for_type(
    network: Network,
    key_derivation_type: KeyDerivationType,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let base_path: DerivationPath = match network {
        Network::Mainnet => IDENTITY_AUTHENTICATION_PATH_MAINNET,
        _ => IDENTITY_AUTHENTICATION_PATH_TESTNET,
    }
    .into();
    let hardened = |val: u32, label: &str| {
        ChildIndex::new(val)
            .map(ChildNumber::Hardened)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(format!("Invalid {label}: {e}")))
    };
    Ok(base_path.extend([
        hardened(u32::from(key_derivation_type), "key type index")?,
        hardened(identity_index, "identity index")?,
        hardened(key_index, "key index")?,
    ]))
}

/// A DashPay Connect key (DIP-13 application sub-features 6 and 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectKey {
    /// `m/9'/coin'/5'/6'/0'/identity_id'/request_id'`
    SessionAuthentication {
        identity_id: Identifier,
        request_id: [u8; 32],
    },
    /// `m/9'/coin'/5'/7'/0'/identity_id'/contract_id'/purpose'/rotation'`
    AppEncryption {
        identity_id: Identifier,
        contract_id: [u8; 32],
        purpose: ApplicationKeyPurpose,
        rotation: u32,
    },
    /// Pre-rotation layout `m/9'/coin'/5'/7'/0'/identity_id'/contract_id'/purpose'` (recognition only).
    AppEncryptionLegacy {
        identity_id: Identifier,
        contract_id: [u8; 32],
        purpose: ApplicationKeyPurpose,
    },
}

impl ConnectKey {
    /// Validate raw DIP-13 levels from FFI/JNI into a [`ConnectKey`].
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
                ChildIndex::new(rotation).map_err(|e| invalid_rotation(rotation, e))?;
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

    /// Build a pre-rotation [`AppEncryptionLegacy`](Self::AppEncryptionLegacy) key.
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

    /// Derivation path on `network`.
    pub fn derivation_path(&self, network: Network) -> Result<DerivationPath, PlatformWalletError> {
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
                .map(|r| {
                    DerivationPath::application_encryption_path(
                        network,
                        identity_id.to_buffer(),
                        contract_id,
                        purpose,
                        r,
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

fn app_encryption_purpose(purpose: u32) -> Result<ApplicationKeyPurpose, PlatformWalletError> {
    match purpose {
        p if p == ApplicationKeyPurpose::Encryption as u32 => Ok(ApplicationKeyPurpose::Encryption),
        p if p == ApplicationKeyPurpose::Decryption as u32 => Ok(ApplicationKeyPurpose::Decryption),
        purpose => Err(PlatformWalletError::InvalidParameter(format!(
            "purpose {purpose} is not an app encryption purpose (1 ENCRYPTION or 2 DECRYPTION)"
        ))),
    }
}

fn invalid_rotation(rotation: u32, e: Bip32Error) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(format!(
        "Invalid app encryption rotation {rotation}: {e}"
    ))
}

/// One ECDSA identity-authentication keypair derived at a BIP-32 path (secret wiped on drop).
pub struct DerivedIdentityAuthKey {
    pub derivation_path: DerivationPath,
    pub private_key: Zeroizing<[u8; 32]>,
    pub public_key: [u8; 33],
}

fn derive_ecdsa_from_master_at(
    master: &ExtendedPrivKey,
    path: DerivationPath,
    err_ctx: impl FnOnce(Bip32Error) -> String,
) -> Result<DerivedIdentityAuthKey, PlatformWalletError> {
    let derived = master
        .derive_priv(&path)
        .map_err(|e| PlatformWalletError::InvalidIdentityData(err_ctx(e)))?;
    let extended_pub = ExtendedPubKey::from_priv(&derived);
    Ok(DerivedIdentityAuthKey {
        derivation_path: path,
        private_key: derived.private_key.to_bytes(),
        public_key: extended_pub.public_key.to_compressed(),
    })
}

/// Derive the ECDSA secp256k1 keypair of a [`ConnectKey`] from a master xpriv.
pub fn derive_connect_keypair_from_master(
    master: &ExtendedPrivKey,
    network: Network,
    key: ConnectKey,
) -> Result<DerivedIdentityAuthKey, PlatformWalletError> {
    let path = key.derivation_path(network)?;
    derive_ecdsa_from_master_at(master, path, |e| {
        format!("Failed to derive connect key: {e}")
    })
}

/// Derive an ECDSA identity-authentication keypair from a master xpriv at `(identity_index, key_index)`.
pub fn derive_ecdsa_identity_auth_keypair_from_master(
    master: &ExtendedPrivKey,
    network: Network,
    identity_index: u32,
    key_index: u32,
) -> Result<DerivedIdentityAuthKey, PlatformWalletError> {
    let path = identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        key_index,
    )?;
    derive_ecdsa_from_master_at(master, path, |e| {
        format!("Failed to derive private key at (identity={identity_index}, key={key_index}): {e}")
    })
}

/// Derive the DIP-9 ECDSA identity-authentication keypair from a resident [`Wallet`].
pub fn derive_identity_auth_keypair(
    wallet: &Wallet,
    network: Network,
    identity_index: u32,
    key_index: u32,
) -> Result<(DerivationPath, ExtendedPrivKey, PublicKey), PlatformWalletError> {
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

/// Derive the 20-byte RIPEMD160(SHA256) hash of the ECDSA auth pubkey from a resident [`Wallet`].
pub(crate) fn derive_identity_auth_key_hash(
    wallet: &Wallet,
    network: Network,
    identity_index: u32,
    key_index: u32,
) -> Result<[u8; 20], PlatformWalletError> {
    let (_, _, public_key) =
        derive_identity_auth_keypair(wallet, network, identity_index, key_index)?;
    Ok(ripemd160_sha256(&public_key.to_compressed()))
}

/// Derive the 20-byte RIPEMD160(SHA256) hash of the ECDSA auth pubkey from a master xpriv.
pub fn derive_identity_auth_key_hash_from_master(
    master: &ExtendedPrivKey,
    network: Network,
    identity_index: u32,
    key_index: u32,
) -> Result<[u8; 20], PlatformWalletError> {
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(master, network, identity_index, key_index)?;
    Ok(ripemd160_sha256(&derived.public_key))
}

pub(crate) fn master_key_from_seed(
    network: Network,
    seed: &[u8; 64],
) -> Result<ExtendedPrivKey, PlatformWalletError> {
    ExtendedPrivKey::new_master(network, seed).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Failed to make the master key: {e}"))
    })
}

/// An identity key derived from a wallet's seed at a slot (private key wiped on drop).
pub struct DerivedIdentityKey {
    pub private_key: Zeroizing<Vec<u8>>,
    pub public_key_data: Vec<u8>,
}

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
                .map(|d| d.private_key)
        }
        None => Err(PlatformWalletError::InvalidIdentityData(format!(
            "{key_type} keys are not derived from the wallet"
        ))),
    }
}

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

/// Derive an identity key of `key_type` at `(identity_index, key_index)` from a BIP39 `seed`.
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

/// Derive the key at `(identity_index, key_index)` and return it only if it matches `public_key_data`.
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

/// Return the derivation path for `key_type` at `(identity_index, key_index)` on `network`.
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
            .map(|p| p.path().clone())
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
        }
        Some(IdentityKeyDerivation::P384) => {
            hardened_derivation::p384_identity_key_path(network, identity_index, key_index)
                .map(|p| p.path().clone())
                .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
        }
        None => Err(PlatformWalletError::InvalidIdentityData(format!(
            "{key_type} keys are not derived from the wallet"
        ))),
    }
}

/// Extract `(identity_index, key_index)` if `path` matches [`identity_key_derivation_path`].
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
    let (identity_index, key_index) = (hardened_index(identity_child)?, hardened_index(key_child)?);
    let expected =
        identity_key_derivation_path(network, key_type, identity_index, key_index).ok()?;
    (&expected == path).then_some((identity_index, key_index))
}

/// Sign `data` for `public_key_data` with the key derived from `seed` at `path`, returning
/// `Ok(None)` if `path` does not match `key_type` or derives a different key.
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
        Err(
            ProtocolError::InvalidSignaturePublicKeyError(_)
            | ProtocolError::PrivateKeySizeError { .. },
        ) => Ok(None),
        Err(e) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "Failed to sign for the {key_type} key: {e}"
        ))),
    }
}

/// Identity + DashPay wallet facade over shared `PlatformWalletInfo` state.
pub struct IdentityWallet<B: TransactionBroadcaster + ?Sized = SpvBroadcaster> {
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) wallet_id: WalletId,
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    pub(crate) persister: WalletPersister,
    pub(crate) sync_fault: Arc<AtomicBool>,
    pub(crate) durable_cursors: DurableCursors,
    pub(crate) generation: Arc<WalletGeneration>,
    pub(crate) broadcaster: Arc<B>,
    pub(crate) sdk_writer: Arc<SdkWriter>,
    pub(crate) document_erase_gate: Arc<DocumentEraseGate>,
    pub(crate) dpns_operation_gate: Arc<DpnsOperationGate>,
    pub(crate) dpns_sync_progress: Arc<StdMutex<BTreeMap<Identifier, DpnsMarketplaceSyncProgress>>>,
    #[cfg(feature = "shielded")]
    pub(crate) contact_shielded_addresses: ContactShieldedAddresses,
}

impl<B: TransactionBroadcaster + ?Sized> std::fmt::Debug for IdentityWallet<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityWallet").finish()
    }
}

impl<B: TransactionBroadcaster + ?Sized> Clone for IdentityWallet<B> {
    fn clone(&self) -> Self {
        Self {
            sdk: Arc::clone(&self.sdk),
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            asset_locks: Arc::clone(&self.asset_locks),
            persister: self.persister.clone(),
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
    pub(crate) fn current_wallet_info_mut<'w>(
        &self,
        wm: &'w mut WalletManager<PlatformWalletInfo>,
    ) -> Result<&'w mut PlatformWalletInfo, PlatformWalletError> {
        wm.get_wallet_info_mut(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    pub(crate) fn current_wallet_and_info<'w>(
        &self,
        wm: &'w WalletManager<PlatformWalletInfo>,
    ) -> Option<(&'w Wallet, &'w PlatformWalletInfo)> {
        wm.get_wallet_and_info(&self.wallet_id)
            .filter(|(_, info)| Arc::ptr_eq(&info.generation, &self.generation))
    }

    pub(crate) fn current_wallet_info<'w>(
        &self,
        wm: &'w WalletManager<PlatformWalletInfo>,
    ) -> Result<&'w PlatformWalletInfo, PlatformWalletError> {
        wm.get_wallet_info(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    pub(crate) fn current_wallet_and_info_mut<'w>(
        &self,
        wm: &'w mut WalletManager<PlatformWalletInfo>,
    ) -> Result<(&'w mut Wallet, &'w mut PlatformWalletInfo), PlatformWalletError> {
        wm.get_wallet_mut_and_info_mut(&self.wallet_id)
            .filter(|(_, info)| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// Build the DIP-9 identity authentication derivation path.
    pub fn identity_auth_derivation_path(
        network: Network,
        key_derivation_type: KeyDerivationType,
        identity_index: u32,
        key_id: u32,
    ) -> Result<DerivationPath, PlatformWalletError> {
        identity_auth_derivation_path_for_type(network, key_derivation_type, identity_index, key_id)
    }

    /// Derive raw zeroizing private key bytes for `identity_public_key` from a resident [`Wallet`].
    pub fn derive_identity_key_bytes(
        wallet: &Wallet,
        network: Network,
        identity_index: u32,
        identity_public_key: &IdentityPublicKey,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformWalletError> {
        let key_id = identity_public_key.id();
        let key_type = identity_public_key.key_type();
        match identity_key_derivation(key_type) {
            Some(IdentityKeyDerivation::Secp256k1Bip32) => {
                let path = Self::identity_auth_derivation_path(
                    network,
                    KeyDerivationType::ECDSA,
                    identity_index,
                    key_id,
                )?;
                let secret_key = wallet.derive_private_key(&path).map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to derive private key for identity key {key_id}: {e}"
                    ))
                })?;
                Ok(Zeroizing::new(secret_key.to_bytes().to_vec()))
            }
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

    pub async fn wallet_manager_read(
        &self,
    ) -> RwLockReadGuard<'_, WalletManager<PlatformWalletInfo>> {
        self.wallet_manager.read().await
    }

    pub async fn wallet_manager_write(
        &self,
    ) -> RwLockWriteGuard<'_, WalletManager<PlatformWalletInfo>> {
        self.wallet_manager.write().await
    }

    pub fn try_wallet_manager_write(
        &self,
    ) -> Option<RwLockWriteGuard<'_, WalletManager<PlatformWalletInfo>>> {
        self.wallet_manager.try_write().ok()
    }

    pub fn wallet_id(&self) -> &WalletId {
        &self.wallet_id
    }
}

#[cfg(test)]
mod tests {
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::serialization::PlatformMessageSignable;
    use dpp::util::hash::{hash_single, ripemd160_sha256};
    use dpp::util::ml_dsa_65;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;

    use super::*;

    const TEST_MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const CONNECT_IDENTITY: [u8; 32] = [0x35; 32];
    const CONNECT_LEAF: [u8; 32] = [0x6B; 32];

    fn test_seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("")
    }
    fn mnemonic_wallet(network: Network) -> Wallet {
        Wallet::from_mnemonic(
            Mnemonic::from_phrase(TEST_MNEMONIC).unwrap(),
            network,
            WalletAccountCreationOptions::None,
        )
        .unwrap()
    }
    fn master_for(network: Network) -> ExtendedPrivKey {
        ExtendedPrivKey::new_master(network, &*test_seed()).unwrap()
    }
    fn identity_key(id: u32, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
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

    #[test]
    fn should_derive_identity_keys_from_wallet_and_seed_and_refuse_unsupported() {
        let (network, seed) = (Network::Testnet, test_seed());
        let wallet = mnemonic_wallet(network);
        let ext_wallet =
            Wallet::from_extended_key(master_for(network), WalletAccountCreationOptions::None)
                .unwrap();
        for kt in KeyType::all_key_types() {
            let key = identity_key(1, kt, vec![1; kt.default_size()]);
            let derived = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(
                &wallet, network, 0, &key,
            );
            assert_eq!(
                derived.is_ok(),
                identity_key_derivation(kt).is_some(),
                "{kt}"
            );
            if let Ok(pk) = derived {
                assert_eq!(pk.len(), kt.private_key_size(), "{kt}");
            }
            let ext_res = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(
                &ext_wallet,
                network,
                0,
                &identity_key(0, kt, vec![1; kt.default_size()]),
            );
            assert_eq!(
                ext_res.is_ok(),
                identity_key_derivation(kt) == Some(IdentityKeyDerivation::Secp256k1Bip32),
                "{kt}"
            );
        }
        for kt in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert!(
                identity_key_derivation(kt).is_none()
                    && derive_identity_key_from_seed(&seed, network, kt, 0, 0).is_err(),
                "{kt}"
            );
        }

        let derived =
            derive_identity_key_from_seed(&seed, network, KeyType::ECDSA_SECP256K1, 2, 3).unwrap();
        let expected =
            derive_ecdsa_identity_auth_keypair_from_master(&master_for(network), network, 2, 3)
                .unwrap();
        assert!(
            *derived.private_key == expected.private_key[..]
                && derived.public_key_data == expected.public_key.to_vec()
        );

        // Seed-tree vectors across all derived key types
        for (net, kt, id_idx, key_idx, priv_hex, pub_hex) in [
            (Network::Testnet, KeyType::ML_DSA_65, 1, 2,
             "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf",
             "20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483"),
            (Network::Mainnet, KeyType::SLH_DSA_SHA2_128S, 0, 0,
             "cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41",
             "dbd4be9205dfb8d14ccb40335d7bc173f5084772aec42cd503bb9af625ba1b5d"),
            (Network::Mainnet, KeyType::ML_DSA_65_HASH256, 0, 0,
             "3f16dc6a80366e55bfa8e21a87c9da00a2954eb05ee2059c5af8884904196f13",
             "af9b7dbe024de43ee6f24fbcb63d6110aef9e69786c237227c9db8c4e25b2c7d"),
            (Network::Mainnet, KeyType::ML_DSA_65_ECDSA_P384, 0, 0,
             "691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9",
             "77e579d9cf70a599ab17567bcee87141a21c60aa641f142d16e2180e8dd6ba82"),
            (Network::Mainnet, KeyType::ECDSA_P384, 0, 0,
             "6b2093d435d053097917a9984f633aaea89c5f7963aeca304267f4db391077e3ad7d2fe76177e3d7608480db6c7aec95",
             "029fc999543dd78e6ecb086e76d21b94c84bfa76ba06e358421b5e8e47439a351972afb5446f72ffa8e9ffffabd881e05f"),
            (Network::Testnet, KeyType::ECDSA_P384, 1, 2,
             "7af6fe78e83ee778e6c059684480001bd0024e90e2eb567badab1abce4ff365ad75e66f7974eccb33b353fa2205dd595",
             "02f18a8354677251aa35ee6e654458893134c1cdcfd67fa0e13fa83af79a8fc16cc3252702007f1fce95ee51bf0bb3655d"),
            (Network::Mainnet, KeyType::ML_KEM_768, 0, 0,
             "03643915c53f9dad5c977566f76e4192be7a33cca4b17f3e13a84aa861c0d0352d4b22f6a34c8d51a9b19f9f284266c024edb46a683e47a5bcc4337dc75d831e",
             "e56c40c084b864832ee8c5847aec6e04a5692fd24bc96f258456d9430b69a573"),
            (Network::Testnet, KeyType::ML_KEM_1024, 1, 2,
             "11014b8c4f0b9782ef93e687d5935afe91bfd19bc9321124b7fb740b4682a59c34905614e7677bff917a576bddd2a51173e0f363cf62ff3190211627817261e3",
             "6815727c287f5def757a4b5d0f183c292f0c2e035cb58c3a31a5899099be3dac"),
            (Network::Mainnet, KeyType::ML_DSA_44, 0, 0,
             "eeebfe568a0e12facfe364ef6da072a4b2d40db9ee546d67a1471eea05cbf155",
             "745357017ce93e20c8910e97002b77ec0c252e324880e0afae30f203d070a5f7"),
        ] {
            let d = derive_identity_key_from_seed(&seed, net, kt, id_idx, key_idx).unwrap();
            assert_eq!(hex::encode(&*d.private_key), priv_hex, "{kt}");
            let pub_actual = match kt {
                KeyType::ECDSA_P384 | KeyType::ML_DSA_65_HASH256 => hex::encode(&d.public_key_data),
                _ => hex::encode(hash_single(&d.public_key_data)),
            };
            assert_eq!(pub_actual, pub_hex, "{kt}");
            let key = identity_key(key_idx, kt, d.public_key_data.clone());
            assert!(key.validate_private_key_slice(&d.private_key, net).unwrap(), "{kt}");
            let from_wallet = IdentityWallet::<SpvBroadcaster>::derive_identity_key_bytes(&mnemonic_wallet(net), net, id_idx, &key).unwrap();
            assert_eq!(&from_wallet[..], &d.private_key[..], "{kt}");
        }
    }

    #[test]
    fn should_give_each_derived_key_type_its_path_match_slots_and_sign_at_path() {
        for (net, kt, path) in [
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
            let derived = identity_key_derivation_path(net, kt, 1, 2).unwrap();
            assert!(
                derived.to_string() == path
                    && identity_key_slot_from_derivation_path(net, kt, &derived) == Some((1, 2)),
                "{kt}"
            );
        }

        let ml_dsa =
            identity_key_derivation_path(Network::Testnet, KeyType::ML_DSA_65, 1, 2).unwrap();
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
        let p384 =
            identity_key_derivation_path(Network::Testnet, KeyType::ECDSA_P384, 1, 2).unwrap();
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
            assert_eq!(
                identity_key_slot_from_derivation_path(
                    Network::Testnet,
                    KeyType::ML_DSA_65,
                    &other.parse().unwrap()
                ),
                None
            );
        }
        for kt in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert!(identity_key_derivation_path(Network::Testnet, kt, 0, 0).is_err());
        }

        let (network, seed, data) = (
            Network::Testnet,
            test_seed(),
            b"identity state transition bytes".as_slice(),
        );
        let ecdsa =
            derive_identity_key_from_seed(&seed, network, KeyType::ECDSA_SECP256K1, 1, 2).unwrap();
        let uncompressed = PublicKey::from_bytes(&ecdsa.public_key_data)
            .unwrap()
            .to_uncompressed();
        let kept = derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::ECDSA_SECP256K1,
            1,
            2,
            &uncompressed,
        )
        .unwrap()
        .unwrap();
        assert!(
            kept.private_key[..] == ecdsa.private_key[..]
                && kept.public_key_data == uncompressed.to_vec()
        );
        assert!(derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::ECDSA_SECP256K1,
            1,
            3,
            &uncompressed
        )
        .unwrap()
        .is_none());
        assert!(derive_identity_key_from_seed_for_key(
            &seed,
            network,
            KeyType::BLS12_381,
            0,
            0,
            &ecdsa.public_key_data
        )
        .is_err());

        for kt in [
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
            let d = derive_identity_key_from_seed(&seed, network, kt, 1, 2).unwrap();
            let k =
                derive_identity_key_from_seed_for_key(&seed, network, kt, 1, 2, &d.public_key_data)
                    .unwrap()
                    .unwrap();
            assert_eq!(&k.private_key[..], &d.private_key[..], "{kt}");
            assert!(
                derive_identity_key_from_seed_for_key(&seed, network, kt, 1, 3, &d.public_key_data)
                    .unwrap()
                    .is_none(),
                "{kt}"
            );
        }

        for kt in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
        ] {
            let d = derive_identity_key_from_seed(&seed, network, kt, 1, 2).unwrap();
            let path = identity_key_derivation_path(network, kt, 1, 2).unwrap();
            let sig = sign_with_identity_key_at_path_from_seed(
                &seed,
                network,
                kt,
                &path,
                &d.public_key_data,
                data,
            )
            .unwrap()
            .unwrap();
            match kt {
                KeyType::ML_DSA_65_HASH256 => {
                    ml_dsa_65::verify_data_signature_with_public_key(data, &sig, &d.public_key_data)
                        .unwrap()
                }
                KeyType::ECDSA_HASH160 => assert!(data
                    .verify_signature(KeyType::ECDSA_SECP256K1, &ecdsa.public_key_data, &sig)
                    .is_valid()),
                _ => assert!(
                    data.verify_signature(kt, &d.public_key_data, &sig)
                        .is_valid(),
                    "{kt}"
                ),
            }
            let other_slot = identity_key_derivation_path(network, kt, 1, 3).unwrap();
            assert_eq!(
                sign_with_identity_key_at_path_from_seed(
                    &seed,
                    network,
                    kt,
                    &other_slot,
                    &d.public_key_data,
                    data
                )
                .unwrap(),
                None
            );
            let other_kt = if kt == KeyType::ML_DSA_65 {
                KeyType::SLH_DSA_SHA2_128S
            } else {
                KeyType::ML_DSA_65
            };
            let other_path = identity_key_derivation_path(network, other_kt, 1, 2).unwrap();
            assert_eq!(
                sign_with_identity_key_at_path_from_seed(
                    &seed,
                    network,
                    kt,
                    &other_path,
                    &d.public_key_data,
                    data
                )
                .unwrap(),
                None
            );
        }
        let path0 = identity_key_derivation_path(network, KeyType::ECDSA_SECP256K1, 0, 0).unwrap();
        for kt in [KeyType::BLS12_381, KeyType::EDDSA_25519_HASH160] {
            assert!(sign_with_identity_key_at_path_from_seed(
                &seed, network, kt, &path0, &[0; 48], data
            )
            .is_err());
        }
        for kt in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let d = derive_identity_key_from_seed(&seed, network, kt, 1, 2).unwrap();
            let own_path = identity_key_derivation_path(network, kt, 1, 2).unwrap();
            assert!(sign_with_identity_key_at_path_from_seed(
                &seed,
                network,
                kt,
                &own_path,
                &d.public_key_data,
                data
            )
            .is_err());
        }
    }

    #[test]
    fn master_hash_and_connect_keypairs_match_vectors_and_rules() {
        for network in [Network::Mainnet, Network::Testnet] {
            let (wallet, master) = (mnemonic_wallet(network), master_for(network));
            for id_idx in 0..6u32 {
                let resident =
                    derive_identity_auth_key_hash(&wallet, network, id_idx, MASTER_KEY_INDEX)
                        .unwrap();
                let from_master = derive_identity_auth_key_hash_from_master(
                    &master,
                    network,
                    id_idx,
                    MASTER_KEY_INDEX,
                )
                .unwrap();
                assert_eq!(resident, from_master);
                if id_idx < 4 {
                    let kp = derive_ecdsa_identity_auth_keypair_from_master(
                        &master,
                        network,
                        id_idx,
                        MASTER_KEY_INDEX,
                    )
                    .unwrap();
                    assert_eq!(from_master, ripemd160_sha256(&kp.public_key));
                }
            }
            assert_eq!(
                derive_identity_auth_key_hash(&wallet, network, 3, 7).unwrap(),
                derive_identity_auth_key_hash_from_master(&master, network, 3, 7).unwrap()
            );
        }
        let expected = derive_identity_auth_key_hash(
            &mnemonic_wallet(Network::Testnet),
            Network::Testnet,
            0,
            MASTER_KEY_INDEX,
        )
        .unwrap();
        let mut external = mnemonic_wallet(Network::Testnet);
        external.downgrade_to_external_signable();
        assert!(
            derive_identity_auth_key_hash(&external, Network::Testnet, 0, MASTER_KEY_INDEX)
                .unwrap_err()
                .to_string()
                .contains("External signable wallet has no private key")
        );
        assert_eq!(
            derive_identity_auth_key_hash_from_master(
                &master_for(Network::Testnet),
                Network::Testnet,
                0,
                MASTER_KEY_INDEX
            )
            .unwrap(),
            expected
        );

        use ApplicationKeyPurpose::{Decryption, Encryption};
        let rotated = |id: [u8; 32], contract_id, purpose, rotation| ConnectKey::AppEncryption {
            identity_id: Identifier::from(id),
            contract_id,
            purpose,
            rotation,
        };
        let legacy = |id: [u8; 32], contract_id, purpose| ConnectKey::AppEncryptionLegacy {
            identity_id: Identifier::from(id),
            contract_id,
            purpose,
        };
        let (asc, desc): ([u8; 32], [u8; 32]) = (
            std::array::from_fn(|i| i as u8),
            std::array::from_fn(|i| 0xFF - i as u8),
        );
        for (net, key, exp) in [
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
            let derived = derive_connect_keypair_from_master(&master_for(net), net, key).unwrap();
            assert_eq!(hex::encode(derived.public_key), exp, "{key:?}");
            assert_eq!(derived.derivation_path, key.derivation_path(net).unwrap());
            assert_eq!(
                SecretKey::from_bytes(&derived.private_key)
                    .unwrap()
                    .public_key()
                    .to_compressed(),
                derived.public_key
            );
        }

        let leg = legacy_encryption_key(Decryption)
            .derivation_path(Network::Testnet)
            .unwrap();
        let rot = encryption_key(Decryption, 7)
            .derivation_path(Network::Testnet)
            .unwrap();
        assert!(
            (leg.len(), rot.len()) == (8, 9)
                && rot[..8] == leg[..]
                && rot[8] == ChildNumber::Hardened(ChildIndex::new_const(7))
        );

        let master = master_for(Network::Testnet);
        assert!(derive_connect_keypair_from_master(
            &master,
            Network::Testnet,
            encryption_key(Encryption, 0x7FFF_FFFF)
        )
        .is_ok());
        for r in [0x8000_0000, u32::MAX] {
            assert!(matches!(
                derive_connect_keypair_from_master(
                    &master,
                    Network::Testnet,
                    encryption_key(Encryption, r)
                ),
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        }
        let derive = |k| {
            derive_connect_keypair_from_master(&master, Network::Testnet, k)
                .unwrap()
                .public_key
        };
        let all = [
            derive(session_key()),
            derive(encryption_key(Encryption, 0)),
            derive(encryption_key(Decryption, 0)),
            derive(encryption_key(Encryption, 1)),
            derive(legacy_encryption_key(Encryption)),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }

        let id = Identifier::from(CONNECT_IDENTITY);
        assert_eq!(
            ConnectKey::from_parts(6, id, CONNECT_LEAF, 0, 0).unwrap(),
            session_key()
        );
        assert_eq!(
            ConnectKey::from_parts(7, id, CONNECT_LEAF, 1, 0).unwrap(),
            encryption_key(Encryption, 0)
        );
        assert_eq!(
            ConnectKey::from_parts(7, id, CONNECT_LEAF, 2, 0x7FFF_FFFF).unwrap(),
            encryption_key(Decryption, 0x7FFF_FFFF)
        );
        assert_eq!(
            ConnectKey::legacy_app_encryption_from_parts(id, CONNECT_LEAF, 1).unwrap(),
            legacy_encryption_key(Encryption)
        );
        assert_eq!(
            ConnectKey::legacy_app_encryption_from_parts(id, CONNECT_LEAF, 2).unwrap(),
            legacy_encryption_key(Decryption)
        );
        for (sf, p, r, exp) in [
            (7, 3, 0, "purpose 3"),
            (7, 0, 0, "purpose 0"),
            (7, 1, 0x8000_0000, "rotation 2147483648"),
            (7, 2, u32::MAX, "rotation 4294967295"),
            (6, 1, 0, "sub_feature 6 with purpose 1 and rotation 0"),
            (6, 0, 1, "sub_feature 6 with purpose 0 and rotation 1"),
            (5, 0, 0, "sub_feature 5 with purpose 0 and rotation 0"),
        ] {
            assert!(
                matches!(ConnectKey::from_parts(sf, id, CONNECT_LEAF, p, r).unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains(exp))
            );
        }
        for purpose in [0, 3] {
            assert!(
                matches!(ConnectKey::legacy_app_encryption_from_parts(id, CONNECT_LEAF, purpose).unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains(&format!("purpose {purpose}")))
            );
        }
    }
}
