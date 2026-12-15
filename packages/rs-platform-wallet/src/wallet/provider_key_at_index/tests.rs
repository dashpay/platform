use super::*;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Network;

// Canonical all-`abandon` BIP-39 test vector — deterministic, so the
// derived key material below is a stable golden vector.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

// A second, distinct BIP-39 vector (the standard `0x7f7f…` entropy
// test mnemonic) whose seed does NOT correspond to `TEST_MNEMONIC`'s
// account xpub — used for the operator cross-check negative path.
const TEST_MNEMONIC_B: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";

fn seed_bearing_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
        .expect("wallet construction")
}

fn second_seed_bearing_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC_B).expect("valid test mnemonic B");
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
        .expect("wallet B construction")
}

/// The load-bearing invariants for platform-node keys, pinned so a
/// derivation regression can't silently hand out wrong key material:
/// `node_id == SHA256(pubkey)[..20]` (the Tenderdash convention,
/// rust-dashcore #884) at every index, all indices distinct, the
/// snapshot's per-index public key corresponds to the #881 seed entry
/// point, and golden secret / node-id vectors pinned to key-wallet's
/// `provider_key_derivation_tests.rs`.
#[test]
fn platform_node_keys_are_consistent_and_pinned() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().expect("resident seed");

    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 20)
        .expect("platform-node derivation");

    assert_eq!(keys.len(), 20, "requested 20 keys");
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(k.index, i as u32, "index ordering");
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
            ChildIndex::new(i as u32).expect("test index is a valid child index"),
        )
        .expect("platform_node_key_at");
        assert_eq!(
            k.public_key,
            EddsaSecretKey::from(&via_api).public_key().to_bytes(),
            "snapshot pubkey must equal platform_node_key_at at {i}"
        );
    }

    // All indices produce distinct keys (hardened SLIP-10 children).
    let mut pubs: Vec<[u8; 32]> = keys.iter().map(|k| k.public_key).collect();
    pubs.sort();
    pubs.dedup();
    assert_eq!(pubs.len(), 20, "all 20 platform-node keys must be distinct");

    // Golden vector — mainnet platform-node key 0 secret scalar
    // (`m/9'/5'/3'/4'/0'`), pinned to the SLIP-10 reference in
    // key-wallet `provider_key_derivation_tests.rs`. This is the value
    // DashSync/dashwallet-ios produce.
    let sk0 = EdDSAAccount::platform_node_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO)
        .expect("platform_node_key_at");
    assert_eq!(
        hex::encode(sk0.to_bytes()),
        "5fa238b12be77347abf9b5957bd902d16c6aaca28d25c4267ffacbd7458dceb1",
        "mainnet platform-node index-0 secret golden (dashbls/SLIP-10 reference)"
    );
    // The snapshot's index-0 public key corresponds to that golden secret.
    assert_eq!(
        keys[0].public_key,
        EddsaSecretKey::from(&sk0).public_key().to_bytes(),
        "snapshot index-0 pubkey must match the golden secret's public key"
    );
    // Golden pubkey + Tenderdash node-id (SHA256[..20]) for mainnet
    // index 0, pinned to key-wallet's post-#884
    // `provider_key_derivation_tests.rs` reference vectors.
    assert_eq!(
        hex::encode(keys[0].public_key),
        "3130c14339391cf26a68d86879e180ee9a16b660f5aa91f560f67c0abe8cf789",
        "mainnet platform-node index-0 pubkey golden"
    );
    assert_eq!(
        hex::encode(keys[0].node_id),
        "302f2615e6955cce8ed3cff81e8011bfd3a2991f",
        "mainnet platform-node index-0 node-id golden (Tenderdash SHA256[..20], #884)"
    );
}

/// Operator (BLS) keys pinned to the dashbls reference vectors from
/// key-wallet `provider_key_derivation_tests.rs` — the values
/// DashSync/dashwallet-ios produce — on both networks, via the #881
/// gate-free entry points this module now calls. Also exercises the
/// always-on seed↔xpub cross-check (`operator_private_key_at(..)`'s
/// public key must equal `operator_public_key_at(..)`), the guard that
/// refuses to hand out a mismatched (public, private) pair.
#[test]
fn operator_keys_match_dashbls_reference_and_cross_check() {
    // --- Mainnet (`m/9'/5'/3'/3'/0`) ---
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().expect("resident seed");
    let account = wallet
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .expect("operator account");

    // Public: the gate-free #881 entry point (works on this resident
    // account and on watch-only accounts alike).
    let xpub0 = account
        .operator_public_key_at(ChildIndex::ZERO)
        .expect("operator public");
    assert_eq!(
        hex::encode(xpub0.to_bytes_legacy().expect("legacy public key")),
        "078cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875",
        "operator key0 legacy pubkey golden (dashbls reference)"
    );
    assert_eq!(
        hex::encode(xpub0.to_bytes()),
        "878cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875",
        "operator key0 modern pubkey golden (dashbls reference)"
    );

    // Private: the gate-free #881 seed entry point (no account state).
    let sk0 = BLSAccount::operator_private_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO)
        .expect("operator private");
    assert_eq!(
        hex::encode(sk0.to_bytes()),
        "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a",
        "operator key0 secret golden (dashbls reference)"
    );
    // The always-on cross-check the adapter runs: the seed-derived
    // secret's public key must equal the account-xpub-derived public.
    assert_eq!(
        sk0.as_scheme(BlsScheme::Modern)
            .public_key()
            .expect("BLS public key")
            .to_bytes(),
        xpub0.public_key.to_bytes(),
        "seed-derived operator pubkey must equal the account-xpub derivation"
    );

    // --- Testnet (`m/9'/1'/3'/3'/0`) ---
    let wallet_t = seed_bearing_wallet(Network::Testnet);
    let seed_t = wallet_t.wallet_seed_bytes().expect("resident seed");
    let account_t = wallet_t
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .expect("operator account");
    let xpub0_t = account_t
        .operator_public_key_at(ChildIndex::ZERO)
        .expect("operator public");
    assert_eq!(
        hex::encode(xpub0_t.to_bytes_legacy().expect("legacy public key")),
        "09d8beabae708de1638487f1aff44b38e8c07d9b09f22d76329d6c8ec01e2ad4d030b660bca40ddbd222373a72c5bcef",
        "testnet operator key0 legacy pubkey golden (dashbls reference)"
    );
    let sk0_t = BLSAccount::operator_private_key_at(&*seed_t, Network::Testnet, ChildIndex::ZERO)
        .expect("operator private");
    assert_eq!(
        hex::encode(sk0_t.to_bytes()),
        "3346dfd71627f9f31cad3ee66fe7b673c32cb077b2eb38c621d7e61c30e46dbd",
        "testnet operator key0 secret golden (dashbls reference)"
    );
    assert_eq!(
        sk0_t
            .as_scheme(BlsScheme::Modern)
            .public_key()
            .expect("BLS public key")
            .to_bytes(),
        xpub0_t.public_key.to_bytes(),
        "testnet seed-derived operator pubkey must equal the account-xpub derivation"
    );
}

/// Negative path for the operator seed↔xpub cross-check that
/// `derive_provider_key_at_index` runs on every private reveal (via
/// `checked_operator_private_bytes_at`): an operator private key
/// derived from a seed that does NOT correspond to the account xpub
/// must be REJECTED with `KeyDerivation`, never returned as a
/// mismatched (public, private) pair. Pins the guard so it can't be
/// silently weakened.
#[test]
fn operator_cross_check_rejects_mismatched_seed() {
    // Account xpub from mnemonic A.
    let wallet_a = seed_bearing_wallet(Network::Mainnet);
    let account_a = wallet_a
        .accounts
        .bls_account_of_type(AccountType::ProviderOperatorKeys)
        .expect("operator account");
    let xpub_a_modern = account_a
        .operator_public_key_at(ChildIndex::ZERO)
        .expect("operator public")
        .to_bytes()
        .to_vec();
    let seed_a = wallet_a.wallet_seed_bytes().expect("seed A");

    // A distinct wallet whose seed does not match A's xpub.
    let wallet_b = second_seed_bearing_wallet(Network::Mainnet);
    let seed_b = wallet_b.wallet_seed_bytes().expect("seed B");
    assert_ne!(seed_a, seed_b, "the two fixtures must differ");

    // Mismatch: A's xpub, B's seed → the guard must reject.
    let err =
        checked_operator_private_bytes_at(&xpub_a_modern, &*seed_b, Network::Mainnet, 0, true)
            .expect_err("a seed not matching the account xpub must be rejected");
    assert!(
        matches!(err, PlatformWalletError::KeyDerivation(_)),
        "cross-check mismatch must surface as KeyDerivation, got {err:?}"
    );

    // Control: A's own seed passes and yields the golden secret.
    let ok = checked_operator_private_bytes_at(&xpub_a_modern, &*seed_a, Network::Mainnet, 0, true)
        .expect("the matching seed must pass the cross-check");
    assert_eq!(
        hex::encode(&*ok.expect("private scalar returned when include_private")),
        "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a",
        "the matching seed returns the golden operator secret"
    );
}

/// Re-deriving the same (mnemonic, network) is byte-stable — the watch
/// -only restore path re-persists nothing, so display must be reproducible.
#[test]
fn platform_node_keys_are_stable_across_calls() {
    let wallet = seed_bearing_wallet(Network::Mainnet);
    let a = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
    let b = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
    assert_eq!(
        a.iter().map(|k| k.public_key).collect::<Vec<_>>(),
        b.iter().map(|k| k.public_key).collect::<Vec<_>>(),
        "platform-node derivation must be deterministic"
    );
}

/// Mainnet and testnet derive different platform-node key material from
/// the same mnemonic (network-scoped DIP-9 coin type).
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
    assert_ne!(
        mainnet[0].public_key, testnet[0].public_key,
        "same mnemonic must yield different platform-node keys per network"
    );
}

/// Registration-side: populating the managed platform-node pool from a
/// derived batch must land typed [`PublicKeyType::EdDSA`] rows in the
/// account's `AbsentHardened` pool — the source the address-persistence
/// pipeline snapshots and the masternode-ownership scan reads. Pins the
/// pool shape (typed key + node-id-derived address + advancing
/// watermark) independent of any FFI plumbing.
#[cfg(feature = "eddsa")]
#[test]
fn populate_platform_node_pool_lands_typed_eddsa_rows() {
    use key_wallet::managed_account::address_pool::{AddressPoolType, PublicKeyType};
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5)
        .expect("platform-node derivation");

    let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
    populate_platform_node_pool(&mut info, &keys, Network::Mainnet).expect("populate must succeed");

    let account = info
        .accounts
        .provider_platform_keys
        .as_ref()
        .expect("managed platform-node account must exist");
    let pool = account
        .managed_account_type()
        .address_pools()
        .iter()
        .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
        .cloned()
        .expect("AbsentHardened pool must exist");

    assert_eq!(
        pool.addresses().len(),
        keys.len(),
        "one row per derived key"
    );
    for k in &keys {
        let entry = pool
            .addresses()
            .get(&k.index)
            .expect("row present at derived index");
        match &entry.public_key {
            Some(PublicKeyType::EdDSA(bytes)) => assert_eq!(
                bytes.as_slice(),
                &k.public_key,
                "typed Ed25519 key must be stored byte-for-byte"
            ),
            other => panic!("expected a typed EdDSA row, got {other:?}"),
        }
        // The row address is the P2PKH payload of the node id, so a
        // scan recomputing SHA256[..20] from the pubkey maps back to
        // this index.
        let expected_node_id =
            EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
        assert_eq!(
            k.node_id, expected_node_id,
            "node id must be the Tenderdash SHA256[..20]"
        );
    }
    assert_eq!(
        pool.highest_generated(),
        Some(keys.len() as u32 - 1),
        "highest_generated must advance to the last populated index"
    );
}

#[cfg(feature = "eddsa")]
#[test]
fn populate_platform_node_pool_validates_batch_before_mutating() {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 2)
        .expect("platform-node derivation");
    let mut invalid_index = keys.clone();
    invalid_index[1].index = 1 << 31;
    // Passes entry construction; the pool refuses the second insert.
    let mut duplicate_node_id = keys;
    duplicate_node_id[1].node_id = duplicate_node_id[0].node_id;

    for batch in [invalid_index, duplicate_node_id] {
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

        let result = populate_platform_node_pool(&mut wallet_info, &batch, Network::Mainnet);

        assert!(matches!(result, Err(PlatformWalletError::KeyDerivation(_))));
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
            "a refused later key must not leave earlier keys inserted"
        );
    }
}

/// The secp256k1 (owner / voting) families must derive at the DIP-3
/// account path applied EXACTLY once: `m/9'/coin'/3'/{2'|1'}/index`.
///
/// This is the invariant the Swift key-wallet route silently violated —
/// it pre-derived the account root and handed that in as the "master",
/// so the account path was applied twice and every owner/voting key came
/// from `m/9'/5'/3'/1'/9'/5'/3'/1'/index`. Nothing failed locally: the
/// key was well-formed and deterministic, and only a counterparty
/// holding the real key could tell (Platform rejected the masternode
/// vote as having no voter identity, because the voter identity is
/// derived from the signing key's own hash160).
#[test]
fn ecdsa_provider_keys_derive_at_the_dip3_path() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
    use std::str::FromStr;

    for (network, coin) in [(Network::Mainnet, "5'"), (Network::Testnet, "1'")] {
        let wallet = seed_bearing_wallet(network);
        let seed = wallet.wallet_seed_bytes().expect("resident seed");
        let master = ExtendedPrivKey::new_master(network, &*seed).expect("master xpriv");

        for (kind, family) in [
            (ProviderKeyKind::Owner, "2'"),
            (ProviderKeyKind::Voting, "1'"),
        ] {
            let account = wallet
                .accounts
                .account_of_type(kind.account_type())
                .expect("provider account");

            for index in [0u32, 1, 19] {
                let derived = account
                    .derive_from_seed_private_key_at(&*seed, index)
                    .expect("account-based derivation");

                let path = DerivationPath::from_str(&format!("m/9'/{coin}/3'/{family}/{index}"))
                    .expect("explicit DIP-3 path");
                let expected = master.derive_priv(&path).expect("path derivation");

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

/// The doubled path must NOT be what we derive. Guards the specific
/// regression rather than merely asserting the correct value, so a future
/// change that reintroduces pre-derivation fails here explicitly.
#[test]
fn ecdsa_provider_keys_do_not_double_apply_the_account_path() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
    use std::str::FromStr;

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().expect("resident seed");
    let account = wallet
        .accounts
        .account_of_type(ProviderKeyKind::Voting.account_type())
        .expect("voting account");

    let derived = account
        .derive_from_seed_private_key_at(&*seed, 19)
        .expect("account-based derivation");

    let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).expect("master");
    let doubled = master
        .derive_priv(
            &DerivationPath::from_str("m/9'/5'/3'/1'/9'/5'/3'/1'/19").expect("doubled path"),
        )
        .expect("doubled derivation");

    assert_ne!(
        derived.inner.to_bytes(),
        doubled.private_key.to_bytes(),
        "the account derivation path is being applied twice again"
    );
}

/// A WATCH-ONLY account must still derive its secp256k1 private key from
/// a supplied seed.
///
/// This is the shape the iOS app actually runs: the wallet is
/// external-signable, its seed lives in the Keychain, and the caller
/// resolves it on demand. The first cut of this branch went through
/// `Account::derive_from_seed_private_key_at`, which gates on
/// `is_watch_only` and so refused exactly the wallets the seed argument
/// exists to serve — "Watch-only wallet: private keys not available".
///
/// The seed-bearing tests above passed the whole time, which is the point
/// of this one: they never exercised the gate.
#[test]
fn ecdsa_provider_keys_derive_for_a_watch_only_account() {
    use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
    use std::str::FromStr;

    let wallet = seed_bearing_wallet(Network::Mainnet);
    let seed = wallet.wallet_seed_bytes().expect("resident seed");
    let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).expect("master");

    for (kind, family) in [
        (ProviderKeyKind::Owner, "2'"),
        (ProviderKeyKind::Voting, "1'"),
    ] {
        let account_type = kind.account_type();
        let watch_only = wallet
            .accounts
            .account_of_type(account_type)
            .expect("provider account")
            .to_watch_only();
        assert!(
            watch_only.is_watch_only,
            "precondition: account is watch-only"
        );

        // The gated wrapper refuses this account — pinned so a future
        // change back to it fails here rather than on a device.
        assert!(
            watch_only
                .derive_from_seed_private_key_at(&*seed, 19)
                .is_err(),
            "the gated wrapper is expected to refuse a watch-only account"
        );

        // The path this module actually uses is gate-free and must agree
        // with the explicit DIP-3 path.
        let account_path = account_type.derivation_path(Network::Mainnet);
        let child = ChildNumber::Normal(ChildIndex::new_const(19));
        let child_path: DerivationPath = vec![child].into();
        let derived = master
            .derive_priv(&account_path)
            .and_then(|acct| acct.derive_priv(&child_path))
            .expect("gate-free derivation")
            .to_priv();

        let expected = master
            .derive_priv(
                &DerivationPath::from_str(&format!("m/9'/5'/3'/{family}/19"))
                    .expect("explicit path"),
            )
            .expect("path derivation");

        assert_eq!(
            derived.inner.to_bytes(),
            expected.private_key.to_bytes(),
            "{kind:?} watch-only derivation must match m/9'/5'/3'/{family}/19"
        );
    }
}
