//! The rules a shortcut type's keywords mean (the book's "Shortcuts as rules").

use super::{AccessRole, AccessRule, KeywordWithoutRules, WriterReferenceKeyword};
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::role::v0::ContractRoleV0;
use crate::data_contract::config::role::ContractRole;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::class_methods::{
    changes_hands, compile_role, role_naming_refusal, role_operand_refusal, role_source_error,
    writer_reference_leaf_membership,
};
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::reference::{
    LookupSource, Reference, WhereComparison, WhereCondition,
};
use crate::data_contract::document_type::definition::v0::support::{NameOrConstant, OrderedMap};
use crate::data_contract::document_type::permissions::{
    DocumentAction, PermissionFields, PermissionRule, PermissionSubject, ACTOR_ID,
};
use crate::data_contract::document_type::property_constraints::{
    ConstraintComparison, PropertyConstraint,
};
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use crate::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentTypeRef, LookupKeySource,
};
use crate::data_contract::DataContract;
use crate::document::property_names::OWNER_ID;
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::string_encoding::Encoding;
use platform_value::{platform_value, Identifier, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The rule names of a shortcut type, as the book's "Shortcuts as rules" names them.
const ANYONE_CREATES: &str = "anyoneCreates";
const CONTRACT_OWNER_CREATES: &str = "contractOwnerCreates";
const CONTRACT_OWNER_MEMBER_CREATES: &str = "contractOwnerMemberCreates";
const MEMBERS_CREATE: &str = "membersCreate";
const OWNER_EDITS: &str = "ownerEdits";
const MEMBER_OWNER_EDITS: &str = "memberOwnerEdits";
const OWNER_DELETES: &str = "ownerDeletes";
const OWNER_ERASES: &str = "ownerErases";
const OWNER_TRANSFERS: &str = "ownerTransfers";
const OWNER_PRICES: &str = "ownerPrices";
const ANYONE_BUYS: &str = "anyoneBuys";

/// The `findBy` source naming the referring value, which for a writer or creator reference is
/// the writer or the creator.
const REFERENCE_VALUE: &str = ".";

/// The stored version's owner, as a `when` reads it.
fn stored_owner() -> String {
    format!("$old.{OWNER_ID}")
}

/// The rules a shortcut type's keywords mean, with the roles they name and the keywords no rule
/// says.
#[derive(Debug, Default)]
pub(super) struct EquivalentRules {
    pub(super) rules: BTreeMap<String, AccessRule>,
    pub(super) roles: BTreeMap<String, AccessRole>,
    pub(super) without_rule_equivalent: Vec<KeywordWithoutRules>,
}

impl EquivalentRules {
    fn grant(
        &mut self,
        name: &str,
        subject: PermissionSubject,
        action: DocumentAction,
        when: Option<(PropertyConstraint, Value)>,
    ) {
        let (when, declared) = match when {
            Some((when, declared)) => (Some(when), Some(declared)),
            None => (None, None),
        };
        self.rules.insert(
            name.to_string(),
            AccessRule {
                rule: PermissionRule {
                    subjects: vec![subject],
                    actions: BTreeSet::from([action]),
                    fields: action.takes_fields().then_some(PermissionFields::All),
                    when,
                },
                when: declared,
            },
        );
    }

    fn without(&mut self, keyword: WriterReferenceKeyword, reason: impl Into<String>) {
        self.without_rule_equivalent.push(KeywordWithoutRules {
            keyword,
            reason: reason.into(),
        });
    }
}

/// How an `ownerRefersTo` or `creatorRefersTo` judges the identity it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriterReferenceForm {
    /// An `identity` target: it holds of every writer and reads nothing.
    AnyIdentity,
    /// Every leaf finds a commitment of the writer's own by a function over the document: it
    /// binds the content, and stays beside permissions as data.
    Commitment,
    /// Every leaf finds a membership of the identity: it answers who writes, as a role does.
    Membership,
    /// Membership and commitment leaves in one expression.
    Mixed,
}

/// The form of `target`, a writer or creator reference of a type of the contract
/// `data_contract_id`, its leaves classified as the registration checks of a type with
/// permissions classify them ([`writer_reference_leaf_membership`]).
pub(super) fn writer_reference_form(
    target: &DocumentPropertyReferenceTarget,
    data_contract_id: Identifier,
) -> WriterReferenceForm {
    if matches!(target, DocumentPropertyReferenceTarget::Identity) {
        return WriterReferenceForm::AnyIdentity;
    }
    let leaves = target.leaves_with_paths();
    let memberships = leaves
        .iter()
        .filter(|(_, leaf)| writer_reference_leaf_membership(leaf, data_contract_id).is_some())
        .count();
    if memberships == 0 {
        WriterReferenceForm::Commitment
    } else if memberships == leaves.len() {
        WriterReferenceForm::Membership
    } else {
        WriterReferenceForm::Mixed
    }
}

/// A writer or creator reference in membership form, as the role standing for it.
struct MemberRole {
    keyword: WriterReferenceKeyword,
    declaration: ContractRole,
    /// Whether a replace checks the reference again although it changed nothing it reads
    /// ([`rechecked_on_every_replace`]): then a replace rule names the role.
    rechecked_on_replace: bool,
}

/// The rules the keywords of `document_type`, a type of `contract` without permissions, mean.
pub(super) fn equivalent_rules(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    platform_version: &PlatformVersion,
) -> Result<EquivalentRules, ProtocolError> {
    let mut equivalent = EquivalentRules::default();
    // A batch refuses every document transition on a private type: no rule grants anything
    if document_type.is_private() {
        return Ok(equivalent);
    }

    let mut member = None;
    for (keyword, target) in [
        (
            WriterReferenceKeyword::OwnerRefersTo,
            document_type.owner_reference(),
        ),
        (
            WriterReferenceKeyword::CreatorRefersTo,
            document_type.creator_reference(),
        ),
    ] {
        let Some(target) = target else {
            continue;
        };
        match writer_reference_form(target, contract.id()) {
            WriterReferenceForm::AnyIdentity => {}
            WriterReferenceForm::Commitment => {
                if let Some(reason) = commitment_changing_hands(contract, target) {
                    equivalent.without(keyword, reason);
                }
            }
            WriterReferenceForm::Mixed => equivalent.without(
                keyword,
                "mixes membership and commitment leaves in one expression: a role holds \
                 memberships alone, and a commitment stays beside the rules whole",
            ),
            WriterReferenceForm::Membership => {
                // A type whose documents are never replaced has no replace to check it on
                let rechecked_on_replace =
                    document_type.documents_mutable() && rechecked_on_every_replace(target);
                if keyword == WriterReferenceKeyword::CreatorRefersTo && rechecked_on_replace {
                    equivalent.without(
                        keyword,
                        "is checked again on every replace, for the writer, while it finds the \
                         creator's membership: a role names the identity acting, and no rule \
                         names the stored creator",
                    );
                    continue;
                }
                match role_standing_for(contract, document_type, keyword, platform_version)? {
                    Ok(declaration) => {
                        member = Some(MemberRole {
                            keyword,
                            declaration,
                            rechecked_on_replace,
                        })
                    }
                    Err(reason) => equivalent.without(keyword, reason),
                }
            }
        }
    }

    let role_subject =
        |keyword: WriterReferenceKeyword| PermissionSubject::Role(keyword.wire_name().to_string());
    match (document_type.creation_restriction_mode(), &member) {
        (CreationRestrictionMode::NoRestrictions, None) => equivalent.grant(
            ANYONE_CREATES,
            PermissionSubject::Authenticated,
            DocumentAction::Create,
            None,
        ),
        (CreationRestrictionMode::NoRestrictions, Some(member)) => equivalent.grant(
            MEMBERS_CREATE,
            role_subject(member.keyword),
            DocumentAction::Create,
            None,
        ),
        (CreationRestrictionMode::OwnerOnly, None) => equivalent.grant(
            CONTRACT_OWNER_CREATES,
            PermissionSubject::ContractOwner,
            DocumentAction::Create,
            None,
        ),
        // The contract owner, holding the role: the subjects of one rule are alternatives, so
        // the role is the subject and the contract owner, who never changes, the condition
        (CreationRestrictionMode::OwnerOnly, Some(member)) => {
            let owner_id = contract.owner_id();
            let is_contract_owner = PropertyConstraint::IdentifierCompare {
                comparison: ConstraintComparison::Equal,
                path: ACTOR_ID.to_string(),
                value: owner_id,
            };
            let declared = platform_value!({
                "equal": [ACTOR_ID, { "const": owner_id.to_string(Encoding::Base58) }]
            });
            equivalent.grant(
                CONTRACT_OWNER_MEMBER_CREATES,
                role_subject(member.keyword),
                DocumentAction::Create,
                Some((is_contract_owner, declared)),
            );
        }
        (CreationRestrictionMode::NoCreationAllowed, _) => {}
    }

    if document_type.documents_mutable() {
        match &member {
            // The reference is checked again on every replace, so its role is read on every
            // replace too. The role is open to whoever makes a membership, so the rule carries
            // the owner check, which also makes it mean "owner and member"
            Some(MemberRole {
                keyword: WriterReferenceKeyword::OwnerRefersTo,
                rechecked_on_replace: true,
                ..
            }) => {
                let owner_check = PropertyConstraint::IdentifierCompareProperties {
                    comparison: ConstraintComparison::Equal,
                    left: ACTOR_ID.to_string(),
                    right: stored_owner(),
                };
                let declared = platform_value!({ "equal": [ACTOR_ID, stored_owner()] });
                equivalent.grant(
                    MEMBER_OWNER_EDITS,
                    role_subject(WriterReferenceKeyword::OwnerRefersTo),
                    DocumentAction::Replace,
                    Some((owner_check, declared)),
                );
            }
            // A reference checked on the create alone, or a creator reference, leaves a replace
            // to the owner
            _ => equivalent.grant(
                OWNER_EDITS,
                PermissionSubject::Owner,
                DocumentAction::Replace,
                None,
            ),
        }
    }
    if document_type.documents_can_be_deleted() {
        equivalent.grant(
            OWNER_DELETES,
            PermissionSubject::Owner,
            DocumentAction::Delete,
            None,
        );
    }
    if document_type.documents_can_be_erased() {
        equivalent.grant(
            OWNER_ERASES,
            PermissionSubject::Owner,
            DocumentAction::Erase,
            None,
        );
    }
    if document_type.documents_transferable() != Transferable::Never {
        equivalent.grant(
            OWNER_TRANSFERS,
            PermissionSubject::Owner,
            DocumentAction::Transfer,
            None,
        );
    }
    if document_type.trade_mode() != TradeMode::None {
        equivalent.grant(
            OWNER_PRICES,
            PermissionSubject::Owner,
            DocumentAction::UpdatePrice,
            None,
        );
        equivalent.grant(
            ANYONE_BUYS,
            PermissionSubject::Authenticated,
            DocumentAction::Purchase,
            None,
        );
    }

    // A role is listed only where a rule names it: a membership on a type whose documents are
    // never created names none
    if let Some(member) = member {
        let subject = role_subject(member.keyword);
        if equivalent
            .rules
            .values()
            .any(|rule| rule.rule.names(&subject))
        {
            equivalent.roles.insert(
                member.keyword.wire_name().to_string(),
                AccessRole {
                    declaration: member.declaration,
                    stands_for: Some(member.keyword),
                },
            );
        }
    }
    Ok(equivalent)
}

/// Whether a replace that changes nothing `target`, a writer or creator reference of a type
/// whose documents never change hands, reads checks it again, as Drive's reference validation
/// decides (`binds_a_changed_property` with nothing changed): a leaf finding a deletable
/// document, which may be gone, a `where` reading a value that changes without a write (the
/// writer, or the time of the last update or transfer), or a `findBy` keyed by `$actorId`. An
/// expression is checked again when any leaf is. A lookup whose key a function computes is
/// judged on a create alone. A reference that is not checked again leaves a replace to the
/// owner; one that is, is the role read on every replace.
fn rechecked_on_every_replace(target: &DocumentPropertyReferenceTarget) -> bool {
    if target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup)
        .is_some_and(|lookup| lookup.is_checked_on_create_only(true))
    {
        return false;
    }
    let where_rechecked = || {
        target
            .as_any_document_reference()
            .is_some_and(|declaration| declaration.where_is_rechecked_on_every_replace())
    };
    match target {
        DocumentPropertyReferenceTarget::AnyOf(operands)
        | DocumentPropertyReferenceTarget::AllOf(operands) => {
            operands.operands().iter().any(rechecked_on_every_replace)
        }
        DocumentPropertyReferenceTarget::DeletableDocument { .. }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. } => true,
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { lookup, .. } => {
            where_rechecked()
                || lookup
                    .keys
                    .values()
                    .any(|source| matches!(source, LookupKeySource::ActorId))
        }
        DocumentPropertyReferenceTarget::PermanentDocument { .. }
        | DocumentPropertyReferenceTarget::ModeratedDocument { .. }
        | DocumentPropertyReferenceTarget::ListElement(_) => where_rechecked(),
        // Checked again only when a property they read changed, which the role's frozen reads
        // never do; an identity holds of every writer, and a contract's owner requirement is
        // checked again only on a type whose documents change hands, which a writer
        // reference's never do. Every kind is named, so a new one must be decided here
        DocumentPropertyReferenceTarget::IdentityPublicKey { .. }
        | DocumentPropertyReferenceTarget::DynamicDocument(_)
        | DocumentPropertyReferenceTarget::Contract { .. }
        | DocumentPropertyReferenceTarget::Identity
        | DocumentPropertyReferenceTarget::Token => false,
    }
}

/// Why the commitment `target` finds could not stay beside permissions, `None` when it could:
/// a commitment's type is one of the contract whose documents never change hands, as the
/// registration checks of a type with permissions require.
fn commitment_changing_hands(
    contract: &DataContract,
    target: &DocumentPropertyReferenceTarget,
) -> Option<String> {
    target
        .leaves_with_paths()
        .into_iter()
        .find_map(|(_, leaf)| {
            let declaration = leaf.as_any_document_reference()?;
            let found = contract.document_type_optional_for_name(declaration.document_type_name);
            let never_changes_hands = found.is_some_and(|found| !changes_hands(found));
            (!never_changes_hands).then(|| {
                format!(
                    "finds a commitment of \"{}\", whose documents may change hands: beside \
                 permissions a commitment's type never transfers or trades",
                    declaration.document_type_name
                )
            })
        })
}

/// The role standing for `keyword` of `document_type` in membership form, as `config.roles`
/// would declare it: its declaration without `type`, naming the writer `"$actorId"`. The inner
/// `Err` says why no role does: the protocol version has no roles, or the role compiler, the
/// checks of a role against the type naming it, or those of a leaf against the type of this
/// contract it finds, refuse it. The outer `Err` is an internal error.
fn role_standing_for(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    keyword: WriterReferenceKeyword,
    platform_version: &PlatformVersion,
) -> Result<Result<ContractRole, String>, ProtocolError> {
    if platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .compile_role
        .is_none()
    {
        return Ok(Err(format!(
            "protocol version {} has no document permissions, so no role stands for it",
            platform_version.protocol_version
        )));
    }
    let DocumentTypeRef::V2(declaring) = document_type else {
        // Only a type of the third structure holds a writer or creator reference
        return Ok(Err(
            "is held by a document type structure that has no roles".to_string(),
        ));
    };
    let declared = document_type
        .schema()
        .get_optional_value(keyword.wire_name())
        .ok()
        .flatten()
        .ok_or_else(|| {
            ProtocolError::CorruptedCodeExecution(format!(
                "the {} of the document type \"{}\" is missing from its schema",
                keyword.wire_name(),
                document_type.name()
            ))
        })?;
    let reference: Reference = platform_value::from_value(declared.clone()).map_err(|error| {
        ProtocolError::CorruptedCodeExecution(format!(
            "the {} of the document type \"{}\" does not read as a reference: {error}",
            keyword.wire_name(),
            document_type.name()
        ))
    })?;
    let declaration = match as_role(reference) {
        Ok(declaration) => declaration,
        Err(reason) => return Ok(Err(reason)),
    };
    let role = match ContractRoleV0::try_from(declaration) {
        Ok(role) => ContractRole::V0(role),
        Err(reason) => return Ok(Err(reason)),
    };
    let target = match compile_role(role.declaration(), platform_version)? {
        Ok(target) => target,
        Err(refusal) => return Ok(Err(format!("as a role {refusal}"))),
    };
    // Naming the writer one way may make two operands one
    if let Some(reason) = role_operand_refusal(&target, contract.id(), platform_version)? {
        return Ok(Err(format!("as a role {reason}")));
    }
    if let Some(reason) = role_naming_refusal(
        declaring,
        document_type.name(),
        keyword.wire_name(),
        &target,
        platform_version,
    )? {
        return Ok(Err(reason));
    }
    for (leaf_path, leaf) in target.leaves_with_paths() {
        if !leaf.is_in_contract(contract.id()) {
            continue;
        }
        let Some(found) = contract.document_type_optional_for_name(leaf.document_type_name())
        else {
            continue;
        };
        let at = if leaf_path.is_empty() {
            String::new()
        } else {
            format!(" at {leaf_path}")
        };
        if let Some(reason) = role_source_error(leaf, found) {
            return Ok(Err(format!("as a role{at} {reason}")));
        }
        // A role stops holding at a membership's expiry, a reference finds the membership
        // until the cleanup removes it
        if found.documents_ttl_seconds().is_some() {
            return Ok(Err(format!(
                "finds{at} \"{}\", whose documents expire (ttl): a role stops holding at a \
                 membership's expiry, the reference only once the cleanup removes it",
                found.name()
            )));
        }
    }
    Ok(Ok(role))
}

/// `reference`, a writer or creator reference, as the role standing for it declares it: without
/// `type` in any leaf, and with the writer, `"."` or `"$ownerId"` as a `findBy` source and
/// `"$ownerId"` as a `where` value or bound, named `"$actorId"`. On a create, the one write a
/// creator reference judges, the creator is the writer. A found document's own `$ownerId`, a
/// key, stays.
fn as_role(reference: Reference) -> Result<Reference, String> {
    let names_the_writer = |name: &str| name == REFERENCE_VALUE || name == OWNER_ID;
    let find_by = reference
        .find_by
        .map(|find_by| {
            map_values(find_by, |source| match source {
                LookupSource::Property(name) if names_the_writer(&name) => {
                    LookupSource::Property(ACTOR_ID.to_string())
                }
                source => source,
            })
        })
        .transpose()?;
    let conditions = reference
        .conditions
        .map(|conditions| {
            map_values(conditions, |condition| match condition {
                WhereCondition::Property(name) if name == OWNER_ID => {
                    WhereCondition::Property(ACTOR_ID.to_string())
                }
                WhereCondition::Comparison(WhereComparison::NotEqual(NameOrConstant::Name(
                    name,
                ))) if name == OWNER_ID => WhereCondition::Comparison(WhereComparison::NotEqual(
                    NameOrConstant::Name(ACTOR_ID.to_string()),
                )),
                WhereCondition::Comparison(WhereComparison::Contains(name)) if name == OWNER_ID => {
                    WhereCondition::Comparison(WhereComparison::Contains(ACTOR_ID.to_string()))
                }
                condition => condition,
            })
        })
        .transpose()?;
    let operands = |operands: Option<Vec<Nested<Reference>>>| {
        operands
            .map(|operands| {
                operands
                    .into_iter()
                    .map(|Nested(operand)| as_role(operand).map(Nested))
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()
    };
    let any_of = operands(reference.any_of)?;
    let all_of = operands(reference.all_of)?;
    Ok(Reference {
        target: None,
        find_by,
        conditions,
        any_of,
        all_of,
        ..reference
    })
}

/// `map` with `f` applied to each value, its keys and their order kept.
fn map_values<T>(map: OrderedMap<T>, f: impl Fn(T) -> T) -> Result<OrderedMap<T>, String> {
    OrderedMap::try_from_entries(
        map.into_entries()
            .into_iter()
            .map(|(key, value)| (key, f(value)))
            .collect(),
    )
}
