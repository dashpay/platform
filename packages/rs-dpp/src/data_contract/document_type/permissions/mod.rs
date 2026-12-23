//! The doctype-level `permissions` keyword: named rules, each granting document actions to
//! subjects, limited to top-level fields and to a condition.
//!
//! ```json
//! "permissions": {
//!   "membersPost":    { "roles": "@member", "actions": ["create"], "fields": ["*"] },
//!   "authorEdits":    { "roles": "$owner", "actions": ["replace"], "fields": ["body", "tags"] },
//!   "authorDeletes":  { "roles": "$owner", "actions": ["delete"] },
//!   "editorsFixTags": {
//!     "roles": "@tagEditor",
//!     "actions": ["replace"],
//!     "fields": ["tags"],
//!     "when": { "equal": ["$old.status", { "const": "published" }] }
//!   }
//! }
//! ```
//!
//! A document type that declares the keyword denies every action no rule grants: owner
//! rights are written out, and an empty object grants nothing, creation included. A rule
//! never widens what the type can do (`documentsMutable`, `canBeDeleted`, `canBeErased`,
//! `transferable`, `tradeMode`), and never bypasses the type's data keywords.
//!
//! A subject is `$contractOwner`, `$owner`, `$creator`, `$authenticated` or `@<role>`, a
//! shared role the contract declares in `config.roles` and the type's rules name. A role is
//! the grammar `ownerRefersTo` takes, plus a by-id form, in this contract or another: whoever a
//! lookup into a membership document type finds for the acting identity ([`RoleTarget`]). Each
//! role a type names is parsed with that type as the declaring one and kept beside its rules
//! ([`DocumentPermissions::roles`]).
//!
//! The `when` of a rule is one `propertyConstraints` condition that may also compare
//! `$actorId` ([`ACTOR_ID`]), the identity that signs the transition.

use crate::data_contract::document_type::property_constraints::{
    ConstraintComparison, PropertyConstraint,
};
use crate::data_contract::document_type::v0::DocumentTypeV0;
use crate::data_contract::document_type::v1::DocumentTypeV1;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{DocumentType, DocumentTypeMutRef, DocumentTypeRef};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

mod authorize;
mod registration;
mod role;

pub use authorize::{
    AuthorizationDecision, AuthorizationRequest, ChangeSet, PriceEffect, SubjectResolver,
    TotalsMoment,
};
pub use registration::registers_document_permissions;
pub use role::{
    RoleDocumentById, RoleLeaf, RoleOperands, RoleTarget, MAX_ROLE_EXPRESSION_DECODE_DEPTH,
};

/// The doctype-level keyword declaring a document type's permission rules.
pub const PERMISSIONS: &str = "permissions";
/// The key of a rule naming its subjects: one subject, or a list of them.
pub const RULE_ROLES: &str = "roles";
/// The key of a rule listing the actions it grants.
pub const RULE_ACTIONS: &str = "actions";
/// The key of a rule listing the top-level properties a create may set, or a replace change.
pub const RULE_FIELDS: &str = "fields";
/// The key of a rule's condition.
pub const RULE_WHEN: &str = "when";
/// The `fields` entry granting every top-level property but the moderators' own.
pub const ALL_FIELDS: &str = "*";
/// The prefix of a subject naming a shared role of the contract.
pub const ROLE_PREFIX: &str = "@";
/// The operand of a permission condition naming the identity that signs the transition.
pub const ACTOR_ID: &str = "$actorId";

/// A document action a permission rule may grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocumentAction {
    /// Write a document that does not exist yet.
    Create,
    /// Replace a stored document.
    Replace,
    /// Delete a stored document.
    Delete,
    /// Begin erasing the retained revisions of a deleted document.
    Erase,
    /// Hand a document to another owner.
    Transfer,
    /// Set the price a document sells at.
    UpdatePrice,
    /// Buy a document at its price.
    Purchase,
}

impl DocumentAction {
    /// Every action, in the order rules list them.
    pub const ALL: [DocumentAction; 7] = [
        DocumentAction::Create,
        DocumentAction::Replace,
        DocumentAction::Delete,
        DocumentAction::Erase,
        DocumentAction::Transfer,
        DocumentAction::UpdatePrice,
        DocumentAction::Purchase,
    ];

    /// How a rule spells the action: as `tokenCost` and `actionFees` spell their keys, and
    /// `erase`.
    pub fn wire_name(self) -> &'static str {
        match self {
            DocumentAction::Create => "create",
            DocumentAction::Replace => "replace",
            DocumentAction::Delete => "delete",
            DocumentAction::Erase => "erase",
            DocumentAction::Transfer => "transfer",
            DocumentAction::UpdatePrice => "update_price",
            DocumentAction::Purchase => "purchase",
        }
    }

    /// The action a rule spells `name`, `None` for a name that is no action.
    pub fn from_wire_name(name: &str) -> Option<DocumentAction> {
        DocumentAction::ALL
            .into_iter()
            .find(|action| action.wire_name() == name)
    }

    /// Whether a rule granting the action names the fields it covers: a create sets them,
    /// a replace changes them. The other actions change no property.
    pub fn takes_fields(self) -> bool {
        matches!(self, DocumentAction::Create | DocumentAction::Replace)
    }
}

impl fmt::Display for DocumentAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wire_name())
    }
}

/// Who a permission rule is for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PermissionSubject {
    /// `$contractOwner`: the owner of the contract.
    ContractOwner,
    /// `$owner`: the document's owner, the stored one, or on create the writer.
    Owner,
    /// `$creator`: the document's creator, or on create the writer.
    Creator,
    /// `$authenticated`: any identity that signs the transition.
    Authenticated,
    /// `@<role>`: a member of the contract's shared role of that name.
    Role(String),
}

impl PermissionSubject {
    /// `$contractOwner`.
    pub const CONTRACT_OWNER: &'static str = "$contractOwner";
    /// `$owner`.
    pub const OWNER: &'static str = "$owner";
    /// `$creator`.
    pub const CREATOR: &'static str = "$creator";
    /// `$authenticated`.
    pub const AUTHENTICATED: &'static str = "$authenticated";

    /// The subject a rule spells `name`: one of the four system subjects, or `@` and a role
    /// name. `None` for anything else.
    pub fn from_wire_name(name: &str) -> Option<PermissionSubject> {
        match name {
            Self::CONTRACT_OWNER => Some(PermissionSubject::ContractOwner),
            Self::OWNER => Some(PermissionSubject::Owner),
            Self::CREATOR => Some(PermissionSubject::Creator),
            Self::AUTHENTICATED => Some(PermissionSubject::Authenticated),
            name => name
                .strip_prefix(ROLE_PREFIX)
                .filter(|role| !role.is_empty())
                .map(|role| PermissionSubject::Role(role.to_string())),
        }
    }

    /// The role the subject names, `None` for a system subject.
    pub fn role(&self) -> Option<&str> {
        match self {
            PermissionSubject::Role(role) => Some(role),
            _ => None,
        }
    }
}

impl fmt::Display for PermissionSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PermissionSubject::ContractOwner => f.write_str(Self::CONTRACT_OWNER),
            PermissionSubject::Owner => f.write_str(Self::OWNER),
            PermissionSubject::Creator => f.write_str(Self::CREATOR),
            PermissionSubject::Authenticated => f.write_str(Self::AUTHENTICATED),
            PermissionSubject::Role(role) => write!(f, "{ROLE_PREFIX}{role}"),
        }
    }
}

/// The top-level properties a rule granting a create or a replace covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionFields {
    /// `["*"]`: every top-level property but those its moderators change
    /// (`moderatorAbilities.changeFields`).
    All,
    /// The named top-level properties.
    Named(BTreeSet<String>),
}

impl PermissionFields {
    /// Whether the rule covers the top-level property `field`, on a type whose moderators
    /// change `moderator_fields`.
    pub fn covers(&self, field: &str, moderator_fields: &BTreeSet<String>) -> bool {
        match self {
            PermissionFields::All => !moderator_fields.contains(field),
            PermissionFields::Named(fields) => fields.contains(field),
        }
    }
}

/// One named rule of a document type's `permissions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRule {
    /// Who the rule is for, as listed: any one of them qualifies.
    pub subjects: Vec<PermissionSubject>,
    /// What the rule grants.
    pub actions: BTreeSet<DocumentAction>,
    /// What a create or a replace it grants may set or change; `Some` exactly when it
    /// grants one of them.
    pub fields: Option<PermissionFields>,
    /// The condition under which the rule grants, `None` for always.
    pub when: Option<PropertyConstraint>,
}

impl PermissionRule {
    /// Whether the rule grants `action`.
    pub fn grants(&self, action: DocumentAction) -> bool {
        self.actions.contains(&action)
    }

    /// Whether the rule covers every one of the top-level properties `fields`, on a type whose
    /// moderators change `moderator_fields`: what a create it grants sets, or a replace changes.
    /// Rules never combine, so a write needs one rule covering all of them. A rule that has
    /// `fields` covers a write setting none. The actions are not read: the caller passes a rule
    /// granting the action it judges ([`DocumentPermissions::rules_granting`]).
    pub fn covers<'a>(
        &self,
        fields: impl IntoIterator<Item = &'a str>,
        moderator_fields: &BTreeSet<String>,
    ) -> bool {
        self.fields.as_ref().is_some_and(|covered| {
            fields
                .into_iter()
                .all(|field| covered.covers(field, moderator_fields))
        })
    }

    /// Whether `subject` is one of the rule's subjects.
    pub fn names(&self, subject: &PermissionSubject) -> bool {
        self.subjects.contains(subject)
    }

    /// The roles the rule names, as listed.
    pub fn roles(&self) -> impl Iterator<Item = &str> + '_ {
        self.subjects.iter().filter_map(PermissionSubject::role)
    }
}

/// A document type's `permissions`: its rules by name, in name order, and the shared roles
/// they name, each parsed with the type as the declaring one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentPermissions {
    /// The rules, by name.
    pub rules: BTreeMap<String, PermissionRule>,
    /// The roles the rules name, by name, each the target a lookup for the acting identity
    /// resolves against.
    pub roles: BTreeMap<String, RoleTarget>,
}

impl DocumentPermissions {
    /// The rules granting `action`, in name order.
    pub fn rules_granting(
        &self,
        action: DocumentAction,
    ) -> impl Iterator<Item = (&String, &PermissionRule)> + '_ {
        self.rules
            .iter()
            .filter(move |(_, rule)| rule.grants(action))
    }
}

/// Whether `condition` is the equality of `$actorId` and `owner` (`$old.$ownerId` or
/// `$ownerId`), either way round: the owner check, which says who acts and nothing of the
/// document.
pub(in crate::data_contract) fn is_owner_check(
    condition: &PropertyConstraint,
    owner: &str,
) -> bool {
    match condition {
        PropertyConstraint::IdentifierCompareProperties {
            comparison,
            left,
            right,
        } => {
            *comparison == ConstraintComparison::Equal
                && ((left == ACTOR_ID && right == owner) || (left == owner && right == ACTOR_ID))
        }
        _ => false,
    }
}

/// The permissions of a document type.
pub trait DocumentTypePermissionsGetters {
    /// The type's `permissions`, `None` for a type that declares none, whose access follows
    /// the shortcut keywords.
    fn permissions(&self) -> Option<&DocumentPermissions>;
}

/// Only a [`DocumentTypeV2`] declares permissions.
impl DocumentTypePermissionsGetters for DocumentTypeV0 {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        None
    }
}

/// Only a [`DocumentTypeV2`] declares permissions.
impl DocumentTypePermissionsGetters for DocumentTypeV1 {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        None
    }
}

impl DocumentTypePermissionsGetters for DocumentTypeV2 {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        self.permissions.as_ref()
    }
}

impl DocumentTypePermissionsGetters for DocumentType {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        match self {
            DocumentType::V0(_) | DocumentType::V1(_) => None,
            DocumentType::V2(v2) => v2.permissions(),
        }
    }
}

impl DocumentTypePermissionsGetters for DocumentTypeRef<'_> {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        match self {
            DocumentTypeRef::V0(_) | DocumentTypeRef::V1(_) => None,
            DocumentTypeRef::V2(v2) => v2.permissions(),
        }
    }
}

impl DocumentTypePermissionsGetters for DocumentTypeMutRef<'_> {
    fn permissions(&self) -> Option<&DocumentPermissions> {
        match self {
            DocumentTypeMutRef::V0(_) | DocumentTypeMutRef::V1(_) => None,
            DocumentTypeMutRef::V2(v2) => v2.permissions(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_spell_every_action_as_token_cost_keys_spell_them() {
        for action in DocumentAction::ALL {
            assert_eq!(
                DocumentAction::from_wire_name(action.wire_name()),
                Some(action)
            );
        }
        // `update_price` is spelled as `tokenCost` and `actionFees` spell it; a camel case
        // spelling would grant nothing, so it names no action
        assert_eq!(DocumentAction::from_wire_name("updatePrice"), None);
        assert_eq!(DocumentAction::from_wire_name("read"), None);
    }

    /// A create sets properties and a replace changes them; no other action touches one.
    #[test]
    fn should_name_fields_only_for_create_and_replace() {
        let taking_fields: Vec<&str> = DocumentAction::ALL
            .into_iter()
            .filter(|action| action.takes_fields())
            .map(DocumentAction::wire_name)
            .collect();
        assert_eq!(taking_fields, ["create", "replace"]);
    }

    #[test]
    fn should_read_system_subjects_and_roles() {
        assert_eq!(
            PermissionSubject::from_wire_name("$contractOwner"),
            Some(PermissionSubject::ContractOwner)
        );
        assert_eq!(
            PermissionSubject::from_wire_name("@editors"),
            Some(PermissionSubject::Role("editors".to_string()))
        );
        // A bare `@`, an unknown `$` name and a bare word name no subject
        assert_eq!(PermissionSubject::from_wire_name("@"), None);
        assert_eq!(PermissionSubject::from_wire_name("$moderators"), None);
        assert_eq!(PermissionSubject::from_wire_name("editors"), None);
    }

    #[test]
    fn should_leave_moderator_fields_out_of_every_field() {
        let moderator_fields = BTreeSet::from(["status".to_string()]);
        assert!(PermissionFields::All.covers("reason", &moderator_fields));
        assert!(!PermissionFields::All.covers("status", &moderator_fields));
        let named = PermissionFields::Named(BTreeSet::from(["reason".to_string()]));
        assert!(named.covers("reason", &moderator_fields));
        assert!(!named.covers("other", &moderator_fields));
    }
}
