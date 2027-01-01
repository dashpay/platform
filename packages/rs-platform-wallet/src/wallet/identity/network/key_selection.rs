//! Choosing the identity key that signs a state transition, now that a key may carry limits
//! or contract bounds (protocol version 14), and may be of a post-quantum type (protocol
//! version 16).

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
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
use dpp::ProtocolError;

use super::signing_key::{first_available, require_available};
use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

/// The key types Platform verifies an identity signature by, in the wallet's order
/// ([`KeyType::signs_state_transitions`]; a test pins this list to it). Pass these as
/// `key_types` to [`check_signing_key`] for a key the caller chose, so the key's type is not
/// refused locally where Platform accepts it; that helper documents which checks it runs and
/// which (group membership, remaining budget) it leaves to Platform. The wallet's own choice of
/// a credit transfer or withdrawal key uses this list too. Other automatic selection uses the
/// narrower [`WALLET_SIGNING_KEY_TYPES`]. Every type from `ML_DSA_44` on except `BLS12_381`
/// signs from protocol version 16; no identity holds a key of one before it.
pub const PLATFORM_SIGNING_KEY_TYPES: [KeyType; 10] = [
    KeyType::ECDSA_SECP256K1,
    KeyType::ECDSA_HASH160,
    KeyType::ML_DSA_44,
    KeyType::ML_DSA_65,
    KeyType::ML_DSA_65_HASH256,
    KeyType::SLH_DSA_SHA2_128S,
    KeyType::ECDSA_P384,
    KeyType::ML_DSA_65_ECDSA_P384,
    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
    KeyType::BLS12_381,
];

/// The key types the wallet picks its own signing keys from, except for a credit transfer or
/// withdrawal key, which may be any of [`PLATFORM_SIGNING_KEY_TYPES`]. Pass these as
/// `key_types` to [`usable_signing_key`] to choose the key the wallet itself would; a key the
/// caller chose is checked against [`PLATFORM_SIGNING_KEY_TYPES`] instead.
pub const WALLET_SIGNING_KEY_TYPES: [KeyType; 9] = KeyType::PRIVATE_KEY_SIGNING_TYPES;

/// What a signature authorizes, as far as a key's contract bounds go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SigningScope<'a> {
    /// A transition that is not a batch, except a contract create or update: identity update,
    /// credit transfer or withdrawal.
    NonBatch,
    /// A data contract create or update, or a change of a contract's code, which Platform refuses
    /// when a key with a budget or an expiry signs it.
    ContractWrite,
    /// A call of the code of `contract_id` that hands over no token of the signer's.
    ContractCall { contract_id: Identifier },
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
    /// A batch acting on the fee shares of `contract_id`: a transfer, the setting of a price
    /// or a purchase.
    FeeShares { contract_id: Identifier },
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
    /// What `key`'s contract bounds say about signing in this scope: `Allowed`, `Denied`, or
    /// `RequiresContractGroupMemberships` for a group-bound key, which only Platform can answer.
    pub fn bounds_check(&self, key: &IdentityPublicKey) -> SigningBoundsCheck {
        let bounds = key
            .contract_bounds()
            .filter(|_| key.purpose() == Purpose::AUTHENTICATION);
        match (*self, bounds) {
            (SigningScope::NonBatch | SigningScope::ContractWrite, _) => {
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
            ) => bounds.check_token_operation(contract_id, position).into(),
            (SigningScope::ContractCall { contract_id }, Some(bounds)) => {
                bounds.check_contract_call(contract_id).into()
            }
            // dpp's rule for a fee share item, which no contract group covers.
            (SigningScope::FeeShares { contract_id }, Some(bounds)) => {
                bounds.check_fee_share_operation(contract_id).into()
            }
        }
    }

    /// Whether the scope is one of batches, whose signing key must meet the levels of a batch too.
    fn is_batch(&self) -> bool {
        !matches!(
            self,
            SigningScope::NonBatch
                | SigningScope::ContractWrite
                | SigningScope::ContractCall { .. }
        )
    }
}

impl From<BatchedTransitionBoundsCheck> for SigningBoundsCheck {
    fn from(check: BatchedTransitionBoundsCheck) -> Self {
        match check {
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
/// When the identity has a key bound to a contract group, the pick can therefore differ from the
/// managed token operations': they read from Platform which contract groups hold the token or its
/// contract, and can sign with such a key, which this function skips.
///
/// The wallet's signing-key order:
/// 1. every key of a type no emergency switch stops before any key of a type in `stopped`
///    (`Sdk::stopped_key_types`): Platform refuses a transition signed with a key of a stopped
///    type, so one is taken only when the signer can reach no other key, and the refusal is
///    then Platform's to give;
/// 2. every key without limits before any key with limits, whatever their security levels: a
///    key with a budget or an expiry is an application key, taken only when no unlimited key
///    qualifies;
/// 3. by type in the order of `key_types`: smallest signature first in
///    [`WALLET_SIGNING_KEY_TYPES`]; a credit transfer or withdrawal passes
///    [`PLATFORM_SIGNING_KEY_TYPES`], in that list's own order, `BLS12_381` last;
/// 4. the weakest qualifying security level: DIP-11 has clients ask for stronger authentication
///    the stronger the key, so a HIGH write signs with a HIGH key rather than a CRITICAL one,
///    and a stronger key signs only when the signer cannot reach a weaker one;
/// 5. the lowest key id.
///
/// A token key (`token_key_authorized_outright`, `token_key_bound_to_a_covering_group`,
/// `token_transfer_key`) is taken by steps 2, 3 and 5: the token key order. The wallet applies
/// step 1 to a token key across those three functions, by the `key_types` it passes them
/// (`token_resolve_signing_key`).
///
/// `Ok(None)` means no key is eligible at all; `Err` means at least one eligible key exists
/// but the signer cannot reach any of them.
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
    let qualifies = |key: &IdentityPublicKey| {
        check_signing_key_eligibility(key, &[purpose], security_levels, key_types, scope).is_ok()
            && !expired_or_unknown(key, now)
            && scope.bounds_check(key) == SigningBoundsCheck::Allowed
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
/// never taken. Inside each step, keys are taken in the token key order ([`usable_signing_key`]),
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

/// The first key of `identity` that `eligible` admits and `signer` can sign with, in the token
/// key order ([`usable_signing_key`]). A key of a type outside `key_types`, a disabled key and
/// one whose expiry has passed the wall clock, or cannot be checked against it, are never taken.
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

/// Validate an explicitly supplied signing key against the caller's policy for this scope
/// before signing, by the rules [`usable_signing_key`] applies.
///
/// Type, purpose, level, disabled, bounds and expiry failures are reported with the consensus
/// signature error types Platform uses, checked in Drive's order: a key type outside
/// `key_types` or [`PLATFORM_SIGNING_KEY_TYPES`], a purpose outside `purposes`, a security
/// level outside the batch signature levels (or `security_levels` for non-batches), a disabled
/// key, and outside a batch a contract-bound AUTHENTICATION key (identity-signed validation);
/// then the batch operation `security_levels` and contract bounds that do not cover `scope`
/// (batch structure validation); a key with limits for a contract create or update; then an
/// expired key (fee validation). `key_types`, `purposes` and `security_levels` are the caller's
/// policy: narrowing them refuses keys Platform would accept, with the same error types. For a
/// group-bound AUTHENTICATION key in a batch, this helper leaves the membership decision to
/// Platform at validation time and continues with the expiry and signer checks. Platform also
/// checks the remaining budget.
///
/// An otherwise eligible key with an expiry needs a readable clock: when the system clock
/// reads before the Unix epoch it is refused with [`dash_sdk::Error::Config`]. After these
/// checks, a key `signer` cannot sign with is refused with the signer-unavailable protocol
/// error.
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
    if !key_types.contains(&key.key_type()) || !key.key_type().signs_state_transitions() {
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
    let signature_levels = if scope.is_batch() {
        BatchTransitionV1::default().security_level_requirement(key.purpose())
    } else {
        security_levels.to_vec()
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
    if scope.is_batch() && !security_levels.contains(&key.security_level()) {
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
        SigningBoundsCheck::Denied
            if matches!(scope, SigningScope::NonBatch | SigningScope::ContractWrite) =>
        {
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
    if scope == SigningScope::ContractWrite && key.has_limits() {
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
