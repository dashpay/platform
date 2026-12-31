use super::*;
use crate::test_support::prelude::*;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

fn make_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![0x02; 33]),
        disabled_at: None,
    })
}

fn make_identity(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut key_map = BTreeMap::new();
    for k in keys {
        key_map.insert(k.id(), k);
    }
    fixtures::identity(Identifier::from([0xAA; 32]), key_map)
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

/// A request is not sent with a disabled key on either side, and one received before the key was
/// disabled is still opened.
#[test]
fn should_refuse_a_disabled_key_only_when_sending() {
    let enabled = |purpose| make_key(0, KeyType::ECDSA_SECP256K1, purpose);
    let disabled = |purpose| {
        let mut key = enabled(purpose);
        key.set_disabled_at(12345);
        key
    };
    let (sending, receiving) = (Purpose::ENCRYPTION, Purpose::DECRYPTION);
    for (sender_key, recipient_key, side) in [
        (disabled(sending), enabled(receiving), "Sender"),
        (enabled(sending), disabled(receiving), "Recipient"),
    ] {
        let sender = make_identity(vec![sender_key]);
        let recipient = make_identity(vec![recipient_key]);

        let to_send = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!to_send.is_valid);
        assert_eq!(
            to_send.errors,
            vec![format!("{side} key 0 is disabled (at timestamp 12345)")]
        );

        let received = validate_received_contact_request(&sender, 0, &recipient, 0);
        assert!(received.is_valid, "{side}: {:?}", received.errors);
    }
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
