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

fn disabled_key(id: u32, purpose: Purpose) -> IdentityPublicKey {
    let mut key = make_key(id, KeyType::ECDSA_SECP256K1, purpose);
    key.set_disabled_at(12345);
    key
}

/// DIP-11: disabled keys "can be used for signature verification". A
/// received request is immutable history that named a key valid when it
/// was sent; the sender disabling that key since must not lock us out of
/// the channel. It is a warning, never a failure.
#[test]
fn should_accept_a_received_request_naming_a_since_disabled_sender_key() {
    let sender = make_identity(vec![disabled_key(0, Purpose::ENCRYPTION)]);
    let recipient = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::DECRYPTION,
    )]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(result.is_valid, "errors: {:?}", result.errors);
    assert!(!result.is_permanent());
    assert!(result.warnings.iter().any(|w| w.contains("disabled")));

    let sender_half = validate_sender_key(&sender, 0);
    assert!(sender_half.is_valid, "errors: {:?}", sender_half.errors);
}

/// Our own key disabled after the request arrived: we still derive its
/// scalar, so the request stays usable.
#[test]
fn should_accept_a_received_request_naming_our_since_disabled_recipient_key() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![disabled_key(0, Purpose::DECRYPTION)]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(result.is_valid, "errors: {:?}", result.errors);
    assert!(result.warnings.iter().any(|w| w.contains("disabled")));

    let recipient_half = validate_recipient_key(&recipient, 0);
    assert!(
        recipient_half.is_valid,
        "errors: {:?}",
        recipient_half.errors
    );
    assert!(!recipient_half.is_permanent());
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

const ALL_PURPOSES: [Purpose; 7] = [
    Purpose::AUTHENTICATION,
    Purpose::ENCRYPTION,
    Purpose::DECRYPTION,
    Purpose::TRANSFER,
    Purpose::SYSTEM,
    Purpose::VOTING,
    Purpose::OWNER,
];

/// DIP-15 constrains the keys of a contact request by type only (ECDH
/// needs secp256k1), never by purpose, so a received request must not be
/// refused for the purpose of either key.
#[test]
fn should_accept_a_received_request_whatever_the_key_purposes() {
    for sender_purpose in ALL_PURPOSES {
        for recipient_purpose in ALL_PURPOSES {
            let sender = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, sender_purpose)]);
            let recipient = make_identity(vec![make_key(
                0,
                KeyType::ECDSA_SECP256K1,
                recipient_purpose,
            )]);

            let result = validate_contact_request(&sender, 0, &recipient, 0);
            assert!(
                result.is_valid,
                "{sender_purpose:?} sender / {recipient_purpose:?} recipient: {:?}",
                result.errors
            );
        }
    }
}

/// The type gate is the genuine one and stays: a key that cannot do
/// secp256k1 ECDH fails permanently, whatever its purpose.
#[test]
fn should_still_refuse_a_key_type_that_cannot_do_ecdh() {
    let enabled = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    for purpose in ALL_PURPOSES {
        let bls = make_identity(vec![make_key(0, KeyType::BLS12_381, purpose)]);
        for result in [
            validate_contact_request(&bls, 0, &enabled, 0),
            validate_contact_request(&enabled, 0, &bls, 0),
        ] {
            assert!(!result.is_valid, "{purpose:?}");
            assert!(result.is_permanent(), "{purpose:?}");
        }
    }
}

/// `merge` must carry the `hard_error` flag so a hard fault in a merged
/// sub-result can't be lost.
#[test]
fn should_propagate_a_hard_error_through_merge() {
    let mut a = ContactRequestValidation::new();
    a.add_absent_key_error("absent".into());
    let mut b = ContactRequestValidation::new();
    b.add_error("hard".into());
    a.merge(b);
    assert!(!a.is_valid);
    assert!(a.is_permanent());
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
}
