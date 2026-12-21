use super::super::signing_key::tests::{available, KeyFilter};
use super::super::signing_requirement::SigningRequirement;
use super::*;
use crate::wallet::identity::network::new_identity_keys;
use crate::{error::SIGNER_KEY_UNAVAILABLE_PREFIX, test_support::prelude::*, util::now_ms};
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::{
    data_contract::accessors::v0::DataContractV0Getters,
    identity::{
        identity_public_key::{
            accessors::v0::IdentityPublicKeySettersV0, contract_bounds::ContractBounds,
        },
        KeyID,
    },
};
use std::collections::VecDeque;

thread_local! {
    pub(super) static SCRIPTED_CLOCK: std::cell::RefCell<VecDeque<Option<u64>>> =
        Default::default();
}

/// The clock readings a test scripted for its thread; dropped, even by an unwinding
/// test, it puts back the readings it replaced.
pub(crate) struct ScriptedClock(VecDeque<Option<u64>>);

impl ScriptedClock {
    pub(crate) fn install(readings: impl IntoIterator<Item = Option<u64>>) -> Self {
        Self(SCRIPTED_CLOCK.with(|clock| clock.replace(readings.into_iter().collect())))
    }

    pub(crate) fn remaining(&self) -> usize {
        SCRIPTED_CLOCK.with(|clock| clock.borrow().len())
    }
}

impl Drop for ScriptedClock {
    fn drop(&mut self) {
        let replaced = std::mem::take(&mut self.0);
        SCRIPTED_CLOCK.with(|clock| *clock.borrow_mut() = replaced);
    }
}

#[test]
fn should_restore_the_replaced_clock_script_when_a_test_unwinds() {
    let outer = ScriptedClock::install([Some(1)]);
    let unwound = std::panic::catch_unwind(|| {
        let _inner = ScriptedClock::install([Some(2), Some(3)]);
        assert_eq!(wall_clock_ms(), Some(2));
        panic!("the test fails with a scripted reading left");
    });

    assert!(unwound.is_err());
    assert_eq!(wall_clock_ms(), Some(1));
    assert_eq!(outer.remaining(), 0);
}

const CONTRACT: [u8; 32] = [0xDA; 32];
const OTHER_CONTRACT: [u8; 32] = [0x0E; 32];
const DOCUMENT_TYPE: &str = "profile";

pub(crate) fn key(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
    bound_key(id, security_level, None)
}

pub(crate) fn bound_key(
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

/// An unbound key of `purpose`, `key_type` and `security_level`, with data of the type's
/// size.
pub(crate) fn typed_key(
    id: KeyID,
    purpose: Purpose,
    key_type: KeyType,
    security_level: SecurityLevel,
) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose,
        security_level,
        key_type,
        data: vec![1; key_type.default_size()].into(),
        ..Default::default()
    }
    .into()
}

pub(crate) fn identity(keys: Vec<IdentityPublicKey>) -> Identity {
    IdentityV0 {
        id: identifier(1),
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
        &StoppedKeyTypes::none(),
    )
    .unwrap()
}

const LEVELS: [SecurityLevel; 2] = [SecurityLevel::HIGH, SecurityLevel::CRITICAL];
const TYPES: [KeyType; 7] = WALLET_SIGNING_KEY_TYPES;

pub(crate) fn hash160(mut key: IdentityPublicKey) -> IdentityPublicKey {
    key.set_key_type(KeyType::ECDSA_HASH160);
    key.set_data(BinaryData::new(vec![key.id() as u8; 20]));
    key
}

#[test]
fn should_accept_every_automatically_selected_key() {
    for purpose in [Purpose::AUTHENTICATION, Purpose::TRANSFER] {
        for scope in [
            SigningScope::NonBatch,
            document_scope(),
            two_document_types(),
            SigningScope::Token {
                contract_id: Identifier::from(CONTRACT),
                position: 0,
            },
        ] {
            for levels in [
                vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH],
                vec![SecurityLevel::HIGH],
                vec![SecurityLevel::MASTER, SecurityLevel::MEDIUM],
            ] {
                for level in [
                    SecurityLevel::MASTER,
                    SecurityLevel::CRITICAL,
                    SecurityLevel::HIGH,
                    SecurityLevel::MEDIUM,
                ] {
                    let mut candidate = key(1, level);
                    candidate.set_purpose(purpose);
                    let identity = identity(vec![candidate]);
                    let signer = KeyFilter(|_| true);
                    if let Some(selected) = usable_signing_key(
                        &identity,
                        &signer,
                        purpose,
                        &levels,
                        &TYPES,
                        scope,
                        &StoppedKeyTypes::none(),
                    )
                    .unwrap()
                    {
                        check_signing_key(selected, &signer, &[purpose], &levels, &TYPES, scope)
                            .unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn should_filter_batch_transfer_signature_levels() {
    let mut high = key(1, SecurityLevel::HIGH);
    high.set_purpose(Purpose::TRANSFER);
    let mut critical = key(2, SecurityLevel::CRITICAL);
    critical.set_purpose(Purpose::TRANSFER);
    for (keys, expected) in [(vec![high.clone()], None), (vec![high, critical], Some(2))] {
        let identity = identity(keys);
        let selected = usable_signing_key(
            &identity,
            &KeyFilter(|_| true),
            Purpose::TRANSFER,
            &[SecurityLevel::CRITICAL, SecurityLevel::HIGH],
            &TYPES,
            SigningScope::Token {
                contract_id: Identifier::from(CONTRACT),
                position: 0,
            },
            &StoppedKeyTypes::none(),
        )
        .unwrap();
        assert_eq!(selected.map(|key| key.id()), expected);
    }
}

#[test]
fn prefers_a_key_without_limits_over_an_earlier_limited_one() {
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH),
    ]);
    let chosen = pick(&identity).unwrap();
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
    let chosen = pick(&identity).unwrap();
    assert_eq!(chosen.id(), 2);
}

#[test]
fn answers_none_when_every_candidate_is_disabled_or_expired() {
    let mut disabled = key(1, SecurityLevel::HIGH);
    disabled.set_disabled_at(5);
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
    let chosen = pick(&identity).unwrap();
    assert_eq!(chosen.id(), 1);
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
    assert!(pick(&identity(vec![group])).is_none());
}

fn pick_with_signer(identity: &Identity, ids: &[KeyID]) -> Result<Option<KeyID>, dash_sdk::Error> {
    usable_authentication_key(
        identity,
        &available(ids),
        Identifier::from(CONTRACT),
        DOCUMENT_TYPE,
        &LEVELS,
        &TYPES,
        &StoppedKeyTypes::none(),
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
    assert_eq!(pick_with_signer(&subject, &[2, 3]).unwrap(), Some(3));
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
    assert_eq!(pick_with_signer(&subject, &[]).unwrap(), None);
}

fn transfer_key(id: KeyID, contract_bounds: Option<ContractBounds>) -> IdentityPublicKey {
    let mut key = bound_key(id, SecurityLevel::CRITICAL, contract_bounds);
    key.set_purpose(Purpose::TRANSFER);
    key
}

fn pick_in(identity: &Identity, purpose: Purpose, scope: SigningScope<'_>) -> Option<KeyID> {
    usable_signing_key(
        identity,
        &KeyFilter(|_| true),
        purpose,
        &SecurityLevel::full_range(),
        &TYPES,
        scope,
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id())
}

fn two_document_types() -> SigningScope<'static> {
    SigningScope::DocumentTypes {
        contract_id: Identifier::from(CONTRACT),
        document_type_names: &[DOCUMENT_TYPE, "contactInfo"],
    }
}

#[test]
fn should_sign_with_the_weakest_level_the_requirement_accepts() {
    // DIP-11: a CRITICAL key asks for stronger authentication than a HIGH write needs
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::CRITICAL),
        key(2, SecurityLevel::HIGH),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(2));
}

#[test]
fn should_prefer_a_raw_public_key_over_a_hash160_key_of_a_weaker_level() {
    // DIP-11 keys hold the public key itself; older Dash Evo Tool identities hold HASH160
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        hash160(key(2, SecurityLevel::HIGH)),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(1));
}

#[test]
fn should_sign_with_a_hash160_key_when_the_identity_holds_no_other() {
    let identity = identity(vec![
        hash160(key(0, SecurityLevel::MASTER)),
        hash160(key(1, SecurityLevel::CRITICAL)),
        hash160(key(2, SecurityLevel::HIGH)),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(2));
}

#[test]
fn should_rank_an_unlimited_hash160_key_before_a_limited_raw_one() {
    let identity = identity(vec![
        key(1, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        hash160(key(2, SecurityLevel::HIGH)),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(2));
}

#[test]
fn should_take_the_lowest_key_id_among_keys_of_the_weakest_level() {
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        key(3, SecurityLevel::HIGH),
        key(2, SecurityLevel::HIGH),
        key(4, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(5, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(2));
}

#[test]
fn should_order_limited_keys_weakest_level_first_too() {
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(2));
}

#[test]
fn should_fall_back_to_a_stronger_key_the_signer_holds() {
    let subject = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        key(2, SecurityLevel::HIGH),
    ]);
    assert_eq!(pick_with_signer(&subject, &[1]).unwrap(), Some(1));
}

#[test]
fn should_rank_every_unlimited_key_before_any_limited_one_across_levels() {
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
    ]);
    assert_eq!(pick(&identity).map(|key| key.id()), Some(1));
}

#[test]
fn should_refuse_a_contract_bound_authentication_key_for_a_non_batch_transition() {
    let identity = identity(vec![
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            }),
        ),
        key(2, SecurityLevel::CRITICAL),
    ]);
    assert_eq!(
        pick_in(&identity, Purpose::AUTHENTICATION, SigningScope::NonBatch),
        Some(2)
    );
}

#[test]
fn should_not_apply_contract_bounds_to_keys_of_other_purposes() {
    let bounds = Some(ContractBounds::SingleContract {
        id: Identifier::from(OTHER_CONTRACT),
    });
    let identity = identity(vec![transfer_key(1, bounds)]);
    assert_eq!(
        pick_in(&identity, Purpose::TRANSFER, SigningScope::NonBatch),
        Some(1)
    );
    assert_eq!(
        pick_in(&identity, Purpose::TRANSFER, two_document_types()),
        Some(1)
    );
}

#[test]
fn should_cover_several_document_types_only_with_unbound_or_whole_contract_keys() {
    let identity = identity(vec![
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: Identifier::from(CONTRACT),
                document_type_name: DOCUMENT_TYPE.to_string(),
            }),
        ),
        bound_key(
            2,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            }),
        ),
    ]);
    assert_eq!(
        pick_in(&identity, Purpose::AUTHENTICATION, two_document_types()),
        Some(2)
    );
}

fn check(key: &IdentityPublicKey, scope: SigningScope<'_>) -> Result<(), dash_sdk::Error> {
    check_signing_key(
        key,
        &KeyFilter(|_| true),
        &[Purpose::AUTHENTICATION],
        &LEVELS,
        &TYPES,
        scope,
    )
}

fn document_scope() -> SigningScope<'static> {
    SigningScope::DocumentType {
        contract_id: Identifier::from(CONTRACT),
        document_type_name: DOCUMENT_TYPE,
    }
}

pub(crate) fn signature_refusal_of(error: &dash_sdk::Error) -> Option<&SignatureError> {
    match error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(error)) => match error.as_ref() {
            ConsensusError::SignatureError(error) => Some(error),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn refused_purposes(error: &dash_sdk::Error) -> Option<Vec<Purpose>> {
    match error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(error)) => match error.as_ref() {
            ConsensusError::SignatureError(
                SignatureError::InvalidSignaturePublicKeyPurposeError(error),
            ) => Some(error.allowed_key_purposes().clone()),
            _ => None,
        },
        _ => None,
    }
}

fn signature_error(result: Result<(), dash_sdk::Error>) -> SignatureError {
    match result {
        Err(dash_sdk::Error::Protocol(ProtocolError::ConsensusError(error))) => match *error {
            ConsensusError::SignatureError(error) => error,
            other => panic!("not a signature error: {other:?}"),
        },
        other => panic!("not a consensus error: {other:?}"),
    }
}

#[test]
fn should_check_batch_disabled_before_operation_level() {
    for scope in [
        document_scope(),
        SigningScope::Token {
            contract_id: Identifier::from(CONTRACT),
            position: 0,
        },
    ] {
        let levels = if matches!(scope, SigningScope::Token { .. }) {
            vec![SecurityLevel::CRITICAL]
        } else {
            vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH]
        };
        let check_candidate = |candidate: &IdentityPublicKey| {
            check_signing_key_eligibility(
                candidate,
                &[Purpose::AUTHENTICATION],
                &levels,
                &TYPES,
                scope,
            )
        };
        let mut master = key(1, SecurityLevel::MASTER);
        master.set_disabled_at(5);
        assert_eq!(
            signature_error(check_candidate(&master)),
            SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                InvalidSignaturePublicKeySecurityLevelError::new(
                    SecurityLevel::MASTER,
                    vec![
                        SecurityLevel::CRITICAL,
                        SecurityLevel::HIGH,
                        SecurityLevel::MEDIUM
                    ],
                ),
            ),
        );
        let mut candidate = key(1, SecurityLevel::MEDIUM);
        candidate.set_disabled_at(5);
        assert_eq!(
            signature_error(check_candidate(&candidate)),
            SignatureError::PublicKeyIsDisabledError(PublicKeyIsDisabledError::new(1)),
        );
        let candidate = key(1, SecurityLevel::MEDIUM);
        assert_eq!(
            signature_error(check_candidate(&candidate)),
            SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                InvalidSignaturePublicKeySecurityLevelError::new(
                    SecurityLevel::MEDIUM,
                    levels.clone()
                )
            ),
        );
    }
}

#[test]
fn should_accept_an_explicit_key_that_qualifies() {
    let far_future = now_ms() + 1_000_000;
    let limited = key(1, SecurityLevel::HIGH).with_limits(Some(1), Some(far_future));
    check(&limited, document_scope()).unwrap();
    let group_bound = bound_key(
        2,
        SecurityLevel::HIGH,
        Some(ContractBounds::ContractGroup {
            id: Identifier::from(OTHER_CONTRACT),
        }),
    );
    check(&group_bound, document_scope()).unwrap();
}

#[test]
fn should_refuse_an_explicit_key_with_the_error_platform_returns() {
    let mut wrong_purpose = key(1, SecurityLevel::HIGH);
    wrong_purpose.set_purpose(Purpose::TRANSFER);
    assert_eq!(
        check(&wrong_purpose, document_scope())
            .as_ref()
            .err()
            .and_then(refused_purposes),
        Some(vec![Purpose::AUTHENTICATION])
    );
    assert_matches!(
        check(&key(1, SecurityLevel::MASTER), document_scope())
            .as_ref()
            .err()
            .and_then(signature_refusal_of),
        Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
            _
        ))
    );
    let mut eddsa = key(1, SecurityLevel::HIGH);
    eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
    assert_matches!(
        check(&eddsa, document_scope())
            .as_ref()
            .err()
            .and_then(signature_refusal_of),
        Some(SignatureError::InvalidIdentityPublicKeyTypeError(_))
    );
    let mut disabled = key(1, SecurityLevel::HIGH);
    disabled.set_disabled_at(5);
    assert_matches!(
        check(&disabled, document_scope())
            .as_ref()
            .err()
            .and_then(signature_refusal_of),
        Some(SignatureError::PublicKeyIsDisabledError(_))
    );
    let expired = key(1, SecurityLevel::HIGH).with_limits(None, Some(1));
    assert_matches!(
        signature_error(check(&expired, document_scope())),
        SignatureError::PublicKeyExpiredError(error) if error.expires_at() == 1);
    assert_matches!(
        signature_error(check(&bound_elsewhere(1), document_scope())),
        SignatureError::ContractBoundedKeyOutOfBoundsError(_)
    );
    let bound_here = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    );
    assert_matches!(
        signature_error(check(&bound_here, SigningScope::NonBatch)),
        SignatureError::ContractBoundedKeyNonBatchError(_)
    );
}

fn contract_scope(platform_version: &PlatformVersion) -> SigningScope<'_> {
    SigningScope::ContractCreateOrUpdate { platform_version }
}

#[test]
fn should_refuse_explicit_limited_contract_keys_before_signing() {
    let scope = contract_scope(PlatformVersion::latest());
    for limited in [
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH).with_limits(None, Some(now_ms() + 1_000_000)),
    ] {
        assert_eq!(
            signature_error(check(&limited, scope)),
            SignatureError::PublicKeyWithLimitsCannotSignDataContractTransitionError(
                PublicKeyWithLimitsCannotSignDataContractTransitionError::new(limited.id())
            )
        );
    }
}

#[test]
fn should_report_contract_bounds_before_limits_as_drive_does() {
    let limited_bound = bound_key(
        1,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    )
    .with_limits(Some(1_000), None);
    assert_eq!(
        signature_error(check(
            &limited_bound,
            contract_scope(PlatformVersion::latest())
        )),
        SignatureError::ContractBoundedKeyNonBatchError(ContractBoundedKeyNonBatchError::new(
            limited_bound.id()
        ))
    );
}

#[test]
fn should_exclude_limited_contract_keys_from_automatic_selection() {
    let scope = contract_scope(PlatformVersion::latest());
    for limited in [
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH).with_limits(None, Some(now_ms() + 1_000_000)),
    ] {
        assert_eq!(
            pick_in(&identity(vec![limited]), Purpose::AUTHENTICATION, scope),
            None
        );
    }
}

#[test]
fn should_accept_unlimited_contract_keys_and_preserve_other_refusals() {
    let scope = contract_scope(PlatformVersion::latest());
    let unlimited = key(1, SecurityLevel::CRITICAL);
    check(&unlimited, scope).expect("an unlimited contract key qualifies");
    assert_eq!(
        pick_in(&identity(vec![unlimited]), Purpose::AUTHENTICATION, scope),
        Some(1)
    );
    let bound = bound_key(
        2,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    );
    assert!(matches!(
        signature_error(check(&bound, scope)),
        SignatureError::ContractBoundedKeyNonBatchError(_)
    ));
    assert_eq!(
        pick_in(&identity(vec![bound]), Purpose::AUTHENTICATION, scope),
        None
    );
    let mut disabled = key(3, SecurityLevel::CRITICAL).with_limits(Some(1_000), None);
    disabled.set_disabled_at(5);
    assert!(matches!(
        signature_error(check(&disabled, scope)),
        SignatureError::PublicKeyIsDisabledError(_)
    ));
}

#[test]
fn should_accept_limited_contract_keys_on_protocol_version_14() {
    let scope = contract_scope(PlatformVersion::get(14).unwrap());
    for limited in [
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH).with_limits(None, Some(now_ms() + 1_000_000)),
    ] {
        check(&limited, scope).expect("PV14 accepts limited contract keys");
        assert_eq!(
            pick_in(
                &identity(vec![limited.clone()]),
                Purpose::AUTHENTICATION,
                scope
            ),
            Some(limited.id())
        );
        check(&limited, SigningScope::NonBatch)
            .expect("other non-batch transitions still accept limited keys");
    }
}

#[test]
fn should_refuse_an_explicit_key_the_signer_cannot_use() {
    let err = check_signing_key(
        &key(1, SecurityLevel::HIGH),
        &available(&[]),
        &[Purpose::AUTHENTICATION],
        &LEVELS,
        &TYPES,
        document_scope(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains(SIGNER_KEY_UNAVAILABLE_PREFIX), "{err}");
}

#[test]
fn should_deny_a_bound_key_for_a_document_types_scope_naming_no_type() {
    let no_type = SigningScope::DocumentTypes {
        contract_id: Identifier::from(CONTRACT),
        document_type_names: &[],
    };
    let bound_here = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    );
    let group_bound = bound_key(
        2,
        SecurityLevel::HIGH,
        Some(ContractBounds::ContractGroup {
            id: Identifier::from(OTHER_CONTRACT),
        }),
    );
    for key in [bound_here, bound_elsewhere(3), group_bound] {
        assert_eq!(no_type.bounds_check(&key), SigningBoundsCheck::Denied);
    }
}

#[test]
fn should_report_the_bounds_verdict_for_each_scope() {
    use SigningBoundsCheck::{Allowed, Denied, RequiresContractGroupMemberships};
    let contract = Identifier::from(CONTRACT);
    let group_id = Identifier::from(OTHER_CONTRACT);
    let group_bound = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::ContractGroup { id: group_id }),
    );
    let bound_here = bound_key(
        2,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract { id: contract }),
    );
    assert_eq!(
        document_scope().bounds_check(&key(1, SecurityLevel::HIGH)),
        Allowed
    );
    assert_eq!(document_scope().bounds_check(&bound_here), Allowed);
    assert_eq!(document_scope().bounds_check(&bound_elsewhere(3)), Denied);
    assert_eq!(SigningScope::NonBatch.bounds_check(&bound_here), Denied);
    assert_eq!(
        SigningScope::NonBatch
            .bounds_check(&transfer_key(4, bound_here.contract_bounds().cloned())),
        Allowed
    );
    assert_matches!(
        document_scope().bounds_check(&group_bound),
        RequiresContractGroupMemberships { contract_group_id, .. } if contract_group_id == group_id);
    assert_matches!(
        two_document_types().bounds_check(&group_bound),
        RequiresContractGroupMemberships { contract_id, .. } if contract_id == contract);
}

#[test]
fn should_deny_a_non_batch_signature_exactly_when_dpp_says_the_key_cannot_sign_one() {
    let purposes: Vec<Purpose> = (0..=u8::MAX)
        .filter_map(|byte| Purpose::try_from(byte).ok())
        .collect();
    assert!(purposes.len() >= 7, "{purposes:?}");
    let contract_id = Identifier::from(CONTRACT);
    let bounds = [
        None,
        Some(ContractBounds::SingleContract { id: contract_id }),
        Some(ContractBounds::SingleContractDocumentType {
            id: contract_id,
            document_type_name: DOCUMENT_TYPE.to_string(),
        }),
        Some(ContractBounds::ContractGroup { id: contract_id }),
    ];
    for &purpose in &purposes {
        for contract_bounds in &bounds {
            let mut key = bound_key(1, SecurityLevel::HIGH, contract_bounds.clone());
            key.set_purpose(purpose);
            let expected = if key.can_sign_non_batch() {
                SigningBoundsCheck::Allowed
            } else {
                SigningBoundsCheck::Denied
            };
            assert_eq!(
                SigningScope::NonBatch.bounds_check(&key),
                expected,
                "{purpose:?} {contract_bounds:?}"
            );
        }
    }
}

#[test]
fn should_not_trust_an_expiry_without_a_valid_clock() {
    let far_future = now_ms() + 1_000_000;
    let expiring = key(1, SecurityLevel::HIGH).with_limits(None, Some(far_future));
    let pick_without_clock = |identity: &Identity| {
        usable_signing_key_at(
            identity,
            &KeyFilter(|_| true),
            Purpose::AUTHENTICATION,
            &LEVELS,
            &TYPES,
            document_scope(),
            &StoppedKeyTypes::none(),
            |bounds| *bounds == SigningBoundsCheck::Allowed,
            None,
        )
        .unwrap()
        .map(|key| key.id())
    };
    assert_eq!(pick_without_clock(&identity(vec![expiring.clone()])), None);
    let budget_only = key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None);
    assert_eq!(
        pick_without_clock(&identity(vec![expiring.clone(), budget_only])),
        Some(2)
    );
    let refusal = check_signing_key_at(
        &expiring,
        &KeyFilter(|_| true),
        &[Purpose::AUTHENTICATION],
        &LEVELS,
        &TYPES,
        document_scope(),
        None,
    );
    assert_matches!(refusal, Err(dash_sdk::Error::Config(_)));
}

#[test]
fn should_report_a_token_scope_as_the_token_consensus_checks() {
    use dpp::contract_group::ContractGroupMember;
    let contract_id = Identifier::from(CONTRACT);
    let token = SigningScope::Token {
        contract_id,
        position: 3,
    };
    let group_bound = bound_key(
        1,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::ContractGroup {
            id: Identifier::from(OTHER_CONTRACT),
        }),
    );
    assert_matches!(
            token.bounds_check(&group_bound),
            SigningBoundsCheck::RequiresContractGroupMemberships {
                contract_id: member_contract,
                ref members,
                ..
            } if member_contract == contract_id && members == &[ContractGroupMember::Token(3)],
        "{:?}",
        token.bounds_check(&group_bound));
    let bound_here = bound_key(
        2,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContract { id: contract_id }),
    );
    assert_eq!(token.bounds_check(&bound_here), SigningBoundsCheck::Allowed);
    let bound_to_a_document_type = bound_key(
        3,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContractDocumentType {
            id: contract_id,
            document_type_name: DOCUMENT_TYPE.to_string(),
        }),
    );
    assert_eq!(
        token.bounds_check(&bound_to_a_document_type),
        SigningBoundsCheck::Denied
    );
}

#[test]
fn should_report_a_wrong_key_type_before_a_wrong_purpose_as_drive_does() {
    let mut both_wrong = key(1, SecurityLevel::HIGH);
    both_wrong.set_purpose(Purpose::TRANSFER);
    both_wrong.set_key_type(KeyType::EDDSA_25519_HASH160);
    let refusal = check(&both_wrong, document_scope());
    assert_matches!(
        refusal.as_ref().err().and_then(signature_refusal_of),
        Some(SignatureError::InvalidIdentityPublicKeyTypeError(_))
    );
}

fn platform_verifies_signatures_by(key_type: KeyType) -> bool {
    match key_type {
        KeyType::ECDSA_SECP256K1
        | KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::ML_DSA_44
        | KeyType::ML_DSA_65
        | KeyType::ML_DSA_65_HASH256
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384 => true,
        KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_KEM_768_ECDH_P384 => false,
    }
}

#[test]
fn should_keep_platform_signing_key_types_in_step_with_the_types_drive_verifies() {
    for key_type in KeyType::all_key_types() {
        assert_eq!(
            PLATFORM_SIGNING_KEY_TYPES.contains(&key_type),
            platform_verifies_signatures_by(key_type)
        );
    }
    for key_type in WALLET_SIGNING_KEY_TYPES {
        assert!(
            PLATFORM_SIGNING_KEY_TYPES.contains(&key_type),
            "{key_type:?}"
        );
    }
}

#[test]
fn should_refuse_a_key_type_platform_does_not_verify_even_when_the_caller_allows_it() {
    for key_type in KeyType::all_key_types() {
        if platform_verifies_signatures_by(key_type) {
            continue;
        }
        let mut subject = key(1, SecurityLevel::HIGH);
        subject.set_key_type(key_type);
        let refusal = check_signing_key(
            &subject,
            &KeyFilter(|_| true),
            &[Purpose::AUTHENTICATION],
            &LEVELS,
            &KeyType::all_key_types(),
            document_scope(),
        );
        assert_matches!(
            refusal.as_ref().err().and_then(signature_refusal_of),
            Some(SignatureError::InvalidIdentityPublicKeyTypeError(_)),
            "{key_type:?}: {refusal:?}"
        );
    }
}

#[test]
fn should_not_select_a_key_type_platform_does_not_verify_even_when_the_caller_allows_it() {
    let mut eddsa = key(1, SecurityLevel::HIGH);
    eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
    eddsa.set_data(BinaryData::new(vec![1; 20]));
    let subject = identity(vec![eddsa, hash160(key(2, SecurityLevel::HIGH))]);
    let chosen = usable_signing_key(
        &subject,
        &KeyFilter(|_| true),
        Purpose::AUTHENTICATION,
        &LEVELS,
        &KeyType::all_key_types(),
        document_scope(),
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id());
    assert_eq!(chosen, Some(2));
}

#[test]
fn should_report_contract_bounds_before_expiry_as_drive_does() {
    let expired_elsewhere = bound_elsewhere(1).with_limits(None, Some(1));
    assert_matches!(
        signature_error(check(&expired_elsewhere, document_scope())),
        SignatureError::ContractBoundedKeyOutOfBoundsError(_)
    );
    let expired_bound_here = bound_key(
        2,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract {
            id: Identifier::from(CONTRACT),
        }),
    )
    .with_limits(None, Some(1));
    assert_matches!(
        signature_error(check(&expired_bound_here, SigningScope::NonBatch)),
        SignatureError::ContractBoundedKeyNonBatchError(_)
    );
}

#[test]
fn should_require_a_create_key_to_cover_the_types_the_create_consumes() {
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

    let dpns =
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
    let domain = dpns.document_type_for_name("domain").unwrap();
    assert!(domain.consumable_document_type_names().contains("preorder"));
    let scope = SigningScope::DocumentCreate {
        document_type: domain,
    };
    let bound_to_domain = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContractDocumentType {
            id: dpns.id(),
            document_type_name: "domain".to_string(),
        }),
    );
    let bound_to_dpns = bound_key(
        2,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContract { id: dpns.id() }),
    );

    assert_eq!(
        scope.bounds_check(&bound_to_domain),
        SigningBoundsCheck::Denied
    );
    assert_matches!(
        signature_error(check(&bound_to_domain, scope)),
        SignatureError::ContractBoundedKeyOutOfBoundsError(_)
    );
    assert_eq!(
        scope.bounds_check(&bound_to_dpns),
        SigningBoundsCheck::Allowed
    );
    check(&bound_to_dpns, scope).unwrap();
    let picked = usable_signing_key(
        &identity(vec![bound_to_domain, bound_to_dpns]),
        &KeyFilter(|_| true),
        Purpose::AUTHENTICATION,
        &LEVELS,
        &TYPES,
        scope,
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id());
    assert_eq!(picked, Some(2));
}

#[test]
fn should_name_every_membership_a_group_bound_key_needs_to_create_a_consuming_type() {
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

    let dpns =
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
    let domain = dpns.document_type_for_name("domain").unwrap();
    let group_id = Identifier::from(OTHER_CONTRACT);
    let group_bound = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::ContractGroup { id: group_id }),
    );
    let verdict = SigningScope::DocumentCreate {
        document_type: domain,
    }
    .bounds_check(&group_bound);
    let resolves = |held: &[ContractGroupMember]| {
        let holds = |member: &ContractGroupMember| {
            held.contains(member) || held.contains(&ContractGroupMember::Contract)
        };
        match &verdict {
            SigningBoundsCheck::RequiresContractGroupMemberships {
                contract_group_id,
                contract_id,
                members,
            } => {
                assert_eq!(*contract_group_id, group_id);
                assert_eq!(*contract_id, dpns.id());
                members.iter().all(holds)
            }
            other => panic!("a group-bound key needs a membership: {other:?}"),
        }
    };
    let domain_type = ContractGroupMember::DocumentType("domain".to_string());
    let preorder_type = ContractGroupMember::DocumentType("preorder".to_string());

    assert!(!resolves(std::slice::from_ref(&domain_type)), "{verdict:?}");
    assert!(
        !resolves(std::slice::from_ref(&preorder_type)),
        "{verdict:?}"
    );
    assert!(resolves(&[domain_type, preorder_type]), "{verdict:?}");
    assert!(resolves(&[ContractGroupMember::Contract]), "{verdict:?}");
    check(
        &group_bound,
        SigningScope::DocumentCreate {
            document_type: domain,
        },
    )
    .unwrap();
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
        &WALLET_SIGNING_KEY_TYPES,
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id())
}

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

fn pick_while_stopped(
    identity: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &[KeyType],
) -> Option<KeyID> {
    usable_authentication_key(
        identity,
        signer,
        Identifier::from(CONTRACT),
        DOCUMENT_TYPE,
        &LEVELS,
        &WALLET_SIGNING_KEY_TYPES,
        &StoppedKeyTypes::new(stopped.iter().copied()),
    )
    .unwrap()
    .map(|key| key.id())
}

#[test]
fn should_sign_with_a_key_of_a_type_no_emergency_switch_stops() {
    let identity = identity(vec![
        key_of_type(1, KeyType::ECDSA_SECP256K1),
        key_of_type(2, KeyType::ML_DSA_44),
        key_of_type(3, KeyType::ML_DSA_65),
    ]);
    let any = KeyFilter(|_| true);
    assert_eq!(pick_while_stopped(&identity, &any, &[]), Some(1));
    assert_eq!(
        pick_while_stopped(&identity, &any, &[KeyType::ECDSA_SECP256K1]),
        Some(2)
    );
    assert_eq!(
        pick_while_stopped(
            &identity,
            &any,
            &[KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44]
        ),
        Some(3)
    );
    assert_eq!(
        pick_while_stopped(&identity, &any, &[KeyType::ML_DSA_65]),
        Some(1)
    );
}

#[test]
fn should_take_a_key_of_a_stopped_type_only_when_no_other_can_sign() {
    let identity = identity(vec![
        key_of_type(1, KeyType::ECDSA_SECP256K1),
        key_of_type(2, KeyType::ML_DSA_65),
    ]);
    assert_eq!(
        pick_while_stopped(
            &identity,
            &KeyFilter(|_| true),
            &[KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65]
        ),
        Some(1)
    );
    let ecdsa_only =
        KeyFilter(|key: &IdentityPublicKey| key.key_type() == KeyType::ECDSA_SECP256K1);
    assert_eq!(
        pick_while_stopped(&identity, &ecdsa_only, &[KeyType::ECDSA_SECP256K1]),
        Some(1)
    );
}

#[test]
fn should_take_a_limited_key_of_a_working_type_before_a_key_of_a_stopped_type() {
    let identity = identity(vec![
        key_of_type(1, KeyType::ECDSA_SECP256K1),
        key_of_type(2, KeyType::ML_DSA_65).with_limits(Some(1_000), None),
    ]);
    let any = KeyFilter(|_| true);
    assert_eq!(pick_while_stopped(&identity, &any, &[]), Some(1));
    assert_eq!(
        pick_while_stopped(&identity, &any, &[KeyType::ECDSA_SECP256K1]),
        Some(2)
    );
}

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

#[test]
fn should_prefer_the_smallest_signature_when_the_types_are_taken_in_order() {
    let pick_preferring = |keys: Vec<IdentityPublicKey>| {
        usable_authentication_key(
            &identity(keys),
            &KeyFilter(|_| true),
            Identifier::from(CONTRACT),
            DOCUMENT_TYPE,
            &LEVELS,
            &WALLET_SIGNING_KEY_TYPES,
            &StoppedKeyTypes::none(),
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

#[test]
fn should_take_an_eligible_ecdsa_key_over_a_lower_id_post_quantum_key() {
    let identity = identity(vec![
        key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
        key_of_type(2, KeyType::ECDSA_HASH160),
        key_of_type(3, KeyType::ECDSA_SECP256K1),
    ]);
    assert_eq!(pick_of(&identity, &KeyFilter(|_| true)), Some(3));
    let unbound = usable_signing_key(
        &identity,
        &KeyFilter(|_| true),
        Purpose::AUTHENTICATION,
        &LEVELS,
        &WALLET_SIGNING_KEY_TYPES,
        SigningScope::NonBatch,
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id());
    assert_eq!(unbound, Some(3));
}

#[test]
fn should_take_an_unbound_key_and_a_limited_one_only_after_every_unlimited_key() {
    let far_future = now_ms() + 1_000_000;
    let mut disabled = key_of_type(5, KeyType::ML_DSA_65);
    {
        disabled.set_disabled_at(5);
    }
    let pick_unbound = |identity: &Identity| {
        usable_signing_key(
            identity,
            &KeyFilter(|_| true),
            Purpose::AUTHENTICATION,
            &LEVELS,
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
            &StoppedKeyTypes::none(),
        )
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
    assert_eq!(pick_unbound(&only_limited), Some(2));
}

#[test]
fn should_take_a_key_bound_to_the_tokens_own_contract_before_a_group_bound_one() {
    let bound =
        |id: KeyID, bounds: ContractBounds| bound_key(id, SecurityLevel::CRITICAL, Some(bounds));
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
                id: identifier(0x77),
            },
        ),
        bound(
            4,
            ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            },
        ),
    ]);
    let group_a = identifier(0x77);
    let group_b = identifier(0x78);
    let token_held_by = |group: Identifier| ContractGroupMembershipsForContract {
        tokens: BTreeMap::from([(0, [group].into())]),
        ..Default::default()
    };
    let requirement = || {
        SigningRequirement::token(
            Identifier::from(CONTRACT),
            0,
            TokenTransitionActionType::Burn,
        )
    };
    let pick_token_key =
        |identity: &Identity, memberships: Option<&ContractGroupMembershipsForContract>| {
            let signer = KeyFilter(|_| true);
            match memberships {
                Some(memberships) => requirement().select_with_contract_groups(
                    identity,
                    &signer,
                    memberships,
                    &StoppedKeyTypes::none(),
                ),
                None => requirement().select(identity, &signer, &StoppedKeyTypes::none()),
            }
            .unwrap()
            .map(|key| key.id())
        };
    let holding_a = token_held_by(group_a);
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
    let mut unbound = key_of_type(9, KeyType::ECDSA_SECP256K1);
    {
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
    assert!(requirement().needs_contract_groups(&without_contract_key));
}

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
    let chosen = usable_signing_key(
        &identity,
        &KeyFilter(|_| true),
        Purpose::AUTHENTICATION,
        &LEVELS,
        &WALLET_SIGNING_KEY_TYPES,
        SigningScope::DocumentTypes {
            contract_id: Identifier::from(CONTRACT),
            document_type_names: &["preorder", "domain"],
        },
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id());
    assert_eq!(chosen, Some(2));
}

#[test]
fn should_not_count_an_expiring_group_bound_key_without_a_valid_clock() {
    let group_bound = |id: KeyID| {
        bound_key(
            id,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup {
                id: identifier(0x77),
            }),
        )
    };
    let counted = |key: IdentityPublicKey| {
        let _clock = ScriptedClock::install([None]);
        SigningRequirement::token(
            Identifier::from(CONTRACT),
            0,
            TokenTransitionActionType::Burn,
        )
        .needs_contract_groups(&identity(vec![key]))
    };
    assert!(!counted(group_bound(1).with_limits(None, Some(u64::MAX))));
    assert!(counted(group_bound(2)));
}

#[test]
fn should_list_only_key_types_a_private_key_signs_for() {
    for key_type in WALLET_SIGNING_KEY_TYPES {
        assert!(key_type.signs_with_private_key(), "{key_type}");
    }
}

/// The keys a new identity registers where the network has key exchanges: its composite
/// MASTER key (0) signs identity updates, and the composite HIGH key bound to `keyExchange`
/// (5) never does. Key 5 signs no transition the wallet picks a key for (a document, a
/// contract, a token): the HIGH ML-DSA-44 key (1) does, and without it no HIGH key is taken,
/// key 5 not in its place. Key 5 alone signs an exchange, never the MASTER key, and key 4 is
/// the one an exchange is written to.
#[test]
fn should_keep_the_bound_signing_key_to_key_exchanges_and_the_master_key_to_updates() {
    use dash_sdk::platform::key_exchange::{
        key_exchange_initiator_keys, key_exchange_recipient_keys,
    };
    use dash_sdk::platform::transition::update_identity::{update_signing_key, UpdateSigningKey};
    use dpp::data_contracts::SystemDataContract;
    use simple_signer::signer::SimpleSigner;

    let latest = dpp::version::PlatformVersion::latest().protocol_version;
    let keys = new_identity_keys(&[0x5A; 64], key_wallet::Network::Testnet, 0, latest)
        .expect("the keys")
        .keys;
    assert_eq!(
        keys.iter()
            .map(|key| key.key.key_type())
            .collect::<Vec<_>>(),
        vec![
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_44,
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65,
            KeyType::ML_KEM_768_ECDH_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ]
    );
    let mut signer = SimpleSigner::default();
    for key in keys
        .iter()
        .filter(|key| key.key.key_type().signs_with_private_key())
    {
        signer.add_identity_public_key_with_private_key_bytes(
            key.key.clone(),
            key.private_key.to_vec(),
        );
    }
    let identity_of = |key_ids: &[KeyID]| -> Identity {
        IdentityV0 {
            id: Identifier::new([9; 32]),
            public_keys: keys
                .iter()
                .filter(|key| key_ids.contains(&key.key.id()))
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        }
        .into()
    };
    let identity = identity_of(&[0, 1, 2, 3, 4, 5]);
    let stopped = StoppedKeyTypes::none();

    assert!(
        matches!(
            update_signing_key(&identity, &signer, &stopped),
            UpdateSigningKey::Signable(key) if key.id() == 0
        ),
        "the composite MASTER key signs updates"
    );

    let contact_request = SigningScope::DocumentType {
        contract_id: SystemDataContract::Dashpay.id(),
        document_type_name: "contactRequest",
    };
    let token = SigningScope::Token {
        contract_id: Identifier::new([1; 32]),
        position: 0,
    };
    let picked = |identity: &Identity, levels: &[SecurityLevel], scope| {
        usable_signing_key(
            identity,
            &signer,
            Purpose::AUTHENTICATION,
            levels,
            &WALLET_SIGNING_KEY_TYPES,
            scope,
            &stopped,
        )
        .expect("a signer that holds the keys")
        .map(|key| key.id())
    };
    let high = [SecurityLevel::HIGH];
    let high_or_critical = [SecurityLevel::HIGH, SecurityLevel::CRITICAL];
    assert_eq!(picked(&identity, &high, contact_request), Some(1));
    assert_eq!(
        picked(&identity, &high_or_critical, SigningScope::NonBatch),
        Some(1)
    );
    assert_eq!(
        picked(&identity, &[SecurityLevel::CRITICAL], token),
        Some(2)
    );
    let without_high = identity_of(&[0, 2, 3, 4, 5]);
    assert_eq!(picked(&without_high, &high, contact_request), None);
    assert_eq!(picked(&without_high, &high, SigningScope::NonBatch), None);
    assert_eq!(picked(&without_high, &high, token), None);

    let now = now_ms();
    assert_eq!(
        key_exchange_initiator_keys(&identity, now)
            .iter()
            .map(|key| key.id())
            .collect::<Vec<_>>(),
        vec![5]
    );
    assert_eq!(
        key_exchange_recipient_keys(&identity, now)
            .map(|key| key.id())
            .collect::<Vec<_>>(),
        vec![4]
    );
}
