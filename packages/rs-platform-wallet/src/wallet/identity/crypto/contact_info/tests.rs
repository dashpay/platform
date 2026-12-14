use super::*;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

fn test_wallet() -> Wallet {
    Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).expect("test wallet")
}

/// The two feature children and distinct derivation indices must
/// all yield distinct keys, deterministically.
#[test]
fn key_derivation_is_deterministic_and_domain_separated() {
    let wallet = test_wallet();

    let keys_a = derive_contact_info_keys(&wallet, Network::Testnet, 0, 2, 0).expect("derive");
    let keys_a2 = derive_contact_info_keys(&wallet, Network::Testnet, 0, 2, 0).expect("derive");
    assert_eq!(
        *keys_a.enc_to_user_id_key, *keys_a2.enc_to_user_id_key,
        "deterministic"
    );
    assert_ne!(
        *keys_a.enc_to_user_id_key, *keys_a.private_data_key,
        "65536' and 65537' children must differ"
    );

    let keys_b = derive_contact_info_keys(&wallet, Network::Testnet, 0, 2, 1).expect("derive");
    assert_ne!(
        *keys_a.enc_to_user_id_key, *keys_b.enc_to_user_id_key,
        "derivation index must be load-bearing"
    );
}

/// DIP-15 round-trip across present/absent strings and empty/non-empty
/// `acceptedAccounts`.
#[test]
fn private_data_dip15_round_trips() {
    for data in [
        ContactInfoPrivateData {
            alias_name: Some("Alice".to_string()),
            note: Some("met at devnet UAT".to_string()),
            display_hidden: true,
            accepted_accounts: vec![1, 0xDEAD_BEEF, 42],
        },
        ContactInfoPrivateData::default(),
        ContactInfoPrivateData {
            alias_name: None,
            note: Some("note only".to_string()),
            display_hidden: false,
            accepted_accounts: vec![],
        },
    ] {
        let decoded = decode_private_data(&encode_private_data(&data)).expect("decode");
        assert_eq!(decoded, data);
    }
}

/// The exact DIP-15 wire bytes for a fixed input — pins the cross-client
/// format so a refactor can't silently change it.
#[test]
fn private_data_wire_format_byte_vector() {
    let data = ContactInfoPrivateData {
        alias_name: Some("AB".to_string()),
        note: None,
        display_hidden: true,
        accepted_accounts: vec![1],
    };
    let encoded = encode_private_data(&data);
    assert_eq!(
        encoded,
        vec![
            0x00, 0x00, 0x00, 0x00, // version = 0
            0x02, 0x41, 0x42, // aliasName: len 2, "AB"
            0x00, // note: len 0
            0x01, // displayHidden = 1
            0x01, 0x01, 0x00, 0x00, 0x00, // acceptedAccounts: count 1, [1]
            0x00, 0x00, 0x00, // padding to the 17-byte plaintext floor
        ],
        "DIP-15 privateData wire format changed"
    );
    assert_eq!(decode_private_data(&encoded).expect("decode"), data);
}

/// Tiny payloads pad to the plaintext floor so the ciphertext clears 48
/// bytes; the padding is ignored on decode.
#[test]
fn private_data_pads_to_plaintext_floor() {
    let empty = ContactInfoPrivateData::default();
    let encoded = encode_private_data(&empty);
    assert!(
        encoded.len() >= MIN_PLAINTEXT_LEN,
        "tiny payloads must be padded to ≥{MIN_PLAINTEXT_LEN} plaintext bytes (got {})",
        encoded.len()
    );
    assert_eq!(
        decode_private_data(&encoded).expect("decode padded"),
        empty,
        "padding must be ignored"
    );
}

/// Over-cap payloads are rejected BEFORE encryption/persist: the
/// contract's `privateData` cap is 2048 bytes (IV + CBC ciphertext),
/// so a plaintext past [`MAX_PLAINTEXT_LEN`] would fail the broadcast
/// permanently — after the publish path already persisted local
/// metadata. The bounded encoder must error, not truncate. Was red
/// against the cap-less encoder.
#[test]
fn private_data_over_cap_is_rejected_at_cap_is_accepted() {
    // Fixed overhead around the note: version(4) + alias varstr(1, empty)
    // + note varint prefix + displayHidden(1) + accepted count varint(1).
    // A ~2100-byte note is safely over the 2031-byte plaintext cap.
    let over = ContactInfoPrivateData {
        alias_name: None,
        note: Some("x".repeat(2100)),
        display_hidden: false,
        accepted_accounts: Vec::new(),
    };
    assert!(
        encode_private_data_bounded(&over).is_err(),
        "a plaintext past MAX_PLAINTEXT_LEN must be rejected, not encrypted"
    );

    // Boundary: size the note so the encoded plaintext lands EXACTLY on
    // MAX_PLAINTEXT_LEN — must be accepted and round-trip.
    let mut at_cap = ContactInfoPrivateData {
        alias_name: None,
        note: Some(String::new()),
        display_hidden: false,
        accepted_accounts: Vec::new(),
    };
    // Find the note length whose encoding hits the cap exactly: encode
    // once to measure the fixed overhead of a 3-byte varstr prefix
    // (lengths ≥ 253 use 0xFD + u16).
    let overhead = {
        let probe = ContactInfoPrivateData {
            alias_name: None,
            note: Some("y".repeat(300)),
            display_hidden: false,
            accepted_accounts: Vec::new(),
        };
        encode_private_data(&probe).len() - 300
    };
    at_cap.note = Some("y".repeat(MAX_PLAINTEXT_LEN - overhead));
    let encoded = encode_private_data_bounded(&at_cap).expect("at-cap payload is admissible");
    assert_eq!(encoded.len(), MAX_PLAINTEXT_LEN);
    assert_eq!(decode_private_data(&encoded).expect("decode"), at_cap);
}

/// Forward-compat: a v0 decoder reading bytes with extra trailing data
/// (a higher minor version's fields) parses the v0 fields and ignores
/// the rest — DIP-15's minor-version rule.
#[test]
fn decode_ignores_trailing_higher_minor_fields() {
    let data = ContactInfoPrivateData {
        alias_name: Some("X".to_string()),
        note: None,
        display_hidden: false,
        accepted_accounts: vec![7],
    };
    let mut wire = encode_private_data(&data);
    // Append junk standing in for a future minor field after the v0 fields.
    wire.extend_from_slice(&[0xAB, 0xCD, 0xEF, 0x99, 0x01]);
    assert_eq!(
        decode_private_data(&wire).expect("decode"),
        data,
        "trailing higher-minor bytes must be ignored"
    );
}

/// An unknown MAJOR version discards the whole document.
#[test]
fn decode_rejects_incompatible_major() {
    let mut wire = encode_private_data(&ContactInfoPrivateData::default());
    // Set major = 1 (version = 1 << 16) — incompatible.
    wire[0..4].copy_from_slice(&(1u32 << 16).to_le_bytes());
    assert!(
        decode_private_data(&wire).is_err(),
        "an unknown major version must be rejected, not partially parsed"
    );
}

/// A truncated payload errors rather than panicking.
#[test]
fn decode_truncated_errors() {
    assert!(decode_private_data(&[0x00, 0x00]).is_err());
    // version ok, but aliasName claims 5 bytes that aren't there.
    assert!(decode_private_data(&[0x00, 0x00, 0x00, 0x00, 0x05, 0x41]).is_err());
}

/// End-to-end: derive keys, encrypt both fields, decrypt both — and the
/// ciphertext blob respects the schema's 48..=2048 bounds.
#[test]
fn full_contact_info_encryption_round_trip() {
    let wallet = test_wallet();
    let keys = derive_contact_info_keys(&wallet, Network::Testnet, 0, 2, 0).expect("derive");

    let contact_id = [0x5Au8; 32];
    let enc = platform_encryption::encrypt_enc_to_user_id(&keys.enc_to_user_id_key, &contact_id);
    assert_eq!(
        platform_encryption::decrypt_enc_to_user_id(&keys.enc_to_user_id_key, &enc),
        contact_id
    );

    let data = ContactInfoPrivateData {
        alias_name: Some("Bob".to_string()),
        note: None,
        display_hidden: false,
        accepted_accounts: vec![3],
    };
    let iv = [0x77u8; 16];
    let blob = platform_encryption::encrypt_private_data(
        &keys.private_data_key,
        &iv,
        &encode_private_data(&data),
    );
    assert!(
        (PRIVATE_DATA_MIN_LEN..=2048).contains(&blob.len()),
        "blob must satisfy the schema's 48..=2048 bounds, got {}",
        blob.len()
    );
    let plain =
        platform_encryption::decrypt_private_data(&keys.private_data_key, &blob).expect("dec");
    assert_eq!(decode_private_data(&plain).expect("decode"), data);
}
