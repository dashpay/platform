use super::super::signing_key::tests::{available, KeyFilter};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::KeyID;
use dpp::platform_value::BinaryData;
use std::collections::BTreeMap;

const CONTRACT: [u8; 32] = [0xDA; 32];
const OTHER_CONTRACT: [u8; 32] = [0x0E; 32];
const DOCUMENT_TYPE: &str = "profile";

fn key(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    bound_key(id, security_level, None)
}

fn bound_key(
    id: KeyID,
    security_level: SecurityLevel,
    contract_bounds: Option<ContractBounds>,
) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        contract_bounds,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(vec![id as u8; 33]),
        disabled_at: None,
    })
}

fn identity(keys: Vec<IdentityPublicKey>) -> Identity {
    IdentityV0 {
        id: Identifier::from([1; 32]),
        public_keys: keys
            .into_iter()
            .map(|key| (key.id(), key))
            .collect::<BTreeMap<_, _>>(),
        balance: 0,
        revision: 0,
    }
    .into()
}

fn pick(identity: &Identity) -> Option<&IdentityPublicKey> {
    usable_authentication_key(
        identity,
        &KeyFilter(|_| true),
        Identifier::from(CONTRACT),
        DOCUMENT_TYPE,
        &LEVELS,
        &TYPES,
    )
    .unwrap()
}

const LEVELS: [SecurityLevel; 2] = [SecurityLevel::HIGH, SecurityLevel::CRITICAL];
const TYPES: [KeyType; 1] = [KeyType::ECDSA_SECP256K1];

#[test]
fn prefers_a_key_without_limits_over_an_earlier_limited_one() {
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH),
    ]);
    let chosen = pick(&identity).expect("a key");
    assert_eq!(chosen.id(), 2);
}

#[test]
fn falls_back_to_a_limited_key_that_has_not_expired() {
    let far_future = now_ms() + 1_000_000;
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::CRITICAL).with_limits(None, Some(1)),
        key(2, SecurityLevel::CRITICAL).with_limits(Some(1_000), Some(far_future)),
    ]);
    let chosen = pick(&identity).expect("a key");
    assert_eq!(chosen.id(), 2, "the expired key 1 is skipped");
}

#[test]
fn answers_none_when_every_candidate_is_disabled_or_expired() {
    let mut disabled = key(1, SecurityLevel::HIGH);
    {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        disabled.set_disabled_at(5);
    }
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        disabled,
        key(2, SecurityLevel::CRITICAL).with_limits(None, Some(1)),
    ]);
    assert!(pick(&identity).is_none());
}

#[test]
fn prefers_an_unbound_limited_key_over_an_unlimited_key_bound_to_another_contract() {
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(OTHER_CONTRACT),
            }),
        ),
    ]);
    let chosen = pick(&identity).expect("a key");
    assert_eq!(
        chosen.id(),
        1,
        "the key bound to another contract cannot authorize this write"
    );
}

#[test]
fn accepts_a_key_bound_to_this_contract_or_this_document_type() {
    let whole_contract = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    );
    assert_eq!(
        pick(&identity(vec![whole_contract])).map(|k| k.id()),
        Some(1)
    );

    let this_document_type = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContractDocumentType {
            id: Identifier::from(CONTRACT),
            document_type_name: DOCUMENT_TYPE.to_string(),
        }),
    );
    assert_eq!(
        pick(&identity(vec![this_document_type])).map(|k| k.id()),
        Some(1)
    );
}

#[test]
fn skips_a_key_bound_to_another_document_type_or_to_a_contract_group() {
    let other_document_type = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContractDocumentType {
            id: Identifier::from(CONTRACT),
            document_type_name: "contactInfo".to_string(),
        }),
    );
    assert!(pick(&identity(vec![other_document_type])).is_none());

    let group = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::ContractGroup {
            id: Identifier::from(CONTRACT),
        }),
    );
    assert!(
        pick(&identity(vec![group])).is_none(),
        "group membership is state the wallet does not hold"
    );
}

fn pick_with_signer(identity: &Identity, ids: &[KeyID]) -> Result<Option<KeyID>, dash_sdk::Error> {
    usable_authentication_key(
        identity,
        &available(ids),
        Identifier::from(CONTRACT),
        DOCUMENT_TYPE,
        &LEVELS,
        &TYPES,
    )
    .map(|key| key.map(|k| k.id()))
}

fn bound_elsewhere(id: KeyID) -> IdentityPublicKey {
    bound_key(
        id,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(OTHER_CONTRACT),
        }),
    )
}

#[test]
fn falls_back_past_an_unavailable_unlimited_key_to_an_available_limited_one() {
    let subject = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        bound_elsewhere(2),
        key(3, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    ]);
    assert_eq!(
        pick_with_signer(&subject, &[2, 3]).unwrap(),
        Some(3),
        "unavailable key 1 is skipped, and key 2 is not usable here even though \
         the signer holds it"
    );
}

#[test]
fn errs_naming_the_eligible_key_when_only_ineligible_keys_are_available() {
    let subject = identity(vec![
        bound_elsewhere(1),
        key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        key(3, SecurityLevel::CRITICAL).with_limits(None, Some(1)),
    ]);
    let err = pick_with_signer(&subject, &[1, 3]).unwrap_err().to_string();
    assert!(
        err.contains(SIGNER_KEY_UNAVAILABLE_PREFIX),
        "must surface as signer-unavailable: {err}"
    );
    assert!(
        err.contains("Signing key 2 "),
        "only key 2 is eligible, so it is the one reported: {err}"
    );
}

#[test]
fn answers_none_rather_than_err_when_no_key_is_eligible_at_all() {
    let subject = identity(vec![
        key(0, SecurityLevel::MASTER),
        bound_elsewhere(1),
        key(2, SecurityLevel::HIGH).with_limits(None, Some(1)),
    ]);
    assert_eq!(
        pick_with_signer(&subject, &[]).unwrap(),
        None,
        "unavailable but ineligible keys must not turn `None` into a signer error"
    );
}

/// A tombstone consumes the owner's `domain`: a key bound to either type alone can not
/// sign it, whichever comes first, and a later key covering both is chosen
#[test]
fn requires_a_key_covering_every_document_type_of_the_transition() {
    for bound_to in ["domain", "tombstone"] {
        let identity = identity(vec![
            bound_key(
                1,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContractDocumentType {
                    id: Identifier::from(CONTRACT),
                    document_type_name: bound_to.to_string(),
                }),
            ),
            key(2, SecurityLevel::HIGH),
        ]);
        let chosen = usable_authentication_key_for_types(
            &identity,
            &KeyFilter(|_| true),
            Identifier::from(CONTRACT),
            &["tombstone", "domain"],
            &LEVELS,
            &TYPES,
        )
        .unwrap()
        .map(|key| key.id());
        assert_eq!(chosen, Some(2), "first key bound to {bound_to}");
    }
}
