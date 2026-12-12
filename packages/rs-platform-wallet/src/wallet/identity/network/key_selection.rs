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
mod tests;
