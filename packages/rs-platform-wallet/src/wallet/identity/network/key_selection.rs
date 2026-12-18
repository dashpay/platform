//! Choosing the identity key that signs a state transition, now that a key may carry limits
//! or contract bounds (protocol version 14), and may be of a post-quantum type (protocol
//! version 16).

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::consensus::signature::InvalidSignaturePublicKeySecurityLevelError;
use dpp::consensus::signature::{
    ContractBoundedKeyNonBatchError, ContractBoundedKeyOutOfBoundsError,
    InvalidIdentityPublicKeyTypeError, InvalidSignaturePublicKeyPurposeError,
    PublicKeyExpiredError, PublicKeyIsDisabledError,
    PublicKeyWithLimitsCannotSignDataContractTransitionError, SignatureError,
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
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use super::signing_key::{first_available, require_available};
use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

/// The key types Platform verifies an identity signature by (Drive's
/// `validate_state_transition_identity_signed`). Pass these as `key_types` to
/// [`check_signing_key`] for a key the caller chose, so it is refused exactly where Platform
/// refuses it. The wallet's own choice of a credit transfer or withdrawal key uses them too.
/// Other automatic selection uses the narrower [`WALLET_SIGNING_KEY_TYPES`]. `ML_DSA_44` and
/// every type after it sign from protocol version 16; no identity holds a key of one before it.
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

/// The key types the wallet picks its own signing keys from, except for a credit transfer or
/// withdrawal key, which may be any of [`PLATFORM_SIGNING_KEY_TYPES`]. Pass these as
/// `key_types` to [`usable_signing_key`] to choose the key the wallet itself would; a key the
/// caller chose is checked against [`PLATFORM_SIGNING_KEY_TYPES`] instead.
pub const WALLET_SIGNING_KEY_TYPES: [KeyType; 7] = KeyType::PRIVATE_KEY_SIGNING_TYPES;

/// What a signature authorizes, as far as a key's contract bounds and limits go.
#[derive(Debug, Clone, Copy)]
pub enum SigningScope<'a> {
    /// A transition that is not a batch and not a contract create or update: identity update,
    /// credit transfer or withdrawal.
    NonBatch,
    /// A data contract create or update on a network at `platform_version`. Not a batch, so a
    /// contract-bound AUTHENTICATION key cannot sign it; from protocol version 15 neither can
    /// a key with a budget or an expiry.
    ContractCreateOrUpdate {
        platform_version: &'a PlatformVersion,
    },
    /// A batch creating a `document_type` document. The key's bounds must cover the type and
    /// every type the create may consume, as Platform checks.
    DocumentCreate { document_type: DocumentTypeRef<'a> },
    /// A batch acting on existing `document_type_name` documents of `contract_id`.
    DocumentType {
        contract_id: Identifier,
        document_type_name: &'a str,
    },
    /// Batches acting on each of `document_type_names` of `contract_id`, all signed by one
    /// key: a flow that writes more than one document type.
    DocumentTypes {
        contract_id: Identifier,
        document_type_names: &'a [&'a str],
    },
    /// A batch acting on the token at `position` of `contract_id`.
    Token {
        contract_id: Identifier,
        position: TokenContractPosition,
    },
}

/// What a key's contract bounds say about signing in a [`SigningScope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigningBoundsCheck {
    /// The scope lies inside the bounds.
    Allowed,
    /// The scope lies outside the bounds.
    Denied,
    /// The key is bound to group `contract_group_id`.
    RequiresContractGroupMemberships {
        /// The group the key's bounds name.
        contract_group_id: Identifier,
        /// The contract whose memberships decide.
        contract_id: Identifier,
        /// The memberships needed when the contract is not a whole-contract member.
        members: Vec<ContractGroupMember>,
    },
}

impl SigningScope<'_> {
    /// Whether this scope signs a transition that is not a batch, whose signature Drive checks
    /// against the caller's security levels and which no contract-bound key may sign.
    pub(super) fn is_non_batch(&self) -> bool {
        matches!(self, Self::NonBatch | Self::ContractCreateOrUpdate { .. })
    }

    /// Whether Platform refuses a key with a budget or an expiry in this scope: on a contract
    /// create or update from `validate_state_transition_identity_signed` 2 (protocol version 15).
    pub(crate) fn refuses_keys_with_limits(&self) -> bool {
        matches!(self, Self::ContractCreateOrUpdate { platform_version }
            if platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .common_validation_methods
                .validate_state_transition_identity_signed >= 2)
    }

    /// What `key`'s contract bounds say about signing in this scope: `Allowed`, `Denied`, or
    /// `RequiresContractGroupMemberships` for a group-bound key, which only Platform can answer.
    pub fn bounds_check(&self, key: &IdentityPublicKey) -> SigningBoundsCheck {
        let bounds = key
            .contract_bounds()
            .filter(|_| key.purpose() == Purpose::AUTHENTICATION);
        match (*self, bounds) {
            (SigningScope::NonBatch | SigningScope::ContractCreateOrUpdate { .. }, _) => {
                if key.can_sign_non_batch() {
                    SigningBoundsCheck::Allowed
                } else {
                    SigningBoundsCheck::Denied
                }
            }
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
                    std::iter::once(document_type.name().as_str())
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
    for document_type_name in document_type_names {
        named_any = true;
        match bounds.check_document_type(&contract_id, document_type_name) {
            DocumentTypeBoundsCheck::Allowed => {}
            DocumentTypeBoundsCheck::Denied => return SigningBoundsCheck::Denied,
            DocumentTypeBoundsCheck::RequiresContractGroupMembership { contract_group_id } => {
                group = Some(contract_group_id);
                members.push(ContractGroupMember::DocumentType(
                    document_type_name.to_string(),
                ));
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

/// The key of `identity` that should sign in `scope`: one of `purpose`, at one of
/// `security_levels`, of one of `key_types` that is also one of [`PLATFORM_SIGNING_KEY_TYPES`],
/// that Platform would accept now AND that `signer`
/// reports it can sign with. For batch scopes, the key must also satisfy the batch
/// signature security levels for its purpose, in addition to `security_levels`.
///
/// A key whose contract bounds do not cover `scope` is skipped, and so is a key bound to a
/// contract group: membership is state the wallet does not hold. A disabled key is skipped,
/// and so is a key whose expiry has passed the wall clock (the block time trails it by seconds at
/// most), or any key with an expiry when the system clock reads before the Unix epoch. What is
/// left of a budget is not known offline; a spent key is refused by Platform.
///
/// The wallet's signing-key order:
/// 1. every key of a type no emergency switch stops before any key of a type in `stopped`
///    (`Sdk::stopped_key_types`): Platform refuses a transition signed with a key of a stopped
///    type, so one is taken only when the signer can reach no other key, and the refusal is
///    then Platform's to give;
/// 2. every key without limits before any key with limits, whatever their security levels: a
///    key with a budget or an expiry is an application key, taken only when no unlimited key
///    qualifies, and never in a scope that refuses it ([`SigningScope::ContractCreateOrUpdate`]);
/// 3. by type in the order of `key_types`: smallest signature first in
///    [`WALLET_SIGNING_KEY_TYPES`]; a credit transfer or withdrawal passes
///    [`PLATFORM_SIGNING_KEY_TYPES`];
/// 4. the weakest qualifying security level: DIP-11 has clients ask for stronger authentication
///    the stronger the key, so a HIGH write signs with a HIGH key rather than a CRITICAL one,
///    and a stronger key signs only when the signer cannot reach a weaker one;
/// 5. the lowest key id.
///
/// `Ok(None)` means no key is eligible at all; `Err` means at least one eligible key exists
/// but the signer cannot reach any of them. This is the low-level choice:
/// [`SigningRequirement::select`](super::SigningRequirement::select) makes it with each
/// operation's own rule.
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
        |bounds| *bounds == SigningBoundsCheck::Allowed,
        wall_clock_ms(),
    )
}

/// [`usable_signing_key`] taking a key whose bounds verdict `accept` takes instead of only an
/// `Allowed` one: a key bound to a contract group can be taken when its group is known to
/// cover the scope.
#[expect(
    clippy::too_many_arguments,
    reason = "the inputs of usable_signing_key plus the bounds verdicts it accepts"
)]
pub(super) fn usable_signing_key_where<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
    accept: impl Fn(&SigningBoundsCheck) -> bool,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key_at(
        identity,
        signer,
        purpose,
        security_levels,
        key_types,
        scope,
        stopped,
        accept,
        wall_clock_ms(),
    )
}

/// Whether `identity` holds a key [`usable_signing_key_where`] would consider, before the
/// signer is asked: one it could take if the signer can sign with it. A stopped key type
/// changes only the order of the keys, not which are eligible.
pub(super) fn has_eligible_key_where(
    identity: &Identity,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    accept: impl Fn(&SigningBoundsCheck) -> bool,
) -> bool {
    let now = wall_clock_ms();
    identity.public_keys().values().any(|key| {
        qualifies(
            key,
            purpose,
            security_levels,
            key_types,
            scope,
            &accept,
            now,
        )
    })
}

/// Whether `key` may be selected at `now` with a bounds verdict `accept` takes.
fn qualifies(
    key: &IdentityPublicKey,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    accept: &impl Fn(&SigningBoundsCheck) -> bool,
    now: Option<u64>,
) -> bool {
    check_signing_key_eligibility(key, &[purpose], security_levels, key_types, scope).is_ok()
        && !expired_or_unknown(key, now)
        && accept(&scope.bounds_check(key))
}

#[expect(
    clippy::too_many_arguments,
    reason = "the selection inputs plus the clock reading a test scripts"
)]
fn usable_signing_key_at<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purpose: Purpose,
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
    accept: impl Fn(&SigningBoundsCheck) -> bool,
    now: Option<u64>,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut candidates: Vec<&IdentityPublicKey> = identity
        .public_keys()
        .values()
        .filter(|key| {
            qualifies(
                key,
                purpose,
                security_levels,
                key_types,
                scope,
                &accept,
                now,
            )
        })
        .collect();
    candidates.sort_by_key(|key| {
        (
            stopped.contains(key.key_type()),
            key.has_limits(),
            key_types
                .iter()
                .position(|key_type| *key_type == key.key_type()),
            Reverse(key.security_level() as u8),
            key.id(),
        )
    });
    first_available(candidates.into_iter(), signer)
}

/// The key of `identity` that signs one batch of several items: one of `purposes`, at one of
/// `security_levels`, of one of `key_types`, whose contract bounds cover every scope in
/// `scopes` (one per item) and that `signer` can sign with. Keys are taken in the order of
/// [`usable_signing_key`]. A key bound to a contract group is skipped, as there: membership is
/// state the wallet does not hold.
///
/// `Ok(None)` means no key is eligible at all; `Err` means at least one eligible key exists
/// but the signer cannot reach any of them.
pub(crate) fn batch_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scopes: &[SigningScope<'_>],
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let now = wall_clock_ms();
    let qualifies = |key: &IdentityPublicKey| {
        !scopes.is_empty()
            && !expired_or_unknown(key, now)
            && scopes.iter().all(|scope| {
                check_signing_key_eligibility(key, purposes, security_levels, key_types, *scope)
                    .is_ok()
                    && scope.bounds_check(key) == SigningBoundsCheck::Allowed
            })
    };
    let mut candidates: Vec<&IdentityPublicKey> = identity
        .public_keys()
        .values()
        .filter(|key| qualifies(key))
        .collect();
    candidates.sort_by_key(|key| {
        (
            stopped.contains(key.key_type()),
            key.has_limits(),
            key_types
                .iter()
                .position(|key_type| *key_type == key.key_type()),
            Reverse(key.security_level() as u8),
            key.id(),
        )
    });
    first_available(candidates.into_iter(), signer)
}

/// Check a key the caller chose to sign in `scope` against the rules [`usable_signing_key`]
/// applies, so an explicit choice is refused before anything is built or signed.
///
/// Each refusal is the consensus signature error Platform itself returns for it, checked in Drive's
/// order: a key type outside `key_types` or [`PLATFORM_SIGNING_KEY_TYPES`], a purpose outside
/// `purposes`, a security level outside the batch signature levels (or `security_levels` for
/// non-batches), a disabled key (identity-signed validation); then the batch operation
/// `security_levels` and contract bounds that do not cover `scope` (structure validation); then a
/// key with limits where the scope refuses them; then an expired key (fee validation). A key bound to a contract group is accepted: only Platform can
/// read the group's memberships. A key `signer` cannot sign with is refused with the
/// signer-unavailable error. A key with an expiry is refused with [`dash_sdk::Error::Config`] when
/// the system clock reads before the Unix epoch, since its expiry cannot be checked. This is the
/// low-level check: [`SigningRequirement::check`](super::SigningRequirement::check) makes it with
/// each operation's own rule.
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

pub(super) fn check_signing_key_eligibility(
    key: &IdentityPublicKey,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    check_identity_signed_key(key, purposes, security_levels, key_types, scope)?;
    check_key_scope(key, security_levels, scope)
}

/// The checks of [`check_signing_key_eligibility`] Platform's identity-signed validation makes.
pub(super) fn check_identity_signed_key(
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
    let signature_levels = if scope.is_non_batch() {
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
    Ok(())
}

/// The checks of [`check_signing_key_eligibility`] after the identity-signed ones.
pub(super) fn check_key_scope(
    key: &IdentityPublicKey,
    security_levels: &[SecurityLevel],
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    if !scope.is_non_batch() && !security_levels.contains(&key.security_level()) {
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
        | SigningBoundsCheck::RequiresContractGroupMemberships { .. } => {}
        SigningBoundsCheck::Denied if scope.is_non_batch() => {
            return Err(signature_refusal(
                SignatureError::ContractBoundedKeyNonBatchError(
                    ContractBoundedKeyNonBatchError::new(key.id()),
                ),
            ));
        }
        SigningBoundsCheck::Denied => {
            return Err(signature_refusal(
                SignatureError::ContractBoundedKeyOutOfBoundsError(
                    ContractBoundedKeyOutOfBoundsError::new(key.id()),
                ),
            ));
        }
    }
    if scope.refuses_keys_with_limits() && key.has_limits() {
        return Err(signature_refusal(
            SignatureError::PublicKeyWithLimitsCannotSignDataContractTransitionError(
                PublicKeyWithLimitsCannotSignDataContractTransitionError::new(key.id()),
            ),
        ));
    }
    Ok(())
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
    check_expiry_and_signer_at(key, signer, now)
}

/// The checks [`check_signing_key`] runs after eligibility: Platform's fee validation refuses
/// an expired key, then the signer must be able to sign with it.
pub(super) fn check_expiry_and_signer(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
) -> Result<(), dash_sdk::Error> {
    check_expiry_and_signer_at(key, signer, wall_clock_ms())
}

fn check_expiry_and_signer_at(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    now: Option<u64>,
) -> Result<(), dash_sdk::Error> {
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

/// Whether `key` cannot be shown unexpired at `now`: its expiry has passed, or it has one and
/// the clock could not be read. A key without an expiry never expires.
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
pub(super) mod tests;
