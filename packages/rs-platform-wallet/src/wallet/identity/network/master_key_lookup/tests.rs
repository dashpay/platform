use super::super::identity_handle::derive_identity_auth_key_hash_from_master;
use super::*;
use dash_sdk::platform::identity_keys::master_key_types;
use dash_sdk::platform::proto::ResponseMetadata;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

const TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn test_seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

fn mnemonic_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None)
        .expect("a mnemonic wallet")
}

fn found(key_type: KeyType, id: u8) -> IdentityFoundByMasterKey {
    IdentityFoundByMasterKey {
        key_type,
        identity: Identity::V0(IdentityV0 {
            id: Identifier::from([id; 32]),
            public_keys: Default::default(),
            balance: 0,
            revision: 0,
        }),
        metadata: ResponseMetadata::default(),
    }
}

fn taken_id(choice: &IdentityForIndex) -> Option<Identifier> {
    match choice {
        IdentityForIndex::Taken(taken) => Some(taken.identity.id()),
        IdentityForIndex::HolderNotFound => None,
    }
}

/// An index is looked up by the SDK's hashes, in its order, and the secp256k1 hash among
/// them is the one the wallet's registration derives: the wallet keeps finding the
/// identities it registered before protocol version 16.
#[test]
fn should_look_an_index_up_by_the_sdks_hashes_with_the_wallets_secp256k1_one() {
    for network in [Network::Mainnet, Network::Testnet] {
        let seed = test_seed();
        let hashes = seed_master_key_hashes(&seed, network, 3).expect("derives");
        assert_eq!(
            hashes.iter().map(|hash| hash.key_type).collect::<Vec<_>>(),
            master_key_types().expect("the SDK's rule")
        );
        assert_eq!(hashes[1].key_type, KeyType::ECDSA_SECP256K1);

        let master = ExtendedPrivKey::new_master(network, &*seed).expect("a master key");
        assert_eq!(
            hashes[1].hash,
            derive_identity_auth_key_hash_from_master(&master, network, 3, MASTER_KEY_INDEX)
                .expect("derives"),
            "{network}"
        );
    }
}

/// A wallet that holds its seed looks an index up by the hashes the seed gives, so the
/// entry points that take the wallet and those that take the seed find the same
/// identities.
#[test]
fn should_give_a_resident_wallet_with_a_seed_the_hashes_of_its_seed() {
    let network = Network::Testnet;
    let resident = ResidentMasterKeys::of(&mnemonic_wallet(network), network, 2)
        .expect("a wallet with a seed");
    assert!(matches!(resident, ResidentMasterKeys::Seed(_)));
    assert_eq!(
        resident.into_hashes(network, 2).expect("derives"),
        seed_master_key_hashes(&test_seed(), network, 2).expect("derives")
    );
}

/// A wallet made from an extended private key has no seed: it looks an index up by its
/// secp256k1 MASTER key alone, the same hash a wallet with the seed asks for.
#[test]
fn should_give_a_wallet_without_a_seed_its_bip32_master_key_hash_alone() {
    let network = Network::Testnet;
    let master = ExtendedPrivKey::new_master(network, &*test_seed()).expect("a master key");
    let wallet = Wallet::from_extended_key(master, WalletAccountCreationOptions::None)
        .expect("an extended private key wallet");
    assert!(wallet.wallet_seed_bytes().is_none());

    let hashes = ResidentMasterKeys::of(&wallet, network, 2)
        .expect("the wallet derives its secp256k1 keys")
        .into_hashes(network, 2)
        .expect("no derivation left");
    let from_seed = seed_master_key_hashes(&test_seed(), network, 2).expect("derives");
    assert_eq!(
        hashes,
        from_seed
            .into_iter()
            .filter(|hash| hash.key_type == KeyType::ECDSA_SECP256K1)
            .collect::<Vec<_>>()
    );
    assert_eq!(hashes.len(), 1);
}

/// A wallet whose seed lives outside the wallet manager gives nothing to look an index up
/// with; the seed its caller resolves does.
#[test]
fn should_refuse_a_wallet_that_holds_no_private_key() {
    let network = Network::Testnet;
    let mut external = mnemonic_wallet(network);
    external.downgrade_to_external_signable();
    let error = ResidentMasterKeys::of(&external, network, 0)
        .map(|_| ())
        .expect_err("no private key to derive from");
    assert!(
        error
            .to_string()
            .contains("External signable wallet has no private key"),
        "{error}"
    );
    assert!(seed_master_key_hashes(&test_seed(), network, 0).is_ok());
}

/// A free index takes the first identity found; the others are left out.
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

/// An index the wallet holds keeps its identity, whatever the order it was found in, and
/// takes no other identity when its own was not found.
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
