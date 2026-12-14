use super::*;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

fn test_wallet() -> Wallet {
    let seed = [0x42u8; 64];
    Wallet::from_seed_bytes(seed, Network::Testnet, WalletAccountCreationOptions::None)
        .expect("Failed to create test wallet")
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
    .expect("should generate proof");

    // Total: 1 + 4 + 1 + 64 = 70 bytes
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
    .expect("generate");

    let valid = verify_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &proof,
        &sender,
        &recipient,
        account_ref,
    )
    .expect("verify");

    assert!(valid, "proof should verify with correct params");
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
    .expect("generate");

    let valid = verify_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &proof,
        &sender,
        &recipient,
        999, // wrong account reference
    )
    .expect("verify");

    assert!(!valid, "proof should not verify with wrong account ref");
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
    .expect("generate");

    // Wrong sender
    let valid = verify_auto_accept_proof(&wallet, Network::Testnet, &proof, &other, &recipient, 0)
        .expect("verify");
    assert!(!valid);

    // Wrong recipient
    let valid = verify_auto_accept_proof(&wallet, Network::Testnet, &proof, &sender, &other, 0)
        .expect("verify");
    assert!(!valid);
}

#[test]
fn test_truncated_proof_returns_false() {
    let wallet = test_wallet();
    let (sender, recipient) = test_ids();

    let valid =
        verify_auto_accept_proof(&wallet, Network::Testnet, &[0u8; 3], &sender, &recipient, 0)
            .expect("verify");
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
    .expect("generate 1");

    let proof2 = generate_auto_accept_proof(
        &wallet,
        Network::Testnet,
        &sender,
        &recipient,
        0,
        1700000001,
    )
    .expect("generate 2");

    assert_ne!(proof1, proof2);
}

/// The real cross-actor flow: the owner derives the key + shares it in the
/// blob; the **scanner** decodes the handed key and signs over its own id;
/// the owner verifies against its **own re-derived public key** (the seedless
/// drain path, which gets the pubkey via `provider.receiving_xpub`). Pins
/// that the scanner-signs / owner-verifies-with-pubkey split round-trips and
/// that the per-sender binding holds.
#[test]
fn cross_actor_sign_then_verify_with_pubkey() {
    let wallet = test_wallet(); // the owner's wallet
    let (scanner, owner) = test_ids();
    let expiry = 1_700_000_000u32;
    let account_ref = 7u32;

    let owner_key =
        derive_auto_accept_private_key(&wallet, Network::Testnet, expiry).expect("derive");
    let blob = encode_auto_accept_key_blob(&owner_key, expiry);
    let (handed_key, decoded_expiry) = decode_auto_accept_key_blob(&blob).expect("decode blob");
    assert_eq!(decoded_expiry, expiry);

    let proof = sign_auto_accept_proof(&handed_key, &scanner, &owner, account_ref, expiry);
    assert_eq!(proof.len(), 70);
    assert_eq!(auto_accept_proof_expiry(&proof), Some(expiry));

    let pubkey = owner_key.public_key();
    assert!(
        verify_auto_accept_proof_with_pubkey(&pubkey, &proof, &scanner, &owner, account_ref),
        "owner verifies the scanner's proof against its own re-derived pubkey"
    );

    // Per-sender / per-account binding: a different sender or account fails.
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
    let key = derive_auto_accept_private_key(&wallet, Network::Testnet, expiry).expect("derive");
    let proof = sign_auto_accept_proof(&key, &scanner, &owner, 7, expiry);
    let pubkey = key.public_key();
    assert!(verify_auto_accept_proof_with_pubkey(
        &pubkey, &proof, &scanner, &owner, 7
    ));

    // S -> n - S yields a second signature over the same message that a third party can
    // derive; the raw backend never accepted it.
    let mut twin = proof.clone();
    let s: [u8; 32] = twin[38..70].try_into().expect("32-byte S");
    let negated = secp256k1::SecretKey::from_secret_bytes(s)
        .expect("S is a valid scalar")
        .negate();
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

    let (k2, e2) = decode_auto_accept_key_blob(&blob).expect("decode");
    assert_eq!(k2.to_bytes(), key.to_bytes());
    assert_eq!(e2, 12345);

    assert!(decode_auto_accept_key_blob(&blob[..37]).is_err(), "short");
    let mut bad_type = blob.clone();
    bad_type[0] = 0x01;
    assert!(decode_auto_accept_key_blob(&bad_type).is_err(), "key type");
    let mut bad_size = blob.clone();
    bad_size[5] = 0x10;
    assert!(decode_auto_accept_key_blob(&bad_size).is_err(), "key size");
}

#[test]
fn uri_round_trip_and_rejects_malformed() {
    let key = SecretKey::from_bytes(&[0x09u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 999);
    let uri = encode_dashpay_contact_uri("bobspizza", &blob);
    assert!(uri.starts_with("dash:?du=bobspizza&dapk="));

    let (u, b) = parse_dashpay_contact_uri(&uri).expect("parse");
    assert_eq!(u, "bobspizza");
    assert_eq!(b, blob);

    // Merchant variant: a leading address + extra params, du/dapk still parse.
    let merchant = format!(
        "dash:Xabc123?amount=0.1&du=bobspizza&dapk={}",
        bs58::encode(&blob).into_string()
    );
    let (u2, b2) = parse_dashpay_contact_uri(&merchant).expect("parse merchant");
    assert_eq!(u2, "bobspizza");
    assert_eq!(b2, blob);

    assert!(
        parse_dashpay_contact_uri("http:?du=x&dapk=y").is_err(),
        "scheme"
    );
    assert!(
        parse_dashpay_contact_uri("dash:?dapk=abc").is_err(),
        "no du"
    );
    assert!(parse_dashpay_contact_uri("dash:?du=x").is_err(), "no dapk");
    // '0','O','I','l' are not in the base58 alphabet → decode fails.
    assert!(
        parse_dashpay_contact_uri("dash:?du=x&dapk=0OIl").is_err(),
        "bad b58"
    );
}

#[test]
fn parse_contact_uri_caps_oversized_dapk_before_decoding() {
    // A hostile QR / deep link with a huge base58 `dapk` must be rejected
    // up front rather than base58-decoded into a large allocation. A valid
    // blob encodes to ~52 chars; this is far over the 128-char cap.
    let huge = "z".repeat(5000);
    let uri = format!("dash:?du=alice&dapk={huge}");
    let err = parse_dashpay_contact_uri(&uri).expect_err("oversized dapk must be rejected");
    assert!(
        err.to_string().contains("too long"),
        "expected a length-cap rejection, got: {err}"
    );

    // The cap must not reject a normal-length (valid) dapk.
    let key = SecretKey::from_bytes(&[0x09u8; 32]).unwrap();
    let blob = encode_auto_accept_key_blob(&key, 1);
    let uri = encode_dashpay_contact_uri("alice", &blob);
    assert!(
        parse_dashpay_contact_uri(&uri).is_ok(),
        "a valid-length dapk must still parse"
    );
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
