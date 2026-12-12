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
    Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("")
}

fn first_slot() -> P2pqkhAddressSlot {
    P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE).slot(0)
}

#[test]
fn should_derive_the_address_dpp_pins_for_a_mnemonic() {
    let key = derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, first_slot()).unwrap();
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
        derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, first_slot()).expect("derives"),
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
        std::assert_matches!(
            derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, slot),
            Err(PlatformWalletError::KeyDerivation(_)),
            "{key_type}"
        );
    }
}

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

#[test]
fn should_derive_a_slot_in_the_key_class_it_was_recorded_in() {
    assert_eq!(first_slot().branch.key_class, P2PQKH_KEY_CLASS);
    let first =
        derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, first_slot()).unwrap();
    let mut slot = first_slot();
    slot.branch.key_class = P2PQKH_KEY_CLASS + 1;
    let other = derive_p2pqkh_address_key_from_seed(&seed(), Network::Testnet, slot).unwrap();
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
        Wallet::from_seed_bytes(*seed(), network, WalletAccountCreationOptions::Default).unwrap();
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
        .unwrap()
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
