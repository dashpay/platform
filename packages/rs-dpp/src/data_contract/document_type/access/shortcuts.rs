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
    changes_hands, compile_role, parse_role, role_source_error, writer_reference_leaf_membership,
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
use crate::data_contract::document_type::{DocumentPropertyReferenceTarget, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DataContract;
use crate::document::property_names::OWNER_ID;
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{platform_value, Identifier, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The rule names of a shortcut type, as the book's "Shortcuts as rules" names them.
const ANYONE_CREATES: &str = "anyoneCreates";
const CONTRACT_OWNER_CREATES: &str = "contractOwnerCreates";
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

    let mut member_role = None;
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
                match role_standing_for(contract, document_type, keyword, platform_version)? {
                    Ok(declaration) => member_role = Some((keyword, declaration)),
                    Err(reason) => equivalent.without(keyword, reason),
                }
            }
        }
    }

    let role_subject =
        |keyword: WriterReferenceKeyword| PermissionSubject::Role(keyword.wire_name().to_string());
    match (document_type.creation_restriction_mode(), &member_role) {
        (CreationRestrictionMode::NoRestrictions, None) => equivalent.grant(
            ANYONE_CREATES,
            PermissionSubject::Authenticated,
            DocumentAction::Create,
            None,
        ),
        (CreationRestrictionMode::NoRestrictions, Some((keyword, _))) => equivalent.grant(
            MEMBERS_CREATE,
            role_subject(*keyword),
            DocumentAction::Create,
            None,
        ),
        (CreationRestrictionMode::OwnerOnly, member) => {
            if let Some((keyword, _)) = member {
                equivalent.without(
                    *keyword,
                    "beside creationRestrictionMode 1 the writer must be the contract owner and \
                     hold the role at once: the subjects of one rule are alternatives, and a \
                     when cannot read a role",
                );
                member_role = None;
            }
            equivalent.grant(
                CONTRACT_OWNER_CREATES,
                PermissionSubject::ContractOwner,
                DocumentAction::Create,
                None,
            );
        }
        (CreationRestrictionMode::NoCreationAllowed, _) => {
            // `creatorRefersTo` maps to the create rule alone, and nothing is created
            if matches!(
                member_role,
                Some((WriterReferenceKeyword::CreatorRefersTo, _))
            ) {
                member_role = None;
            }
        }
    }

    if document_type.documents_mutable() {
        match &member_role {
            // The role is open to whoever makes a membership, so its replace rule carries the
            // owner check, which also makes it mean "owner and member"
            Some((WriterReferenceKeyword::OwnerRefersTo, _)) => {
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

    // A role is listed only where a rule names it: `ownerRefersTo` on a type whose documents
    // are neither created nor replaced names none
    if let Some((keyword, declaration)) = member_role.filter(|(keyword, _)| {
        let subject = role_subject(*keyword);
        equivalent
            .rules
            .values()
            .any(|rule| rule.rule.names(&subject))
    }) {
        equivalent.roles.insert(
            keyword.wire_name().to_string(),
            AccessRole {
                declaration,
                stands_for: Some(keyword),
            },
        );
    }
    Ok(equivalent)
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
    if let Err(error) = parse_role(
        declaring,
        document_type.name(),
        keyword.wire_name(),
        &target,
    ) {
        return Ok(Err(match error {
            DataContractError::InvalidContractStructure(message) => message,
            error => error.to_string(),
        }));
    }
    for (leaf_path, leaf) in target.leaves_with_paths() {
        if !leaf.is_in_contract(contract.id()) {
            continue;
        }
        let Some(found) = contract.document_type_optional_for_name(leaf.document_type_name())
        else {
            continue;
        };
        if let Some(reason) = role_source_error(leaf, found) {
            let at = if leaf_path.is_empty() {
                String::new()
            } else {
                format!(" at {leaf_path}")
            };
            return Ok(Err(format!("as a role{at} {reason}")));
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
