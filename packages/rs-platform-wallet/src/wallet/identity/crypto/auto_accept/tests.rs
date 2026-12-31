use std::str::FromStr;

use super::*;
use crate::seed_for_mnemonic;
use crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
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
    assert_eq!(
        contact_code_kind(&code).unwrap(),
        ContactCodeKind::OlderRequest
    );
    let (username, read_key) = read_contact_code(&code).unwrap();
    assert_eq!(username, "bobspizza");
    assert!(
        matches!(read_key, ContactCodeKey::Older { secret_key, expiry: 999 } if secret_key == key)
    );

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

/// The code of the identity 32 x 0x44 from the private key 32 x 0x66, valid until 1798243200, as another
/// wallet writes it (`platform_encryption`'s check values, computed outside Rust).
fn key_exchange_code() -> (Vec<u8>, String) {
    let blob =
        hex::decode("806b2f0380201ab4dbbcc63e510a0dfb074cfd7f589e51eb8425d67c504c4555747a163617c7")
            .unwrap();
    let code = encode_dashpay_contact_uri("bobspizza", &blob);
    (blob, code)
}

#[test]
fn should_read_a_code_for_requests_through_a_key_exchange_as_one() {
    let (blob, code) = key_exchange_code();
    assert_eq!(contact_code_username(&code).unwrap(), "bobspizza");
    assert_eq!(
        contact_code_kind(&code).unwrap(),
        ContactCodeKind::KeyExchangeRequest
    );
    let (_, key) = read_contact_code(&code).unwrap();
    let ContactCodeKey::KeyExchange(key) = key else {
        panic!("a key of the other kind")
    };
    assert_eq!(key.expiry, 1_798_243_200);
    #[cfg(feature = "shielded")]
    assert_eq!(
        hex::encode(key.proof(
            &Identifier::from([0x22; 32]),
            &Identifier::from([0x44; 32]),
            0x0000_e3d9
        )),
        "806b2f038020af9323d33c03a737da73b1b99dc3071d9b79fd468b5282d9a3cda1bcb1127e59"
    );

    let mut size = blob.clone();
    size[5] = 0x40;
    let mut kind = blob.clone();
    kind[0] = 0x81;
    for refused in [&blob[..37], &[&blob[..], &[0]].concat(), &size, &kind] {
        let error = contact_code_kind(&encode_dashpay_contact_uri("bobspizza", refused));
        assert!(
            matches!(error, Err(PlatformWalletError::InvalidIdentityData(_))),
            "{refused:02x?}: {error:?}"
        );
    }
}

/// What a released wallet does with the `dapk` bytes of a code, up to where it reads its private
/// key: `decode_auto_accept_key_blob` of tag v5.1.3, the newest release, whose checks and their
/// order are the same in every release since v4.1.0.
fn released_wallet_reads(blob: &[u8]) -> Result<&[u8], &'static str> {
    if blob.len() != 38 {
        return Err("length");
    }
    if blob[0] != 0x00 {
        return Err("unsupported auto-accept key type (expected ECDSA)");
    }
    if blob[5] != 0x20 {
        return Err("auto-accept key size must be 32");
    }
    Ok(&blob[6..38])
}

/// A released wallet refuses a code for requests through a key exchange by its first byte, before
/// it takes the 32 bytes for a private key. It would sign with them otherwise, as they are a valid
/// one.
#[test]
fn should_be_refused_by_a_released_wallet_before_it_reads_a_private_key() {
    let (blob, _) = key_exchange_code();
    assert!(SecretKey::from_bytes(&blob[6..].try_into().unwrap()).is_ok());
    for private_key in 1..=64u8 {
        for expiry in [0, 1_798_243_200, u32::MAX] {
            let code = AutoAcceptKey::derive(&[private_key; 32], &[0x44; 32]).to_code(expiry);
            assert_eq!(
                released_wallet_reads(&*code),
                Err("unsupported auto-accept key type (expected ECDSA)")
            );
        }
    }
    let key = SecretKey::from_bytes(&[7; 32]).unwrap();
    let older = encode_auto_accept_key_blob(&key, 999);
    assert_eq!(released_wallet_reads(&older), Ok(&[7u8; 32][..]));
}

/// The expiry of the check values, 1798243200.
const CHECK_EXPIRY: u32 = 0x6B2F_0380;

#[test]
fn should_give_the_key_of_a_new_code_a_path_below_that_of_the_older_code() {
    let path = |text: &str| DerivationPath::from_str(text).unwrap();
    for (network, older, new) in [
        (
            Network::Mainnet,
            "m/9'/5'/16'/1798243200'",
            "m/9'/5'/16'/1798243200'/0'",
        ),
        (
            Network::Testnet,
            "m/9'/1'/16'/1798243200'",
            "m/9'/1'/16'/1798243200'/0'",
        ),
    ] {
        let expiry = CHECK_EXPIRY;
        assert_eq!(
            auto_accept_derivation_path(network, expiry).unwrap(),
            path(older)
        );
        assert_eq!(
            contact_code_key_derivation_path(network, expiry).unwrap(),
            path(new)
        );
    }
    // No hardened index
    assert!(contact_code_key_derivation_path(Network::Testnet, 1 << 31).is_err());
}

/// The older code and the new one of one wallet, one identity and one second. What the older one holds,
/// its private key, does not give the key of the new one: a proof made with what it leads to does not
/// verify. The keys of the new codes are check values of this recovery phrase, computed outside Rust.
#[test]
fn should_not_give_the_key_of_a_new_code_away_with_the_older_code_of_the_same_second() {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    let (sender, owner) = ([0x22; 32], [0x44; 32]);
    for (network, key) in [
        (
            Network::Mainnet,
            "27a4d4692fb61d952baa92ccfee0d7ba0f29e5954fc2d6ab2a08d7015d88ad74",
        ),
        (
            Network::Testnet,
            "a7dc18b4354c963bd2ec45fb3a83b9ebb965812480b31c07a109f79b16f60414",
        ),
    ] {
        let options = WalletAccountCreationOptions::None;
        let wallet = Wallet::from_seed(Seed::new(*seed), network, options).unwrap();
        let older = derive_auto_accept_private_key(&wallet, network, CHECK_EXPIRY).unwrap();
        let older = encode_auto_accept_key_blob(&older, CHECK_EXPIRY);
        let path = contact_code_key_derivation_path(network, CHECK_EXPIRY).unwrap();
        let private_key = wallet.derive_extended_private_key(&path).unwrap();
        let new = AutoAcceptKey::derive(&private_key.private_key.to_bytes(), &owner)
            .to_code(CHECK_EXPIRY);

        let (given_away, expiry) = decode_auto_accept_key_blob(&older).unwrap();
        let led_to = AutoAcceptKey::derive(&given_away.to_bytes(), &owner);
        let (key_of_new, _) = AutoAcceptKey::from_code(&*new).unwrap();
        let verifies = |made_with: &AutoAcceptKey| {
            let proof = made_with.proof(expiry, &sender, &owner, 7);
            key_of_new.verifies(&proof, &sender, &owner, 7)
        };
        assert!(verifies(&key_of_new));
        assert!(!verifies(&led_to), "{network}");
        assert_eq!(hex::encode(&new[6..]), key, "{network}");
        assert_eq!(
            released_wallet_reads(&*new),
            Err("unsupported auto-accept key type (expected ECDSA)")
        );
    }
}
