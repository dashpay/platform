//! Choosing an authentication key to sign a document with, now that a key may carry limits
//! or contract bounds.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;

use super::signing_key::first_available;
use crate::util::now_ms;

/// The key types the wallet signs an identity's state transition with when it picks the key
/// itself: both ECDSA forms and the post-quantum signature types Platform checks, so an
/// identity whose keys are post-quantum (every identity created from protocol version 16) can
/// sign. The order is the one [`usable_authentication_key_preferring_types`] takes them in,
/// smallest signature first: ECDSA (65 bytes), ML_DSA_65 (3,309), ML_DSA_65_HASH256 (5,261, the
/// public key with it), SLH_DSA_SHA2_128S (7,856, and slow to make). No key of a post-quantum
/// type exists before protocol version 16. Listing a type does not make a signer sign it: a key
/// the host's signer cannot sign with is passed over through `can_sign_with`.
pub(crate) const SIGNING_KEY_TYPES: [KeyType; 5] = [
    KeyType::ECDSA_SECP256K1,
    KeyType::ECDSA_HASH160,
    KeyType::ML_DSA_65,
    KeyType::ML_DSA_65_HASH256,
    KeyType::SLH_DSA_SHA2_128S,
];

/// The first AUTHENTICATION key of `identity` at one of `security_levels`, of one of
/// `key_types`, that can sign a `document_type_name` document of `contract_id` now
/// AND that `signer` reports it can sign with.
///
/// A key bound to another contract, or to another document type of this contract, cannot
/// authorize the write and is skipped. A key without limits is preferred: a key with a budget
/// or an expiry is an application key, taken only when no unlimited key qualifies. A disabled
/// key is skipped, and so is a key whose expiry has passed the wall clock (the block time
/// trails it by seconds at most). What is left of a budget is not known offline; a spent key
/// is refused by Platform.
///
/// `Ok(None)` means no key is eligible at all; `Err` means at least one eligible key exists
/// but the signer cannot reach any of them.
pub(crate) fn usable_authentication_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contract_id: Identifier,
    document_type_name: &str,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_authentication_key_for_types(
        identity,
        signer,
        contract_id,
        &[document_type_name],
        security_levels,
        key_types,
    )
}

/// [`usable_authentication_key`] for a transition that acts on documents of several types of
/// `contract_id`, such as a create that consumes another type's document: the key's contract
/// bounds must cover every one of `document_type_names`.
pub(crate) fn usable_authentication_key_for_types<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contract_id: Identifier,
    document_type_names: &[&str],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let now = now_ms();
    let qualifies = |key: &IdentityPublicKey| {
        key_types.contains(&key.key_type())
            && eligible(key, contract_id, document_type_names, security_levels, now)
    };
    let keys = identity.public_keys();
    let unlimited = keys
        .values()
        .filter(|key| qualifies(key) && !key.has_limits());
    let limited = keys
        .values()
        .filter(|key| qualifies(key) && key.has_limits());
    first_available(unlimited.chain(limited), signer)
}

/// [`usable_authentication_key_for_types`] with `key_types` read as a preference order inside
/// each tier: among keys without limits, every key of the first type (in key-id order) comes
/// before any key of the next type, and the same again among limited keys, which all come
/// after the unlimited ones. An unlimited key of any listed type is therefore still taken
/// before a limited one, whose budget may be spent.
pub(crate) fn usable_authentication_key_preferring_types<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contract_id: Identifier,
    document_type_names: &[&str],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let now = now_ms();
    let keys = identity.public_keys();
    let candidates = [false, true].into_iter().flat_map(|limited| {
        key_types.iter().flat_map(move |key_type| {
            keys.values().filter(move |key| {
                key.key_type() == *key_type
                    && key.has_limits() == limited
                    && eligible(key, contract_id, document_type_names, security_levels, now)
            })
        })
    });
    first_available(candidates, signer)
}

/// Whether `key` may sign a document of every one of `document_type_names` of `contract_id`
/// at one of `security_levels` at time `now`, leaving its key type aside.
fn eligible(
    key: &IdentityPublicKey,
    contract_id: Identifier,
    document_type_names: &[&str],
    security_levels: &[SecurityLevel],
    now: u64,
) -> bool {
    key.purpose() == Purpose::AUTHENTICATION
        && security_levels.contains(&key.security_level())
        && document_type_names
            .iter()
            .all(|name| bounds_cover(key.contract_bounds(), contract_id, name))
        && !key.is_disabled()
        && !key.is_expired_at(now)
}

/// Whether a key carrying `bounds` may sign a `document_type_name` document of `contract_id`.
///
/// A contract group bound is answered by group membership, state the wallet does not hold,
/// so a group-bound key is never chosen here. Callers use an unbound key or one
/// bound to the target contract or document type.
fn bounds_cover(
    bounds: Option<&ContractBounds>,
    contract_id: Identifier,
    document_type_name: &str,
) -> bool {
    match bounds {
        None => true,
        Some(ContractBounds::SingleContract { id }) => *id == contract_id,
        Some(ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: bound_document_type_name,
        }) => *id == contract_id && bound_document_type_name == document_type_name,
        Some(ContractBounds::ContractGroup { .. }) => false,
    }
}

#[cfg(test)]
mod tests {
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

    fn pick_with_signer(
        identity: &Identity,
        ids: &[KeyID],
    ) -> Result<Option<KeyID>, dash_sdk::Error> {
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

    fn key_of_type(id: KeyID, key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(vec![id as u8; key_type.default_size()]),
            disabled_at: None,
        })
    }

    fn pick_of(identity: &Identity, signer: &impl Signer<IdentityPublicKey>) -> Option<KeyID> {
        usable_authentication_key(
            identity,
            signer,
            Identifier::from(CONTRACT),
            DOCUMENT_TYPE,
            &LEVELS,
            &SIGNING_KEY_TYPES,
        )
        .unwrap()
        .map(|key| key.id())
    }

    /// An identity whose keys are all post-quantum, as every identity created from protocol
    /// version 16 is, signs with one of them.
    #[test]
    fn should_take_a_post_quantum_key_of_an_identity_without_an_ecdsa_key() {
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65_HASH256,
            KeyType::SLH_DSA_SHA2_128S,
        ] {
            let identity = identity(vec![key_of_type(1, key_type)]);
            assert_eq!(
                pick_of(&identity, &KeyFilter(|_| true)),
                Some(1),
                "{key_type}"
            );
        }
    }

    /// A post-quantum key the signer cannot sign with is passed over for one it can, and an
    /// ML-KEM key, which signs nothing, is never taken.
    #[test]
    fn should_pass_over_a_key_the_signer_cannot_sign_with_or_that_signs_nothing() {
        let identity = identity(vec![
            key_of_type(1, KeyType::ML_KEM_768),
            key_of_type(2, KeyType::ML_DSA_65),
            key_of_type(3, KeyType::ECDSA_SECP256K1),
        ]);
        let ecdsa_only =
            KeyFilter(|key: &IdentityPublicKey| key.key_type() == KeyType::ECDSA_SECP256K1);
        assert_eq!(pick_of(&identity, &ecdsa_only), Some(3));
        assert_eq!(pick_of(&identity, &KeyFilter(|_| true)), Some(2));
    }

    /// Where the types are taken in order, the smallest signature comes first: ECDSA, then
    /// ML_DSA_65, then its hashed form, then SLH_DSA_SHA2_128S.
    #[test]
    fn should_prefer_the_smallest_signature_when_the_types_are_taken_in_order() {
        let pick_preferring = |keys: Vec<IdentityPublicKey>| {
            usable_authentication_key_preferring_types(
                &identity(keys),
                &KeyFilter(|_| true),
                Identifier::from(CONTRACT),
                &[DOCUMENT_TYPE],
                &LEVELS,
                &SIGNING_KEY_TYPES,
            )
            .unwrap()
            .map(|key| key.key_type())
        };
        assert_eq!(
            pick_preferring(vec![
                key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
                key_of_type(2, KeyType::ML_DSA_65),
                key_of_type(3, KeyType::ECDSA_SECP256K1),
            ]),
            Some(KeyType::ECDSA_SECP256K1)
        );
        assert_eq!(
            pick_preferring(vec![
                key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
                key_of_type(2, KeyType::ML_DSA_65_HASH256),
                key_of_type(3, KeyType::ML_DSA_65),
            ]),
            Some(KeyType::ML_DSA_65)
        );
        assert_eq!(
            pick_preferring(vec![
                key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
                key_of_type(2, KeyType::ML_DSA_65_HASH256),
            ]),
            Some(KeyType::ML_DSA_65_HASH256)
        );
    }

    /// The wallet picks only key types Platform checks a signature of.
    #[test]
    fn should_list_only_key_types_a_private_key_signs_for() {
        for key_type in SIGNING_KEY_TYPES {
            assert!(key_type.signs_with_private_key(), "{key_type}");
        }
    }
}
