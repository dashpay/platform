use super::*;
use crate::test_support::prelude::*;
use dash_sdk::platform::{identity_keys::master_key_hashes, proto::ResponseMetadata};
use key_wallet::bip32::ExtendedPrivKey;

const TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn test_seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("")
}

fn mnemonic_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None).unwrap()
}

fn found(key_type: KeyType, id: u8) -> IdentityFoundByMasterKey {
    IdentityFoundByMasterKey {
        key_type,
        identity: fixtures::identity(Identifier::from([id; 32]), Default::default()),
        metadata: ResponseMetadata::default(),
    }
}

fn taken_id(choice: &IdentityForIndex) -> Option<Identifier> {
    match choice {
        IdentityForIndex::Taken(taken) => Some(taken.identity.id()),
        IdentityForIndex::HolderNotFound => None,
    }
}

#[test]
fn should_give_a_resident_wallet_with_a_seed_its_seed() {
    let network = Network::Testnet;
    let resident = ResidentMasterKeys::of(&mnemonic_wallet(network), network, 2).unwrap();
    assert!(matches!(resident, ResidentMasterKeys::Seed(seed) if *seed == *test_seed()));
}

/// The hash of a wallet without a seed is the one the SDK looks the same key up by.
#[test]
fn should_give_a_wallet_without_a_seed_its_bip32_master_key_hash_alone() {
    let network = Network::Testnet;
    let master = ExtendedPrivKey::new_master(network, &*test_seed()).unwrap();
    let wallet = Wallet::from_extended_key(master, WalletAccountCreationOptions::None).unwrap();
    assert!(wallet.wallet_seed_bytes().is_none());

    let resident = ResidentMasterKeys::of(&wallet, network, 2).unwrap();
    let of_the_sdk = master_key_hashes(&test_seed(), network, 2).unwrap()[1];
    assert_eq!(of_the_sdk.key_type, KeyType::ECDSA_SECP256K1);
    assert!(matches!(resident, ResidentMasterKeys::Bip32Hash(hash) if hash == of_the_sdk));
}

#[test]
fn should_refuse_a_wallet_that_holds_no_private_key() {
    let network = Network::Testnet;
    let mut external = mnemonic_wallet(network);
    external.downgrade_to_external_signable();
    let error = ResidentMasterKeys::of(&external, network, 0)
        .map(|_| ())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("External signable wallet has no private key"),
        "{error}"
    );
}

#[test]
fn should_take_the_first_identity_found_at_a_free_index() {
    let (choice, left_out) = identity_for_index(
        vec![
            found(KeyType::ML_DSA_65, 1),
            found(KeyType::ECDSA_SECP256K1, 2),
        ],
        None,
    );
    assert_eq!(taken_id(&choice), Some(Identifier::from([1; 32])));
    assert_eq!(left_out, vec![KeyType::ECDSA_SECP256K1]);
}

#[test]
fn should_keep_the_identity_that_holds_the_index() {
    let holder = Identifier::from([2; 32]);
    let (choice, left_out) = identity_for_index(
        vec![
            found(KeyType::ML_DSA_65, 1),
            found(KeyType::ECDSA_SECP256K1, 2),
        ],
        Some(holder),
    );
    assert_eq!(taken_id(&choice), Some(holder));
    assert_eq!(left_out, vec![KeyType::ML_DSA_65]);

    let (choice, left_out) = identity_for_index(vec![found(KeyType::ML_DSA_65, 1)], Some(holder));
    assert!(matches!(choice, IdentityForIndex::HolderNotFound));
    assert_eq!(left_out, vec![KeyType::ML_DSA_65]);
}
