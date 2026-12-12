//! Key storage types, identity status, and DPNS name metadata for managed identities.

use std::collections::BTreeMap;

use dpp::identity::{IdentityPublicKey, KeyID};
use key_wallet::bip32::DerivationPath;
use zeroize::Zeroizing;

/// How a private key is stored or resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateKeyData {
    /// Raw key bytes in memory (zeroized on drop).
    Clear(Zeroizing<[u8; 32]>),
    /// Derive on-demand from wallet seed at this DIP-9 path.
    AtWalletDerivationPath {
        wallet_id: [u8; 32],
        derivation_path: DerivationPath,
        identity_index: u32,
        key_index: u32,
    },
}

/// Identity lifecycle status on Platform.
///
/// The FFI encodes variants in declaration order (0..=4) — never reorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum IdentityStatus {
    #[default]
    Unknown,
    PendingCreation,
    Active,
    FailedCreation,
    NotFound,
}

/// DPNS username associated with an identity.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DpnsNameInfo {
    pub label: String,
    pub acquired_at: Option<u64>,
}

/// Completeness of one owned-DPNS username fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsFetch {
    /// Paging reached a short page; missing labels have departed.
    Complete,
    /// Page bound reached or paging unsupported; missing labels prove nothing.
    Partial,
}

/// Transient mapping of KeyID to public key metadata + private key data.
pub type KeyStorage = BTreeMap<KeyID, (IdentityPublicKey, PrivateKeyData)>;
