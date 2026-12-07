//! The judgments of a compiled role that need no type naming it, shared by the parse of a
//! type naming the role and the contract-wide checks of its roles.

use crate::data_contract::document_type::permissions::{RoleLeaf, RoleTarget, ACTOR_ID};
use crate::data_contract::document_type::property::{LookupKeySource, WhereBoundRead};
use crate::data_contract::document_type::property_constraints::SystemProperty;
use std::collections::BTreeMap;

/// The longest role name.
const MAX_ROLE_NAME_LENGTH: usize = 64;

/// Whether `name` can name a role: a letter, then up to 63 letters, digits, underscores or
/// hyphens.
pub(in crate::data_contract) fn is_role_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts_with_letter = bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic());
    starts_with_letter
        && name.len() <= MAX_ROLE_NAME_LENGTH
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Whether `property` is a time or height of the acted-on document a role's `where` may bound a
/// value by: one of its creation, which never changes.
fn is_creation_time(property: SystemProperty) -> bool {
    matches!(
        property,
        SystemProperty::CreatedAt
            | SystemProperty::CreatedAtBlockHeight
            | SystemProperty::CreatedAtCoreBlockHeight
    )
}

/// Why `target`, a compiled role, is not one the contract registers, `None` when it is: a
/// lookup reading one property of the acted-on document for two keys; a by-id leaf naming no
/// actor; a `where` bounding by a system time that changes with every write. None of it depends
/// on the protocol version, so it holds whenever a type naming the role is parsed; the
/// version's limit on nesting is judged under full validation only, with the contract's other
/// reference limits. The refusal is the rest of a message naming the role.
pub(in crate::data_contract) fn role_target_refusal(target: &RoleTarget) -> Option<String> {
    target
        .leaves_with_paths()
        .into_iter()
        .find_map(|(leaf_path, leaf)| {
            leaf_refusal(leaf).map(|refusal| {
                format!("{} {refusal}", located(&leaf_path))
                    .trim_start()
                    .to_string()
            })
        })
}

/// Why `leaf`, read in the role grammar, is not one a contract registers, `None` when it is.
fn leaf_refusal(leaf: RoleLeaf) -> Option<String> {
    match leaf {
        RoleLeaf::Lookup(target) => {
            if let Some(lookup) = target
                .as_any_document_reference()
                .and_then(|declaration| declaration.lookup)
            {
                // One acted-on property bound to two keys finds nothing one key would not, and
                // would give the classifier two ways to close one leaf relative to that
                // property, the answer then depending on which it tries first
                let mut readers: BTreeMap<&str, &str> = BTreeMap::new();
                for (key, source) in &lookup.keys {
                    if let LookupKeySource::Property(path) = source {
                        if let Some(first) = readers.insert(path.as_str(), key.as_str()) {
                            return Some(format!(
                                "findBy reads \"{path}\" for both \"{first}\" and \"{key}\": a \
                                 role reads each property of the acted-on document for one key \
                                 at most"
                            ));
                        }
                    }
                }
            }
        }
        RoleLeaf::ById(_) => {
            if !leaf.names_the_actor_by_equality() {
                return Some(format!(
                    "finds a document by id, which names no actor by itself: its where must \
                     hold exactly one equality valued \"{ACTOR_ID}\" ({{ \"$ownerId\": \
                     \"{ACTOR_ID}\" }}, {{ \"$creatorId\": \"{ACTOR_ID}\" }} or an identifier \
                     property)"
                ));
            }
        }
    }
    where_bound_refusal(leaf)
}

/// Why the `where` of `leaf` bounds a value by a system time that changes, `None` when it
/// does not.
fn where_bound_refusal(leaf: RoleLeaf) -> Option<String> {
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        if let Some(WhereBoundRead::System(property)) = condition.bound_read() {
            if !is_creation_time(property) {
                return Some(format!(
                    "bounds where \"{referenced}\" by {}, which changes with every write: a \
                     role bounds by a time of the acted-on document only through $createdAt, \
                     $createdAtBlockHeight or $createdAtCoreBlockHeight",
                    property.name()
                ));
            }
        }
    }
    None
}

/// Where `path` sits, for a message: empty at the top, ` at <path>` below it.
pub(in crate::data_contract) fn located(path: &str) -> String {
    if path.is_empty() {
        String::new()
    } else {
        format!(" at {path}")
    }
}
