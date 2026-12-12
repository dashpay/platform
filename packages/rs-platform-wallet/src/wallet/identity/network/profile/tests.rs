use super::super::signing_key::tests::KeyFilter;
use super::*;
use std::collections::BTreeMap;

use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::version::PlatformVersion;

fn profile_key(key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKeyV0 {
    IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        key_type,
        data: vec![1; key_type.default_size()].into(),
        ..Default::default()
    }
}

fn identity_with_key(key: IdentityPublicKeyV0) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    identity.add_public_key(key.into());
    identity
}

const DASHPAY: [u8; 32] = [0xDA; 32];

fn pick(identity: &Identity) -> Option<&IdentityPublicKey> {
    profile_signing_key(identity, Identifier::from(DASHPAY), &KeyFilter(|_| true)).unwrap()
}

#[test]
fn should_reject_a_key_bound_to_another_contract() {
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;

    let mut elsewhere = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
    elsewhere.contract_bounds = Some(ContractBounds::SingleContract {
        id: Identifier::from([0x0E; 32]),
    });
    assert!(pick(&identity_with_key(elsewhere)).is_none());

    let mut dashpay = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
    dashpay.contract_bounds = Some(ContractBounds::SingleContractDocumentType {
        id: Identifier::from(DASHPAY),
        document_type_name: "profile".to_string(),
    });
    assert!(pick(&identity_with_key(dashpay)).is_some());
}

#[test]
fn should_select_high_and_critical_ecdsa_profile_keys() {
    for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
        for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
            let identity = identity_with_key(profile_key(key_type, level));
            assert!(pick(&identity).is_some(), "{key_type:?}/{level:?}");
        }
    }
}

#[test]
fn should_reject_ineligible_profile_keys() {
    let empty = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    assert!(pick(&empty).is_none());
    for key_type in [
        KeyType::BLS12_381,
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
    ] {
        assert!(pick(&identity_with_key(profile_key(
            key_type,
            SecurityLevel::HIGH
        )))
        .is_none());
    }
    for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
        for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
            assert!(pick(&identity_with_key(profile_key(key_type, level))).is_none());
        }
        let mut key = profile_key(key_type, SecurityLevel::HIGH);
        key.disabled_at = Some(1);
        assert!(pick(&identity_with_key(key)).is_none());
        let mut key = profile_key(key_type, SecurityLevel::CRITICAL);
        key.purpose = Purpose::TRANSFER;
        assert!(pick(&identity_with_key(key)).is_none());
    }
}

#[test]
fn should_select_high_hash160_from_reported_identity_layout() {
    let mut identity = identity_with_key(profile_key(KeyType::ECDSA_HASH160, SecurityLevel::HIGH));
    let mut master = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::MASTER);
    master.id = 0;
    identity.add_public_key(master.into());
    let mut transfer = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
    transfer.id = 2;
    transfer.purpose = Purpose::TRANSFER;
    identity.add_public_key(transfer.into());
    assert_eq!(pick(&identity), identity.public_keys().get(&1));
}

/// The parsed profile reflects every field of a full property map; the
/// `publicMessage` is both the bio and the public message, and an
/// `avatarHash` stored as the sized `Bytes32` round-trips.
#[test]
fn should_read_every_profile_field_from_properties() {
    let mut props = BTreeMap::new();
    props.insert("displayName".to_string(), Value::Text("Alice".into()));
    props.insert("publicMessage".to_string(), Value::Text("hello".into()));
    props.insert(
        "avatarUrl".to_string(),
        Value::Text("https://x/a.png".into()),
    );
    props.insert("avatarHash".to_string(), Value::Bytes32([7u8; 32]));
    props.insert(
        "avatarFingerprint".to_string(),
        Value::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]),
    );

    let prof = profile_from_properties(&props);
    assert_eq!(prof.display_name.as_deref(), Some("Alice"));
    assert_eq!(prof.public_message.as_deref(), Some("hello"));
    assert_eq!(prof.bio.as_deref(), Some("hello"));
    assert_eq!(prof.avatar_url.as_deref(), Some("https://x/a.png"));
    assert_eq!(prof.avatar_hash, Some([7u8; 32]));
    assert_eq!(prof.avatar_fingerprint, Some([1, 2, 3, 4, 5, 6, 7, 8]));
}

/// Every cached profile, own or contact, is sanitized the same way: a
/// non-https avatar URL is dropped while the other fields stay, and a
/// document with no populated field is not cached as a profile.
#[test]
fn should_cache_a_profile_without_an_untrusted_avatar_url() {
    let mut props = BTreeMap::new();
    props.insert("displayName".to_string(), Value::Text("Alice".into()));
    props.insert(
        "avatarUrl".to_string(),
        Value::Text("http://example.com/a.png".into()),
    );

    let cached = cacheable_profile(&props).expect("display name keeps it present");
    assert_eq!(cached.display_name.as_deref(), Some("Alice"));
    assert_eq!(cached.avatar_url, None);

    props.insert(
        "avatarUrl".to_string(),
        Value::Text("https://example.com/a.png".into()),
    );
    let cached = cacheable_profile(&props).unwrap();
    assert_eq!(
        cached.avatar_url.as_deref(),
        Some("https://example.com/a.png")
    );

    assert_eq!(cacheable_profile(&BTreeMap::new()), None);
}

// --- contact-profile sync helpers ---

/// Only bounded `https://` avatar URLs are cached — `http:`, scheme
/// tricks, oversized, and empty are rejected (SSRF / tracking-pixel).
#[test]
fn avatar_url_validation_allows_only_bounded_https() {
    assert!(is_valid_avatar_url("https://example.com/a.png"));
    assert!(!is_valid_avatar_url("http://example.com/a.png"));
    assert!(!is_valid_avatar_url("javascript:alert(1)"));
    assert!(!is_valid_avatar_url("file:///etc/passwd"));
    assert!(!is_valid_avatar_url(""));
    let too_long = format!("https://x/{}", "a".repeat(MAX_AVATAR_URL_LEN));
    assert!(!is_valid_avatar_url(&too_long));
}

/// A never-checked id is fetched; a recently-checked one is skipped; a
/// stale one (past the window) is re-fetched. Holds for both a present
/// and a confirmed-absent (negative-cache) entry.
#[test]
fn should_fetch_respects_refresh_window_for_present_and_absent() {
    let now = 10 * CONTACT_PROFILE_REFRESH_MS;
    assert!(should_fetch_profile(None, now), "never-checked => fetch");

    for profile in [Some(DashPayProfile::default()), None] {
        let recent = ContactProfileEntry {
            profile: profile.clone(),
            checked_at_ms: now - 1, // just checked
        };
        assert!(
            !should_fetch_profile(Some(&recent), now),
            "recently-checked => skip (negative cache for absent)"
        );
        let stale = ContactProfileEntry {
            profile,
            checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS,
        };
        assert!(
            should_fetch_profile(Some(&stale), now),
            "past the window => re-fetch / re-check"
        );
    }
}

/// Full-replace + persist-on-change: a new id changes; the same profile
/// again does not (only the timestamp bumps); a different profile and a
/// present→absent transition both change. Removed fields disappear.
#[test]
fn apply_fetched_profile_full_replace_and_change_detection() {
    let mut cache: BTreeMap<Identifier, ContactProfileEntry> = BTreeMap::new();
    let id = Identifier::from([0xC1; 32]);
    let with_avatar = DashPayProfile {
        display_name: Some("Bob".into()),
        avatar_url: Some("https://x/b.png".into()),
        ..Default::default()
    };

    // First write changes; checked_at recorded.
    assert!(apply_fetched_profile(
        &mut cache,
        id,
        Some(with_avatar.clone()),
        100
    ));
    assert_eq!(cache[&id].checked_at_ms, 100);

    // Identical profile again: no change, but the timestamp advances.
    assert!(!apply_fetched_profile(
        &mut cache,
        id,
        Some(with_avatar),
        200
    ));
    assert_eq!(cache[&id].checked_at_ms, 200);

    // Contact removed their avatar: full-replace drops it (a merge would
    // have kept it) — this is a change.
    let no_avatar = DashPayProfile {
        display_name: Some("Bob".into()),
        avatar_url: None,
        ..Default::default()
    };
    assert!(apply_fetched_profile(&mut cache, id, Some(no_avatar), 300));
    assert_eq!(cache[&id].profile.as_ref().unwrap().avatar_url, None);

    // Present -> confirmed-absent is a change and caches the negative.
    assert!(apply_fetched_profile(&mut cache, id, None, 400));
    assert!(cache[&id].profile.is_none());
}
