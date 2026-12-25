//! A read-only view of who may do what on a document type ([`DocumentTypeAccess`]): its
//! permission rules, the data keywords that read the writer beside them, and its moderator
//! abilities.
//!
//! On a type that declares `permissions` the rules are the declared ones. A type without them
//! keeps its own engine, the shortcut keywords and the owner's implicit rights, and the view
//! gives the rule set those mean, as the book's "Shortcuts as rules" section describes
//! ([`AccessRulesSource::Shortcuts`]):
//!
//! * the owner replaces, deletes, erases, transfers and reprices, and anyone buys, each only
//!   where the type has the capability;
//! * `creationRestrictionMode` gives the create rule: `0` any signer, `1` the contract owner,
//!   `2` none;
//! * an `ownerRefersTo` or `creatorRefersTo` in membership form becomes a role, named for the
//!   keyword, that the create rule names (beside `creationRestrictionMode` `1`, with a `when`
//!   naming the contract owner). A replace rule names it, with the owner check, only where
//!   Drive checks the reference again on every replace (a deletable membership, a `where`
//!   reading the writer, a key read by `$actorId`); otherwise a replace stays the owner's, as it
//!   does on the shortcut type.
//!
//! A declaration with no rule equivalent is listed with why
//! ([`DocumentTypeAccess::without_rule_equivalent`]) and keeps deciding beside the rules shown:
//! one whose role would read a property of the document that can change, or that the role
//! grammar and its registration checks refuse; a membership whose type in this contract
//! expires (`ttl`), which a role stops holding at expiry and a reference only at removal; a
//! `creatorRefersTo` checked again on every replace, which reads the stored creator no rule
//! names; and an expression mixing membership and commitment leaves. A derived role is held to
//! the checks registration makes of a declared one: it is compiled by [`compile_role`], its
//! operand lists repeat no operand, it is judged against the type naming it as a declared role
//! is, and each leaf finding its document in this contract is judged against the type it finds
//! ([`role_source_error`]). A leaf finding its document in another contract is judged against
//! that contract's stored state at registration, which this view does not read, its kind and
//! `ttl` included.
//!
//! Nothing here is consensus, and nothing decides an action: Platform judges a type with
//! permissions by its rules, which read roles and totals from state, and a shortcut type by
//! its own engine.

mod shortcuts;
#[cfg(all(test, feature = "json-conversion", feature = "system_contracts"))]
mod tests;
mod writer_reads;

pub use writer_reads::{WriterRead, WriterReadKeyword};

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::moderation::SettledDeletionRule;
use crate::data_contract::config::role::ContractRole;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::permissions::{
    DocumentPermissions, DocumentTypePermissionsGetters, PermissionRule, PERMISSIONS, RULE_WHEN,
};
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::DataContract;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Value;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(doc)]
use crate::data_contract::document_type::class_methods::{compile_role, role_source_error};

/// Where the rules of a [`DocumentTypeAccess`] come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessRulesSource {
    /// The type declares `permissions` (protocol version 16): its rules decide every action.
    Permissions,
    /// The type declares no `permissions`: its shortcut keywords and the owner's implicit
    /// rights decide, and the rules are what they mean.
    Shortcuts,
}

impl AccessRulesSource {
    /// How the view names the source: `permissions` or `shortcuts`.
    pub fn wire_name(self) -> &'static str {
        match self {
            AccessRulesSource::Permissions => "permissions",
            AccessRulesSource::Shortcuts => "shortcuts",
        }
    }
}

/// One rule of a [`DocumentTypeAccess`].
#[derive(Debug, Clone, PartialEq)]
pub struct AccessRule {
    /// The rule, parsed.
    pub rule: PermissionRule,
    /// The rule's `when` as written, `None` when it always grants: the schema's on a type
    /// with permissions, and on a shortcut type the owner check its role rule carries.
    pub when: Option<Value>,
}

/// The keywords that judge an identity of the document, the writer or the creator, which a
/// shortcut type may hold in membership form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WriterReferenceKeyword {
    /// `ownerRefersTo`: judges the writer.
    OwnerRefersTo,
    /// `creatorRefersTo`: judges the creator, the writer of the create.
    CreatorRefersTo,
}

impl WriterReferenceKeyword {
    /// The keyword as the schema spells it, which is also the name of the role standing for it.
    pub fn wire_name(self) -> &'static str {
        match self {
            WriterReferenceKeyword::OwnerRefersTo => property_names::OWNER_REFERS_TO,
            WriterReferenceKeyword::CreatorRefersTo => property_names::CREATOR_REFERS_TO,
        }
    }
}

/// A role the rules of a [`DocumentTypeAccess`] name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRole {
    /// The role as `config.roles` declares it, or would declare it for a role standing for a
    /// shortcut keyword: the keyword's declaration without `type`, naming the writer
    /// `"$actorId"`.
    pub declaration: ContractRole,
    /// `None` for a role of `config.roles`; the keyword a shortcut type's role stands for.
    pub stands_for: Option<WriterReferenceKeyword>,
}

/// A shortcut keyword with no rule equivalent, which keeps deciding beside the rules shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordWithoutRules {
    /// The keyword.
    pub keyword: WriterReferenceKeyword,
    /// Why no rule says what it says.
    pub reason: String,
}

/// What the contract's moderators may do to the documents of a type
/// (`moderatorAbilities`), read with each key's default applied. Moderation is its own
/// procedure, beside the rules: no rule grants or limits it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModeratorAbilities {
    /// `delete`: the moderators delete documents of the type.
    pub delete: bool,
    /// `deleteWithin`: how many seconds after a document's last change they may, `None` for
    /// no limit.
    pub delete_within_seconds: Option<u32>,
    /// `deleteKeepsRecord`: a deletion leaves a removal record and can be restored.
    pub delete_keeps_record: bool,
    /// `deleteRefundsOwner`: a deletion refunds the document's storage.
    pub delete_refunds_owner: bool,
    /// `deleteSettled`: who approves a deletion past `deleteWithin`.
    pub delete_settled: Option<SettledDeletionRule>,
    /// `deleteKeepsFields`: the property paths a removal record keeps.
    pub delete_keeps_fields: BTreeSet<String>,
    /// `changeFields`: the top-level properties only the moderators write.
    pub change_fields: BTreeSet<String>,
}

impl ModeratorAbilities {
    /// The moderator abilities of `document_type`.
    pub fn of(document_type: DocumentTypeRef) -> Self {
        ModeratorAbilities {
            delete: document_type.documents_can_be_deleted_by_moderators(),
            delete_within_seconds: document_type.documents_can_be_deleted_by_moderators_for(),
            delete_keeps_record: document_type.moderator_deletions_keep_records(),
            delete_refunds_owner: document_type.moderator_deletions_refund_owner(),
            delete_settled: document_type.moderator_settled_deletion(),
            delete_keeps_fields: document_type.moderator_deletion_kept_fields().clone(),
            change_fields: document_type.moderator_changeable_fields().clone(),
        }
    }

    /// Whether the moderators may do nothing to the type's documents: they neither delete them
    /// nor change a field of them.
    pub fn is_empty(&self) -> bool {
        !self.delete && self.change_fields.is_empty()
    }
}

/// Who may do what on a document type, read-only: see the [module](self) documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentTypeAccess {
    /// Where the rules come from.
    pub source: AccessRulesSource,
    /// The rules, by name, in name order.
    pub rules: BTreeMap<String, AccessRule>,
    /// The roles the rules name, by name, in name order.
    pub roles: BTreeMap<String, AccessRole>,
    /// The shortcut keywords no rule says, which keep deciding beside the rules; empty on a
    /// type with permissions.
    pub without_rule_equivalent: Vec<KeywordWithoutRules>,
    /// The data keywords that read the writer, which on a create is the document's owner and
    /// the identity signing: they bind every write they judge, whoever the rules let write, so
    /// they can narrow creation but never widen it.
    pub writer_reads: Vec<WriterRead>,
    /// What the contract's moderators may do to the type's documents.
    pub moderator_abilities: ModeratorAbilities,
}

impl DocumentTypeAccess {
    /// The access view of `contract`'s document type `document_type_name`, roles derived for
    /// a shortcut type with the role grammar `platform_version` selects. Fails for a type the
    /// contract does not hold, and for a contract whose parsed rules and declarations disagree,
    /// which a contract that was built does not.
    pub fn of(
        contract: &DataContract,
        document_type_name: &str,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let document_type = contract.document_type_for_name(document_type_name)?;
        let (source, rules, roles, without_rule_equivalent) = match document_type.permissions() {
            Some(permissions) => {
                let (rules, roles) = declared(contract, document_type, permissions)?;
                (AccessRulesSource::Permissions, rules, roles, Vec::new())
            }
            None => {
                let equivalent =
                    shortcuts::equivalent_rules(contract, document_type, platform_version)?;
                (
                    AccessRulesSource::Shortcuts,
                    equivalent.rules,
                    equivalent.roles,
                    equivalent.without_rule_equivalent,
                )
            }
        };
        Ok(DocumentTypeAccess {
            source,
            rules,
            roles,
            without_rule_equivalent,
            writer_reads: writer_reads::writer_reads(contract.id(), document_type),
            moderator_abilities: ModeratorAbilities::of(document_type),
        })
    }
}

/// The declared rules of `document_type`, each with its `when` as the schema writes it, and the
/// roles of `contract`'s config they name.
#[allow(clippy::type_complexity)]
fn declared(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    permissions: &DocumentPermissions,
) -> Result<(BTreeMap<String, AccessRule>, BTreeMap<String, AccessRole>), ProtocolError> {
    let type_name = document_type.name();
    let declarations = document_type
        .schema()
        .get_optional_value(PERMISSIONS)
        .ok()
        .flatten();
    let mut rules = BTreeMap::new();
    for (name, rule) in &permissions.rules {
        let when = match rule.when {
            None => None,
            Some(_) => Some(
                declarations
                    .and_then(|declarations| declarations.get_optional_value(name).ok().flatten())
                    .and_then(|declared| declared.get_optional_value(RULE_WHEN).ok().flatten())
                    .cloned()
                    .ok_or_else(|| {
                        ProtocolError::CorruptedCodeExecution(format!(
                            "the condition of the permissions rule \"{name}\" of the document \
                             type \"{type_name}\" is missing from its schema"
                        ))
                    })?,
            ),
        };
        rules.insert(
            name.clone(),
            AccessRule {
                rule: rule.clone(),
                when,
            },
        );
    }
    let declared_roles = contract.config().roles();
    let mut roles = BTreeMap::new();
    for name in permissions.roles.keys() {
        let declaration = declared_roles
            .and_then(|declared| declared.get(name))
            .cloned()
            .ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "the document type \"{type_name}\" names the role \"@{name}\", which the \
                     contract's config does not declare"
                ))
            })?;
        roles.insert(
            name.clone(),
            AccessRole {
                declaration,
                stands_for: None,
            },
        );
    }
    Ok((rules, roles))
}
