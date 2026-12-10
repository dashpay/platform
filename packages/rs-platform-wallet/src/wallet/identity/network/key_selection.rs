//! Choosing the identity key that signs a state transition, now that a key may carry limits
//! or contract bounds (protocol version 14), and may be of a post-quantum type (protocol
//! version 16).

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::consensus::signature::InvalidSignaturePublicKeySecurityLevelError;
use dpp::consensus::signature::{
    ContractBoundedKeyNonBatchError, ContractBoundedKeyOutOfBoundsError,
    InvalidIdentityPublicKeyTypeError, InvalidSignaturePublicKeyPurposeError,
    PublicKeyExpiredError, PublicKeyIsDisabledError, SignatureError,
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

/// The key types Platform verifies an identity signature by (Drive's
/// `validate_state_transition_identity_signed`). Pass these as `key_types` to
/// [`check_signing_key`] for a key the caller chose, so the key's type is not refused locally
/// where Platform accepts it; that helper documents which checks it runs and which (group
/// membership, remaining budget) it leaves to Platform. The wallet's own choice of a credit
/// transfer or withdrawal key uses this list too. Other automatic selection uses the narrower
/// [`WALLET_SIGNING_KEY_TYPES`]. Every type from `ML_DSA_44` on except `BLS12_381` signs from
/// protocol version 16; no identity holds a key of one before it.
pub const PLATFORM_SIGNING_KEY_TYPES: [KeyType; 9] = [
    KeyType::ECDSA_SECP256K1,
    KeyType::ECDSA_HASH160,
    KeyType::ML_DSA_44,
    KeyType::ML_DSA_65,
    KeyType::ML_DSA_65_HASH256,
    KeyType::SLH_DSA_SHA2_128S,
    KeyType::BLS12_381,
    KeyType::ECDSA_P384,
    KeyType::ML_DSA_65_ECDSA_P384,
];

/// The key types the wallet picks its own signing keys from, except for a credit transfer or
/// withdrawal key, which may be any of [`PLATFORM_SIGNING_KEY_TYPES`]. Pass these as
/// `key_types` to [`usable_signing_key`] to choose the key the wallet itself would; a key the
/// caller chose is checked against [`PLATFORM_SIGNING_KEY_TYPES`] instead.
///
/// These are dpp's `KeyType::PRIVATE_KEY_SIGNING_TYPES`, smallest signature first: both ECDSA
/// forms and the post-quantum signature types, so an identity whose keys are post-quantum
/// (every identity created from protocol version 16) can sign. `ECDSA_HASH160` is here so
/// identities whose keys hold only the hash of the public key, the default layout older Dash
/// Evo Tool versions created, keep signing wherever Platform accepts the key;
/// [`usable_signing_key`] still prefers an `ECDSA_SECP256K1` key, the type DIP-11 defines.
/// Listing a type does not make a signer sign it: a key the host's signer cannot sign with is
/// passed over through `can_sign_with`.
pub const WALLET_SIGNING_KEY_TYPES: [KeyType; 6] = KeyType::PRIVATE_KEY_SIGNING_TYPES;

/// What a signature authorizes, as far as a key's contract bounds go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SigningScope<'a> {
    /// A transition that is not a batch: identity update, credit transfer or withdrawal,
    /// contract create or update. A contract-bound AUTHENTICATION key cannot sign it.
    NonBatch,
    /// A batch creating a `document_type` document. The key's bounds must cover the type and
    /// every type the create may consume, as Platform checks.
    DocumentCreate { document_type: DocumentTypeRef<'a> },
    /// A batch acting on existing `document_type_name` documents of `contract_id`.
    DocumentType {
        contract_id: Identifier,
        document_type_name: &'a str,
    },
    /// Batches acting on each of `document_type_names` of `contract_id`, all signed by one
    /// key: a flow that writes more than one document type. Platform checks each type alone.
    /// Naming no type refuses every bound key.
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
    /// The key is bound to group `contract_group_id`. The scope lies inside it when
    /// `contract_id` is a whole-contract member of the group, or holds every one of `members`
    /// in it: only Platform can answer that. A create names its own document type and every
    /// type it consumes.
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
    /// Bounds limit only AUTHENTICATION keys, as in consensus, and a contract-bound
    /// AUTHENTICATION key is `Denied` outside a batch ([`IdentityPublicKey::can_sign_non_batch`]).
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
            // Drive's batch structure validation: a create deletes the documents it consumes
            // with the key that signs it, so the bounds must allow each consumed type too.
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

/// What `bounds` say about signing for every one of `document_type_names` of `contract_id`, by
/// dpp's `ContractBounds::check_document_type`: `Denied` when no type is named or any lies
/// outside them, and for a group bound the membership of each type.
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
///    [`PLATFORM_SIGNING_KEY_TYPES`], those types in that order, then the rest;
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

/// [`usable_signing_key`] at wall-clock time `now`, in milliseconds since the Unix epoch;
/// `None` when the clock cannot be read.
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
    // The order `usable_signing_key` documents; the weakest level has the highest
    // `SecurityLevel` discriminant (MASTER is 0, MEDIUM 3).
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

/// The first TRANSFER key of `identity` at one of `security_levels` and of one of `key_types`
/// that `signer` can sign with, in the token key order ([`usable_signing_key`]): consensus takes
/// one for a lone token transfer or claim, whatever its contract bounds.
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
/// for a token operation needs the token's group memberships from Platform. A key with an
/// expiry counts as expired when the clock cannot be read, as in [`usable_signing_key`].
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
/// (batch structure validation); then an expired key (fee validation). `key_types`, `purposes`
/// and `security_levels` are the caller's policy: narrowing them refuses keys Platform would
/// accept, with the same error types. For a group-bound AUTHENTICATION key in a batch, this
/// helper leaves the membership decision to Platform at validation time and continues with the
/// expiry and signer checks. Platform also checks the remaining budget.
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

/// Check protocol eligibility before expiry, without consulting the clock or signer.
pub(super) fn check_signing_key_eligibility(
    key: &IdentityPublicKey,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
) -> Result<(), dash_sdk::Error> {
    // Drive's identity-signed validation checks in this order: key type, purpose, security
    // level, disabled. `key_types` narrows the types Platform verifies; it never widens them.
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
        | SigningBoundsCheck::RequiresContractGroupMemberships { .. } => {}
        SigningBoundsCheck::Denied if scope == SigningScope::NonBatch => {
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
    Ok(())
}

/// [`check_signing_key`] at wall-clock time `now`, in milliseconds since the Unix epoch;
/// `None` when the clock cannot be read.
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
    // Last: the token `KeyCheckWitness` takes the signer's yes as this check passing.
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

/// Milliseconds since the Unix epoch, or `None` when the system clock reads before it.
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

/// The AUTHENTICATION key of `identity` at one of `security_levels`, of one of `key_types`,
/// that can sign a `document_type_name` document of `contract_id` now AND that `signer` can
/// sign with, preferred in [`usable_signing_key`]'s order: [`usable_signing_key`] for one
/// document type.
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
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::KeyID;
    use dpp::platform_value::BinaryData;
    use std::collections::{BTreeMap, VecDeque};
    use std::marker::PhantomData;
    use std::rc::Rc;

    thread_local! {
        /// Readings [`wall_clock_ms`] returns on this thread, in order, before it reads the
        /// system clock again. Install them with [`ScriptedClock`].
        pub(super) static SCRIPTED_CLOCK: std::cell::RefCell<VecDeque<Option<u64>>> =
            Default::default();
    }

    /// The clock readings a test scripted for its thread; dropped, even by an unwinding
    /// test, it puts back the readings it replaced.
    ///
    /// Not `Send`: it restores the readings of the thread that installed it.
    pub(crate) struct ScriptedClock(VecDeque<Option<u64>>, PhantomData<Rc<()>>);

    impl ScriptedClock {
        pub(crate) fn install(readings: impl IntoIterator<Item = Option<u64>>) -> Self {
            Self(
                SCRIPTED_CLOCK.with(|clock| clock.replace(readings.into_iter().collect())),
                PhantomData,
            )
        }

        /// The scripted readings not yet read.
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
        assert_eq!(
            wall_clock_ms(),
            Some(1),
            "the outer script is back and the inner reading is gone"
        );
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

    pub(crate) fn identity(keys: Vec<IdentityPublicKey>) -> Identity {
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
            &StoppedKeyTypes::none(),
        )
        .unwrap()
    }

    const LEVELS: [SecurityLevel; 2] = [SecurityLevel::HIGH, SecurityLevel::CRITICAL];
    /// The key types the wallet's own choice reads, as production passes them.
    const TYPES: [KeyType; 6] = WALLET_SIGNING_KEY_TYPES;

    fn hash160(mut key: IdentityPublicKey) -> IdentityPublicKey {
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
                            check_signing_key(
                                selected,
                                &signer,
                                &[purpose],
                                &levels,
                                &TYPES,
                                scope,
                            )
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
        assert_eq!(
            pick(&identity).map(|key| key.id()),
            Some(2),
            "a HIGH requirement signs with the HIGH key, not the lower-id CRITICAL one"
        );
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
        // The default key layout of identities older Dash Evo Tool versions created
        let identity = identity(vec![
            hash160(key(0, SecurityLevel::MASTER)),
            hash160(key(1, SecurityLevel::CRITICAL)),
            hash160(key(2, SecurityLevel::HIGH)),
        ]);
        assert_eq!(
            pick(&identity).map(|key| key.id()),
            Some(2),
            "the weakest level the requirement accepts, among HASH160 keys too"
        );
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
        assert_eq!(
            pick_with_signer(&subject, &[1]).unwrap(),
            Some(1),
            "the signer cannot reach the HIGH key, so the CRITICAL one signs"
        );
    }

    #[test]
    fn should_rank_every_unlimited_key_before_any_limited_one_across_levels() {
        let identity = identity(vec![
            key(1, SecurityLevel::CRITICAL),
            key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        ]);
        assert_eq!(
            pick(&identity).map(|key| key.id()),
            Some(1),
            "a budgeted HIGH key is not spent while an unlimited CRITICAL key qualifies"
        );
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
            Some(2),
            "a document-type bound key cannot act on the rest of the contract"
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

    /// The consensus signature error `error` carries, if it is one.
    pub(crate) fn signature_refusal_of(error: &dash_sdk::Error) -> Option<&SignatureError> {
        match error {
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(error)) => match error.as_ref()
            {
                ConsensusError::SignatureError(error) => Some(error),
                _ => None,
            },
            _ => None,
        }
    }

    /// The purposes `error` names when it is Platform's purpose refusal.
    pub(crate) fn refused_purposes(error: &dash_sdk::Error) -> Option<Vec<Purpose>> {
        match error {
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(error)) => match error.as_ref()
            {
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
        check(&limited, document_scope()).expect("a limited key that has not expired");
        let group_bound = bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::ContractGroup {
                id: Identifier::from(OTHER_CONTRACT),
            }),
        );
        check(&group_bound, document_scope())
            .expect("group membership is left to Platform for an explicit choice");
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
        assert!(matches!(
            check(&key(1, SecurityLevel::MASTER), document_scope())
                .as_ref()
                .err()
                .and_then(signature_refusal_of),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ));
        let mut eddsa = key(1, SecurityLevel::HIGH);
        eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
        assert!(matches!(
            check(&eddsa, document_scope())
                .as_ref()
                .err()
                .and_then(signature_refusal_of),
            Some(SignatureError::InvalidIdentityPublicKeyTypeError(_))
        ));
        let mut disabled = key(1, SecurityLevel::HIGH);
        disabled.set_disabled_at(5);
        assert!(matches!(
            check(&disabled, document_scope())
                .as_ref()
                .err()
                .and_then(signature_refusal_of),
            Some(SignatureError::PublicKeyIsDisabledError(_))
        ));
        let expired = key(1, SecurityLevel::HIGH).with_limits(None, Some(1));
        assert!(matches!(
            signature_error(check(&expired, document_scope())),
            SignatureError::PublicKeyExpiredError(error) if error.expires_at() == 1
        ));
        assert!(matches!(
            signature_error(check(&bound_elsewhere(1), document_scope())),
            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
        ));
        let bound_here = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            }),
        );
        assert!(matches!(
            signature_error(check(&bound_here, SigningScope::NonBatch)),
            SignatureError::ContractBoundedKeyNonBatchError(_)
        ));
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

    /// A document-types scope naming no type covers nothing a bound key could sign, so it
    /// refuses every contract-bound or group-bound AUTHENTICATION key.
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
            assert_eq!(
                no_type.bounds_check(&key),
                SigningBoundsCheck::Denied,
                "{key:?}"
            );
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
            Allowed,
            "bounds limit only AUTHENTICATION keys"
        );
        assert!(matches!(
            document_scope().bounds_check(&group_bound),
            RequiresContractGroupMemberships { contract_group_id, .. } if contract_group_id == group_id
        ));
        assert!(matches!(
            two_document_types().bounds_check(&group_bound),
            RequiresContractGroupMemberships { contract_id, .. } if contract_id == contract
        ));
    }

    #[test]
    fn should_deny_a_non_batch_signature_exactly_when_dpp_says_the_key_cannot_sign_one() {
        // Every purpose dpp decodes, so a purpose added later is covered too.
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
                None,
            )
            .unwrap()
            .map(|key| key.id())
        };
        assert_eq!(
            pick_without_clock(&identity(vec![expiring.clone()])),
            None,
            "without a clock an expiry cannot be told from a passed one"
        );
        let budget_only = key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None);
        assert_eq!(
            pick_without_clock(&identity(vec![expiring.clone(), budget_only])),
            Some(2),
            "a key without an expiry does not need the clock"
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
        assert!(
            matches!(refusal, Err(dash_sdk::Error::Config(_))),
            "an explicit key with an expiry is refused without a clock: {refusal:?}"
        );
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
        assert!(
            matches!(
                token.bounds_check(&group_bound),
                SigningBoundsCheck::RequiresContractGroupMemberships {
                    contract_id: member_contract,
                    ref members,
                    ..
                } if member_contract == contract_id && members == &[ContractGroupMember::Token(3)]
            ),
            "{:?}",
            token.bounds_check(&group_bound)
        );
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
        assert!(
            matches!(
                refusal.as_ref().err().and_then(signature_refusal_of),
                Some(SignatureError::InvalidIdentityPublicKeyTypeError(_))
            ),
            "{refusal:?}"
        );
    }

    /// Drive verifies an identity signature only by these key types; any other is refused with
    /// `InvalidIdentityPublicKeyTypeError`. No `_` arm: a new `KeyType` breaks the build here.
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
                platform_verifies_signatures_by(key_type),
                "{key_type:?}"
            );
        }
        assert!(
            PLATFORM_SIGNING_KEY_TYPES.starts_with(&WALLET_SIGNING_KEY_TYPES),
            "credit selection takes the wallet's own types first, in their order"
        );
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
            assert!(
                matches!(
                    refusal.as_ref().err().and_then(signature_refusal_of),
                    Some(SignatureError::InvalidIdentityPublicKeyTypeError(_))
                ),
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
        assert!(matches!(
            signature_error(check(&expired_elsewhere, document_scope())),
            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
        ));
        let expired_bound_here = bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract {
                id: Identifier::from(CONTRACT),
            }),
        )
        .with_limits(None, Some(1));
        assert!(matches!(
            signature_error(check(&expired_bound_here, SigningScope::NonBatch)),
            SignatureError::ContractBoundedKeyNonBatchError(_)
        ));
    }

    #[test]
    fn should_require_a_create_key_to_cover_the_types_the_create_consumes() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::version::PlatformVersion;

        let dpns = load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("bundled DPNS contract");
        let domain = dpns.document_type_for_name("domain").expect("domain");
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
        assert!(matches!(
            signature_error(check(&bound_to_domain, scope)),
            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
        ));
        assert_eq!(
            scope.bounds_check(&bound_to_dpns),
            SigningBoundsCheck::Allowed
        );
        check(&bound_to_dpns, scope).expect("a key bound to the whole contract signs the create");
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
        assert_eq!(
            picked,
            Some(2),
            "the key bound to the created type only is skipped"
        );
    }

    #[test]
    fn should_name_every_membership_a_group_bound_key_needs_to_create_a_consuming_type() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::version::PlatformVersion;

        let dpns = load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("bundled DPNS contract");
        let domain = dpns.document_type_for_name("domain").expect("domain");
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
        // Resolve the verdict as its docs say, against the memberships DPNS holds in the group.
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

        // Drive also checks the consumed `preorder` type, so `domain` alone is out of bounds.
        assert!(!resolves(std::slice::from_ref(&domain_type)), "{verdict:?}");
        // And it checks the created `domain` type, so `preorder` alone is out of bounds too.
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
        .expect("only Platform can read the group's memberships");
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

    /// While an emergency switch stops a key type, a key of another type signs, whichever
    /// comes first by signature size: an ML_DSA_65 key while ECDSA is stopped, and an
    /// ML_DSA_65 key while ML_DSA_44 is.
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

    /// A key of a stopped type is still taken when no other can sign, so the refusal is
    /// Platform's: when every eligible key is of a stopped type, and when the signer cannot
    /// reach the key of another type.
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

    /// The stopped type comes before every other rule of the order: a key with limits of a
    /// working type signs before a key without limits of a stopped type.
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
                    &WALLET_SIGNING_KEY_TYPES,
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
                            &WALLET_SIGNING_KEY_TYPES,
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
            &WALLET_SIGNING_KEY_TYPES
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

    /// When the clock cannot be read, a group-bound key with an expiry is not counted, as the
    /// group-bound step would not take it either: no memberships read is needed for it. A
    /// group-bound key without an expiry still is.
    #[test]
    fn should_not_count_an_expiring_group_bound_key_without_a_valid_clock() {
        let group_bound = |id: KeyID| {
            bound_key(
                id,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup {
                    id: Identifier::from([0x77; 32]),
                }),
            )
        };
        let counted = |key: IdentityPublicKey| {
            let _clock = ScriptedClock::install([None]);
            has_group_bound_authentication_key(
                &identity(vec![key]),
                &[SecurityLevel::CRITICAL],
                &WALLET_SIGNING_KEY_TYPES,
            )
        };
        assert!(!counted(group_bound(1).with_limits(None, Some(u64::MAX))));
        assert!(counted(group_bound(2)));
    }

    /// The wallet picks only key types Platform checks a signature of.
    #[test]
    fn should_list_only_key_types_a_private_key_signs_for() {
        for key_type in WALLET_SIGNING_KEY_TYPES {
            assert!(key_type.signs_with_private_key(), "{key_type}");
        }
    }
}
