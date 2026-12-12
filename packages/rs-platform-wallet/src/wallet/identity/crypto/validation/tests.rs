use super::*;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use std::collections::BTreeMap;

fn make_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
        disabled_at: None,
    })
}

fn make_identity(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut key_map = BTreeMap::new();
    for k in keys {
        key_map.insert(k.id(), k);
    }
    Identity::V0(IdentityV0 {
        id: Identifier::from([0xAA; 32]),
        public_keys: key_map,
        balance: 0,
        revision: 0,
    })
}

#[test]
fn test_valid_request() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(result.is_valid, "errors: {:?}", result.errors);
    assert!(result.errors.is_empty());
}

#[test]
fn test_sender_key_missing() {
    let sender = make_identity(vec![]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.errors.iter().any(|e| e.contains("not found")));
}

#[test]
fn test_sender_wrong_key_type() {
    let sender = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.errors.iter().any(|e| e.contains("ECDSA_SECP256K1")));
}

#[test]
fn test_sender_wrong_purpose() {
    // VOTING, not AUTHENTICATION: the legacy dashj cohort pairs an
    // AUTHENTICATION sender key with an AUTHENTICATION recipient key and
    // is accepted on receive, so AUTHENTICATION does not exercise
    // the sender-side rejection this test is about.
    let sender = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, Purpose::VOTING)]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.errors.iter().any(|e| e.contains("ENCRYPTION")));
}

#[test]
fn test_recipient_key_missing() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![]);

    let result = validate_contact_request(&sender, 0, &recipient, 5);
    assert!(!result.is_valid);
    assert!(result
        .errors
        .iter()
        .any(|e| e.contains("Recipient key index 5")));
}

#[test]
fn test_recipient_incompatible_key_type() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::DECRYPTION)]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result
        .errors
        .iter()
        .any(|e| e.contains("not compatible with ECDH")));
}

#[test]
fn test_disabled_sender_key() {
    let mut key = make_key(0, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION);
    key.set_disabled_at(12345);
    let sender = make_identity(vec![key]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.errors.iter().any(|e| e.contains("disabled")));
}

#[test]
fn test_merge() {
    let mut a = ContactRequestValidation::new();
    a.add_warning("warn1".to_string());

    let mut b = ContactRequestValidation::new();
    b.add_error("err1".to_string());

    a.merge(b);
    assert!(!a.is_valid);
    assert_eq!(a.errors.len(), 1);
    assert_eq!(a.warnings.len(), 1);
}

// -----------------------------------------------------------------------
// Key-purpose alignment. The verified testnet reality
// (368 on-chain docs): the dominant mobile cohort
// references an UNBOUND ENCRYPTION key for BOTH senderKeyIndex and
// recipientKeyIndex (mobile identities carry no DECRYPTION key); the
// newest cohort uses bound ENCRYPTION(sender)/DECRYPTION(recipient).
// Consensus enforces neither purpose nor boundedness, and mainnet adds a
// third, legacy Android/dashj cohort referencing AUTHENTICATION/TRANSFER
// keys. So the validator accepts ENCRYPTION-or-AUTHENTICATION for the
// sender and everything but the node-operational purposes for the
// recipient, while keeping the
// ECDSA type gate and the disabled-key check — those are the checks that
// actually protect the ECDH.
// -----------------------------------------------------------------------

#[test]
fn mobile_cohort_recipient_encryption_key_is_accepted() {
    let sender = make_identity(vec![make_key(
        2,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![make_key(
        2,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);

    let result = validate_contact_request(&sender, 2, &recipient, 2);
    assert!(
        result.is_valid,
        "mobile-cohort ENC/ENC request must validate, errors: {:?}",
        result.errors
    );
    assert!(!result.purpose_mismatch);
}

#[test]
fn legacy_dashj_recipient_key_purposes_are_accepted() {
    for purpose in [Purpose::AUTHENTICATION, Purpose::TRANSFER] {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, purpose)]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(
            result.is_valid,
            "a {purpose:?} recipient key must be accepted from an immutable on-chain \
             document, errors: {:?}",
            result.errors
        );
        assert!(!result.purpose_mismatch);
    }
}

#[test]
fn legacy_dashj_authentication_pair_is_accepted() {
    let sender = make_identity(vec![make_key(
        1,
        KeyType::ECDSA_SECP256K1,
        Purpose::AUTHENTICATION,
    )]);
    let recipient = make_identity(vec![make_key(
        1,
        KeyType::ECDSA_SECP256K1,
        Purpose::AUTHENTICATION,
    )]);

    let result = validate_contact_request(&sender, 1, &recipient, 1);
    assert!(result.is_valid, "errors: {:?}", result.errors);
    assert!(!result.purpose_mismatch);
}

/// and dashwallet-ios#981 exists to notice it happening on another device.
#[test]
fn an_absent_key_is_not_a_permanent_fault() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(!result.is_permanent());
}

#[test]
fn a_non_ecdh_key_type_is_a_permanent_fault() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.is_permanent());
}

#[test]
fn recipient_node_operational_key_is_rejected_as_purpose_mismatch() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    for purpose in [Purpose::SYSTEM, Purpose::VOTING, Purpose::OWNER] {
        let recipient = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, purpose)]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(
            !result.is_valid,
            "a {purpose:?} recipient key must be rejected"
        );
        assert!(
            result.purpose_mismatch && !result.hard_error,
            "{purpose:?} must be a PURPOSE mismatch (non-permanent skip), not a hard failure"
        );
    }
}

#[test]
fn bound_convention_enc_dec_still_validates() {
    let sender = make_identity(vec![make_key(
        4,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![make_key(
        5,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 4, &recipient, 5);
    assert!(result.is_valid, "errors: {:?}", result.errors);
    assert!(!result.purpose_mismatch);
}

#[test]
fn unaccepted_sender_purpose_is_a_purpose_mismatch() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::TRANSFER,
    )]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(result.purpose_mismatch);
}

#[test]
fn wrong_key_type_is_not_a_purpose_mismatch() {
    let sender = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid);
    assert!(!result.purpose_mismatch);
}

#[test]
fn purpose_mismatch_with_hard_error_is_not_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
    v.add_error("sender key is disabled".into());

    assert!(!v.is_valid);
    assert!(v.purpose_mismatch);
    assert!(!v.is_purpose_only());
}

#[test]
fn lone_purpose_mismatch_is_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
    assert!(v.is_purpose_only());
}

#[test]
fn lone_hard_error_is_not_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_error("sender key is disabled".into());
    assert!(!v.is_purpose_only());
}

#[test]
fn merge_propagates_hard_error() {
    let mut a = ContactRequestValidation::new();
    a.add_purpose_error("purpose".into());
    let mut b = ContactRequestValidation::new();
    b.add_error("hard".into());
    a.merge(b);
    assert!(a.purpose_mismatch);
    assert!(a.hard_error);
    assert!(!a.is_purpose_only());
}

// -----------------------------------------------------------------------
// Pubkey-binding policy (`pubkey_binds_expected_key_data`). The 33/20 split
// is the sign-time / verify-time binding shared by the FFI resolver path;
// these pin that it matches AND fails closed on the wrong bytes, and that
// it is byte-for-byte identical to `validate_private_key_bytes`.
// -----------------------------------------------------------------------

/// Derive the compressed secp256k1 pubkey (`[u8; 33]`) for a fixed
/// in-range scalar — the shape a breadcrumb re-derivation produces.
fn fixed_scalar_and_compressed_pubkey() -> ([u8; 32], [u8; 33]) {
    use dpp::secp256k1::{PublicKey, SecretKey};
    let mut scalar = [0u8; 32];
    scalar[31] = 7;
    let sk = SecretKey::from_secret_bytes(scalar).unwrap();
    let pubkey = PublicKey::from_secret_key(&sk).serialize();
    (scalar, pubkey)
}

#[test]
fn binds_matching_33_byte_pubkey() {
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    assert!(pubkey_binds_expected_key_data(&pubkey, &pubkey));
}

#[test]
fn rejects_wrong_33_byte_pubkey() {
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    // A syntactically valid compressed-pubkey prefix, wrong key.
    let wrong = [0x02u8; 33];
    assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
}

#[test]
fn binds_matching_20_byte_hash() {
    use dpp::util::hash::ripemd160_sha256;
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    let hash = ripemd160_sha256(&pubkey);
    assert!(pubkey_binds_expected_key_data(&pubkey, &hash));
}

#[test]
fn rejects_wrong_20_byte_hash() {
    use dpp::util::hash::ripemd160_sha256;
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    // ripemd160_sha256 of an unrelated pubkey — valid-shaped, wrong hash.
    let wrong = ripemd160_sha256(&[0x03u8; 33]);
    assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
}

#[test]
fn malformed_expected_length_fails_closed() {
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 32]));
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 65]));
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[]));
}

#[test]
fn binding_matches_validate_private_key_bytes_for_both_ecdsa_types() {
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::util::hash::ripemd160_sha256;

    let network = dashcore::Network::Testnet;
    let (scalar, pubkey) = fixed_scalar_and_compressed_pubkey();

    // ECDSA_SECP256K1: on-chain data = the 33-byte compressed pubkey.
    let secp_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(pubkey.to_vec()),
        disabled_at: None,
    });
    // ECDSA_HASH160: on-chain data = ripemd160_sha256 of the pubkey.
    let hash160_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_HASH160,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(ripemd160_sha256(&pubkey).to_vec()),
        disabled_at: None,
    });

    for key in [&secp_key, &hash160_key] {
        let expected = key.data().as_slice();
        let scalar_decision = key
            .validate_private_key_bytes(&scalar, network)
            .unwrap_or(false);
        let pubkey_decision = pubkey_binds_expected_key_data(&pubkey, expected);
        assert_eq!(
            scalar_decision,
            pubkey_decision,
            "pubkey-binding diverged from validate_private_key_bytes for {:?}",
            key.key_type()
        );
        assert!(pubkey_decision);
    }
}
