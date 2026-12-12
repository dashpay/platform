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

/// Mobile-cohort shape: sender references an ENCRYPTION key, recipient
/// (our key) is ALSO an ENCRYPTION key (mobile identities have no
/// DECRYPTION key). This must pass. The companion AUTHENTICATION test
/// below pins the recipient-purpose gate: without that gate an
/// AUTHENTICATION recipient key is silently accepted (it "passes" for
/// the wrong reason).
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

/// Legacy Android/dashj shape: the inbound request references OUR
/// AUTHENTICATION or TRANSFER key. Both must validate.
///
/// This is the regression guard for the mainnet bug where 27 of a
/// wallet's 29 contacts — every one established before the iOS client
/// existed — were permanently unpayable. The deferred account build kept
/// failing `key-purpose mismatch`, so `send_payment` found no
/// `DashpayExternalAccount` and the user saw "call
/// register_external_contact_account first" forever. The documents are
/// immutable: no user action could have fixed it.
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

/// The whole legacy pair — AUTHENTICATION sender against AUTHENTICATION
/// recipient — is the exact shape 15 of the logged mainnet failures took.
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

/// A key id the identity does not have **yet** must not be permanent.
///
/// Identities gain keys — that is what the DashPay enablement flow does,
/// and dashwallet-ios#981 exists to notice it happening on another device.
/// A `contactRequest` clears consensus without consensus checking anything
/// about the keys it names, and it can never be re-minted, so recording
/// "we have no key 5 today" as a permanent verdict ends a relationship over
/// a gap that may close on its own — and only the CONTACT can clear the
/// flag, so the user cannot appeal it.
#[test]
fn an_absent_key_is_not_a_permanent_fault() {
    let sender = make_identity(vec![make_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);
    let recipient = make_identity(vec![]);

    let result = validate_contact_request(&sender, 0, &recipient, 0);
    assert!(!result.is_valid, "an absent key still fails validation");
    assert!(
        !result.is_permanent(),
        "but it must be retryable: the identity can gain the key later"
    );
}

/// A key type that cannot do ECDH is permanent — a key's type is fixed for
/// its lifetime, so no future state makes this request usable.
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
    assert!(
        result.is_permanent(),
        "a BLS key can never do secp256k1 ECDH, so this one may break the channel"
    );
}

/// The node-operational purposes are the ones still refused for a
/// recipient key — and they must stay a non-permanent purpose mismatch, so
/// a future evidence-driven widening can still pick those contacts up
/// instead of finding them broken.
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

/// Sender ENCRYPTION + recipient DECRYPTION (our existing convention,
/// the newest 2026 cohort) still validates and is not a purpose mismatch.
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

/// A sender purpose outside the accepted set stays a purpose mismatch —
/// the classification flag must be set so the sweep/accept paths skip
/// rather than permanently break the channel. TRANSFER stands in for
/// AUTHENTICATION here: the latter is now an accepted legacy shape, but
/// no observed document puts TRANSFER on the sender side.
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
    assert!(
        result.purpose_mismatch,
        "a sender purpose mismatch must be flagged so the channel is not permanently broken"
    );
}

/// A NON-purpose failure (wrong key type) must NOT set `purpose_mismatch`
/// — it stays a hard/permanent failure that breaks the channel.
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
    assert!(
        !result.purpose_mismatch,
        "a key-TYPE failure is permanent, not a purpose mismatch"
    );
}

/// **#5 — a purpose mismatch that co-occurs with a hard error must NOT be
/// downgraded to a skip.** `add_purpose_error` flags `purpose_mismatch`
/// even when a genuinely-permanent hard error (disabled / missing /
/// wrong-type key) is also present; reading the bare flag to decide
/// skip-vs-break would mask that permanent fault into a retry-forever
/// loop. `is_purpose_only()` is the correct gate.
#[test]
fn purpose_mismatch_with_hard_error_is_not_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
    v.add_error("sender key is disabled".into());

    assert!(!v.is_valid);
    assert!(v.purpose_mismatch, "the purpose flag is still raised");
    assert!(
        !v.is_purpose_only(),
        "a purpose mismatch alongside a hard error is NOT purpose-only — must stay permanent"
    );
}

/// A lone purpose mismatch IS purpose-only → skippable.
#[test]
fn lone_purpose_mismatch_is_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
    assert!(v.is_purpose_only());
}

/// A lone hard error is never purpose-only.
#[test]
fn lone_hard_error_is_not_purpose_only() {
    let mut v = ContactRequestValidation::new();
    v.add_error("sender key is disabled".into());
    assert!(!v.is_purpose_only());
}

/// `merge` must carry the `hard_error` flag so a hard fault in a merged
/// sub-result can't be lost (which would re-open the masking bug).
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
    let sk = SecretKey::from_secret_bytes(scalar).expect("in-range scalar");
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

/// An expected length that is neither 33 nor 20 must fail closed — never
/// silently bind (guards a caller passing a 32-byte scalar or a 65-byte
/// uncompressed key by mistake).
#[test]
fn malformed_expected_length_fails_closed() {
    let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 32]));
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 65]));
    assert!(!pubkey_binds_expected_key_data(&pubkey, &[]));
}

/// The pubkey-only binding decision is byte-for-byte identical to
/// `IdentityPublicKey::validate_private_key_bytes` (which decides from the
/// secret scalar) for both ECDSA representations — the guarantee that the
/// FFI sign-time binding cannot drift from the discovery-time ownership
/// decision. Mirrors `discovery.rs::pubkey_verify_matches_scalar_verify_*`.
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
        assert!(pubkey_decision, "the correct key must bind");
    }
}
