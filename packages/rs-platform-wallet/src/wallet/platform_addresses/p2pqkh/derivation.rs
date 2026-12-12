//! Hardened seed-only derivation for `P2pqkh` platform addresses.

use dash_sdk::platform::address_keys::derive_p2pqkh_address_key_in_class;
use dpp::address_funds::P2PQKH_HASH_SIZE;
use dpp::identity::KeyType;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::Network;

use crate::error::PlatformWalletError;

pub use dash_sdk::platform::address_keys::{
    DerivedP2pqkhAddressKey, DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_KEY_CLASS,
};

/// The 32-byte hash of a `P2pqkh` platform address.
pub type P2pqkhAddressHash = [u8; P2PQKH_HASH_SIZE];

/// Derivation branch above the address index (`account' / key_class' / key_type'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressBranch {
    pub account_index: u32,
    pub key_class: u32,
    pub key_type: KeyType,
}

impl P2pqkhAddressBranch {
    pub const fn new(account_index: u32, key_type: KeyType) -> Self {
        Self {
            account_index,
            key_class: P2PQKH_KEY_CLASS,
            key_type,
        }
    }

    pub const fn slot(self, address_index: u32) -> P2pqkhAddressSlot {
        P2pqkhAddressSlot {
            branch: self,
            address_index,
        }
    }
}

/// Full hardened derivation coordinates `m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressSlot {
    pub branch: P2pqkhAddressBranch,
    pub address_index: u32,
}

/// Derive the `P2pqkh` key pair at `slot` from BIP-39 `seed`.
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

/// Derive the `P2pqkh` address hash at `slot` from BIP-39 `seed` (wiping the private key on drop).
pub fn derive_p2pqkh_address_from_seed(
    seed: &[u8; 64],
    network: Network,
    slot: P2pqkhAddressSlot,
) -> Result<P2pqkhAddressHash, PlatformWalletError> {
    derive_p2pqkh_address_key_from_seed(seed, network, slot).map(|key| key.public_key.hash())
}

/// Verify that `seed` derives `account_xpub` (comparing public key and chain code, ignoring network
/// prefix label which storage does not preserve for devnet vs testnet).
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
    let derived = ExtendedPubKey::from_priv(&account_key);
    Ok(derived.public_key == account_xpub.public_key
        && derived.chain_code == account_xpub.chain_code)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use dpp::address_funds::{AddressPublicKey, PlatformAddress};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Wallet;

    use super::*;
    use crate::wallet::platform_addresses::test_harness::test_seed;

    fn first_slot() -> P2pqkhAddressSlot {
        P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE).slot(0)
    }

    #[test]
    fn should_derive_pinned_vector_supported_key_types_and_key_class() {
        let seed = test_seed();
        let key = derive_p2pqkh_address_key_from_seed(&seed, Network::Testnet, first_slot())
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
            derive_p2pqkh_address_from_seed(&seed, Network::Testnet, first_slot()).expect("hash"),
            key.public_key.hash()
        );
        assert_eq!(
            AddressPublicKey::from_private_key(DEFAULT_P2PQKH_KEY_TYPE, &key.private_key)
                .expect("pk"),
            key.public_key
        );

        // Non-address key types are refused; all supported PQ types derive distinct hashes.
        for bad in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ECDSA_P384,
        ] {
            let slot = P2pqkhAddressBranch::new(0, bad).slot(0);
            assert!(matches!(
                derive_p2pqkh_address_from_seed(&seed, Network::Testnet, slot),
                Err(PlatformWalletError::KeyDerivation(_))
            ));
        }
        let mut hashes = BTreeSet::new();
        for good in [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let k = derive_p2pqkh_address_key_from_seed(
                &seed,
                Network::Testnet,
                P2pqkhAddressBranch::new(0, good).slot(0),
            )
            .expect("derives");
            assert_eq!(k.public_key.key_type(), good);
            assert!(hashes.insert(k.public_key.hash()));
        }

        // Recorded key class is respected.
        let mut alt = first_slot();
        alt.branch.key_class = P2PQKH_KEY_CLASS + 1;
        let other = derive_p2pqkh_address_key_from_seed(&seed, Network::Testnet, alt).expect("alt");
        assert_eq!(other.path, "m/9'/1'/17'/0'/1'/5'/0'");
        assert_ne!(other.public_key.hash(), key.public_key.hash());
    }

    #[test]
    fn should_verify_account_seed_ignoring_network_prefix_label() {
        let seed = test_seed();
        let opts = WalletAccountCreationOptions::Default;
        let wallet = Wallet::from_seed_bytes(*seed, Network::Testnet, opts).expect("wallet");
        let (key, account) = wallet
            .accounts
            .platform_payment_accounts
            .iter()
            .next()
            .expect("platform payment account");
        let (acct, cls) = (key.account.get(), key.key_class.get());

        let mut other = *seed;
        other[0] ^= 1;
        let mut relabeled = account.account_xpub;
        relabeled.network = Network::Devnet;

        for (s, net, xpub, expected) in [
            (&*seed, Network::Testnet, &account.account_xpub, true),
            (&other, Network::Testnet, &account.account_xpub, false),
            (&*seed, Network::Devnet, &account.account_xpub, true),
            (&*seed, Network::Testnet, &relabeled, true),
            (&*seed, Network::Mainnet, &account.account_xpub, false),
        ] {
            let ok = seed_derives_platform_payment_account(s, net, acct, cls, xpub).expect("ok");
            assert_eq!(ok, expected);
        }
    }
}
