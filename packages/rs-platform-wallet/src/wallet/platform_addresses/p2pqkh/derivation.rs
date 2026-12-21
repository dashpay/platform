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
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use dpp::address_funds::{AddressPublicKey, PlatformAddress};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::{Mnemonic, Wallet};
    use zeroize::Zeroizing;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    fn first_slot() -> P2pqkhAddressSlot {
        P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE).slot(0)
    }

    /// The address dpp pins for this mnemonic
    /// (`address_funds::hardened_derivation::tests::should_keep_the_first_address_of_a_mnemonic`).
    #[test]
    fn should_derive_the_address_dpp_pins_for_a_mnemonic() {
        let key = derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, first_slot())
            .expect("derives");
        assert_eq!(
            hex::encode(key.public_key.hash()),
            "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45"
        );
        assert_eq!(
            key.address(),
            PlatformAddress::P2pqkh(key.public_key.hash())
        );
        assert_eq!(key.path, "m/9'/1'/17'/0'/0'/5'/0'");
        assert_eq!(
            derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, first_slot())
                .expect("derives"),
            key.public_key.hash()
        );
        // The private key is the one the address is spent with.
        assert_eq!(
            AddressPublicKey::from_private_key(DEFAULT_P2PQKH_KEY_TYPE, &key.private_key)
                .expect("a public key"),
            key.public_key
        );
    }

    #[test]
    fn should_refuse_a_key_type_an_address_may_not_use() {
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ECDSA_P384,
        ] {
            let slot = P2pqkhAddressBranch::new(0, key_type).slot(0);
            assert!(
                matches!(
                    derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, slot),
                    Err(PlatformWalletError::KeyDerivation(_))
                ),
                "{key_type}"
            );
        }
    }

    /// Every key type an address may use has its own branch of addresses, the composite
    /// ML-DSA-65 with ECDSA P-384 key included.
    #[test]
    fn should_derive_an_address_of_every_key_type_an_address_may_use() {
        let mut hashes = BTreeSet::new();
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let slot = P2pqkhAddressBranch::new(0, key_type).slot(0);
            let key = derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, slot)
                .unwrap_or_else(|e| panic!("{key_type}: {e}"));
            assert_eq!(key.public_key.key_type(), key_type);
            assert!(hashes.insert(key.public_key.hash()), "{key_type}");
        }
    }

    /// The wallet makes its branches in the SDK's key class, and a slot recorded in another
    /// key class (one a store gave back) is derived in that class, at its own path, so the
    /// wallet still signs for an address it holds there.
    #[test]
    fn should_derive_a_slot_in_the_key_class_it_was_recorded_in() {
        assert_eq!(first_slot().branch.key_class, P2PQKH_KEY_CLASS);
        let first = derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, first_slot())
            .expect("derives");
        let mut slot = first_slot();
        slot.branch.key_class = P2PQKH_KEY_CLASS + 1;
        let other =
            derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, slot).expect("derives");
        assert_eq!(other.path, "m/9'/1'/17'/0'/1'/5'/0'");
        assert_ne!(other.public_key.hash(), first.public_key.hash());
        assert_eq!(
            other.public_key,
            AddressPublicKey::from_private_key(DEFAULT_P2PQKH_KEY_TYPE, &other.private_key)
                .expect("a public key")
        );
    }

    #[test]
    fn should_tell_the_seed_of_an_account_from_another_seed() {
        let network = Network::Testnet;
        let wallet =
            Wallet::from_seed_bytes(*seed(), network, WalletAccountCreationOptions::Default)
                .expect("a wallet");
        let (key, account) = wallet
            .accounts
            .platform_payment_accounts
            .iter()
            .next()
            .expect("the default wallet has a platform payment account");
        let owns = |seed: &[u8; 64]| {
            seed_derives_platform_payment_account(
                seed,
                network,
                key.account.get(),
                key.key_class.get(),
                &account.account_xpub,
            )
            .expect("derives the account key")
        };
        assert!(owns(&seed()));
        let mut other = *seed();
        other[0] ^= 1;
        assert!(!owns(&other));
        // A stored key reads back with the network its prefix names, which for a devnet key
        // is testnet: the label is not part of what is compared.
        let mut relabeled = account.account_xpub;
        relabeled.network = Network::Devnet;
        assert_ne!(relabeled, account.account_xpub);
        assert!(seed_derives_platform_payment_account(
            &seed(),
            Network::Devnet,
            key.account.get(),
            key.key_class.get(),
            &account.account_xpub,
        )
        .expect("derives the account key"));
        assert!(seed_derives_platform_payment_account(
            &seed(),
            network,
            key.account.get(),
            key.key_class.get(),
            &relabeled,
        )
        .expect("derives the account key"));

        // The same seed on another network derives another account key.
        assert!(!seed_derives_platform_payment_account(
            &seed(),
            Network::Mainnet,
            key.account.get(),
            key.key_class.get(),
            &account.account_xpub,
        )
        .expect("derives the account key"));
    }
}
