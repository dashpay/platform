use super::*;
use crate::test_support::prelude::*;
use key_wallet::wallet::{managed_wallet_info::ManagedWalletInfo, Wallet};
use std::str::FromStr;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

const TEST_MNEMONIC_B: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";

fn seed_bearing_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default).unwrap()
}

fn second_seed_bearing_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC_B).unwrap();
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default).unwrap()
}

#[test]
fn platform_node_keys_are_consistent_and_pinned() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().unwrap();

    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 20).unwrap();

    assert_eq!(keys.len(), 20);
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(k.index, i as u32);
        let expected_node_id: [u8; 20] =
            EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
        assert_eq!(
            k.node_id, expected_node_id,
            "node_id must be SHA256(ed25519 pubkey)[..20] at index {i}"
        );

        // The snapshot's per-index public key must be the public key of
        // the #881 seed entry point at that index — the same routine
        // `derive_provider_key_at_index` uses for the per-index reveal,
        // so the persisted batch and the reveal can't diverge.
        let via_api = EdDSAAccount::platform_node_key_at(
            &*seed,
            Network::Mainnet,
            ChildIndex::new(i as u32).unwrap(),
        )
        .unwrap();
        assert_eq!(
            k.public_key,
            EddsaSecretKey::from(&via_api).public_key().to_bytes(),
            "snapshot pubkey must equal platform_node_key_at at {i}"
        );
    }

    let mut pubs: Vec<[u8; 32]> = keys.iter().map(|k| k.public_key).collect();
    pubs.sort();
    pubs.dedup();
    assert_eq!(pubs.len(), 20);

    let sk0 =
        EdDSAAccount::platform_node_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO).unwrap();
    assert_eq!(
        hex::encode(sk0.to_bytes()),
        "5fa238b12be77347abf9b5957bd902d16c6aaca28d25c4267ffacbd7458dceb1"
    );
    assert_eq!(
        keys[0].public_key,
        EddsaSecretKey::from(&sk0).public_key().to_bytes()
    );
    // Golden pubkey + Tenderdash node-id (SHA256[..20]) for mainnet
    // index 0, pinned to key-wallet's post-#884
    // `provider_key_derivation_tests.rs` reference vectors.
    assert_eq!(
        hex::encode(keys[0].public_key),
        "3130c14339391cf26a68d86879e180ee9a16b660f5aa91f560f67c0abe8cf789"
    );
    assert_eq!(
        hex::encode(keys[0].node_id),
        "302f2615e6955cce8ed3cff81e8011bfd3a2991f"
    );
}

#[test]
fn operator_keys_match_dashbls_reference_and_cross_check() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().unwrap();
    let account = wallet
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .unwrap();

    // Public: the gate-free #881 entry point (works on this resident
    // account and on watch-only accounts alike).
    let xpub0 = account.operator_public_key_at(ChildIndex::ZERO).unwrap();
    assert_eq!(
        hex::encode(xpub0.to_bytes_legacy().unwrap()),
        "078cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875");
    assert_eq!(
        hex::encode(xpub0.to_bytes()),
        "878cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875");

    // Private: the gate-free #881 seed entry point (no account state).
    let sk0 =
        BLSAccount::operator_private_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO).unwrap();
    assert_eq!(
        hex::encode(sk0.to_bytes()),
        "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a"
    );
    assert_eq!(
        sk0.as_scheme(BlsScheme::Modern)
            .public_key()
            .unwrap()
            .to_bytes(),
        xpub0.public_key.to_bytes()
    );

    let wallet_t = seed_bearing_wallet(Network::Testnet);
    let seed_t = wallet_t.wallet_seed_bytes().unwrap();
    let account_t = wallet_t
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .unwrap();
    let xpub0_t = account_t.operator_public_key_at(ChildIndex::ZERO).unwrap();
    assert_eq!(
        hex::encode(xpub0_t.to_bytes_legacy().unwrap()),
        "09d8beabae708de1638487f1aff44b38e8c07d9b09f22d76329d6c8ec01e2ad4d030b660bca40ddbd222373a72c5bcef");
    let sk0_t =
        BLSAccount::operator_private_key_at(&*seed_t, Network::Testnet, ChildIndex::ZERO).unwrap();
    assert_eq!(
        hex::encode(sk0_t.to_bytes()),
        "3346dfd71627f9f31cad3ee66fe7b673c32cb077b2eb38c621d7e61c30e46dbd"
    );
    assert_eq!(
        sk0_t
            .as_scheme(BlsScheme::Modern)
            .public_key()
            .unwrap()
            .to_bytes(),
        xpub0_t.public_key.to_bytes()
    );
}

#[test]
fn operator_cross_check_rejects_mismatched_seed() {
    let wallet_a = seed_bearing_wallet(Network::Mainnet);
    let account_a = wallet_a
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .unwrap();
    let xpub_a_modern = account_a
        .operator_public_key_at(ChildIndex::ZERO)
        .unwrap()
        .to_bytes()
        .to_vec();
    let seed_a = wallet_a.wallet_seed_bytes().unwrap();

    let wallet_b = second_seed_bearing_wallet(Network::Mainnet);
    let seed_b = wallet_b.wallet_seed_bytes().unwrap();
    assert_ne!(seed_a, seed_b);

    let err =
        checked_operator_private_bytes_at(&xpub_a_modern, &*seed_b, Network::Mainnet, 0, true)
            .unwrap_err();
    assert_matches!(err, PlatformWalletError::KeyDerivation(_));

    let ok = checked_operator_private_bytes_at(&xpub_a_modern, &*seed_a, Network::Mainnet, 0, true)
        .unwrap();
    assert_eq!(
        hex::encode(&*ok.expect("private scalar returned when include_private")),
        "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a"
    );
}

#[test]
fn platform_node_keys_are_stable_across_calls() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let a = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
    let b = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
    assert_eq!(
        a.iter().map(|k| k.public_key).collect::<Vec<_>>(),
        b.iter().map(|k| k.public_key).collect::<Vec<_>>()
    );
}

#[test]
fn platform_node_keys_differ_across_networks() {
    let mainnet = derive_platform_node_public_keys(
        &seed_bearing_wallet(Network::Mainnet),
        Network::Mainnet,
        1,
    )
    .unwrap();
    let testnet = derive_platform_node_public_keys(
        &seed_bearing_wallet(Network::Testnet),
        Network::Testnet,
        1,
    )
    .unwrap();
    assert_ne!(mainnet[0].public_key, testnet[0].public_key);
}

#[cfg(feature = "eddsa")]
#[test]
fn populate_platform_node_pool_lands_typed_eddsa_rows() {
    use key_wallet::managed_account::address_pool::{AddressPoolType, PublicKeyType};

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();

    let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
    populate_platform_node_pool(&mut info, &keys, Network::Mainnet).unwrap();

    let account = info.accounts.provider_platform_keys.as_ref().unwrap();
    let pool = account
        .managed_account_type()
        .address_pools()
        .iter()
        .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
        .cloned()
        .unwrap();

    assert_eq!(pool.addresses().len(), keys.len());
    for k in &keys {
        let entry = pool.addresses().get(&k.index).unwrap();
        match &entry.public_key {
            Some(PublicKeyType::EdDSA(bytes)) => assert_eq!(bytes.as_slice(), &k.public_key),
            other => panic!("expected a typed EdDSA row, got {other:?}"),
        }
        let expected_node_id =
            EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
        assert_eq!(k.node_id, expected_node_id);
    }
    assert_eq!(pool.highest_generated(), Some(keys.len() as u32 - 1));
}

#[cfg(feature = "eddsa")]
#[test]
fn populate_platform_node_pool_validates_batch_before_mutating() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 3).unwrap();
    let invalid_child_index = 1u32 << 31;
    let expected_invalid_index_msg = format!(
        "failed to build hardened child index {invalid_child_index}: \
         InvalidChildNumber({invalid_child_index})"
    );
    let dup_address = Address::new(
        Network::Mainnet,
        Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[0].node_id)),
    );
    let expected_dup_msg = format!(
        "failed to store platform node key 1 in its pool: \
         Invalid parameter: {dup_address} is already stored at another index"
    );

    let mut invalid_index = keys[..2].to_vec();
    invalid_index[1].index = invalid_child_index;
    let mut duplicate_node_id = keys[..2].to_vec();
    duplicate_node_id[1].node_id = duplicate_node_id[0].node_id;

    for (label, batch, expected_msg) in [
        ("invalid_index", invalid_index, &expected_invalid_index_msg),
        ("duplicate_node_id", duplicate_node_id, &expected_dup_msg),
    ] {
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

        let result = populate_platform_node_pool(&mut wallet_info, &batch, Network::Mainnet);

        match result {
            Err(PlatformWalletError::KeyDerivation(msg)) => {
                assert_eq!(
                    &msg, expected_msg,
                    "{label}: unexpected KeyDerivation message"
                );
            }
            other => panic!("{label}: expected Err(KeyDerivation), got {other:?}"),
        }
        let account = wallet_info
            .accounts
            .provider_platform_keys
            .as_ref()
            .unwrap();
        let pool = account
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .unwrap();
        assert!(
            pool.addresses().is_empty(),
            "{label}: a refused later key must not leave earlier keys inserted"
        );
    }
}

#[cfg(feature = "eddsa")]
#[test]
fn populate_platform_node_pool_validates_all_indices_before_inserting() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let mut batch = derive_platform_node_public_keys(&wallet, Network::Mainnet, 3)
        .expect("platform-node derivation");
    let invalid_child_index = 1u32 << 31;
    // Duplicate address at index 1 followed by an invalid hardened child
    // index at index 2: entry construction validates every index first.
    batch[1].node_id = batch[0].node_id;
    batch[2].index = invalid_child_index;

    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
    let result = populate_platform_node_pool(&mut wallet_info, &batch, Network::Mainnet);

    let expected = format!(
        "failed to build hardened child index {invalid_child_index}: \
         InvalidChildNumber({invalid_child_index})"
    );
    match result {
        Err(PlatformWalletError::KeyDerivation(msg)) => {
            assert_eq!(msg, expected);
        }
        other => panic!("expected Err(KeyDerivation), got {other:?}"),
    }
    let account = wallet_info
        .accounts
        .provider_platform_keys
        .as_ref()
        .expect("managed platform-node account");
    let pool = account
        .managed_account_type()
        .address_pools()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .expect("AbsentHardened pool");
    assert!(
        pool.addresses().is_empty(),
        "failed batch must leave pool untouched"
    );
}

#[test]
fn ecdsa_provider_keys_derive_at_the_dip3_path() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};

    for (network, coin) in [(Network::Mainnet, "5'"), (Network::Testnet, "1'")] {
        let wallet = seed_bearing_wallet(network);
        let seed = wallet.wallet_seed_bytes().unwrap();
        let master = ExtendedPrivKey::new_master(network, &*seed).unwrap();

        for (kind, family) in [
            (ProviderKeyKind::Owner, "2'"),
            (ProviderKeyKind::Voting, "1'"),
        ] {
            let account = wallet
                .accounts
                .account_of_type(kind.account_type())
                .unwrap();

            for index in [0u32, 1, 19] {
                let derived = account
                    .derive_from_seed_private_key_at(&*seed, index)
                    .unwrap();

                let path =
                    DerivationPath::from_str(&format!("m/9'/{coin}/3'/{family}/{index}")).unwrap();
                let expected = master.derive_priv(&path).unwrap();

                assert_eq!(
                    derived.inner.to_bytes(),
                    expected.private_key.to_bytes(),
                    "{kind:?} key at index {index} on {network:?} must come from \
                     m/9'/{coin}/3'/{family}/{index}"
                );
            }
        }
    }
}

#[test]
fn ecdsa_provider_keys_do_not_double_apply_the_account_path() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().unwrap();
    let account = wallet
        .accounts
        .account_of_type(ProviderKeyKind::Voting.account_type())
        .unwrap();

    let derived = account.derive_from_seed_private_key_at(&*seed, 19).unwrap();

    let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).unwrap();
    let doubled = master
        .derive_priv(&DerivationPath::from_str("m/9'/5'/3'/1'/9'/5'/3'/1'/19").unwrap())
        .unwrap();

    assert_ne!(derived.inner.to_bytes(), doubled.private_key.to_bytes());
}

#[test]
fn ecdsa_provider_keys_derive_for_a_watch_only_account() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().unwrap();
    let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).unwrap();

    for (kind, family) in [
        (ProviderKeyKind::Owner, "2'"),
        (ProviderKeyKind::Voting, "1'"),
    ] {
        let account_type = kind.account_type();
        let watch_only = wallet
            .accounts
            .account_of_type(account_type)
            .unwrap()
            .to_watch_only();
        assert!(watch_only.is_watch_only);

        assert!(watch_only
            .derive_from_seed_private_key_at(&*seed, 19)
            .is_err());

        // The path this module actually uses is gate-free and must agree
        // with the explicit DIP-3 path.
        let account_path = account_type.derivation_path(Network::Mainnet);
        let child = ChildNumber::Normal(ChildIndex::new_const(19));
        let child_path: DerivationPath = vec![child].into();
        let derived = master
            .derive_priv(&account_path)
            .and_then(|acct| acct.derive_priv(&child_path))
            .unwrap()
            .to_priv();

        let expected = master
            .derive_priv(&DerivationPath::from_str(&format!("m/9'/5'/3'/{family}/19")).unwrap())
            .unwrap();

        assert_eq!(
            derived.inner.to_bytes(),
            expected.private_key.to_bytes(),
            "{kind:?} watch-only derivation must match m/9'/5'/3'/{family}/19"
        );
    }
}
