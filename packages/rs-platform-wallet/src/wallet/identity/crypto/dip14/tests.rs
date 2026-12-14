use super::*;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

/// Helper: create a deterministic wallet from a fixed seed.
fn test_wallet(network: Network) -> Wallet {
    let seed = [0x42u8; 64];
    Wallet::from_seed_bytes(seed, network, WalletAccountCreationOptions::None)
        .expect("Failed to create test wallet")
}

fn test_identifiers() -> (Identifier, Identifier) {
    let sender_bytes = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff, 0x11,
    ];
    let recipient_bytes = [
        0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
        0x88, 0x99,
    ];
    (
        Identifier::from_bytes(&sender_bytes).unwrap(),
        Identifier::from_bytes(&recipient_bytes).unwrap(),
    )
}

#[test]
fn test_derive_contact_xpub_basic() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("Should derive contact xpub");

    // Path: m/9'/1'/15'/0'/(sender)/(recipient) = depth 6
    assert_eq!(data.xpub.depth, 6);
    assert_eq!(data.xpub.network, Network::Testnet);
    assert_eq!(data.compact.parent_fingerprint.len(), 4);
    assert_eq!(data.compact.chain_code.len(), 32);
    assert_eq!(data.compact.public_key.len(), 33);
    // Compressed public key prefix
    assert!(data.compact.public_key[0] == 0x02 || data.compact.public_key[0] == 0x03);
}

#[test]
fn test_derive_contact_xpub_deterministic() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data1 = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("first derivation");
    let data2 = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("second derivation");

    assert_eq!(data1, data2, "Same inputs should produce same xpub");
}

#[test]
fn test_derive_contact_xpub_different_accounts() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    // Both account indices should produce valid derivations.
    // NOTE: AccountType::DashpayReceivingFunds uses the index for
    // account collection management, not in the derivation path itself.
    // The path is always m/9'/coin'/15'/0'/(sender_id)/(recipient_id).
    let data0 =
        derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient).expect("account 0");
    let data1 =
        derive_contact_xpub(&wallet, Network::Testnet, 1, &sender, &recipient).expect("account 1");

    // Both should be valid derivations (may produce same key if index
    // is not part of derivation path).
    assert!(!data0.compact.public_key.is_empty());
    assert!(!data1.compact.public_key.is_empty());
}

#[test]
fn test_derive_contact_xpub_asymmetric() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let forward = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("sender->recipient");
    let reverse = derive_contact_xpub(&wallet, Network::Testnet, 0, &recipient, &sender)
        .expect("recipient->sender");

    assert_ne!(
        forward.compact.public_key, reverse.compact.public_key,
        "Swapping sender/recipient should produce different keys"
    );
}

#[test]
fn test_contact_payment_address_derivation() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("derive xpub");

    let addr0 = derive_contact_payment_address(&data.xpub, 0, Network::Testnet).expect("address 0");
    let addr1 = derive_contact_payment_address(&data.xpub, 1, Network::Testnet).expect("address 1");

    // Different indices produce different addresses.
    assert_ne!(addr0, addr1);
}

#[test]
fn test_contact_payment_address_deterministic() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("derive xpub");

    let addr_a =
        derive_contact_payment_address(&data.xpub, 5, Network::Testnet).expect("first call");
    let addr_b =
        derive_contact_payment_address(&data.xpub, 5, Network::Testnet).expect("second call");

    assert_eq!(addr_a, addr_b, "Same index should yield same address");
}

#[test]
fn test_derive_contact_payment_addresses_batch() {
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("derive xpub");

    let addrs =
        derive_contact_payment_addresses(&data.xpub, 0, 5, Network::Testnet).expect("batch derive");

    assert_eq!(addrs.len(), 5);
    // All addresses should be unique.
    for i in 0..addrs.len() {
        for j in (i + 1)..addrs.len() {
            assert_ne!(
                addrs[i], addrs[j],
                "Addresses at index {} and {} collide",
                i, j
            );
        }
    }

    // Individually derived addresses should match batch results.
    for (i, addr) in addrs.iter().enumerate() {
        let single = derive_contact_payment_address(&data.xpub, i as u32, Network::Testnet)
            .expect("single derive");
        assert_eq!(
            addr, &single,
            "Batch and single derivation mismatch at index {}",
            i
        );
    }
}

#[test]
fn test_default_gap_limit() {
    assert_eq!(DEFAULT_CONTACT_GAP_LIMIT, 10);
}

#[test]
fn compact_xpub_is_69_byte_dip15_plaintext_not_107_byte_encode() {
    // The send path must encrypt the DIP-15 compact
    // plaintext (fingerprint ‖ chaincode ‖ pubkey = 69 bytes), NOT
    // `ExtendedPubKey::encode()`, which for the DashPay receiving path is
    // the 107-byte DIP-14 serialization (ends in a Normal256 child) and
    // encrypts to 128 bytes — failing the contract's maxItems: 96.
    //
    // `account_xpub.encode()` would emit the 107-byte form (107 != 69);
    // this assertion pins the byte-exact compact layout so a switch to
    // `encode()` is caught.
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("derive contact xpub");

    let compact = data.compact_xpub();

    // The DashPay receiving path ends in a Normal256 child, so encode() is
    // the 107-byte DIP-14 form. Prove the two are genuinely different.
    let encoded = data.xpub.encode();
    assert_eq!(
        encoded.len(),
        107,
        "DashPay account xpub encodes to 107 bytes"
    );
    assert_eq!(compact.len(), 69, "compact plaintext must be 69 bytes");

    // Byte-exact layout: fingerprint ‖ chaincode ‖ compressed pubkey.
    assert_eq!(&compact[0..4], &data.compact.parent_fingerprint);
    assert_eq!(&compact[4..36], &data.compact.chain_code);
    assert_eq!(&compact[36..69], &data.compact.public_key);

    // And it round-trips through the codec.
    let parsed = platform_encryption::parse_compact_xpub(&compact).expect("parse compact");
    assert_eq!(parsed.parent_fingerprint, data.compact.parent_fingerprint);
    assert_eq!(parsed.chain_code, data.compact.chain_code);
    assert_eq!(parsed.public_key, data.compact.public_key);
}

#[test]
fn reconstructed_xpub_derives_identical_addresses() {
    // Receive-side correctness. After compacting a contact xpub to 69
    // bytes and reconstructing an ExtendedPubKey from
    // (chain_code, public_key) with synthesized depth/child-number, address
    // derivation MUST produce the same addresses as the original xpub —
    // because non-hardened ckd_pub uses only chain_code + public_key.
    let wallet = test_wallet(Network::Testnet);
    let (sender, recipient) = test_identifiers();

    let data = derive_contact_xpub(&wallet, Network::Testnet, 0, &sender, &recipient)
        .expect("derive contact xpub");

    let compact = data.compact_xpub();
    let parsed = platform_encryption::parse_compact_xpub(&compact).expect("parse compact");
    let reconstructed =
        reconstruct_contact_xpub(parsed, Network::Testnet).expect("reconstruct from compact");

    for i in 0..6u32 {
        let from_original = derive_contact_payment_address(&data.xpub, i, Network::Testnet)
            .expect("derive from original");
        let from_reconstructed =
            derive_contact_payment_address(&reconstructed, i, Network::Testnet)
                .expect("derive from reconstructed");
        assert_eq!(
            from_original, from_reconstructed,
            "address {} differs between original and reconstructed xpub",
            i
        );
    }
}
