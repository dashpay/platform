//! DIP-14 / DIP-15 compliant key derivation and contact payment operations.
//!
//! This module implements:
//! - **DIP-14**: Extended key derivation with 256-bit unsigned integer indices,
//!   used for identity-based derivation paths where a 32-byte `Identifier` is
//!   the child index.
//! - **DIP-15**: DashPay contact relationship management, including contact xpub
//!   derivation, account reference calculation, and contact payment address
//!   generation.
//!
//! The underlying 256-bit child key derivation (`ckd_priv` / `ckd_pub`) is
//! handled by [`key_wallet::bip32`] via [`ChildNumber::Normal256`] and
//! [`ChildNumber::Hardened256`]. This module provides higher-level functions
//! that compose those primitives into the DashPay derivation paths defined by
//! the DIP specifications.
//!
//! # Derivation path
//!
//! Contact xpub path: `m/9'/coin'/15'/account'/(sender_id)/(recipient_id)`
//!
//! - First four segments use standard BIP32 (hardened).
//! - Last two segments use DIP-14 256-bit non-hardened derivation.
//!
//! # References
//!
//! - [DIP-14](https://github.com/dashpay/dips/blob/master/dip-0014.md)
//! - [DIP-15](https://github.com/dashpay/dips/blob/master/dip-0015.md)

use dashcore::{Address, Network, PublicKey};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, ExtendedPubKey};
use key_wallet::wallet::Wallet;

use crate::error::PlatformWalletError;

// ---------------------------------------------------------------------------
// Contact xpub data
// ---------------------------------------------------------------------------

/// Data extracted from a contact-specific extended public key.
///
/// This contains the components needed for DashPay contact request documents
/// and for deriving payment addresses within a contact relationship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactXpubData {
    /// The full extended public key for this contact relationship.
    pub xpub: ExtendedPubKey,
    /// The DIP-15 compact components (`parent_fingerprint ‖ chain_code ‖
    /// public_key`) of `xpub` — the wire form fed into `encryptedPublicKey`.
    /// Reuses [`platform_encryption::CompactXpub`] rather than duplicating
    /// the three byte arrays.
    pub compact: platform_encryption::CompactXpub,
}

impl ContactXpubData {
    /// Assemble the DIP-15 compact extended-public-key plaintext (69 bytes).
    ///
    /// Layout: `parent_fingerprint(4) ‖ chain_code(32) ‖ public_key(33)`.
    ///
    /// This is the plaintext that must be encrypted into `encryptedPublicKey`
    /// per DIP-15 — **not** [`ExtendedPubKey::encode()`], which for the DashPay
    /// receiving path emits the 107-byte DIP-14 serialization (extra
    /// version/depth/child-number metadata) and encrypts to 128 bytes, failing
    /// the contract's `maxItems: 96`. Both reference clients (iOS
    /// dash-shared-core, Android dashj `serializeContactPub`) emit exactly this
    /// 69-byte form.
    pub fn compact_xpub(&self) -> [u8; platform_encryption::COMPACT_XPUB_LEN] {
        self.compact.to_bytes()
    }
}

// ---------------------------------------------------------------------------
// Contact xpub derivation
// ---------------------------------------------------------------------------

/// Derive the contact-specific extended public key.
///
/// Path: `m/9'/coin'/15'/account'/(sender_id)/(recipient_id)`
///
/// The first four segments use standard BIP32 hardened derivation.
/// The last two segments use DIP-14 256-bit non-hardened derivation,
/// where the child index is the 32-byte identity identifier.
///
/// This leverages [`key_wallet`]'s built-in support for
/// [`ChildNumber::Normal256`] in its `derive_priv` / `ckd_priv` methods.
///
/// # Arguments
///
/// * `wallet`        - The HD wallet containing the master key.
/// * `network`       - Network (Mainnet / Testnet) for coin-type selection.
/// * `account_index` - Account index (hardened) in the derivation path.
/// * `sender_id`     - The sender (our) identity identifier.
/// * `recipient_id`  - The recipient (contact) identity identifier.
pub fn derive_contact_xpub(
    wallet: &Wallet,
    network: Network,
    account_index: u32,
    sender_id: &Identifier,
    recipient_id: &Identifier,
) -> Result<ContactXpubData, PlatformWalletError> {
    // Build the derivation path using AccountType, which correctly creates:
    //   m/9'/coin'/15'/0'/(sender_id)/(recipient_id)
    // with Normal256 child numbers for the identity segments.
    let account_index = ChildIndex::new(account_index).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to build DashPay derivation path: {}",
            e
        ))
    })?;
    let account_type = AccountType::DashpayReceivingFunds {
        index: account_index,
        user_identity_id: sender_id.to_buffer(),
        friend_identity_id: recipient_id.to_buffer(),
    };

    let path = account_type.derivation_path(network);

    // Derive the extended public key. Because the path contains hardened
    // segments, this goes through derive_extended_private_key internally and
    // then converts to the public key.
    let xpub = wallet.derive_extended_public_key(&path).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Failed to derive contact xpub: {}", e))
    })?;

    let compact = platform_encryption::CompactXpub {
        parent_fingerprint: xpub.parent_fingerprint.to_bytes(),
        chain_code: xpub.chain_code.to_bytes(),
        public_key: xpub.public_key.to_compressed(),
    };

    Ok(ContactXpubData { xpub, compact })
}

// ---------------------------------------------------------------------------
// Contact xpub reconstruction (DIP-15 receive side)
// ---------------------------------------------------------------------------

/// Reconstruct a contact's [`ExtendedPubKey`] from the DIP-15 compact form.
///
/// The wire format (`encryptedPublicKey`) carries only
/// `parent_fingerprint ‖ chain_code ‖ public_key` — it deliberately omits the
/// BIP32/DIP-14 version/depth/child-number metadata. To rebuild an
/// `ExtendedPubKey` we synthesize that metadata from the known derivation-path
/// context: both parties know this key sits at the leaf of the friendship path
/// `m/9'/coin'/15'/0'/<sender256>/<recipient256>`, i.e. **depth 6** with a
/// non-hardened 256-bit child.
///
/// **Correctness:** only `chain_code` + `public_key` feed non-hardened
/// `ckd_pub` ([`derive_contact_payment_address`]), so the synthesized
/// depth/child-number are pure metadata and do not affect derived payment
/// addresses (pinned by `reconstructed_xpub_derives_identical_addresses`). The
/// `child_number` is set to a `Normal256` zero index purely so the
/// reconstructed key is non-hardened (a hardened child would refuse `ckd_pub`).
///
/// # Arguments
/// * `compact` - the parsed [`CompactXpub`] components from the wire form.
/// * `network` - Network for address encoding (from path context).
pub fn reconstruct_contact_xpub(
    compact: platform_encryption::CompactXpub,
    network: Network,
) -> Result<ExtendedPubKey, PlatformWalletError> {
    let public_key = dashcore::crypto::ecdsa::EcdsaPublicKey::from_bytes(&compact.public_key)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Compact contact xpub has an invalid compressed public key: {e}"
            ))
        })?;

    Ok(ExtendedPubKey {
        network,
        // Friendship-path leaf depth (m/9'/coin'/15'/0'/sender/recipient).
        depth: 6,
        parent_fingerprint: key_wallet::bip32::Fingerprint::from_bytes(compact.parent_fingerprint),
        // Non-hardened so ckd_pub is permitted; index value is irrelevant to
        // non-hardened child derivation, which keys only off chain_code+pubkey.
        child_number: ChildNumber::Normal256([0u8; 32]),
        public_key,
        chain_code: key_wallet::bip32::ChainCode::from_bytes(compact.chain_code),
    })
}

// ---------------------------------------------------------------------------
// Account reference (DIP-15)
// ---------------------------------------------------------------------------

// The DIP-15 `accountReference` HMAC + masking moved to `platform-encryption`
// (alongside the other DIP-15 ECDH/AES crypto) so the Keychain signer in
// `rs-sdk-ffi` can reuse the single source. Re-exported so existing callers and
// the crypto-module / lib re-exports are unchanged.
pub use platform_encryption::{calculate_account_reference, unmask_account_reference};

// ---------------------------------------------------------------------------
// Contact payment address derivation
// ---------------------------------------------------------------------------

/// Derive a payment receiving address for a contact at a given index.
///
/// This performs standard BIP32 non-hardened derivation from the contact xpub:
/// `contact_xpub / index` and converts the resulting public key to a P2PKH
/// address.
///
/// # Arguments
///
/// * `contact_xpub` - The contact relationship extended public key.
/// * `index`        - The payment address index (non-hardened).
/// * `network`      - Network for address encoding.
pub fn derive_contact_payment_address(
    contact_xpub: &ExtendedPubKey,
    index: u32,
    network: Network,
) -> Result<Address, PlatformWalletError> {
    let child_number = ChildIndex::new(index)
        .map(ChildNumber::Normal)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid payment address index: {}",
                e
            ))
        })?;

    let address_key = contact_xpub.ckd_pub(child_number).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive contact payment key at index {}: {}",
            index, e
        ))
    })?;

    // Convert secp256k1::PublicKey to dashcore::PublicKey and create P2PKH address.
    let pubkey = PublicKey::new(address_key.public_key);
    Ok(Address::p2pkh(&pubkey, network))
}

/// Derive multiple payment addresses for a contact, starting from
/// `start_index` up to `start_index + count - 1`.
///
/// This is a convenience wrapper around [`derive_contact_payment_address`].
pub fn derive_contact_payment_addresses(
    contact_xpub: &ExtendedPubKey,
    start_index: u32,
    count: u32,
    network: Network,
) -> Result<Vec<Address>, PlatformWalletError> {
    (start_index..start_index.saturating_add(count))
        .map(|i| derive_contact_payment_address(contact_xpub, i, network))
        .collect()
}

// ---------------------------------------------------------------------------
// Gap limit constants
// ---------------------------------------------------------------------------

/// Default gap limit for contact payment addresses as recommended by DIP-15.
///
/// "We recommend a gap limit of 10 at this stage, which means to load 10
/// addresses past the last used address."
///
/// The wallet does not use this value for contact pools. key-wallet builds
/// the `DashpayReceivingFunds` and `DashpayExternalAccount` address pools
/// with a gap of 20, a deliberate, more conservative choice. Do not shrink
/// those pools to 10 to match the DIP: that narrows the scan window for
/// payments past a run of unused addresses.
pub const DEFAULT_CONTACT_GAP_LIMIT: u32 = 10;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
