//! Signing-key selection and eligibility checks (protocol versions 14–16).

use std::cmp::Reverse;
use std::iter::once;
use std::time::{SystemTime, UNIX_EPOCH};

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::consensus::signature::{
    ContractBoundedKeyNonBatchError, ContractBoundedKeyOutOfBoundsError,
    InvalidIdentityPublicKeyTypeError, InvalidSignaturePublicKeyPurposeError,
    InvalidSignaturePublicKeySecurityLevelError, PublicKeyExpiredError, PublicKeyIsDisabledError,
    SignatureError,
};
use dpp::consensus::ConsensusError;
use dpp::contract_group::ContractGroupMember;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::TokenContractPosition;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::contract_bounds::{
    BatchedTransitionBoundsCheck, ContractBounds, DocumentTypeBoundsCheck,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::StateTransitionIdentitySigned;
use dpp::ProtocolError;

use super::signing_key::{first_available, require_available};

/// Key types Drive verifies identity signatures by.
pub const PLATFORM_SIGNING_KEY_TYPES: [KeyType; 9] = [
    KeyType::ECDSA_SECP256K1,
    KeyType::BLS12_381,
    KeyType::ECDSA_HASH160,
    KeyType::ML_DSA_44,
    KeyType::ML_DSA_65,
    KeyType::ML_DSA_65_HASH256,
    KeyType::SLH_DSA_SHA2_128S,
    KeyType::ECDSA_P384,
    KeyType::ML_DSA_65_ECDSA_P384,
];

/// Key types the wallet automatically selects from, ordered smallest signature first.
pub const WALLET_SIGNING_KEY_TYPES: [KeyType; 6] = KeyType::PRIVATE_KEY_SIGNING_TYPES;

/// Transition scope checked against an authentication key's contract bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SigningScope<'a> {
    NonBatch,
    DocumentCreate {
        document_type: DocumentTypeRef<'a>,
    },
    DocumentType {
        contract_id: Identifier,
        document_type_name: &'a str,
    },
    DocumentTypes {
        contract_id: Identifier,
        document_type_names: &'a [&'a str],
    },
    Token {
        contract_id: Identifier,
        position: TokenContractPosition,
    },
}

/// Outcome of checking a key's contract bounds against a [`SigningScope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigningBoundsCheck {
    Allowed,
    Denied,
    RequiresContractGroupMemberships {
        contract_group_id: Identifier,
        contract_id: Identifier,
        members: Vec<ContractGroupMember>,
    },
}

impl SigningScope<'_> {
    /// Evaluate `key`'s contract bounds against this scope (bounds only restrict AUTHENTICATION keys).
    pub fn bounds_check(&self, key: &IdentityPublicKey) -> SigningBoundsCheck {
        let bounds = key
            .contract_bounds()
            .filter(|_| key.purpose() == Purpose::AUTHENTICATION);
        match (*self, bounds) {
            (SigningScope::NonBatch, _) if key.can_sign_non_batch() => SigningBoundsCheck::Allowed,
            (SigningScope::NonBatch, _) => SigningBoundsCheck::Denied,
            (_, None) => SigningBoundsCheck::Allowed,
            (
                SigningScope::DocumentType {
                    contract_id,
                    document_type_name,
                },
                Some(bounds),
            ) => document_types_bounds_check(bounds, contract_id, [document_type_name]),
            (SigningScope::DocumentCreate { document_type }, Some(bounds)) => {
                document_types_bounds_check(
                    bounds,
                    document_type.data_contract_id(),
                    once(document_type.name().as_str())
                        .chain(document_type.consumable_document_type_names()),
                )
            }
            (
                SigningScope::DocumentTypes {
                    contract_id,
                    document_type_names,
                },
                Some(bounds),
            ) => document_types_bounds_check(
                bounds,
                contract_id,
                document_type_names.iter().copied(),
            ),
            (
                SigningScope::Token {
                    contract_id,
                    position,
                },
                Some(bounds),
            ) => match bounds.check_token_operation(contract_id, position) {
                BatchedTransitionBoundsCheck::Allowed => SigningBoundsCheck::Allowed,
                BatchedTransitionBoundsCheck::Denied => SigningBoundsCheck::Denied,
                BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    contract_group_id,
                    contract_id,
                    member,
                } => SigningBoundsCheck::RequiresContractGroupMemberships {
                    contract_group_id,
                    contract_id,
                    members: vec![member],
                },
            },
        }
    }
}

fn document_types_bounds_check<'n>(
    bounds: &ContractBounds,
    contract_id: Identifier,
    document_type_names: impl IntoIterator<Item = &'n str>,
) -> SigningBoundsCheck {
    let mut named_any = false;
    let mut group = None;
    let mut members = Vec::new();
    for name in document_type_names {
        named_any = true;
        match bounds.check_document_type(&contract_id, name) {
            DocumentTypeBoundsCheck::Allowed => {}
            DocumentTypeBoundsCheck::Denied => return SigningBoundsCheck::Denied,
            DocumentTypeBoundsCheck::RequiresContractGroupMembership { contract_group_id } => {
                group = Some(contract_group_id);
                members.push(ContractGroupMember::DocumentType(name.to_string()));
            }
        }
    }
    match group {
        None if named_any => SigningBoundsCheck::Allowed,
        None => SigningBoundsCheck::Denied,
        Some(contract_group_id) => SigningBoundsCheck::RequiresContractGroupMemberships {
            contract_group_id,
            contract_id,
            members,
        },
    }
}

/// Select the best usable signing key for `scope`, ranking:
/// 1) non-stopped key type, 2) unlimited before limited, 3) `key_types` order,
/// 4) weakest qualifying security level, 5) lowest key id.
///
/// Returns `Ok(None)` when no key is eligible, or `Err` when eligible keys exist but the signer
/// holds none of them.
pub fn usable_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key_at(
        identity,
        signer,
        purpose,
        security_levels,
        key_types,
        scope,
        stopped,
        wall_clock_ms(),
    )
}

#[allow(clippy::too_many_arguments)]
fn usable_signing_key_at<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
    now: Option<u64>,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut candidates: Vec<&IdentityPublicKey> = identity
        .public_keys()
        .values()
        .filter(|key| {
            check_signing_key_eligibility(key, &[purpose], security_levels, key_types, scope)
                .is_ok()
                && !expired_or_unknown(key, now)
                && scope.bounds_check(key) == SigningBoundsCheck::Allowed
        })
        .collect();
    candidates.sort_by_key(|key| {
        (
            stopped.contains(key.key_type()),
            key.has_limits(),
            key_types.iter().position(|kt| *kt == key.key_type()),
            Reverse(key.security_level() as u8),
            key.id(),
        )
    });
    first_available(candidates.into_iter(), signer)
}

/// Step 1 of token key selection: unbound key or key whose contract bounds cover the token outright.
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

/// Step 2 of token key selection: key bound to a contract group covering the token.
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

/// Combine step 1 (`outright`) and step 2 (`group_bound`) token key selection outcomes.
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

/// Select the first usable TRANSFER key for a lone token transfer or claim.
pub(crate) fn token_transfer_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    first_signable_key(identity, signer, key_types, |key| {
        key.purpose() == Purpose::TRANSFER && security_levels.contains(&key.security_level())
    })
}

fn token_authentication_key_at_level(
    key: &IdentityPublicKey,
    security_levels: &[SecurityLevel],
) -> bool {
    key.purpose() == Purpose::AUTHENTICATION && security_levels.contains(&key.security_level())
}

fn token_bounds_check(
    key: &IdentityPublicKey,
    token_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
) -> Option<BatchedTransitionBoundsCheck> {
    key.contract_bounds()
        .map(|bounds| bounds.check_token_operation(token_contract_id, token_contract_position))
}

/// Whether `identity` has any enabled, unexpired group-bound AUTHENTICATION key matching criteria.
pub(crate) fn has_group_bound_authentication_key(
    identity: &Identity,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
) -> bool {
    let now = wall_clock_ms();
    identity.public_keys().values().any(|key| {
        key.purpose() == Purpose::AUTHENTICATION
            && security_levels.contains(&key.security_level())
            && key_types.contains(&key.key_type())
            && !key.is_disabled()
            && !expired_or_unknown(key, now)
            && matches!(
                key.contract_bounds(),
                Some(ContractBounds::ContractGroup { .. })
            )
    })
}

fn first_signable_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    key_types: &[KeyType],
    eligible: impl Fn(&IdentityPublicKey) -> bool,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let now = wall_clock_ms();
    let keys = identity.public_keys();
    let eligible = &eligible;
    let candidates = [false, true].into_iter().flat_map(|limited| {
        key_types.iter().flat_map(move |key_type| {
            keys.values().filter(move |key| {
                key.key_type() == *key_type
                    && key.has_limits() == limited
                    && !key.is_disabled()
                    && !expired_or_unknown(key, now)
                    && eligible(key)
            })
        })
    });
    first_available(candidates, signer)
}

/// Validate a caller-chosen key in Drive's consensus check order, returning Platform's signature error.
pub fn check_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    check_signing_key_at(
        key,
        signer,
        purposes,
        security_levels,
        key_types,
        scope,
        wall_clock_ms(),
    )
}

/// Check protocol eligibility (key type, purpose, security levels, disabled, bounds) before expiry/signer.
pub(super) fn check_signing_key_eligibility(
    key: &IdentityPublicKey,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    if !key_types.contains(&key.key_type()) || !PLATFORM_SIGNING_KEY_TYPES.contains(&key.key_type())
    {
        return Err(signature_refusal(
            SignatureError::InvalidIdentityPublicKeyTypeError(
                InvalidIdentityPublicKeyTypeError::new(key.key_type()),
            ),
        ));
    }
    if !purposes.contains(&key.purpose()) {
        return Err(signature_refusal(
            SignatureError::InvalidSignaturePublicKeyPurposeError(
                InvalidSignaturePublicKeyPurposeError::new(key.purpose(), purposes.to_vec()),
            ),
        ));
    }
    let signature_levels = if scope == SigningScope::NonBatch {
        security_levels.to_vec()
    } else {
        BatchTransitionV1::default().security_level_requirement(key.purpose())
    };
    if !signature_levels.contains(&key.security_level()) {
        return Err(signature_refusal(
            SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                InvalidSignaturePublicKeySecurityLevelError::new(
                    key.security_level(),
                    signature_levels,
                ),
            ),
        ));
    }
    if key.is_disabled() {
        return Err(signature_refusal(SignatureError::PublicKeyIsDisabledError(
            PublicKeyIsDisabledError::new(key.id()),
        )));
    }
    if scope != SigningScope::NonBatch && !security_levels.contains(&key.security_level()) {
        return Err(signature_refusal(
            SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                InvalidSignaturePublicKeySecurityLevelError::new(
                    key.security_level(),
                    security_levels.to_vec(),
                ),
            ),
        ));
    }
    match scope.bounds_check(key) {
        SigningBoundsCheck::Allowed
        | SigningBoundsCheck::RequiresContractGroupMemberships { .. } => Ok(()),
        SigningBoundsCheck::Denied if scope == SigningScope::NonBatch => Err(signature_refusal(
            SignatureError::ContractBoundedKeyNonBatchError(ContractBoundedKeyNonBatchError::new(
                key.id(),
            )),
        )),
        SigningBoundsCheck::Denied => Err(signature_refusal(
            SignatureError::ContractBoundedKeyOutOfBoundsError(
                ContractBoundedKeyOutOfBoundsError::new(key.id()),
            ),
        )),
    }
}

fn check_signing_key_at(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    now: Option<u64>,
) -> Result<(), dash_sdk::Error> {
    check_signing_key_eligibility(key, purposes, security_levels, key_types, scope)?;
    if let Some(expires_at) = key.expires_at() {
        let Some(now) = now else {
            return Err(dash_sdk::Error::Config(format!(
                "the system clock reads before the Unix epoch, so whether key {} has expired \
                 cannot be told",
                key.id()
            )));
        };
        if key.is_expired_at(now) {
            return Err(signature_refusal(SignatureError::PublicKeyExpiredError(
                PublicKeyExpiredError::new(key.id(), expires_at, now),
            )));
        }
    }
    require_available(key, signer).map(|_| ())
}

fn expired_or_unknown(key: &IdentityPublicKey, now: Option<u64>) -> bool {
    match (key.expires_at(), now) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(_), Some(now)) => key.is_expired_at(now),
    }
}

fn wall_clock_ms() -> Option<u64> {
    #[cfg(test)]
    if let Some(now) = tests::SCRIPTED_CLOCK.with(|clock| clock.borrow_mut().pop_front()) {
        return now;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as u64)
}

fn signature_refusal(error: SignatureError) -> dash_sdk::Error {
    ProtocolError::ConsensusError(Box::new(ConsensusError::SignatureError(error))).into()
}

/// Select the best usable AUTHENTICATION key for a single document type.
pub(crate) fn usable_authentication_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contract_id: Identifier,
    document_type_name: &str,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key(
        identity,
        signer,
        Purpose::AUTHENTICATION,
        security_levels,
        key_types,
        SigningScope::DocumentType {
            contract_id,
            document_type_name,
        },
        stopped,
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::signing_key::tests::{available, KeyFilter};
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::util::now_ms;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::KeyID;
    use dpp::platform_value::BinaryData;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};

    thread_local! {
        pub(super) static SCRIPTED_CLOCK: RefCell<VecDeque<Option<u64>>> = Default::default();
    }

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

    const CONTRACT: [u8; 32] = [0xDA; 32];
    const OTHER_CONTRACT: [u8; 32] = [0x0E; 32];
    const DOCUMENT_TYPE: &str = "profile";
    const LEVELS: [SecurityLevel; 2] = [SecurityLevel::HIGH, SecurityLevel::CRITICAL];
    const TYPES: [KeyType; 6] = WALLET_SIGNING_KEY_TYPES;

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

    pub(crate) fn identity(keys: Vec<IdentityPublicKey>) -> Identity {
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    pub(crate) fn signature_refusal_of(error: &dash_sdk::Error) -> Option<&SignatureError> {
        match error {
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(e)) => match e.as_ref() {
                ConsensusError::SignatureError(e) => Some(e),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn refused_purposes(error: &dash_sdk::Error) -> Option<Vec<Purpose>> {
        match signature_refusal_of(error) {
            Some(SignatureError::InvalidSignaturePublicKeyPurposeError(e)) => {
                Some(e.allowed_key_purposes().clone())
            }
            _ => None,
        }
    }

    fn key_of_type(id: KeyID, key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type,
            data: BinaryData::new(vec![id as u8; key_type.default_size()]),
            ..Default::default()
        }
        .into()
    }

    fn hash160(mut k: IdentityPublicKey) -> IdentityPublicKey {
        k.set_key_type(KeyType::ECDSA_HASH160);
        k.set_data(BinaryData::new(vec![k.id() as u8; 20]));
        k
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

    fn transfer_key(id: KeyID, bounds: Option<ContractBounds>) -> IdentityPublicKey {
        let mut k = bound_key(id, SecurityLevel::CRITICAL, bounds);
        k.set_purpose(Purpose::TRANSFER);
        k
    }

    fn document_scope() -> SigningScope<'static> {
        SigningScope::DocumentType {
            contract_id: Identifier::from(CONTRACT),
            document_type_name: DOCUMENT_TYPE,
        }
    }

    fn two_document_types() -> SigningScope<'static> {
        SigningScope::DocumentTypes {
            contract_id: Identifier::from(CONTRACT),
            document_type_names: &[DOCUMENT_TYPE, "contactInfo"],
        }
    }

    fn pick(id: &Identity) -> Option<KeyID> {
        pick_with(id, &KeyFilter(|_| true), &[])
    }

    fn pick_with(
        id: &Identity,
        signer: &impl Signer<IdentityPublicKey>,
        stopped: &[KeyType],
    ) -> Option<KeyID> {
        usable_authentication_key(
            id,
            signer,
            Identifier::from(CONTRACT),
            DOCUMENT_TYPE,
            &LEVELS,
            &TYPES,
            &StoppedKeyTypes::new(stopped.iter().copied()),
        )
        .unwrap()
        .map(|k| k.id())
    }

    fn pick_in(id: &Identity, purpose: Purpose, scope: SigningScope<'_>) -> Option<KeyID> {
        usable_signing_key(
            id,
            &KeyFilter(|_| true),
            purpose,
            &SecurityLevel::full_range(),
            &TYPES,
            scope,
            &StoppedKeyTypes::none(),
        )
        .unwrap()
        .map(|k| k.id())
    }

    fn check(k: &IdentityPublicKey, scope: SigningScope<'_>) -> Result<(), dash_sdk::Error> {
        check_signing_key(
            k,
            &KeyFilter(|_| true),
            &[Purpose::AUTHENTICATION],
            &LEVELS,
            &TYPES,
            scope,
        )
    }

    fn signature_error(result: Result<(), dash_sdk::Error>) -> SignatureError {
        signature_refusal_of(&result.unwrap_err())
            .expect("signature error")
            .clone()
    }

    fn platform_verifies_signatures_by(key_type: KeyType) -> bool {
        matches!(
            key_type,
            KeyType::ECDSA_SECP256K1
                | KeyType::BLS12_381
                | KeyType::ECDSA_HASH160
                | KeyType::ML_DSA_44
                | KeyType::ML_DSA_65
                | KeyType::ML_DSA_65_HASH256
                | KeyType::SLH_DSA_SHA2_128S
                | KeyType::ECDSA_P384
                | KeyType::ML_DSA_65_ECDSA_P384
        )
    }

    #[test]
    fn should_restore_scripted_clock_on_unwind() {
        let outer = ScriptedClock::install([Some(1)]);
        let unwound = std::panic::catch_unwind(|| {
            let _inner = ScriptedClock::install([Some(2), Some(3)]);
            assert_eq!(wall_clock_ms(), Some(2));
            panic!("unwind");
        });
        assert!(unwound.is_err());
        assert_eq!(wall_clock_ms(), Some(1));
        assert_eq!(outer.remaining(), 0);
    }

    #[test]
    fn should_keep_automatic_selection_and_explicit_check_consistent() {
        let any = KeyFilter(|_| true);
        let tok_scope = SigningScope::Token {
            contract_id: Identifier::from(CONTRACT),
            position: 0,
        };
        for purpose in [Purpose::AUTHENTICATION, Purpose::TRANSFER] {
            for scope in [
                SigningScope::NonBatch,
                document_scope(),
                two_document_types(),
                tok_scope,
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
                        let mut c = key(1, level);
                        c.set_purpose(purpose);
                        if let Some(sel) = usable_signing_key(
                            &identity(vec![c]),
                            &any,
                            purpose,
                            &levels,
                            &TYPES,
                            scope,
                            &StoppedKeyTypes::none(),
                        )
                        .unwrap()
                        {
                            check_signing_key(sel, &any, &[purpose], &levels, &TYPES, scope)
                                .unwrap();
                        }
                    }
                }
            }
        }
        let mut high = key(1, SecurityLevel::HIGH);
        high.set_purpose(Purpose::TRANSFER);
        let mut critical = key(2, SecurityLevel::CRITICAL);
        critical.set_purpose(Purpose::TRANSFER);
        for (keys, expected) in [(vec![high.clone()], None), (vec![high, critical], Some(2))] {
            let ident = identity(keys);
            let sel = usable_signing_key(
                &ident,
                &any,
                Purpose::TRANSFER,
                &[SecurityLevel::CRITICAL, SecurityLevel::HIGH],
                &TYPES,
                tok_scope,
                &StoppedKeyTypes::none(),
            )
            .unwrap();
            assert_eq!(sel.map(|k| k.id()), expected);
        }
    }

    #[test]
    fn should_rank_by_stopped_limits_key_type_security_level_and_key_id() {
        let far_future = now_ms() + 1_000_000;
        let any = KeyFilter(|_| true);
        let (m, c, h) = (
            SecurityLevel::MASTER,
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
        );

        // Unlimited beats limited across levels; unexpired limited fallback; disabled/expired skipped
        assert_eq!(
            pick(&identity(vec![
                key(0, m),
                key(1, c).with_limits(Some(1_000), None),
                key(2, h)
            ])),
            Some(2)
        );
        assert_eq!(
            pick(&identity(vec![
                key(1, c),
                key(2, h).with_limits(Some(1_000), None)
            ])),
            Some(1)
        );
        assert_eq!(
            pick(&identity(vec![
                key(1, h).with_limits(Some(1_000), None),
                hash160(key(2, h))
            ])),
            Some(2)
        );
        assert_eq!(
            pick(&identity(vec![
                key(0, m),
                key(1, c).with_limits(None, Some(1)),
                key(2, c).with_limits(Some(1_000), Some(far_future))
            ])),
            Some(2)
        );
        let mut disabled = key(1, h);
        disabled.set_disabled_at(5);
        assert_eq!(
            pick(&identity(vec![
                key(0, m),
                disabled,
                key(2, c).with_limits(None, Some(1))
            ])),
            None
        );

        // Weakest security level first (including limited keys), then lowest key id
        assert_eq!(
            pick(&identity(vec![key(0, m), key(1, c), key(3, h), key(2, h)])),
            Some(2)
        );
        assert_eq!(
            pick(&identity(vec![
                key(1, c).with_limits(Some(1_000), None),
                key(2, h).with_limits(Some(1_000), None)
            ])),
            Some(2)
        );

        // Key type order: smallest signature first (ECDSA > ML_DSA_44 > ML_DSA_65 > HASH256 > SLH_DSA)
        assert_eq!(
            pick(&identity(vec![key(1, c), hash160(key(2, h))])),
            Some(1)
        );
        assert_eq!(
            pick(&identity(vec![
                hash160(key(0, m)),
                hash160(key(1, c)),
                hash160(key(2, h))
            ])),
            Some(2)
        );
        assert_eq!(
            pick(&identity(vec![
                key_of_type(1, KeyType::SLH_DSA_SHA2_128S),
                key_of_type(2, KeyType::ECDSA_HASH160),
                key_of_type(3, KeyType::ECDSA_SECP256K1)
            ])),
            Some(3)
        );
        for (types, expected) in [
            (
                vec![
                    KeyType::SLH_DSA_SHA2_128S,
                    KeyType::ML_DSA_65,
                    KeyType::ECDSA_SECP256K1,
                ],
                KeyType::ECDSA_SECP256K1,
            ),
            (
                vec![
                    KeyType::ML_DSA_65,
                    KeyType::ML_DSA_65_HASH256,
                    KeyType::ML_DSA_44,
                ],
                KeyType::ML_DSA_44,
            ),
            (
                vec![KeyType::ML_DSA_44, KeyType::ECDSA_SECP256K1],
                KeyType::ECDSA_SECP256K1,
            ),
            (
                vec![
                    KeyType::SLH_DSA_SHA2_128S,
                    KeyType::ML_DSA_65_HASH256,
                    KeyType::ML_DSA_65,
                ],
                KeyType::ML_DSA_65,
            ),
            (
                vec![KeyType::SLH_DSA_SHA2_128S, KeyType::ML_DSA_65_HASH256],
                KeyType::ML_DSA_65_HASH256,
            ),
        ] {
            let keys: Vec<_> = types
                .into_iter()
                .enumerate()
                .map(|(i, kt)| key_of_type(i as u32 + 1, kt))
                .collect();
            let chosen = usable_authentication_key(
                &identity(keys),
                &any,
                Identifier::from(CONTRACT),
                DOCUMENT_TYPE,
                &LEVELS,
                &TYPES,
                &StoppedKeyTypes::none(),
            )
            .unwrap()
            .map(|k| k.key_type());
            assert_eq!(chosen, Some(expected));
        }

        // PQ-only identities & signer filtering (ML-KEM skipped)
        for kt in [
            KeyType::ML_DSA_44,
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65_HASH256,
            KeyType::SLH_DSA_SHA2_128S,
        ] {
            assert_eq!(pick(&identity(vec![key_of_type(1, kt)])), Some(1));
        }
        let mixed = identity(vec![
            key_of_type(1, KeyType::ML_KEM_768),
            key_of_type(2, KeyType::ML_DSA_65),
            key_of_type(3, KeyType::ECDSA_SECP256K1),
        ]);
        assert_eq!(
            pick_with(
                &mixed,
                &KeyFilter(|k| k.key_type() == KeyType::ECDSA_SECP256K1),
                &[]
            ),
            Some(3)
        );
        assert_eq!(
            pick_with(
                &mixed,
                &KeyFilter(|k| k.key_type() != KeyType::ECDSA_SECP256K1),
                &[]
            ),
            Some(2)
        );

        // Emergency switches outrank everything; fallback to stopped only if nothing else can sign
        let three = identity(vec![
            key_of_type(1, KeyType::ECDSA_SECP256K1),
            key_of_type(2, KeyType::ML_DSA_44),
            key_of_type(3, KeyType::ML_DSA_65),
        ]);
        assert_eq!(pick_with(&three, &any, &[]), Some(1));
        assert_eq!(
            pick_with(&three, &any, &[KeyType::ECDSA_SECP256K1]),
            Some(2)
        );
        assert_eq!(
            pick_with(
                &three,
                &any,
                &[KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44]
            ),
            Some(3)
        );
        assert_eq!(pick_with(&three, &any, &[KeyType::ML_DSA_65]), Some(1));
        assert_eq!(
            pick_with(
                &three,
                &any,
                &[
                    KeyType::ECDSA_SECP256K1,
                    KeyType::ML_DSA_44,
                    KeyType::ML_DSA_65
                ]
            ),
            Some(1)
        );
        assert_eq!(
            pick_with(
                &three,
                &KeyFilter(|k| k.key_type() == KeyType::ECDSA_SECP256K1),
                &[KeyType::ECDSA_SECP256K1]
            ),
            Some(1)
        );
        let lim_ok = identity(vec![
            key_of_type(1, KeyType::ECDSA_SECP256K1),
            key_of_type(2, KeyType::ML_DSA_65).with_limits(Some(1_000), None),
        ]);
        assert_eq!(
            pick_with(&lim_ok, &any, &[KeyType::ECDSA_SECP256K1]),
            Some(2)
        );

        // Signer availability fallback & error distinction
        let fallback = identity(vec![
            key(1, c),
            bound_elsewhere(2),
            key(3, h).with_limits(Some(1_000), None),
        ]);
        assert_eq!(pick_with(&fallback, &available(&[2, 3]), &[]), Some(3));
        assert_eq!(
            pick_with(&identity(vec![key(1, c), key(2, h)]), &available(&[1]), &[]),
            Some(1)
        );
        let unavail = identity(vec![
            bound_elsewhere(1),
            key(2, h).with_limits(Some(1_000), None),
            key(3, c).with_limits(None, Some(1)),
        ]);
        let err = usable_authentication_key(
            &unavail,
            &available(&[1, 3]),
            Identifier::from(CONTRACT),
            DOCUMENT_TYPE,
            &LEVELS,
            &TYPES,
            &StoppedKeyTypes::none(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains(SIGNER_KEY_UNAVAILABLE_PREFIX) && err.contains("Signing key 2 "));
        assert_eq!(
            pick_with(
                &identity(vec![
                    key(0, m),
                    bound_elsewhere(1),
                    key(2, h).with_limits(None, Some(1))
                ]),
                &available(&[]),
                &[]
            ),
            None
        );
    }

    #[test]
    fn should_enforce_contract_bounds_across_all_scopes_and_purposes() {
        use SigningBoundsCheck::{Allowed, Denied, RequiresContractGroupMemberships};
        let (contract, group_id) = (Identifier::from(CONTRACT), Identifier::from(OTHER_CONTRACT));
        let bound_here = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract { id: contract }),
        );
        let bound_doc = bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract,
                document_type_name: DOCUMENT_TYPE.into(),
            }),
        );
        let bound_other_doc = bound_key(
            3,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract,
                document_type_name: "contactInfo".into(),
            }),
        );
        let group_bound = bound_key(
            4,
            SecurityLevel::HIGH,
            Some(ContractBounds::ContractGroup { id: group_id }),
        );

        assert_eq!(pick(&identity(vec![bound_here.clone()])), Some(1));
        assert_eq!(pick(&identity(vec![bound_doc.clone()])), Some(2));
        assert_eq!(pick(&identity(vec![bound_other_doc])), None);
        assert_eq!(pick(&identity(vec![group_bound.clone()])), None);
        assert_eq!(
            pick(&identity(vec![
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
                bound_elsewhere(2)
            ])),
            Some(1)
        );
        assert_eq!(
            pick_in(
                &identity(vec![bound_here.clone(), key(2, SecurityLevel::CRITICAL)]),
                Purpose::AUTHENTICATION,
                SigningScope::NonBatch
            ),
            Some(2)
        );
        let t_key = transfer_key(1, Some(ContractBounds::SingleContract { id: group_id }));
        assert_eq!(
            pick_in(
                &identity(vec![t_key.clone()]),
                Purpose::TRANSFER,
                SigningScope::NonBatch
            ),
            Some(1)
        );
        assert_eq!(
            pick_in(
                &identity(vec![t_key]),
                Purpose::TRANSFER,
                two_document_types()
            ),
            Some(1)
        );
        assert_eq!(
            pick_in(
                &identity(vec![bound_doc.clone(), bound_here.clone()]),
                Purpose::AUTHENTICATION,
                two_document_types()
            ),
            Some(1)
        );

        let no_type = SigningScope::DocumentTypes {
            contract_id: contract,
            document_type_names: &[],
        };
        for k in [&bound_here, &bound_elsewhere(3), &group_bound] {
            assert_eq!(no_type.bounds_check(k), Denied);
        }
        assert_eq!(
            document_scope().bounds_check(&key(1, SecurityLevel::HIGH)),
            Allowed
        );
        assert_eq!(document_scope().bounds_check(&bound_here), Allowed);
        assert_eq!(document_scope().bounds_check(&bound_elsewhere(3)), Denied);
        assert_eq!(SigningScope::NonBatch.bounds_check(&bound_here), Denied);
        assert!(
            matches!(document_scope().bounds_check(&group_bound), RequiresContractGroupMemberships { contract_group_id, .. } if contract_group_id == group_id)
        );
        assert!(
            matches!(two_document_types().bounds_check(&group_bound), RequiresContractGroupMemberships { contract_id, .. } if contract_id == contract)
        );

        let token = SigningScope::Token {
            contract_id: contract,
            position: 3,
        };
        assert!(
            matches!(token.bounds_check(&group_bound), RequiresContractGroupMemberships { contract_id, ref members, .. } if contract_id == contract && members == &[ContractGroupMember::Token(3)])
        );
        assert_eq!(token.bounds_check(&bound_here), Allowed);
        assert_eq!(token.bounds_check(&bound_doc), Denied);

        let purposes: Vec<Purpose> = (0..=u8::MAX)
            .filter_map(|b| Purpose::try_from(b).ok())
            .collect();
        assert!(purposes.len() >= 7);
        for &p in &purposes {
            for b in [
                None,
                Some(ContractBounds::SingleContract { id: contract }),
                Some(ContractBounds::SingleContractDocumentType {
                    id: contract,
                    document_type_name: DOCUMENT_TYPE.into(),
                }),
                Some(ContractBounds::ContractGroup { id: contract }),
            ] {
                let mut k = bound_key(1, SecurityLevel::HIGH, b);
                k.set_purpose(p);
                assert_eq!(
                    SigningScope::NonBatch.bounds_check(&k),
                    if k.can_sign_non_batch() {
                        Allowed
                    } else {
                        Denied
                    }
                );
            }
        }

        // DPNS DocumentCreate consumes preorder + domain; DocumentTypes ["preorder", "domain"]
        let dpns =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
        let create_scope = SigningScope::DocumentCreate {
            document_type: dpns.document_type_for_name("domain").unwrap(),
        };
        let to_domain = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: dpns.id(),
                document_type_name: "domain".into(),
            }),
        );
        let to_dpns = bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract { id: dpns.id() }),
        );
        assert_eq!(create_scope.bounds_check(&to_domain), Denied);
        assert!(matches!(
            signature_error(check(&to_domain, create_scope)),
            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
        ));
        assert_eq!(create_scope.bounds_check(&to_dpns), Allowed);
        check(&to_dpns, create_scope).unwrap();
        assert_eq!(
            usable_signing_key(
                &identity(vec![to_domain, to_dpns]),
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &TYPES,
                create_scope,
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );
        let verdict = create_scope.bounds_check(&group_bound);
        let resolves = |held: &[ContractGroupMember]| match &verdict {
            RequiresContractGroupMemberships {
                contract_group_id,
                contract_id,
                members,
            } => {
                assert_eq!((*contract_group_id, *contract_id), (group_id, dpns.id()));
                members
                    .iter()
                    .all(|m| held.contains(m) || held.contains(&ContractGroupMember::Contract))
            }
            other => panic!("{other:?}"),
        };
        let (dt_domain, dt_preorder) = (
            ContractGroupMember::DocumentType("domain".into()),
            ContractGroupMember::DocumentType("preorder".into()),
        );
        assert!(
            !resolves(std::slice::from_ref(&dt_domain))
                && !resolves(std::slice::from_ref(&dt_preorder))
        );
        assert!(resolves(&[dt_domain, dt_preorder]) && resolves(&[ContractGroupMember::Contract]));
        check(&group_bound, create_scope).unwrap();

        let to_preorder = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract,
                document_type_name: "preorder".into(),
            }),
        );
        assert_eq!(
            usable_signing_key(
                &identity(vec![to_preorder, key_of_type(2, KeyType::ML_DSA_65)]),
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &TYPES,
                SigningScope::DocumentTypes {
                    contract_id: contract,
                    document_type_names: &["preorder", "domain"]
                },
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );
    }

    #[test]
    fn should_validate_explicit_keys_in_drive_order_and_handle_invalid_clock() {
        let far_future = now_ms() + 1_000_000;
        check(
            &key(1, SecurityLevel::HIGH).with_limits(Some(1), Some(far_future)),
            document_scope(),
        )
        .unwrap();
        check(
            &bound_key(
                2,
                SecurityLevel::HIGH,
                Some(ContractBounds::ContractGroup {
                    id: Identifier::from(OTHER_CONTRACT),
                }),
            ),
            document_scope(),
        )
        .unwrap();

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
            let chk = |c: &IdentityPublicKey| {
                check_signing_key_eligibility(c, &[Purpose::AUTHENTICATION], &levels, &TYPES, scope)
            };
            let mut master = key(1, SecurityLevel::MASTER);
            master.set_disabled_at(5);
            assert!(matches!(
                signature_error(chk(&master)),
                SignatureError::InvalidSignaturePublicKeySecurityLevelError(_)
            ));
            let mut med_dis = key(1, SecurityLevel::MEDIUM);
            med_dis.set_disabled_at(5);
            assert_eq!(
                signature_error(chk(&med_dis)),
                SignatureError::PublicKeyIsDisabledError(PublicKeyIsDisabledError::new(1))
            );
            assert_eq!(
                signature_error(chk(&key(1, SecurityLevel::MEDIUM))),
                SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    InvalidSignaturePublicKeySecurityLevelError::new(
                        SecurityLevel::MEDIUM,
                        levels.clone()
                    )
                )
            );
        }

        // Typed signature errors & check ordering (type > purpose > level > disabled > bounds > expiry > signer)
        let mut wrong_purpose = key(1, SecurityLevel::HIGH);
        wrong_purpose.set_purpose(Purpose::TRANSFER);
        assert_eq!(
            check(&wrong_purpose, document_scope())
                .err()
                .as_ref()
                .and_then(refused_purposes),
            Some(vec![Purpose::AUTHENTICATION])
        );
        assert!(matches!(
            signature_error(check(&key(1, SecurityLevel::MASTER), document_scope())),
            SignatureError::InvalidSignaturePublicKeySecurityLevelError(_)
        ));
        let mut eddsa = key(1, SecurityLevel::HIGH);
        eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
        eddsa.set_purpose(Purpose::TRANSFER);
        assert!(matches!(
            signature_error(check(&eddsa, document_scope())),
            SignatureError::InvalidIdentityPublicKeyTypeError(_)
        ));
        let mut disabled = key(1, SecurityLevel::HIGH);
        disabled.set_disabled_at(5);
        assert!(matches!(
            signature_error(check(&disabled, document_scope())),
            SignatureError::PublicKeyIsDisabledError(_)
        ));
        assert!(
            matches!(signature_error(check(&key(1, SecurityLevel::HIGH).with_limits(None, Some(1)), document_scope())), SignatureError::PublicKeyExpiredError(e) if e.expires_at() == 1)
        );
        assert!(matches!(
            signature_error(check(
                &bound_elsewhere(1).with_limits(None, Some(1)),
                document_scope()
            )),
            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
        ));
        let bound_here = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            }),
        )
        .with_limits(None, Some(1));
        assert!(matches!(
            signature_error(check(&bound_here, SigningScope::NonBatch)),
            SignatureError::ContractBoundedKeyNonBatchError(_)
        ));
        assert!(check_signing_key(
            &key(1, SecurityLevel::HIGH),
            &available(&[]),
            &[Purpose::AUTHENTICATION],
            &LEVELS,
            &TYPES,
            document_scope()
        )
        .unwrap_err()
        .to_string()
        .contains(SIGNER_KEY_UNAVAILABLE_PREFIX));

        for kt in KeyType::all_key_types() {
            assert_eq!(
                PLATFORM_SIGNING_KEY_TYPES.contains(&kt),
                platform_verifies_signatures_by(kt)
            );
            if !platform_verifies_signatures_by(kt) {
                let mut s = key(1, SecurityLevel::HIGH);
                s.set_key_type(kt);
                assert!(matches!(
                    signature_error(check_signing_key(
                        &s,
                        &KeyFilter(|_| true),
                        &[Purpose::AUTHENTICATION],
                        &LEVELS,
                        &KeyType::all_key_types(),
                        document_scope()
                    )),
                    SignatureError::InvalidIdentityPublicKeyTypeError(_)
                ));
            }
        }
        assert!(WALLET_SIGNING_KEY_TYPES
            .iter()
            .all(|kt| PLATFORM_SIGNING_KEY_TYPES.contains(kt) && kt.signs_with_private_key()));
        let mut eddsa_auth = key(1, SecurityLevel::HIGH);
        eddsa_auth.set_key_type(KeyType::EDDSA_25519_HASH160);
        eddsa_auth.set_data(BinaryData::new(vec![1; 20]));
        assert_eq!(
            usable_signing_key(
                &identity(vec![eddsa_auth, hash160(key(2, SecurityLevel::HIGH))]),
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &KeyType::all_key_types(),
                document_scope(),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );

        // Missing clock rejects expiring keys in selection, explicit check, and group-bound probe
        let expiring = key(1, SecurityLevel::HIGH).with_limits(None, Some(far_future));
        let budget_only = key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None);
        assert_eq!(
            usable_signing_key_at(
                &identity(vec![expiring.clone()]),
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &TYPES,
                document_scope(),
                &StoppedKeyTypes::none(),
                None
            )
            .unwrap(),
            None
        );
        assert_eq!(
            usable_signing_key_at(
                &identity(vec![expiring.clone(), budget_only]),
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &TYPES,
                document_scope(),
                &StoppedKeyTypes::none(),
                None
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );
        assert!(matches!(
            check_signing_key_at(
                &expiring,
                &KeyFilter(|_| true),
                &[Purpose::AUTHENTICATION],
                &LEVELS,
                &TYPES,
                document_scope(),
                None
            ),
            Err(dash_sdk::Error::Config(_))
        ));
        let gb = |id| {
            bound_key(
                id,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup {
                    id: Identifier::from([0x77; 32]),
                }),
            )
        };
        let counted = |k| {
            let _c = ScriptedClock::install([None]);
            has_group_bound_authentication_key(
                &identity(vec![k]),
                &[SecurityLevel::CRITICAL],
                &TYPES,
            )
        };
        assert!(!counted(gb(1).with_limits(None, Some(u64::MAX))) && counted(gb(2)));
    }

    #[test]
    fn should_select_token_keys_outright_before_group_fallback_and_unbound_non_batch() {
        let far_future = now_ms() + 1_000_000;
        let mut dis = key_of_type(5, KeyType::ML_DSA_65);
        dis.set_disabled_at(5);
        let pick_unbound = |id: &Identity| {
            usable_signing_key(
                id,
                &KeyFilter(|_| true),
                Purpose::AUTHENTICATION,
                &LEVELS,
                &TYPES,
                SigningScope::NonBatch,
                &StoppedKeyTypes::none(),
            )
            .unwrap()
            .map(|k| k.id())
        };
        assert_eq!(
            pick_unbound(&identity(vec![
                bound_key(
                    1,
                    SecurityLevel::HIGH,
                    Some(ContractBounds::SingleContract {
                        id: Identifier::from(CONTRACT)
                    })
                ),
                key_of_type(2, KeyType::ML_DSA_65).with_limits(None, Some(far_future)),
                key_of_type(3, KeyType::ML_DSA_65).with_limits(None, Some(1)),
                key_of_type(4, KeyType::SLH_DSA_SHA2_128S),
                dis,
            ])),
            Some(4)
        );
        assert_eq!(
            pick_unbound(&identity(vec![
                key_of_type(2, KeyType::ML_DSA_65).with_limits(None, Some(far_future)),
                key_of_type(3, KeyType::ML_DSA_65).with_limits(None, Some(1))
            ])),
            Some(2)
        );

        let (group_a, group_b) = (Identifier::from([0x77; 32]), Identifier::from([0x78; 32]));
        let held_by = |g: Identifier| ContractGroupMembershipsForContract {
            tokens: BTreeMap::from([(0, [g].into())]),
            ..Default::default()
        };
        let bound = |id, b| bound_key(id, SecurityLevel::CRITICAL, Some(b));
        let all_keys = vec![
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
                    document_type_name: DOCUMENT_TYPE.into(),
                },
            ),
            bound(3, ContractBounds::ContractGroup { id: group_a }),
            bound(
                4,
                ContractBounds::SingleContract {
                    id: Identifier::from(CONTRACT),
                },
            ),
        ];
        let pick_tok = |id: &Identity, m: Option<&ContractGroupMembershipsForContract>| {
            let (s, lv, c) = (
                KeyFilter(|_| true),
                [SecurityLevel::CRITICAL],
                Identifier::from(CONTRACT),
            );
            let out = token_key_authorized_outright(id, &s, c, 0, &lv, &TYPES);
            match (out, m) {
                (Ok(Some(k)), _) => Ok(Some(k)),
                (o, Some(m)) => token_key_after_group_fallback(
                    o,
                    token_key_bound_to_a_covering_group(id, &s, c, 0, m, &lv, &TYPES),
                ),
                (o, None) => o,
            }
            .unwrap()
            .map(|k| k.id())
        };
        let holding_a = held_by(group_a);
        assert_eq!(
            pick_tok(&identity(all_keys.clone()), Some(&holding_a)),
            Some(4)
        );
        let no_contract = identity(all_keys.into_iter().filter(|k| k.id() != 4).collect());
        assert_eq!(pick_tok(&no_contract, Some(&holding_a)), Some(3));
        assert_eq!(pick_tok(&no_contract, Some(&held_by(group_b))), None);
        assert_eq!(pick_tok(&no_contract, None), None);
        let two_groups = identity(
            no_contract
                .public_keys()
                .values()
                .cloned()
                .chain([bound(5, ContractBounds::ContractGroup { id: group_b })])
                .collect(),
        );
        assert_eq!(pick_tok(&two_groups, Some(&held_by(group_b))), Some(5));
        assert_eq!(pick_tok(&two_groups, Some(&holding_a)), Some(3));
        let mut unbound = key_of_type(9, KeyType::ECDSA_SECP256K1);
        unbound.set_security_level(SecurityLevel::CRITICAL);
        let with_unbound = identity(
            no_contract
                .public_keys()
                .values()
                .cloned()
                .chain([unbound])
                .collect(),
        );
        assert_eq!(pick_tok(&with_unbound, Some(&holding_a)), Some(9));
        assert!(has_group_bound_authentication_key(
            &no_contract,
            &[SecurityLevel::CRITICAL],
            &TYPES
        ));
    }
}
