//! How the wallet derives the key and the address of a `P2pqkh` platform address from its seed.
//!
//! Pure: no wallet state and no network. The key, the key class and the default key type are
//! the SDK's (`dash_sdk::platform::address_keys`, over dpp's
//! `address_funds::hardened_derivation` and key-wallet's `HardenedKeyPath::platform_payment`),
//! the same ones the JavaScript SDK derives with, so every client derives the same addresses
//! from one mnemonic.
//!
//! Every level of that path is hardened, so there is no extended public key to derive an
//! address from: a key, and the address that is its hash, comes from the BIP39 seed and from
//! nothing less. The wallet therefore derives addresses while it holds the seed and keeps them
//! (see [`P2pqkhAddressBook`](super::P2pqkhAddressBook)).

use dash_sdk::platform::address_keys::derive_p2pqkh_address_key_in_class;
use dpp::address_funds::P2PQKH_HASH_SIZE;
use dpp::identity::KeyType;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::Network;

use crate::error::PlatformWalletError;

/// The key of a `P2pqkh` address, the key type of the addresses the wallet derives for itself
/// when its caller names none, and the key class it derives them in (DIP-17's default class,
/// the one its platform payment accounts are tracked in): the SDK's, which every client uses.
pub use dash_sdk::platform::address_keys::{
    DerivedP2pqkhAddressKey, DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_KEY_CLASS,
};

/// The hash of a `P2pqkh` platform address.
pub type P2pqkhAddressHash = [u8; P2PQKH_HASH_SIZE];

/// One run of `P2pqkh` addresses of a wallet: the addresses of one key type, in one key class
/// of one platform payment account. The levels of the derivation path above the address index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressBranch {
    /// The platform payment account, the `account'` level.
    pub account_index: u32,
    /// The key class, the `key_class'` level.
    pub key_class: u32,
    /// The key type of the addresses, the `key_type'` level.
    pub key_type: KeyType,
}

impl P2pqkhAddressBranch {
    /// The branch of `key_type` in the wallet's key class ([`P2PQKH_KEY_CLASS`]) of
    /// `account_index`.
    pub const fn new(account_index: u32, key_type: KeyType) -> Self {
        Self {
            account_index,
            key_class: P2PQKH_KEY_CLASS,
            key_type,
        }
    }

    /// The slot at `address_index` of this branch.
    pub const fn slot(self, address_index: u32) -> P2pqkhAddressSlot {
        P2pqkhAddressSlot {
            branch: self,
            address_index,
        }
    }
}

/// Where the key of a `P2pqkh` address is derived: its branch and its index in it, the path
/// `m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressSlot {
    /// The branch the address is in.
    pub branch: P2pqkhAddressBranch,
    /// The index of the address in its branch, the `index'` level.
    pub address_index: u32,
}

/// The key of the `P2pqkh` address at `slot` of the wallet whose BIP39 seed is `seed`, as the
/// SDK derives it (`address_keys::derive_p2pqkh_address_key_in_class`), in the slot's own key
/// class: the wallet makes its branches in [`P2PQKH_KEY_CLASS`], and a slot its store gave
/// back in another class is derived where it was recorded.
///
/// # Errors
/// [`PlatformWalletError::KeyDerivation`] for a key type an address may not use, or one the
/// hardened tree does not derive, and for an account, key class or index of 2^31 or more.
pub fn derive_p2pqkh_address_key_from_seed(
    seed: &[u8; 64],
    network: Network,
    slot: P2pqkhAddressSlot,
) -> Result<DerivedP2pqkhAddressKey, PlatformWalletError> {
    let P2pqkhAddressBranch {
        account_index,
        key_class,
        key_type,
    } = slot.branch;
    derive_p2pqkh_address_key_in_class(
        seed,
        network,
        account_index,
        key_class,
        key_type,
        slot.address_index,
    )
    .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
}

/// The hash of the `P2pqkh` address at `slot` of the wallet whose BIP39 seed is `seed`. The
/// private key it is derived through is wiped before this returns.
///
/// # Errors
/// As [`derive_p2pqkh_address_key_from_seed`].
pub fn derive_p2pqkh_address_from_seed(
    seed: &[u8; 64],
    network: Network,
    slot: P2pqkhAddressSlot,
) -> Result<P2pqkhAddressHash, PlatformWalletError> {
    derive_p2pqkh_address_key_from_seed(seed, network, slot).map(|key| key.public_key.hash())
}

/// Whether `seed` is the seed of the wallet that holds the platform payment account whose
/// extended public key is `account_xpub`: the account key derived from the seed, at the
/// account's own DIP-17 path, is that key.
///
/// The check in front of every derivation from a seed the wallet did not hold itself. An
/// address derived from another wallet's seed would be shown as a receive address of this
/// one, and what is paid to it could only be spent with the other seed.
///
/// # Errors
/// [`PlatformWalletError::KeyDerivation`] when the account key cannot be derived from the
/// seed, which says nothing about whose seed it is.
pub fn seed_derives_platform_payment_account(
    seed: &[u8; 64],
    network: Network,
    account_index: u32,
    key_class: u32,
    account_xpub: &ExtendedPubKey,
) -> Result<bool, PlatformWalletError> {
    let child = |value: u32, name: &str| {
        ChildIndex::new(value)
            .map_err(|e| PlatformWalletError::KeyDerivation(format!("invalid {name} {value}: {e}")))
    };
    let path = AccountType::PlatformPayment {
        account: child(account_index, "account")?,
        key_class: child(key_class, "key class")?,
    }
    .derivation_path(network);
    let master = ExtendedPrivKey::new_master(network, seed)
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?;
    let account_key = master
        .derive_priv(&path)
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?;
    // The key itself and its chain code, not the whole extended key: that also carries a
    // network label, which a stored key does not keep exactly (a devnet key is written with
    // the testnet prefix and reads back as a testnet one).
    let derived = ExtendedPubKey::from_priv(&account_key);
    Ok(derived.public_key == account_xpub.public_key
        && derived.chain_code == account_xpub.chain_code)
}

#[cfg(test)]
mod tests;
