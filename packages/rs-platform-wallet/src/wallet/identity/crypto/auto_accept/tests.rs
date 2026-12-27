use super::*;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Seed;

fn test_wallet() -> Wallet {
    let seed = [0x42u8; 64];
    Wallet::from_seed(
        Seed::new(seed),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .unwrap()
}

fn test_ids() -> (Identifier, Identifier) {
    (
        Identifier::from([0x11u8; 32]),
        Identifier::from([0x22u8; 32]),
    )
}

#[test]
fn should_preserve_historical_auto_accept_signature_bytes() {
    let (sender, recipient) = test_ids();
    for scalar in 1..=64u8 {
        let bytes = [scalar; 32];
        let key = SecretKey::from_bytes(&bytes).unwrap();
        let legacy = secp256k1::SecretKey::from_secret_bytes(bytes).unwrap();
        let hash = build_message_hash(&sender, &recipient, 42);
        let expected = legacy
            .sign_ecdsa(secp256k1::Message::from_digest(hash))
            .serialize_compact();
        let proof = sign_auto_accept_proof(&key, &sender, &recipient, 42, 100);
        assert_eq!(&proof[6..], &expected);
        assert!(verify_auto_accept_proof_with_pubkey(
            &key.public_key(),
            &proof,
            &sender,
            &recipient,
            42
        ));
    }
}

#[test]
fn test_generate_proof_format() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();

    let proof = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000000,
    )
    .unwrap();

    assert_eq!(proof.len(), 70);
    assert_eq!(proof[0], 0x00); // key_type
    assert_eq!(proof[5], 0x40); // sig_size = 64
}

#[test]
fn test_roundtrip_verify() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();
    let timestamp = 1700000000u32;
    let account_ref = 42u32;

    let proof = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        account_ref,
        timestamp,
    )
    .unwrap();

    let valid = verify_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &proof,
        &sender,
        &recipient,
        account_ref,
    )
    .unwrap();

    assert!(valid);
}

#[test]
fn test_wrong_account_reference_fails() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();

    let proof = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000000,
    )
    .unwrap();

    let valid = verify_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &proof,
        &sender,
        &recipient,
        999, // wrong account reference
    )
    .unwrap();

    assert!(!valid);
}

#[test]
fn test_wrong_ids_fail() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();
    let other = Identifier::from([0x33u8; 32]);

    let proof = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000000,
    )
    .unwrap();

    let valid =
        verify_auto_accept_proof(&wallet, Network::Testnet, &proof, &other, &recipient, 0).unwrap();
    assert!(!valid);

    let valid =
        verify_auto_accept_proof(&wallet, Network::Testnet, &proof, &sender, &other, 0).unwrap();
    assert!(!valid);
}

#[test]
fn test_truncated_proof_returns_false() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();

    let valid =
        verify_auto_accept_proof(&wallet, Network::Testnet, &[0u8; 3], &sender, &recipient, 0)
            .unwrap();
    assert!(!valid);
}

#[test]
fn test_different_timestamps_produce_different_proofs() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();

    let proof1 = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000000,
    )
    .unwrap();

    let proof2 = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000001,
    )
    .unwrap();

    assert_ne!(proof1, proof2);
}

#[test]
fn cross_actor_sign_then_verify_with_pubkey() {
    let wallet = test_wallet(); // the owner's wallet
    let (scanner, owner) = test_ids();
    let expiry = 1_700_000_000u32;
    let account_ref = 7u32;

    let owner_key = derive_auto_accept_private_key(&wallet, Network::Testnet, expiry).unwrap();
    let blob = encode_auto_accept_key_blob(&owner_key, expiry);
    let (handed_key, decoded_expiry) = decode_auto_accept_key_blob(&blob).unwrap();
    assert_eq!(decoded_expiry, expiry);

    let proof = sign_auto_accept_proof(&handed_key, &scanner, &owner, account_ref, expiry);
    assert_eq!(proof.len(), 70);
    assert_eq!(auto_accept_proof_expiry(&proof), Some(expiry));

    let pubkey = owner_key.public_key();
    assert!(verify_auto_accept_proof_with_pubkey(
        &pubkey,
        &proof,
        &scanner,
        &owner,
        account_ref
    ));

    let other = Identifier::from([0x33u8; 32]);
    assert!(!verify_auto_accept_proof_with_pubkey(
        &pubkey,
        &proof,
        &other,
        &owner,
        account_ref
    ));
    assert!(!verify_auto_accept_proof_with_pubkey(
        &pubkey, &proof, &scanner, &owner, 999
    ));
}

#[test]
fn should_reject_the_high_s_twin_of_a_valid_proof() {
    let wallet = test_wallet();
    let (scanner, owner) = test_ids();
    let expiry = 1_700_000_000u32;
    let key = derive_auto_accept_private_key(&wallet, Network::Testnet, expiry).unwrap();
    let proof = sign_auto_accept_proof(&key, &scanner, &owner, 7, expiry);
    let pubkey = key.public_key();
    assert!(verify_auto_accept_proof_with_pubkey(
        &pubkey, &proof, &scanner, &owner, 7
    ));

    let mut twin = proof.clone();
    let s: [u8; 32] = twin[38..70].try_into().unwrap();
    let negated = secp256k1::SecretKey::from_secret_bytes(s).unwrap().negate();
    twin[38..70].copy_from_slice(&negated.to_secret_bytes());
    assert!(!verify_auto_accept_proof_with_pubkey(
        &pubkey, &twin, &scanner, &owner, 7
    ));
}

#[test]
fn key_blob_round_trip_and_rejects_malformed() {
    let key = SecretKey::from_bytes(&[0x07u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 12345);
    assert_eq!(blob.len(), 38);
    assert_eq!(blob[0], 0x00); // key type
    assert_eq!(blob[5], 0x20); // key size

    let (k2, e2) = decode_auto_accept_key_blob(&blob).unwrap();
    assert_eq!(k2.to_bytes(), key.to_bytes());
    assert_eq!(e2, 12345);

    assert!(decode_auto_accept_key_blob(&blob[..37]).is_err());
    let mut bad_type = blob.clone();
    bad_type[0] = 0x01;
    assert!(decode_auto_accept_key_blob(&bad_type).is_err());
    let mut bad_size = blob.clone();
    bad_size[5] = 0x10;
    assert!(decode_auto_accept_key_blob(&bad_size).is_err());
}

#[test]
fn uri_round_trip_and_rejects_malformed() {
    let key = SecretKey::from_bytes(&[0x09u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 999);
    let uri = encode_dashpay_contact_uri("bobspizza", &blob);
    assert!(uri.starts_with("dash:?du=bobspizza&dapk="));

    let (u, b) = parse_dashpay_contact_uri(&uri).unwrap();
    assert_eq!(u, "bobspizza");
    assert_eq!(b, blob);

    let merchant = format!(
        "dash:Xabc123?amount=0.1&du=bobspizza&dapk={}",
        bs58::encode(&blob).into_string()
    );
    let (u2, b2) = parse_dashpay_contact_uri(&merchant).unwrap();
    assert_eq!(u2, "bobspizza");
    assert_eq!(b2, blob);

    assert!(parse_dashpay_contact_uri("http:?du=x&dapk=y").is_err());
    assert!(parse_dashpay_contact_uri("dash:?dapk=abc").is_err());
    assert!(parse_dashpay_contact_uri("dash:?du=x").is_err());
    assert!(parse_dashpay_contact_uri("dash:?du=x&dapk=0OIl").is_err());
}

#[test]
fn parse_contact_uri_caps_oversized_dapk_before_decoding() {
    let huge = "z".repeat(5000);
    let uri = format!("dash:?du=alice&dapk={huge}");
    let err = parse_dashpay_contact_uri(&uri).unwrap_err();
    assert!(
        err.to_string().contains("too long"),
        "expected a length-cap rejection, got: {err}"
    );

    // The cap must not reject a normal-length (valid) dapk.
    let key = SecretKey::from_bytes(&[0x09u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 1);
    let uri = encode_dashpay_contact_uri("alice", &blob);
    assert!(parse_dashpay_contact_uri(&uri).is_ok());
}

#[test]
fn verify_with_pubkey_rejects_truncated_and_no_expiry() {
    let key = SecretKey::from_bytes(&[0x05u8; 32]).unwrap();
    let pubkey = key.public_key();
    let (s, r) = test_ids();
    assert!(!verify_auto_accept_proof_with_pubkey(
        &pubkey, &[0u8; 3], &s, &r, 0
    ));
    assert_eq!(auto_accept_proof_expiry(&[0u8; 3]), None);
}

/// The name a code gives is told only for a code a request can be sent from, and nothing of its key is.
#[test]
fn should_name_the_owner_of_a_contact_code_it_could_send_from() {
    let key = SecretKey::from_bytes(&[0x09u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 999);
    let code = encode_dashpay_contact_uri("bobspizza", &blob);
    assert_eq!(contact_code_username(&code).unwrap(), "bobspizza");
    let (username, read_key, expiry) = read_contact_code(&code).unwrap();
    assert_eq!((username.as_str(), expiry), ("bobspizza", 999));
    assert_eq!(read_key, key);

    let mut other_key_type = blob.clone();
    other_key_type[0] = 1;
    for refused in [
        "bobspizza".to_string(),
        "https://example.com/?du=x&dapk=y".to_string(),
        "dash:?du=bobspizza".to_string(),
        format!("dash:?dapk={}", bs58::encode(&blob).into_string()),
        encode_dashpay_contact_uri("", &blob),
        encode_dashpay_contact_uri("bobspizza", &blob[..37]),
        encode_dashpay_contact_uri("bobspizza", &other_key_type),
    ] {
        let error = contact_code_username(&refused).unwrap_err();
        assert!(
            matches!(error, PlatformWalletError::InvalidIdentityData(_)),
            "{refused}: {error:?}"
        );
        let secret = bs58::encode(&blob).into_string();
        assert!(!error.to_string().contains(&secret), "{error}");
    }
}
