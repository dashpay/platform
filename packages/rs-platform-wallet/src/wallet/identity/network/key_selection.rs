//! Choosing an authentication key to sign with, now that a key may carry limits or contract
//! bounds, and may be of a post-quantum type.

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dpp::data_contract::TokenContractPosition;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::contract_bounds::{
    BatchedTransitionBoundsCheck, ContractBounds,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;

use super::signing_key::first_available;
use crate::util::now_ms;

/// The key types the wallet signs an identity's state transition with when it picks the key
/// itself: dpp's `KeyType::PRIVATE_KEY_SIGNING_TYPES`, both ECDSA forms and the post-quantum
/// signature types Platform checks, so an identity whose keys are post-quantum (every identity
/// created from protocol version 16) can sign. Every selector here takes them in that order
/// inside each limits tier, smallest signature first, so an identity that holds an eligible
/// ECDSA key keeps signing with it. No key of a post-quantum type exists before protocol
/// version 16. Listing a type does not make a signer sign it: a key the host's signer cannot
/// sign with is passed over through `can_sign_with`.
pub(crate) const SIGNING_KEY_TYPES: [KeyType; 6] = KeyType::PRIVATE_KEY_SIGNING_TYPES;

/// The first AUTHENTICATION key of `identity` at one of `security_levels`, of one of
/// `key_types`, that can sign a `document_type_name` document of `contract_id` now
/// AND that `signer` reports it can sign with.
///
/// A key bound to another contract, or to another document type of this contract, cannot
/// authorize the write and is skipped. A key without limits is preferred: a key with a budget
/// or an expiry is an application key, taken only when no unlimited key qualifies. Inside each
/// of the two tiers the keys are taken by type in the order of `key_types`, then by key id. A
/// disabled key is skipped, and so is a key whose expiry has passed the wall clock (the block
/// time trails it by seconds at most). What is left of a budget is not known offline; a spent
/// key is refused by Platform.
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
/// `contract_id`, such as a create that consumes another type's document, or a DPNS name
/// registration, whose preorder and domain are signed by one key: the key's contract bounds
/// must cover every one of `document_type_names`.
pub(crate) fn usable_authentication_key_for_types<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contract_id: Identifier,
    document_type_names: &[&str],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    first_signable_key(identity, signer, key_types, |key| {
        key.purpose() == Purpose::AUTHENTICATION
            && security_levels.contains(&key.security_level())
            && document_type_names
                .iter()
                .all(|name| bounds_cover(key.contract_bounds(), contract_id, name))
    })
}

/// The first AUTHENTICATION key of `identity` at one of `security_levels` and of one of
/// `key_types` that carries no contract bounds and that `signer` can sign with, for a
/// transition no bound key may sign: a data contract create or update, or an identity update.
/// Taken in the order of [`usable_authentication_key`]: a key with a budget or an expiry only
/// after every key without one. From protocol version 15 Platform refuses a key with limits on
/// a data contract transition, unpaid; protocol version 14 accepts one, so it is not passed
/// over here.
pub(crate) fn unbound_authentication_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    first_signable_key(identity, signer, key_types, |key| {
        key.purpose() == Purpose::AUTHENTICATION
            && security_levels.contains(&key.security_level())
            && key.contract_bounds().is_none()
    })
}

/// Choosing the key for an operation on the token at `token_contract_position` of
/// `token_contract_id`, among the AUTHENTICATION keys of `identity` at one of
/// `security_levels` and of one of `key_types`, goes in two steps:
///
/// 1. [`token_key_authorized_outright`]: a key without contract bounds, or one whose bounds DPP
///    allows for that token outright (`ContractBounds::check_token_operation`, the rule
///    consensus applies to a token transition);
/// 2. only when no such key can sign, [`token_key_bound_to_a_covering_group`]: a key bound to a
///    contract group that holds the token or its whole contract, by the token contract's group
///    memberships read from Platform and the rule consensus applies
///    (`ContractGroupMembershipsForContract::group_covers`). [`token_key_after_group_fallback`]
///    gives the answer of both steps.
///
/// A key bound to another contract, to a document type, or to a group not holding the token is
/// never taken. Inside each step, keys are taken in the order of [`usable_authentication_key`],
/// and the signer is asked about each key once.
pub(crate) fn token_key_authorized_outright<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    token_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    first_signable_key(identity, signer, key_types, |key| {
        token_authentication_key_at_level(key, security_levels)
            && matches!(
                token_bounds_check(key, token_contract_id, token_contract_position),
                None | Some(BatchedTransitionBoundsCheck::Allowed)
            )
    })
}

/// Step 2 of choosing a token key ([`token_key_authorized_outright`]): the first key bound to
/// a contract group that `memberships` (the token contract's, read from Platform) records as
/// holding the token or its whole contract, that `signer` can sign with. Asks the signer only
/// about such keys.
pub(crate) fn token_key_bound_to_a_covering_group<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    token_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    memberships: &ContractGroupMembershipsForContract,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    first_signable_key(identity, signer, key_types, |key| {
        token_authentication_key_at_level(key, security_levels)
            && matches!(
                token_bounds_check(key, token_contract_id, token_contract_position),
                Some(BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    contract_group_id,
                    member,
                    ..
                }) if memberships.group_covers(&contract_group_id, &member)
            )
    })
}

/// The answer for a token key when step 1 (`outright`) found no key the signer can sign with
/// and step 2 (`group_bound`) ran: step 2's key; else, when only group-bound keys are eligible
/// and the signer can sign with none of them, step 2's signer-unavailable error; else step 1's
/// answer (no eligible key at all, or the signer-unavailable error for its keys).
pub(crate) fn token_key_after_group_fallback<'a>(
    outright: Result<Option<&'a IdentityPublicKey>, dash_sdk::Error>,
    group_bound: Result<Option<&'a IdentityPublicKey>, dash_sdk::Error>,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    match (outright, group_bound) {
        (_, Ok(Some(key))) => Ok(Some(key)),
        (Ok(None), Err(error)) => Err(error),
        (outright, _) => outright,
    }
}

/// Whether `key` is an AUTHENTICATION key at one of `security_levels`.
fn token_authentication_key_at_level(
    key: &IdentityPublicKey,
    security_levels: &[SecurityLevel],
) -> bool {
    key.purpose() == Purpose::AUTHENTICATION && security_levels.contains(&key.security_level())
}

/// What signing an operation on the token with `key` needs, by its contract bounds; `None` for
/// a key without bounds.
fn token_bounds_check(
    key: &IdentityPublicKey,
    token_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Option<BatchedTransitionBoundsCheck> {
    key.contract_bounds()
        .map(|bounds| bounds.check_token_operation(token_contract_id, token_contract_position))
}

/// Whether `identity` has an enabled, unexpired AUTHENTICATION key at one of `security_levels`
/// and of one of `key_types` bound to a contract group: the only case in which choosing a key
/// for a token operation needs the token's group memberships from Platform.
pub(crate) fn has_group_bound_authentication_key(
    identity: &Identity,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> bool {
    let now = now_ms();
    identity.public_keys().values().any(|key| {
        key.purpose() == Purpose::AUTHENTICATION
            && security_levels.contains(&key.security_level())
            && key_types.contains(&key.key_type())
            && !key.is_disabled()
            && !key.is_expired_at(now)
            && matches!(
                key.contract_bounds(),
                Some(ContractBounds::ContractGroup { .. })
            )
    })
}

/// The first key of `identity` that `eligible` admits and `signer` can sign with, in the
/// wallet's order: every key without limits before any key with limits, inside each tier by
/// type in the order of `key_types`, then by key id. A key of a type outside `key_types`, a
/// disabled key and one whose expiry has passed the wall clock are never taken.
fn first_signable_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    key_types: &[KeyType],
    eligible: impl Fn(&IdentityPublicKey) -> bool,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let now = now_ms();
    let keys = identity.public_keys();
    let eligible = &eligible;
    let candidates = [false, true].into_iter().flat_map(|limited| {
        key_types.iter().flat_map(move |key_type| {
            keys.values().filter(move |key| {
                key.key_type() == *key_type
                    && key.has_limits() == limited
                    && !key.is_disabled()
                    && !key.is_expired_at(now)
                    && eligible(key)
            })
        })
    });
    first_available(candidates, signer)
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

    fn identity_of_keys(keys: Vec<IdentityPublicKey>) -> Identity {
        identity(keys)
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
            KeyType::ML_DSA_44,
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

    /// A key the signer cannot sign with is passed over for one it can, whatever its type, and
    /// an ML-KEM key, which signs nothing, is never taken.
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
        let post_quantum_only =
            KeyFilter(|key: &IdentityPublicKey| key.key_type() != KeyType::ECDSA_SECP256K1);
        assert_eq!(pick_of(&identity, &post_quantum_only), Some(2));
    }

    /// Where the types are taken in order, the smallest signature comes first: ECDSA, then
    /// ML_DSA_44, then ML_DSA_65, then its hashed form, then SLH_DSA_SHA2_128S.
    #[test]
    fn should_prefer_the_smallest_signature_when_the_types_are_taken_in_order() {
        let pick_preferring = |keys: Vec<IdentityPublicKey>| {
            usable_authentication_key_for_types(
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
        // An ML_DSA_44 signature is 2,420 bytes against the 3,309 of ML_DSA_65, so an identity
        // that holds an eligible key of each signs with the ML_DSA_44 one, and with its ECDSA
        // key before either.
        assert_eq!(
            pick_preferring(vec![
                key_of_type(1, KeyType::ML_DSA_65),
                key_of_type(2, KeyType::ML_DSA_65_HASH256),
                key_of_type(3, KeyType::ML_DSA_44),
            ]),
            Some(KeyType::ML_DSA_44)
        );
        assert_eq!(
            pick_preferring(vec![
                key_of_type(1, KeyType::ML_DSA_44),
                key_of_type(2, KeyType::ECDSA_SECP256K1),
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

    /// Every selector prefers the smallest signature: a lower-id SLH_DSA_SHA2_128S key does
    /// not shadow an eligible ECDSA key, whose signature is 65 bytes against 7,856.
    #[test]
    fn should_take_an_eligible_ecdsa_key_over_a_lower_id_post_quantum_key() {
        let identity = identity(vec![
            key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
            key_of_type(2, KeyType::ECDSA_HASH160),
            key_of_type(3, KeyType::ECDSA_SECP256K1),
        ]);
        assert_eq!(pick_of(&identity, &KeyFilter(|_| true)), Some(3));
        let unbound = unbound_authentication_key(
            &identity,
            &KeyFilter(|_| true),
            &LEVELS,
            &SIGNING_KEY_TYPES,
        )
        .unwrap()
        .map(|key| key.id());
        assert_eq!(unbound, Some(3));
    }

    /// A data contract or identity update takes no bound key, and a key with limits only after
    /// every key without one: a lower-id bound key or limited key does not shadow a later
    /// unbound unlimited key, a disabled or expired key is never taken, and an unexpired
    /// limited key is taken when no unlimited key qualifies (protocol version 14 accepts one).
    #[test]
    fn should_take_an_unbound_key_and_a_limited_one_only_after_every_unlimited_key() {
        let far_future = now_ms() + 1_000_000;
        let mut disabled = key_of_type(5, KeyType::ML_DSA_65);
        {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
            disabled.set_disabled_at(5);
        }
        let pick_unbound = |identity: &Identity| {
            unbound_authentication_key(identity, &KeyFilter(|_| true), &LEVELS, &SIGNING_KEY_TYPES)
                .unwrap()
                .map(|key| key.id())
        };
        let with_unlimited = identity(vec![
            bound_key(
                1,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContract {
                    id: Identifier::from(CONTRACT),
                }),
            ),
            key_of_type(2, KeyType::ML_DSA_65).with_limits(None, Some(far_future)),
            key_of_type(3, KeyType::ML_DSA_65).with_limits(None, Some(1)),
            key_of_type(4, KeyType::SLH_DSA_SHA2_128S),
            disabled,
        ]);
        assert_eq!(pick_unbound(&with_unlimited), Some(4));
        let only_limited = identity_of_keys(vec![
            key_of_type(2, KeyType::ML_DSA_65).with_limits(None, Some(far_future)),
            key_of_type(3, KeyType::ML_DSA_65).with_limits(None, Some(1)),
        ]);
        assert_eq!(
            pick_unbound(&only_limited),
            Some(2),
            "the expired key 3 is skipped"
        );
    }

    /// A token transition takes a key bound to the token's own contract, as Platform
    /// authorizes, before a group-bound key, which it takes only when no other key qualifies,
    /// and never a key bound to another contract or to a document type (never a token
    /// operation).
    #[test]
    fn should_take_a_key_bound_to_the_tokens_own_contract_before_a_group_bound_one() {
        let bound = |id: KeyID, bounds: ContractBounds| {
            bound_key(id, SecurityLevel::CRITICAL, Some(bounds))
        };
        let identity = identity(vec![
            bound(
                1,
                ContractBounds::SingleContract {
                    id: Identifier::from(OTHER_CONTRACT),
                },
            ),
            bound(
                2,
                ContractBounds::SingleContractDocumentType {
                    id: Identifier::from(CONTRACT),
                    document_type_name: DOCUMENT_TYPE.to_string(),
                },
            ),
            bound(
                3,
                ContractBounds::ContractGroup {
                    id: Identifier::from([0x77; 32]),
                },
            ),
            bound(
                4,
                ContractBounds::SingleContract {
                    id: Identifier::from(CONTRACT),
                },
            ),
        ]);
        let group_a = Identifier::from([0x77; 32]);
        let group_b = Identifier::from([0x78; 32]);
        // The memberships of a contract whose token 0 belongs to `group`.
        let token_held_by = |group: Identifier| ContractGroupMembershipsForContract {
            tokens: BTreeMap::from([(0, [group].into())]),
            ..Default::default()
        };
        // The two steps as the wallet takes them: the second only when the first found no
        // signable key and memberships were read.
        let pick_token_key =
            |identity: &Identity, memberships: Option<&ContractGroupMembershipsForContract>| {
                let signer = KeyFilter(|_| true);
                let levels = [SecurityLevel::CRITICAL];
                let contract = Identifier::from(CONTRACT);
                let outright = token_key_authorized_outright(
                    identity,
                    &signer,
                    contract,
                    0,
                    &levels,
                    &SIGNING_KEY_TYPES,
                );
                match (outright, memberships) {
                    (Ok(Some(key)), _) => Ok(Some(key)),
                    (outright, Some(memberships)) => token_key_after_group_fallback(
                        outright,
                        token_key_bound_to_a_covering_group(
                            identity,
                            &signer,
                            contract,
                            0,
                            memberships,
                            &levels,
                            &SIGNING_KEY_TYPES,
                        ),
                    ),
                    (outright, None) => outright,
                }
                .unwrap()
                .map(|key| key.id())
            };
        let holding_a = token_held_by(group_a);
        // The key bound to the token's contract comes before the group-bound key 3.
        assert_eq!(pick_token_key(&identity, Some(&holding_a)), Some(4));
        // Without it, the group-bound key is taken when its group holds the token, and only
        // then; without the memberships it is not taken at all. The keys bound to another
        // contract or to a document type never are.
        let without_contract_key = identity_of_keys(
            identity
                .public_keys()
                .values()
                .filter(|key| key.id() != 4)
                .cloned()
                .collect(),
        );
        assert_eq!(
            pick_token_key(&without_contract_key, Some(&holding_a)),
            Some(3)
        );
        assert_eq!(
            pick_token_key(&without_contract_key, Some(&token_held_by(group_b))),
            None
        );
        assert_eq!(pick_token_key(&without_contract_key, None), None);
        // Two group-bound keys: the one whose group holds the token is taken, whatever the
        // order of the keys.
        let other_group_key = bound(5, ContractBounds::ContractGroup { id: group_b });
        let two_groups = identity_of_keys(
            without_contract_key
                .public_keys()
                .values()
                .cloned()
                .chain([other_group_key])
                .collect(),
        );
        assert_eq!(
            pick_token_key(&two_groups, Some(&token_held_by(group_b))),
            Some(5)
        );
        assert_eq!(pick_token_key(&two_groups, Some(&holding_a)), Some(3));
        // An unbound key comes before a group-bound key as well, whatever their ids.
        let mut unbound = key_of_type(9, KeyType::ECDSA_SECP256K1);
        {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
            unbound.set_security_level(SecurityLevel::CRITICAL);
        }
        let with_unbound = identity_of_keys(
            without_contract_key
                .public_keys()
                .values()
                .cloned()
                .chain([unbound])
                .collect(),
        );
        assert_eq!(pick_token_key(&with_unbound, Some(&holding_a)), Some(9));
        assert!(has_group_bound_authentication_key(
            &without_contract_key,
            &[SecurityLevel::CRITICAL],
            &SIGNING_KEY_TYPES
        ));
    }

    /// A DPNS registration signs the preorder and the domain with one key: a lower-id
    /// post-quantum key bound to the preorder alone is passed over for a key covering both.
    #[test]
    fn should_take_a_key_covering_the_preorder_and_the_domain_for_a_name_registration() {
        let bound_to_preorder = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from(CONTRACT),
                document_type_name: "preorder".to_string(),
            }),
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![1; 33]),
            disabled_at: None,
        });
        let identity = identity(vec![bound_to_preorder, key_of_type(2, KeyType::ML_DSA_65)]);
        let chosen = usable_authentication_key_for_types(
            &identity,
            &KeyFilter(|_| true),
            Identifier::from(CONTRACT),
            &["preorder", "domain"],
            &LEVELS,
            &SIGNING_KEY_TYPES,
        )
        .unwrap()
        .map(|key| key.id());
        assert_eq!(chosen, Some(2));
    }

    /// The wallet picks only key types Platform checks a signature of.
    #[test]
    fn should_list_only_key_types_a_private_key_signs_for() {
        for key_type in SIGNING_KEY_TYPES {
            assert!(key_type.signs_with_private_key(), "{key_type}");
        }
    }
}
