use super::*;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::SecurityLevel;
use std::collections::BTreeMap;

fn key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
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

fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut map = BTreeMap::new();
    for k in keys {
        map.insert(k.id(), k);
    }
    Identity::V0(IdentityV0 {
        id: Identifier::from([0xBB; 32]),
        public_keys: map,
        balance: 0,
        revision: 0,
    })
}

/// Mobile-shaped recipient: AUTHENTICATION + ENCRYPTION keys, NO
/// DECRYPTION key. Selection must fall back to the ENCRYPTION key (id 2)
/// rather than erroring "no decryption key".
#[test]
fn falls_back_to_encryption_key_when_recipient_has_no_decryption_key() {
    let recipient = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient)
        .expect("must select the ENCRYPTION key for a mobile-shaped recipient");
    assert_eq!(idx, 2, "should reference the recipient's ENCRYPTION key");
}

/// Newest cohort / our convention: a DECRYPTION key is present and
/// preferred over any ENCRYPTION key.
#[test]
fn prefers_decryption_key_when_present() {
    let recipient = identity_with_keys(vec![
        key(4, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        key(5, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient).expect("decryption key present");
    assert_eq!(idx, 5, "must prefer DECRYPTION over ENCRYPTION");
}

/// Neither DECRYPTION nor ENCRYPTION (only AUTHENTICATION): error. No
/// AUTHENTICATION fallback — reusing signing keys for ECDH is poor key
/// separation and no live population needs it.
#[test]
fn errors_when_recipient_has_neither_encryption_nor_decryption() {
    let recipient = identity_with_keys(vec![key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::AUTHENTICATION,
    )]);

    let err = select_recipient_key_index(&recipient).unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::InvalidIdentityData(_)),
        "expected InvalidIdentityData, got {err:?}"
    );
}

/// A DECRYPTION key of the wrong key TYPE is not selectable; selection
/// falls through to a valid ECDSA ENCRYPTION key.
#[test]
fn skips_non_ecdsa_decryption_key_and_uses_ecdsa_encryption() {
    let recipient = identity_with_keys(vec![
        key(0, KeyType::BLS12_381, Purpose::DECRYPTION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx =
        select_recipient_key_index(&recipient).expect("ECDSA encryption key must be selectable");
    assert_eq!(idx, 1);
}

fn disabled_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
        disabled_at: Some(1_700_000_000_000),
    })
}

/// **#6 — a disabled (revoked) recipient key must not be selected.** The
/// chosen key receives the contact's DIP-15 compact xpub encrypted via
/// ECDH; picking a revoked key would hand that payment xpub to whoever
/// holds the compromised private half. A disabled DECRYPTION key must be
/// skipped in favour of an enabled ENCRYPTION key.
#[test]
fn skips_disabled_decryption_key_and_falls_back_to_enabled_encryption() {
    let recipient = identity_with_keys(vec![
        disabled_key(0, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient)
        .expect("must skip the disabled DECRYPTION key and use the enabled ENCRYPTION key");
    assert_eq!(idx, 1, "the disabled key (id 0) must not be selected");
}

/// When the ONLY candidate is disabled, selection errors rather than
/// silently encrypting to a revoked key.
#[test]
fn errors_when_only_candidate_key_is_disabled() {
    let recipient = identity_with_keys(vec![disabled_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);

    let err = select_recipient_key_index(&recipient).unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::InvalidIdentityData(_)),
        "a sole disabled key must error, got {err:?}"
    );
}

/// **Own-key selector: a disabled first ENCRYPTION key is skipped in
/// favour of the enabled replacement.** After a disable-and-replace key
/// rotation the lowest-id ENCRYPTION key is disabled; selecting it
/// would hard-fail the pre-send validator on every new outgoing contact
/// request ("Sender key N is disabled") even though an enabled
/// replacement exists — while the contactInfo path (which already
/// filtered disabled keys) would use the replacement, splitting the two
/// surfaces' notion of the ECDH root. Was red against the send path's
/// unfiltered inline selection.
#[test]
fn own_key_selector_skips_disabled_first_encryption_key() {
    let identity = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let selected = select_own_encryption_key(&identity)
        .expect("must skip the disabled key and select the enabled replacement");
    assert_eq!(
        selected.id(),
        2,
        "the disabled lowest-id ENCRYPTION key (id 1) must not be the ECDH root"
    );
}

/// Own-key selector: enabled-only, so an identity whose ONLY
/// ENCRYPTION key is disabled errors instead of deriving ECDH from a
/// revoked key.
#[test]
fn own_key_selector_errors_when_only_encryption_key_is_disabled() {
    let identity = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let err = select_own_encryption_key(&identity).unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::InvalidIdentityData(_)),
        "a sole disabled ENCRYPTION key must error, got {err:?}"
    );
}
