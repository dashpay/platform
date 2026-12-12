use super::*;
use dpp::util::hash::ripemd160_sha256;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Network;

/// English BIP-39 test vector (all-zero entropy). Same fixture the
/// FFI-side derive tests use, so the derivations here can be
/// cross-checked against those if a regression ever appears on one
/// side only.
const TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// Build a key-resident `WalletType::Mnemonic` wallet on `network`
/// from [`TEST_MNEMONIC`]. `WalletAccountCreationOptions::None`
/// skips the BLS/EdDSA provider accounts the discovery scan never
/// touches — the identity-auth derivation walks the master xpriv,
/// not the per-account collection, so no accounts are needed.
fn mnemonic_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid English test mnemonic");
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None)
        .expect("from_mnemonic should build a Mnemonic wallet")
}

/// The BIP-32 master node for [`TEST_MNEMONIC`] on `network` — the
/// same node `derive_extended_private_key` reconstructs internally
/// (`RootExtendedPrivKey::new_master(seed).to_extended_priv_key(network)`
/// is byte-for-byte `ExtendedPrivKey::new_master(network, seed)`).
fn master_for(network: Network) -> ExtendedPrivKey {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid English test mnemonic");
    let seed = mnemonic.to_seed("");
    ExtendedPrivKey::new_master(network, &*seed).expect("master xpriv from test seed")
}

/// (a) The master-based key-hash helper must produce the SAME 20-byte
/// hash as the wallet-internal `derive_identity_auth_key_hash` on a
/// key-resident `WalletType::Mnemonic` wallet, for every slot the
/// rescan probes. This is the core correctness guarantee: a rescan
/// driven through the resolved master derives exactly what a
/// key-resident wallet derives — same identity, same on-chain
/// pubkey-hash lookup.
#[test]
fn master_hash_matches_resident_wallet_hash() {
    for network in [Network::Mainnet, Network::Testnet] {
        let wallet = mnemonic_wallet(network);
        let master = master_for(network);

        // Walk a window matching the discovery scan's MASTER slot
        // across several identity indices.
        for identity_index in 0..6u32 {
            let resident =
                derive_identity_auth_key_hash(&wallet, network, identity_index, MASTER_KEY_INDEX)
                    .expect("resident-wallet derive should succeed for a Mnemonic wallet");

            let from_master = derive_identity_auth_key_hash_from_master(
                &master,
                network,
                identity_index,
                MASTER_KEY_INDEX,
            )
            .expect("master derive should succeed");

            assert_eq!(
                resident, from_master,
                "master-based hash must equal resident-wallet hash \
                 (network={network:?}, identity_index={identity_index})"
            );
        }

        // Non-MASTER key indices must also agree — the helper is the
        // generic per-slot derive, not MASTER-pinned.
        let resident = derive_identity_auth_key_hash(&wallet, network, 3, 7)
            .expect("resident derive at (3,7)");
        let from_master = derive_identity_auth_key_hash_from_master(&master, network, 3, 7)
            .expect("master derive at (3,7)");
        assert_eq!(resident, from_master, "non-MASTER slot must also agree");
    }
}

/// (b) Pin the bug and its fix: `derive_identity_auth_key_hash` on a
/// `WalletType::ExternalSignable` wallet ERRORS (the seed lives
/// outside the in-process wallet — this is the exact failure the
/// rescan UI surfaced), while the master-based helper SUCCEEDS for
/// the same slot and yields the same hash a key-resident wallet
/// would. Mirrors how registration derives on these wallets.
#[test]
fn external_signable_errors_but_master_succeeds() {
    let network = Network::Testnet;

    // Reference hash from a key-resident wallet at the probed slot.
    let resident_wallet = mnemonic_wallet(network);
    let expected = derive_identity_auth_key_hash(&resident_wallet, network, 0, MASTER_KEY_INDEX)
        .expect("resident derive should succeed");

    // Downgrade a clone to ExternalSignable: same wallet id, but the
    // key material is dropped — exactly the iOS Keychain-backed shape
    // loaded into the in-process `WalletManager`.
    let mut external = mnemonic_wallet(network);
    external.downgrade_to_external_signable();

    let resident_err = derive_identity_auth_key_hash(&external, network, 0, MASTER_KEY_INDEX);
    let err =
        resident_err.expect_err("ExternalSignable wallet has no resident key — derive must error");
    let msg = err.to_string();
    assert!(
        msg.contains("External signable wallet has no private key"),
        "error should be the External-signable no-private-key failure, got: {msg}"
    );

    // The master-based helper succeeds for the same slot and matches
    // the key-resident reference hash — this is the rescan fix.
    let master = master_for(network);
    let from_master =
        derive_identity_auth_key_hash_from_master(&master, network, 0, MASTER_KEY_INDEX)
            .expect("master derive must succeed where the resident derive failed");
    assert_eq!(
        from_master, expected,
        "master derive on an ExternalSignable wallet must reproduce the \
         key-resident hash for the same slot"
    );
}

/// (c) Parity with registration's in-creation key #0: the
/// master-based hash at `(identity_index, MASTER_KEY_INDEX)` must
/// equal `ripemd160_sha256` of the pubkey
/// `derive_ecdsa_identity_auth_keypair_from_master` produces at the
/// same slot — i.e. the rescan probes the hash of the very key
/// registration publishes as MASTER auth key #0.
#[test]
fn master_hash_matches_registration_keypair_pubkey_hash() {
    let network = Network::Testnet;
    let master = master_for(network);

    for identity_index in 0..4u32 {
        let keypair = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            network,
            identity_index,
            MASTER_KEY_INDEX,
        )
        .expect("registration-shaped keypair derive should succeed");
        let expected = ripemd160_sha256(&keypair.public_key);

        let hash = derive_identity_auth_key_hash_from_master(
            &master,
            network,
            identity_index,
            MASTER_KEY_INDEX,
        )
        .expect("master hash derive should succeed");

        assert_eq!(
            hash.as_slice(),
            expected.as_slice(),
            "rescan hash must be ripemd160_sha256 of the registration \
             keypair's pubkey (identity_index={identity_index})"
        );
    }
}

// ── DashPay Connect keys ──────────────────────────────────────────

const CONNECT_IDENTITY: [u8; 32] = [0x35; 32];
const CONNECT_LEAF: [u8; 32] = [0x6B; 32];

fn session_key() -> ConnectKey {
    ConnectKey::SessionAuthentication {
        identity_id: Identifier::from(CONNECT_IDENTITY),
        request_id: CONNECT_LEAF,
    }
}

fn encryption_key(purpose: ApplicationKeyPurpose, rotation: u32) -> ConnectKey {
    ConnectKey::AppEncryption {
        identity_id: Identifier::from(CONNECT_IDENTITY),
        contract_id: CONNECT_LEAF,
        purpose,
        rotation,
    }
}

fn legacy_encryption_key(purpose: ApplicationKeyPurpose) -> ConnectKey {
    ConnectKey::AppEncryptionLegacy {
        identity_id: Identifier::from(CONNECT_IDENTITY),
        contract_id: CONNECT_LEAF,
        purpose,
    }
}

/// `00 01 .. 1f` and `ff fe .. e0`: asymmetric 256-bit children, so a
/// swapped identity/contract level or a byte-order slip changes the key.
fn ascending() -> [u8; 32] {
    std::array::from_fn(|i| i as u8)
}

fn descending() -> [u8; 32] {
    std::array::from_fn(|i| 0xFF - i as u8)
}

/// The keys DIP-13 pins for these inputs (BIP-39 `abandon x11 about`,
/// empty passphrase); a change orphans every key already registered
/// on-chain. The public key is the compressed point of the returned
/// scalar.
#[test]
fn connect_keypairs_match_the_pinned_vectors() {
    use dpp::secp256k1::{PublicKey as SecpPublicKey, SecretKey};
    use ApplicationKeyPurpose::{Decryption, Encryption};

    let rotated = |identity: [u8; 32], contract, purpose, rotation| ConnectKey::AppEncryption {
        identity_id: Identifier::from(identity),
        contract_id: contract,
        purpose,
        rotation,
    };
    let legacy = |identity: [u8; 32], contract, purpose| ConnectKey::AppEncryptionLegacy {
        identity_id: Identifier::from(identity),
        contract_id: contract,
        purpose,
    };
    let (asc, desc) = (ascending(), descending());

    for (network, key, expected) in [
        (
            Network::Testnet,
            session_key(),
            "022c8b2e806244482374b1caf8306146dc03aad3b99a5954efd5e70a0eddd37a5d",
        ),
        (
            Network::Mainnet,
            rotated(CONNECT_IDENTITY, CONNECT_LEAF, Encryption, 0),
            "031a882c119e2b1f8e0349b444d877afa2599efeef49a26930fd25518cb6e9d57a",
        ),
        (
            Network::Mainnet,
            rotated(CONNECT_IDENTITY, CONNECT_LEAF, Encryption, 1),
            "03d0f6f0f48d968b9554d8e7fe467d7135bacf29d5c4994ca593bd10ebeed696f6",
        ),
        (
            Network::Mainnet,
            rotated(asc, desc, Encryption, 0),
            "02dfed57ddaaea8c0758e8da44513520038eb8d6b0b92109953c14d6ab1087259b",
        ),
        (
            Network::Mainnet,
            rotated(asc, desc, Decryption, 0),
            "020bcde800f41ad1f924477a9502f111445224cc9ab70114ae4e5099ba02bdd034",
        ),
        (
            Network::Mainnet,
            rotated(asc, desc, Decryption, 1),
            "021b97869c21933673076a938337c28848c8bf8094bbe6883e3a4acbf33c639072",
        ),
        (
            Network::Mainnet,
            legacy(CONNECT_IDENTITY, CONNECT_LEAF, Encryption),
            "03e989de1b62f137231cc06659c810c17100becd1f5e23d5710faa7602769fe434",
        ),
        (
            Network::Mainnet,
            legacy(asc, desc, Encryption),
            "03c4e462229f176595ec17e28e9096d3cfbc42496fb8ed4d48f8f58355d6105aa9",
        ),
        (
            Network::Mainnet,
            legacy(asc, desc, Decryption),
            "031fd0a3cfc01bebb89d43c2e12a6321c37ebdacb62c09495899e5b65a24fa5c99",
        ),
    ] {
        let derived = derive_connect_keypair_from_master(&master_for(network), network, key)
            .expect("connect derive");
        assert_eq!(hex::encode(derived.public_key), expected, "{key:?}");
        assert_eq!(
            derived.derivation_path,
            key.derivation_path(network).expect("connect path")
        );

        let secret: [u8; 32] = *derived.private_key;
        let sk = SecretKey::from_secret_bytes(secret).expect("valid scalar");
        assert_eq!(
            SecpPublicKey::from_secret_key(&sk).serialize(),
            derived.public_key
        );
    }
}

/// The rotated path is the legacy path plus one hardened `rotation'`
/// level: nine levels against eight.
#[test]
fn app_encryption_path_appends_a_hardened_rotation_to_the_legacy_path() {
    let legacy = legacy_encryption_key(ApplicationKeyPurpose::Decryption)
        .derivation_path(Network::Testnet)
        .expect("legacy path");
    let rotated = encryption_key(ApplicationKeyPurpose::Decryption, 7)
        .derivation_path(Network::Testnet)
        .expect("rotated path");

    assert_eq!(legacy.len(), 8);
    assert_eq!(rotated.len(), 9);
    assert_eq!(rotated[..8], legacy[..]);
    assert_eq!(rotated[8], ChildNumber::Hardened { index: 7 });
}

/// A rotation is a 31-bit hardened index; anything wider is refused
/// rather than wrapped onto another key.
#[test]
fn app_encryption_rotation_must_fit_a_hardened_index() {
    let key = |rotation| encryption_key(ApplicationKeyPurpose::Encryption, rotation);
    let master = master_for(Network::Testnet);

    assert!(
        derive_connect_keypair_from_master(&master, Network::Testnet, key(0x7FFF_FFFF)).is_ok()
    );
    for rotation in [0x8000_0000, u32::MAX] {
        let err = derive_connect_keypair_from_master(&master, Network::Testnet, key(rotation))
            .err()
            .expect("rotation >= 2^31 must be refused");
        assert!(
            matches!(err, PlatformWalletError::InvalidParameter(_)),
            "{err:?}"
        );
    }
}

/// The two halves of an encryption pair, each rotation, the legacy
/// layout and the session key are all distinct.
#[test]
fn connect_keys_are_distinct_per_kind_purpose_and_rotation() {
    let master = master_for(Network::Testnet);
    let derive = |key| {
        derive_connect_keypair_from_master(&master, Network::Testnet, key)
            .expect("connect derive")
            .public_key
    };
    let all = [
        derive(session_key()),
        derive(encryption_key(ApplicationKeyPurpose::Encryption, 0)),
        derive(encryption_key(ApplicationKeyPurpose::Decryption, 0)),
        derive(encryption_key(ApplicationKeyPurpose::Encryption, 1)),
        derive(legacy_encryption_key(ApplicationKeyPurpose::Encryption)),
    ];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b, "connect keys collided (index {i})");
        }
    }
}

/// The raw-level constructors accept exactly the DIP-13 combinations
/// and build the matching variant.
#[test]
fn connect_key_from_parts_builds_the_valid_combinations() {
    let identity_id = Identifier::from(CONNECT_IDENTITY);
    assert_eq!(
        ConnectKey::from_parts(6, identity_id, CONNECT_LEAF, 0, 0).expect("session"),
        session_key()
    );
    assert_eq!(
        ConnectKey::from_parts(7, identity_id, CONNECT_LEAF, 1, 0).expect("encryption"),
        encryption_key(ApplicationKeyPurpose::Encryption, 0)
    );
    assert_eq!(
        ConnectKey::from_parts(7, identity_id, CONNECT_LEAF, 2, 0x7FFF_FFFF)
            .expect("decryption at the top rotation"),
        encryption_key(ApplicationKeyPurpose::Decryption, 0x7FFF_FFFF)
    );
    assert_eq!(
        ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, 1)
            .expect("legacy encryption"),
        legacy_encryption_key(ApplicationKeyPurpose::Encryption)
    );
    assert_eq!(
        ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, 2)
            .expect("legacy decryption"),
        legacy_encryption_key(ApplicationKeyPurpose::Decryption)
    );
}

#[test]
fn connect_key_from_parts_refuses_other_combinations() {
    let identity_id = Identifier::from(CONNECT_IDENTITY);
    for (sub_feature, purpose, rotation, expected) in [
        (7, 3, 0, "purpose 3"),
        (7, 0, 0, "purpose 0"),
        (7, 1, 0x8000_0000, "rotation 2147483648"),
        (7, 2, u32::MAX, "rotation 4294967295"),
        (6, 1, 0, "sub_feature 6 with purpose 1 and rotation 0"),
        (6, 0, 1, "sub_feature 6 with purpose 0 and rotation 1"),
        (5, 0, 0, "sub_feature 5 with purpose 0 and rotation 0"),
    ] {
        let err = ConnectKey::from_parts(sub_feature, identity_id, CONNECT_LEAF, purpose, rotation)
            .expect_err("invalid combination must be refused");
        match err {
            PlatformWalletError::InvalidParameter(message) => {
                assert!(message.contains(expected), "{message}")
            }
            other => panic!("expected InvalidParameter, got {other:?}"),
        }
    }
    for purpose in [0, 3] {
        let err = ConnectKey::legacy_app_encryption_from_parts(identity_id, CONNECT_LEAF, purpose)
            .expect_err("invalid legacy purpose must be refused");
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(m) if m.contains(&format!("purpose {purpose}"))),
            "{err:?}"
        );
    }
}
