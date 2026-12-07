//! The registration checks of document permissions that read more than one document type of
//! the contract, run once every type is parsed, under full validation only.
//!
//! * **The roles.** At most `max_contract_roles`, each named by a letter and up to 63 letters,
//!   digits, underscores or hyphens, declared in the role grammar and held to the limits of a
//!   reference expression. Each leaf of a role in this contract finds a document type of the
//!   contract that is permanent or deletable by its own kind (a leaf names none), through a
//!   unique index whose properties are frozen once written, and reads nothing under a field the source type's moderators change: otherwise
//!   moderators could grant or revoke the role on documents they do not own. A leaf naming
//!   another contract is checked against that contract's stored state at registration, which
//!   this module cannot read.
//! * **Open and closed roles** ([`Classifier`]). A role is closed when nobody but the contract
//!   owner, or a closed role, can put a member into it or change what it reads; closed relative
//!   to a scope key `p` when every member is appointed by the owner of the scope document the
//!   acted-on document names in `p`, directly or through staff, or by the contract owner,
//!   directly or through closed roles. A rule naming a role closed in neither way grants a
//!   create, or acts on the actor's own documents only: its `when` carries the owner check its
//!   actions need ([`owner_check_error`]).
//! * **Consume.** A reference consuming a document of a type with permissions deletes it as
//!   its owner would, without a delete transition, so that type must grant `$owner` an
//!   unconditional delete: the decision a delete by the owner would get is then always
//!   "permitted", and skipping it changes nothing.
//! * **Commitments.** An `ownerRefersTo` or `creatorRefersTo` beside permissions finds a
//!   commitment of the contract whose documents never change hands, so that only the type of
//!   the commitment answers who may commit.

use super::super::{
    validate_property_constraint_aggregates_with, where_condition_literal_error,
    AggregateKeyGrammar, AggregateRules, ContractDefinitions, AGGREGATE_KEY_GRAMMAR_V0,
    AGGREGATE_KEY_GRAMMAR_V1,
};
use super::roles::{compile_role, is_role_name, role_target_refusal};
use super::{
    carries_owner_check, changes_hands, is_frozen, shortcut_creation_is_contract_owners,
    system_value_is_frozen,
};
use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters, PermissionSubject,
    RoleLeaf, RoleTarget, ACTOR_ID, PERMISSIONS,
};
use crate::data_contract::document_type::property::{
    is_referenced_system_agreement_property, is_transient, typed_array_property,
    DocumentPropertyType, DocumentReferenceKind, LookupKeySource, WhereCondition,
    WhereContainsBound, WhereLiteralKind, WhereNotEqualBound,
};
use crate::data_contract::document_type::property_constraints::{
    PropertyConstraint, STORED_OWNER_ID,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{
    property_names, ContractSchemaDefinitions, DocumentType, DocumentTypeRef,
};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{CREATOR_ID, OWNER_ID};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The contract-wide registration checks of document permissions, versioned on
/// `validate_permissions`: `None` refuses nothing, on versions that parse no permissions.
/// `data_contract_system_version` and `schema_defs` are the contract's own, which the role
/// checks read its types by.
pub(in crate::data_contract) fn validate_contract_permissions(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    schema_defs: Option<&BTreeMap<String, Value>>,
    definitions: Option<ContractDefinitions<'_>>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        None => Ok(()),
        Some(0) => {
            let compiled_roles = compiled_roles(config, platform_version)?;
            validate_contract_permissions_v0(
                document_types,
                config,
                &compiled_roles,
                data_contract_id,
                data_contract_system_version,
                schema_defs,
                definitions,
                permission_aggregate_grammar(platform_version)?,
                platform_version,
            )
            .map_err(consensus_or_protocol_data_contract_error)
        }
        // Only a mis-built table selects an unknown generation: an internal error
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_contract_permissions".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Each role `config` declares, compiled ([`compile_role`]), or the refusal of its declaration.
/// The outer error is an internal one, a table that compiles no role.
type CompiledRoles = BTreeMap<String, Result<RoleTarget, String>>;

fn compiled_roles(
    config: &DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<CompiledRoles, ProtocolError> {
    let declared = config.roles().into_iter().flatten();
    // More roles than a contract may declare are refused by their count, none compiled
    let max_roles = usize::from(platform_version.system_limits.max_contract_roles);
    if config.roles().is_some_and(|roles| roles.len() > max_roles) {
        return Ok(CompiledRoles::new());
    }
    declared
        .map(|(name, role)| {
            compile_role(role.declaration(), platform_version).map(|target| (name.clone(), target))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn validate_contract_permissions_v0(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    compiled_roles: &CompiledRoles,
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    schema_defs: Option<&BTreeMap<String, Value>>,
    definitions: Option<ContractDefinitions<'_>>,
    aggregate_grammar: &AggregateKeyGrammar,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    // A `when` reads its totals as a rule of the type does, one granting a create judging
    // that write
    validate_property_constraint_aggregates_with(
        document_types,
        schema_defs,
        definitions,
        aggregate_grammar,
        &permission_aggregate_rules,
    )?;
    let limits = &platform_version.system_limits;
    let structure = |message: String| DataContractError::InvalidContractStructure(message);
    let mut budget = StepBudget::new(limits.max_role_classification_steps);

    // The roles as the config declares them, each compiled, borrowed from the compilation
    let mut roles: BTreeMap<&str, &RoleTarget> = BTreeMap::new();
    if let Some(declared) = config.roles() {
        let max_roles = limits.max_contract_roles;
        if declared.len() > usize::from(max_roles) {
            return Err(structure(format!(
                "config.roles declares {} roles, above the maximum of {max_roles}",
                declared.len()
            )));
        }
        for (name, compiled) in compiled_roles {
            if !is_role_name(name) {
                return Err(structure(format!(
                    "config.roles names a role \"{name}\", but a role name is a letter, then up \
                     to 63 letters, digits, underscores or hyphens"
                )));
            }
            let target = compiled
                .as_ref()
                .map_err(|refusal| structure(format!("config.roles role \"{name}\" {refusal}")))?;
            if let Some(refusal) = role_target_refusal(target) {
                return Err(structure(format!("config.roles role \"{name}\" {refusal}")));
            }
            budget.charge(target.leaf_count())?;
            // Every declared role, named by a rule or not, is a reference expression the
            // contract keeps, held to the limits of any, as the references are where the
            // build validates
            #[cfg(feature = "validation")]
            if let Some(reason) = role_expression_error(
                target,
                data_contract_id,
                limits.max_reference_expression_depth,
                limits.max_reference_operands,
            ) {
                return Err(structure(format!(
                    "config.roles role \"{name}\" declares a reference {reason}"
                )));
            }
            roles.insert(name.as_str(), target);
        }
    }

    let types: BTreeMap<&str, &DocumentTypeV2> = document_types
        .iter()
        .filter_map(|(name, document_type)| match document_type {
            DocumentType::V2(v2) => Some((name.as_str(), v2)),
            DocumentType::V0(_) | DocumentType::V1(_) => None,
        })
        .collect();

    for (role, target) in &roles {
        budget.charge(target.leaf_count())?;
        let contract = SourceContract {
            id: data_contract_id,
            system_version: data_contract_system_version,
            config_version: config.version(),
            schema_defs,
        };
        validate_role_sources(role, target, &types, &contract, platform_version)?;
    }
    // The index a role's lookup finds its members through, judged with each type naming the
    // role, whose values fill the key beside the acting identity, as an ownerRefersTo's is
    for (type_name, document_type) in &types {
        let Some(permissions) = &document_type.permissions else {
            continue;
        };
        for (role, target) in &permissions.roles {
            budget.charge(target.leaf_count())?;
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let RoleLeaf::Lookup(lookup_target) = leaf else {
                    continue;
                };
                if !leaf.is_in_contract(data_contract_id) {
                    continue;
                }
                let Some(declaration) = lookup_target.as_any_document_reference() else {
                    continue;
                };
                let (Some(lookup), Some(source)) = (
                    declaration.lookup,
                    types.get(declaration.document_type_name),
                ) else {
                    continue;
                };
                if let Some(reason) = lookup.referenced_side_error(
                    DocumentTypeRef::V2(document_type),
                    None,
                    DocumentTypeRef::V2(source),
                ) {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(structure(format!(
                        "document type \"{type_name}\" names the role \"@{role}\"{at}, whose \
                         findBy {reason}"
                    )));
                }
            }
        }
    }

    let max_depth = limits.max_role_delegation_depth;
    let mut classifier = Classifier::new(&roles, &types, data_contract_id, max_depth, budget);

    for (type_name, document_type) in &types {
        let Some(permissions) = &document_type.permissions else {
            continue;
        };
        for (rule_name, rule) in &permissions.rules {
            let mut open_role = None;
            for role in rule.roles() {
                if !classifier.is_closed(role)? {
                    open_role = Some(role);
                    break;
                }
            }
            let Some(open_role) = open_role else {
                continue;
            };
            if let Some(reason) = owner_check_error(&rule.actions, rule.when.as_ref()) {
                return Err(structure(format!(
                    "document type \"{type_name}\" permissions rule \"{rule_name}\" names the \
                     open role \"@{open_role}\", which anyone may enrol in, so {reason}"
                )));
            }
        }
    }

    validate_consumes(document_types, &types, data_contract_id)?;
    validate_commitment_targets(&types)?;
    Ok(())
}

/// Why the role `target`, declared in the contract `contract_id`, breaks the limits on
/// reference expressions, `None` when it keeps them: at most `max_depth` combinators on any path
/// to a leaf, at most `max_operands` operands in a list, and no operand repeating an earlier one
/// of its list, a leaf naming `contract_id` taken as the same as one that omits it. The rules and
/// messages of the shipped references' check, on a role's own expressions, which may hold the
/// by-id leaves the shipped grammar has no place for.
#[cfg(feature = "validation")]
fn role_expression_error(
    target: &RoleTarget,
    contract_id: Identifier,
    max_depth: u16,
    max_operands: u16,
) -> Option<String> {
    let depth = target.expression_depth();
    if depth > usize::from(max_depth) {
        return Some(format!(
            "expression nested {depth} deep, above the maximum of {max_depth}"
        ));
    }
    for (list_path, operands) in target.operand_lists() {
        let count = operands.len();
        if count > usize::from(max_operands) {
            return Some(format!(
                "{list_path} of {count} operands, above the maximum of {max_operands}"
            ));
        }
        let normalized: Vec<RoleTarget> = operands
            .iter()
            .map(|operand| operand.with_own_contract_id_omitted(contract_id))
            .collect();
        for (index, operand) in normalized.iter().enumerate() {
            if normalized[..index].contains(operand) {
                return Some(format!(
                    "{list_path} whose operand {index} repeats an earlier one"
                ));
            }
        }
    }
    None
}

/// The keys and values a `countOf` or `sumOf` of a permission condition may name and bind:
/// those of the `parse_property_constraints` version that parsed it. An unknown version is a
/// mis-built table, an internal error: the type's own rules, judged first with the same
/// version, would have met it already.
fn permission_aggregate_grammar(
    platform_version: &PlatformVersion,
) -> Result<&'static AggregateKeyGrammar, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .parse_property_constraints
    {
        None | Some(0) => Ok(&AGGREGATE_KEY_GRAMMAR_V0),
        Some(1) => Ok(&AGGREGATE_KEY_GRAMMAR_V1),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_contract_permissions (parse_property_constraints)".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}

/// The `when` of each permission rule of `declaring`, as a rule an aggregate check reads: a
/// rule granting a create judges that write.
fn permission_aggregate_rules(declaring: &DocumentType) -> AggregateRules<'_> {
    declaring
        .permissions()
        .into_iter()
        .flat_map(|permissions| permissions.rules.iter())
        .filter_map(|(name, rule)| {
            let when = rule.when.as_ref()?;
            Some((
                PERMISSIONS,
                rule.grants(DocumentAction::Create),
                (name, when),
            ))
        })
        .collect()
}

/// Each leaf of the role `role`, `target`, that finds its document in the contract
/// `data_contract_id`, against the type it finds: a document type of the contract of the kind
/// the leaf declares, found through a unique index whose properties are frozen on it, reading
/// nothing under a field its moderators change. A leaf naming another contract is judged
/// against that contract's stored state at registration.
fn validate_role_sources(
    role: &str,
    target: &RoleTarget,
    types: &BTreeMap<&str, &DocumentTypeV2>,
    contract: &SourceContract,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let error = |at: &str, message: String| {
        let at = if at.is_empty() {
            String::new()
        } else {
            format!(" {at}")
        };
        DataContractError::InvalidContractStructure(format!(
            "config.roles role \"{role}\"{at} {message}"
        ))
    };
    for (leaf_path, leaf) in target.leaves_with_paths() {
        if !leaf.is_in_contract(contract.id) {
            continue;
        }
        let source_name = leaf.document_type_name();
        let Some(source) = types.get(source_name) else {
            return Err(error(
                &leaf_path,
                format!("finds \"{source_name}\", which is no document type of the contract"),
            ));
        };
        let source = DocumentTypeRef::V2(source);
        if let Some(reason) = role_source_error(leaf, source) {
            return Err(error(&leaf_path, reason));
        }
        let records_creator_id = source
            .should_use_creator_id(
                contract.system_version,
                contract.config_version,
                platform_version,
            )
            .map_err(|protocol_error| DataContractError::Unsupported(protocol_error.to_string()))?;
        if let Some(refusal) = role_where_referenced_side_error(
            leaf,
            source,
            records_creator_id,
            ContractSchemaDefinitions::of_schema_defs(contract.schema_defs),
        )? {
            return Err(error(
                &leaf_path,
                format!(
                    "compares where \"{}\" with {} on \"{source_name}\": {}",
                    refusal.referenced, refusal.entry, refusal.reason
                ),
            ));
        }
    }
    Ok(())
}

/// The contract a role's leaves in it find their members in, as its types are read: its id,
/// its system and config versions and its `$defs`.
struct SourceContract<'a> {
    id: Identifier,
    system_version: u16,
    config_version: u16,
    schema_defs: Option<&'a BTreeMap<String, Value>>,
}

/// A `where` entry of a role leaf that cannot hold on the side it reads of the found document:
/// the entry, the property of the found document it reads, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleWhereRefusal {
    pub entry: RoleWhereEntry,
    pub referenced: String,
    pub reason: String,
}

/// The `where` entry of a [`RoleWhereRefusal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleWhereEntry {
    /// An equality, by the value it compares the found document's property with, as the role
    /// writes it: a property of the acted-on document, or `$actorId`, the acting identity.
    Equality(String),
    /// Any other condition, as the role writes it: `$actorId` for the acting identity.
    Condition(String),
}

impl RoleWhereEntry {
    /// The referring side as a structured error names it: the property, or `$actorId`, an
    /// equality compares with, or the condition as written.
    pub fn referring(&self) -> &str {
        match self {
            RoleWhereEntry::Equality(referring) | RoleWhereEntry::Condition(referring) => referring,
        }
    }
}

impl fmt::Display for RoleWhereEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleWhereEntry::Equality(referring) => write!(f, "\"{referring}\""),
            RoleWhereEntry::Condition(condition) => write!(f, "{condition}"),
        }
    }
}

/// Why a `where` entry of the role leaf `leaf` cannot hold on the side it reads of `source`, the
/// type the leaf finds its document in (whose documents record a creator id when
/// `source_records_creator_id`, and whose contract's `$defs` are `source_definitions`), `None`
/// when every entry can. What it judges needs no type naming the role, which may come later:
/// each entry reads a property the type defines and stores, or `$ownerId`, `$creatorId` (one
/// it records) or `$id`; an equality reads no object, and a typed array only of elements a
/// `where` entry compares; a `contains` or `containsAll` reads such a typed array; any other
/// entry reads a single value, a literal is one it can hold, and an ordering compares integers.
/// Shared by the leaves of this contract, judged with full validation, and those of another,
/// judged against that contract's stored state at registration.
pub fn role_where_referenced_side_error(
    leaf: RoleLeaf,
    source: DocumentTypeRef,
    source_records_creator_id: bool,
    source_definitions: ContractSchemaDefinitions,
) -> Result<Option<RoleWhereRefusal>, DataContractError> {
    const FLOATS: &str =
        "the referenced typed array holds floats, which a where entry does not compare";
    let refusal = |entry: RoleWhereEntry, referenced: &str, reason: &str| {
        Some(RoleWhereRefusal {
            entry,
            referenced: referenced.to_string(),
            reason: reason.to_string(),
        })
    };
    for (referring, referenced) in leaf.property_agreement().into_iter().flatten() {
        let entry = RoleWhereEntry::Equality(referring.to_string());
        if referenced.starts_with('$') && !is_referenced_system_agreement_property(referenced) {
            return Ok(refusal(
                entry,
                referenced,
                "only the referenced document's $ownerId, $creatorId and $id system properties \
                 may be agreed with",
            ));
        }
        if let Some(reason) =
            where_referenced_side_unread_error(source, referenced, source_records_creator_id)
        {
            return Ok(refusal(entry, referenced, reason));
        }
        match source
            .flattened_properties()
            .get(referenced)
            .map(|property| &property.property_type)
        {
            Some(DocumentPropertyType::Object(_)) => {
                return Ok(refusal(
                    entry,
                    referenced,
                    "agreement properties must be plain values, not object containers",
                ))
            }
            Some(DocumentPropertyType::TypedArray(list))
                if WhereLiteralKind::of(&list.item_type).is_none() =>
            {
                return Ok(refusal(entry, referenced, FLOATS))
            }
            _ => {}
        }
    }
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        let entry = RoleWhereEntry::Condition(condition.to_string());
        if let Some(reason) =
            where_referenced_side_unread_error(source, referenced, source_records_creator_id)
        {
            return Ok(refusal(entry, referenced, reason));
        }
        if condition.reads_a_list() {
            let Some(list) = typed_array_property(source.flattened_properties(), referenced) else {
                return Ok(refusal(
                    entry,
                    referenced,
                    "contains and containsAll read the elements of a typed array, and the \
                     referenced property is none",
                ));
            };
            if WhereLiteralKind::of(&list.item_type).is_none() {
                return Ok(refusal(entry, referenced, FLOATS));
            }
            continue;
        }
        let Some(literal_kind) = WhereLiteralKind::of_referenced(source, referenced) else {
            return Ok(refusal(
                entry,
                referenced,
                "the referenced property holds no single value a where entry compares: a float, \
                 an object or an array",
            ));
        };
        if let Some(reason) = where_condition_literal_error(
            source,
            source_definitions,
            referenced,
            literal_kind,
            condition,
        )? {
            return Ok(refusal(entry, referenced, &reason));
        }
        if matches!(condition, WhereCondition::Ordering { .. })
            && literal_kind != WhereLiteralKind::Integer
        {
            return Ok(refusal(
                entry,
                referenced,
                "an ordering compares integers, and the referenced property is no integer",
            ));
        }
    }
    Ok(None)
}

/// Why the property `property` of `source`, the referenced side of a `where` entry, holds no
/// value the entry could read, `None` when it does: `$creatorId` on a type that records none
/// (`records_creator_id`, resolved by the caller from the type's contract), a property the type
/// does not define, or one no stored document carries. `$ownerId` and `$id` always hold one.
/// Shared by the role checks here and contract create's checks of `refersTo` and role leaves.
pub fn where_referenced_side_unread_error(
    source: DocumentTypeRef,
    property: &str,
    records_creator_id: bool,
) -> Option<&'static str> {
    if is_referenced_system_agreement_property(property) {
        return (property == CREATOR_ID && !records_creator_id).then_some(
            "the referenced document type does not record $creatorId: only transferable or \
             tradeable document types of a format-1 contract do",
        );
    }
    if source.flattened_properties().get(property).is_none() {
        return Some("the referenced document type does not define the referenced property");
    }
    if is_transient(source, property) {
        return Some(
            "the referenced property is transient or inside a transient object: no stored \
             document carries its value, so none could be compared with",
        );
    }
    None
}

/// Why the leaf `leaf` of a role cannot find its members in `source`, the document type it
/// names, `None` when it can: it reads nothing under a field the source's moderators change;
/// the source is neither indexOnly nor private, nor a type whose documents leave state only
/// through a moderator's recorded removal (a leaf names no kind: the source's own decides it); an
/// `inList`
/// list qualifies; and the key a `findBy` finds members by is frozen once written. Shared by the
/// leaves of this contract, judged here, and those of another, judged against that contract's
/// stored state at registration.
pub fn role_source_error(leaf: RoleLeaf, source: DocumentTypeRef) -> Option<String> {
    let source_name = source.name();
    for read in leaf.source_reads() {
        let top_level = read.split('.').next().unwrap_or(read);
        if source.moderator_changeable_fields().contains(top_level) {
            return Some(format!(
                "reads \"{read}\" of \"{source_name}\", which sits under \"{top_level}\", a field \
                 its moderators change: moderators would grant or revoke the role on documents \
                 they do not own"
            ));
        }
    }
    if source.index_only() || source.is_private() {
        return Some(format!(
            "finds \"{source_name}\", an indexOnly or private type, whose documents a role \
             cannot read"
        ));
    }
    if let Some(reason) = actor_comparison_error(leaf, source) {
        return Some(reason);
    }
    if let RoleLeaf::Lookup(target) = leaf {
        if let Some(list) = target.as_list_element_reference() {
            return list
                .referenced_side_error(source)
                .map(|reason| format!("inList: {reason}"));
        }
    }
    // A leaf names no kind: the found type's own, as a `refersTo` check reads it, decides it,
    // and a role finds the documents of a permanent or a deletable type alone
    if source.document_reference_kind() == DocumentReferenceKind::Moderated {
        return Some(format!(
            "finds \"{source_name}\", whose documents leave state only through a moderator's \
             recorded removal: a role finds the documents of a permanent or deletable type"
        ));
    }
    let RoleLeaf::Lookup(target) = leaf else {
        return None;
    };
    let lookup = target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup)?;
    for key in lookup.keys.keys() {
        let frozen = if key == OWNER_ID {
            !changes_hands(source)
        } else if key.starts_with('$') {
            system_value_is_frozen(key)
        } else {
            source_is_frozen(source, key)
        };
        if !frozen {
            return Some(format!(
                "finds by \"{key}\", which \"{source_name}\"'s documents may change: the key a \
                 role finds its members by must be frozen once written"
            ));
        }
    }
    None
}

/// Why the `where` of `leaf` compares the acting identity, an identifier, with a value of
/// `source` that is none, `None` when it does not: an equality with `"$actorId"` faces
/// `$ownerId`, `$creatorId` or an identifier property, a `notEqual` bounded by it an identifier
/// property, a `contains` bounded by it an array of identifiers. Across kinds an equality or a
/// `contains` never holds and a `notEqual` always does, so the gate would close the role or
/// mean nothing.
fn actor_comparison_error(leaf: RoleLeaf, source: DocumentTypeRef) -> Option<String> {
    let source_name = source.name();
    let identifier = |property: &str| {
        source
            .flattened_properties()
            .get(property)
            .is_some_and(|property| property.property_type.is_identifier())
    };
    if let Some(referenced) = leaf
        .property_agreement()
        .and_then(|pairs| pairs.get(ACTOR_ID))
    {
        if referenced != OWNER_ID && referenced != CREATOR_ID && !identifier(referenced) {
            return Some(format!(
                "compares where \"{referenced}\" with \"{ACTOR_ID}\", but \"{referenced}\" is no \
                 identifier property of \"{source_name}\": only $ownerId, $creatorId or an \
                 identifier property can be the acting identity"
            ));
        }
    }
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        match condition {
            WhereCondition::NotEqual(WhereNotEqualBound::Actor) if !identifier(referenced) => {
                return Some(format!(
                    "bounds where \"{referenced}\" by \"{ACTOR_ID}\", but \"{referenced}\" is no \
                     identifier property of \"{source_name}\": a notEqual across kinds always \
                     holds"
                ));
            }
            WhereCondition::Contains(WhereContainsBound::Actor) => {
                let holds_identifiers = typed_array_property(
                    source.flattened_properties(),
                    referenced,
                )
                .is_some_and(|list| {
                    WhereLiteralKind::of(&list.item_type) == Some(WhereLiteralKind::Identifier)
                });
                if !holds_identifiers {
                    return Some(format!(
                        "bounds where \"{referenced}\" by \"{ACTOR_ID}\", but \"{referenced}\" is no \
                         array of identifiers of \"{source_name}\": a contains across kinds \
                         never holds"
                    ));
                }
            }
            _ => {}
        }
    }
    None
}

/// [`is_frozen`] of a type of any structure: its documents are never replaced, or `immutable`
/// lists the top-level property of `path` without a condition.
fn source_is_frozen(source: DocumentTypeRef, path: &str) -> bool {
    let top_level = path.split('.').next().unwrap_or(path);
    !source.documents_mutable() || source.immutable_fields().contains(top_level)
}

/// The steps the contract-wide checks of roles may take, `max_role_classification_steps`,
/// counted in the order the checks run: one per leaf of a role on each pass over it (reading
/// it, checking it against its source, judging it with each type naming it, collecting its
/// scope keys, reading its scope-owner form), and one per role, leaf and subject the
/// [`Classifier`] judges, an answer it remembers included. Past the bound the contract is
/// refused.
struct StepBudget {
    steps: u32,
    max_steps: u32,
}

impl StepBudget {
    fn new(max_steps: u32) -> Self {
        Self {
            steps: 0,
            max_steps,
        }
    }

    /// Counts `steps` steps, refusing the contract past the bound.
    fn charge(&mut self, steps: usize) -> Result<(), DataContractError> {
        let steps = u32::try_from(steps).unwrap_or(u32::MAX);
        self.steps = self.steps.saturating_add(steps);
        if self.steps > self.max_steps {
            return Err(DataContractError::InvalidContractStructure(format!(
                "classifying the contract's roles takes more than {} steps, the maximum",
                self.max_steps
            )));
        }
        Ok(())
    }
}

/// Where a role's classification stands, for one role and scope key.
#[derive(Clone, Copy)]
enum Classification {
    /// Being classified: met again, it is a cycle, which leaves the role open.
    InProgress,
    /// Classified: closed through a chain of this many roles, or open.
    Done(Option<u16>),
}

/// The classifier of a contract's roles: global closedness, and closedness relative to a scope
/// key, in one depth-first pass over the role graph, each (role, scope key) classified once and
/// remembered, and a cycle found when a pair is met again while it is being classified. Every
/// role, leaf and subject it judges, and every leaf it reads to find a role's scope keys or
/// scope-owner form, each read once and remembered, is a step of the contract's [`StepBudget`].
///
/// * **Closed** (no scope key). Every leaf is closed: it finds its members in this contract, in a
///   type neither transferable nor tradeable, reading nothing a moderator changes, whose
///   creators, and whoever may change what the leaf reads, are the contract owner or closed
///   roles; `$owner` and `$creator` too where every create rule names only the contract owner. A
///   shortcut source is closed when only its contract owner creates. A by-id leaf is never
///   closed.
/// * **Closed relative to `p`.** Every leaf is closed, or closed relative to `p`: a scope-owner
///   leaf (by id through `p`, of a permanent type of this contract that never changes hands,
///   naming the actor as the found document's owner, not inside an expression), or a staff leaf
///   binding `k: "p"` on a type of this contract that never changes hands, `k` required, frozen
///   and not a moderator's field, whose creators and changers of what the leaf reads are the
///   contract owner, closed roles or roles closed relative to `k`; `$owner` and `$creator` too
///   where every create rule names only scope-owner roles relative to `k`.
///
/// A chain counts the role closed directly by the contract owner, or the scope-owner leaf, as 1,
/// each further link one more, and a role closed through more than `max_depth`, or through a
/// cycle, is open.
struct Classifier<'a> {
    roles: &'a BTreeMap<&'a str, &'a RoleTarget>,
    types: &'a BTreeMap<&'a str, &'a DocumentTypeV2>,
    data_contract_id: Identifier,
    max_depth: u16,
    budget: StepBudget,
    memo: BTreeMap<(String, Option<String>), Classification>,
    /// The scope keys of each role, once read.
    scope_keys_memo: BTreeMap<String, BTreeSet<String>>,
    /// The scope key of each role that is a scope-owner leaf alone, `None` for any other role,
    /// once read.
    scope_owner_memo: BTreeMap<String, Option<String>>,
}

impl<'a> Classifier<'a> {
    fn new(
        roles: &'a BTreeMap<&'a str, &'a RoleTarget>,
        types: &'a BTreeMap<&'a str, &'a DocumentTypeV2>,
        data_contract_id: Identifier,
        max_depth: u16,
        budget: StepBudget,
    ) -> Self {
        Self {
            roles,
            types,
            data_contract_id,
            max_depth,
            budget,
            memo: BTreeMap::new(),
            scope_keys_memo: BTreeMap::new(),
            scope_owner_memo: BTreeMap::new(),
        }
    }

    /// Counts one step, refusing the contract past the bound.
    fn step(&mut self) -> Result<(), DataContractError> {
        self.budget.charge(1)
    }

    /// Whether the role `role` is closed, or closed relative to one of the scope keys its leaves
    /// read: one a rule acting on other people's documents may name. Every type naming the role
    /// holds that key required, frozen and not a moderator's field, since the role reads it of
    /// the acted-on document there.
    fn is_closed(&mut self, role: &str) -> Result<bool, DataContractError> {
        if self.height(role, None)?.is_some() {
            return Ok(true);
        }
        for key in self.scope_keys(role)? {
            if self.height(role, Some(&key))?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The scope keys the leaves of `role` read: the id property of a by-id leaf, and the
    /// acted-on property a lookup binds a key to. Read once, a step per leaf, then a step per
    /// answer remembered.
    fn scope_keys(&mut self, role: &str) -> Result<BTreeSet<String>, DataContractError> {
        if let Some(keys) = self.scope_keys_memo.get(role) {
            let keys = keys.clone();
            self.step()?;
            return Ok(keys);
        }
        let mut keys = BTreeSet::new();
        let roles = self.roles;
        let Some(target) = roles.get(role) else {
            self.step()?;
            return Ok(keys);
        };
        self.budget.charge(target.leaf_count())?;
        for (_, leaf) in target.leaves_with_paths() {
            match leaf {
                RoleLeaf::ById(by_id) => {
                    keys.insert(by_id.id_property.clone());
                }
                RoleLeaf::Lookup(lookup_target) => {
                    let lookup = lookup_target
                        .as_any_document_reference()
                        .and_then(|declaration| declaration.lookup);
                    for source in lookup.into_iter().flat_map(|lookup| lookup.keys.values()) {
                        if let LookupKeySource::Property(path) = source {
                            keys.insert(path.clone());
                        }
                    }
                }
            }
        }
        self.scope_keys_memo.insert(role.to_string(), keys.clone());
        Ok(keys)
    }

    /// The scope key of `role` when the role is a scope-owner leaf alone, `None` for any other.
    /// Read once, a step per leaf, then a step per answer remembered.
    fn scope_owner_role_key(&mut self, role: &str) -> Result<Option<String>, DataContractError> {
        if let Some(key) = self.scope_owner_memo.get(role) {
            let key = key.clone();
            self.step()?;
            return Ok(key);
        }
        let roles = self.roles;
        let key = match roles.get(role) {
            None => {
                self.step()?;
                None
            }
            Some(target) => {
                self.budget.charge(target.leaf_count())?;
                match target {
                    RoleTarget::ById(by_id) => self
                        .scope_owner_key(RoleLeaf::ById(by_id), true)
                        .map(str::to_string),
                    RoleTarget::Lookup(_) | RoleTarget::AnyOf(_) | RoleTarget::AllOf(_) => None,
                }
            }
        };
        self.scope_owner_memo.insert(role.to_string(), key.clone());
        Ok(key)
    }

    /// The chain the role `role` is closed through, globally (`key` `None`) or relative to the
    /// scope key `key`; `None` when it is not.
    fn height(&mut self, role: &str, key: Option<&str>) -> Result<Option<u16>, DataContractError> {
        self.step()?;
        let memo_key = (role.to_string(), key.map(str::to_string));
        match self.memo.get(&memo_key) {
            Some(Classification::Done(height)) => return Ok(*height),
            Some(Classification::InProgress) => return Ok(None),
            None => {}
        }
        self.memo
            .insert(memo_key.clone(), Classification::InProgress);
        let roles = self.roles;
        let height = match roles.get(role) {
            None => None,
            Some(target) => {
                let mut highest = Some(0u16);
                for (leaf_path, leaf) in target.leaves_with_paths() {
                    let leaf_height = self.leaf_height(leaf, leaf_path.is_empty(), key)?;
                    highest = match (highest, leaf_height) {
                        (Some(highest), Some(leaf_height)) => Some(highest.max(leaf_height)),
                        _ => None,
                    };
                    if highest.is_none() {
                        break;
                    }
                }
                highest.filter(|height| *height <= self.max_depth)
            }
        };
        self.memo.insert(memo_key, Classification::Done(height));
        Ok(height)
    }

    /// The chain the leaf `leaf` is closed through, globally (`key` `None`) or relative to `key`,
    /// which a leaf also is when it is closed globally; `alone` when the leaf is the whole role,
    /// as a scope-owner leaf must be.
    fn leaf_height(
        &mut self,
        leaf: RoleLeaf<'a>,
        alone: bool,
        key: Option<&str>,
    ) -> Result<Option<u16>, DataContractError> {
        self.step()?;
        let global = self.global_leaf_height(leaf)?;
        let Some(key) = key else {
            return Ok(global);
        };
        let relative = if self.scope_owner_key(leaf, alone) == Some(key) {
            Some(1)
        } else {
            self.staff_leaf_height(leaf, key)?
        };
        Ok(match (global, relative) {
            (Some(global), Some(relative)) => Some(global.min(relative)),
            (global, relative) => global.or(relative),
        })
    }

    /// The source type of `leaf` when it is a type of this contract that never changes hands.
    fn local_source(&self, leaf: RoleLeaf) -> Option<&'a DocumentTypeV2> {
        if !leaf.is_in_contract(self.data_contract_id) {
            return None;
        }
        let source = self.types.get(leaf.document_type_name()).copied()?;
        if changes_hands(DocumentTypeRef::V2(source)) {
            return None;
        }
        Some(source)
    }

    /// The scope key of `leaf` when it is a scope-owner leaf: by id, alone in its role, of a
    /// permanent type of this contract that never changes hands, its `where` naming the actor
    /// as the found document's owner.
    fn scope_owner_key(&self, leaf: RoleLeaf<'a>, alone: bool) -> Option<&'a str> {
        let RoleLeaf::ById(by_id) = leaf else {
            return None;
        };
        if !alone {
            return None;
        }
        let source = self.local_source(leaf)?;
        if DocumentTypeRef::V2(source).document_reference_kind() != DocumentReferenceKind::Permanent
        {
            return None;
        }
        let actor_owns = by_id
            .property_agreement
            .get(ACTOR_ID)
            .is_some_and(|referenced| referenced == OWNER_ID);
        actor_owns.then_some(by_id.id_property.as_str())
    }

    /// The chain the subject `subject` of a source's rules stands for, `None` when it is not
    /// trusted: the contract owner (0); a closed role, or one closed relative to `scope_key` when
    /// the source is judged relative to it; `$owner` and `$creator` when `owner_height` says the
    /// source's owner is trusted.
    fn subject_height(
        &mut self,
        subject: &PermissionSubject,
        scope_key: Option<&str>,
        owner_height: Option<u16>,
    ) -> Result<Option<u16>, DataContractError> {
        self.step()?;
        Ok(match subject {
            PermissionSubject::ContractOwner => Some(0),
            PermissionSubject::Owner | PermissionSubject::Creator => owner_height,
            PermissionSubject::Authenticated => None,
            PermissionSubject::Role(role) => {
                let global = self.height(role, None)?;
                let relative = match scope_key {
                    Some(scope_key) => self.height(role, Some(scope_key))?,
                    None => None,
                };
                match (global, relative) {
                    (Some(global), Some(relative)) => Some(global.min(relative)),
                    (global, relative) => global.or(relative),
                }
            }
        })
    }

    /// The highest chain of the subjects of every rule `rules` lists, `None` when one is not
    /// trusted ([`Self::subject_height`]).
    fn rules_height(
        &mut self,
        rules: Vec<&'a Vec<PermissionSubject>>,
        scope_key: Option<&str>,
        owner_height: Option<u16>,
    ) -> Result<Option<u16>, DataContractError> {
        let mut highest = 0;
        for subjects in rules {
            for subject in subjects {
                match self.subject_height(subject, scope_key, owner_height)? {
                    Some(height) => highest = highest.max(height),
                    None => return Ok(None),
                }
            }
        }
        Ok(Some(highest))
    }

    /// The chain the leaf `leaf` of a role is closed through, globally.
    fn global_leaf_height(&mut self, leaf: RoleLeaf<'a>) -> Result<Option<u16>, DataContractError> {
        if matches!(leaf, RoleLeaf::ById(_)) {
            return Ok(None);
        }
        let Some(source) = self.local_source(leaf) else {
            return Ok(None);
        };
        let source_ref = DocumentTypeRef::V2(source);
        let Some(permissions) = source.permissions.as_ref() else {
            // A shortcut source: its documents' owner is their creator, who is the contract
            // owner when only the contract owner creates, and the owner alone replaces them
            return Ok(shortcut_creation_is_contract_owners(source_ref).then_some(1));
        };
        let creates_only_contract_owner =
            permissions
                .rules_granting(DocumentAction::Create)
                .all(|(_, rule)| {
                    rule.subjects
                        .iter()
                        .all(|subject| *subject == PermissionSubject::ContractOwner)
                });
        let owner_height = creates_only_contract_owner.then_some(0);
        self.source_height(leaf, source, permissions, None, owner_height)
    }

    /// The chain the leaf `leaf` is closed through relative to `scope_key`, as a staff leaf.
    fn staff_leaf_height(
        &mut self,
        leaf: RoleLeaf<'a>,
        scope_key: &str,
    ) -> Result<Option<u16>, DataContractError> {
        let RoleLeaf::Lookup(target) = leaf else {
            return Ok(None);
        };
        let Some(lookup) = target
            .as_any_document_reference()
            .and_then(|declaration| declaration.lookup)
        else {
            return Ok(None);
        };
        let Some(source) = self.local_source(leaf) else {
            return Ok(None);
        };
        let Some(permissions) = source.permissions.as_ref() else {
            return Ok(None);
        };
        let bound_keys: Vec<&'a String> = lookup
            .keys
            .iter()
            .filter(|(_, binding)| {
                matches!(binding, LookupKeySource::Property(path) if path == scope_key)
            })
            .map(|(key, _)| key)
            .collect();
        let mut best: Option<u16> = None;
        for source_key in bound_keys {
            let key_holds = !super::may_be_absent(source, source_key)
                && is_frozen(source, source_key)
                && !source
                    .moderator_changeable_fields
                    .contains(source_key.split('.').next().unwrap_or(source_key));
            if !key_holds {
                continue;
            }
            let owner_height = self.scope_owner_creates_only(permissions, source_key)?;
            if let Some(height) =
                self.source_height(leaf, source, permissions, Some(source_key), owner_height)?
            {
                best = Some(best.map_or(height, |best: u16| best.min(height)));
            }
        }
        Ok(best)
    }

    /// The chain of the source's owner, when every create rule of `permissions` names only
    /// roles whose every leaf is a scope-owner leaf relative to `scope_key`: then the owner of
    /// every source document is the owner of its scope.
    fn scope_owner_creates_only(
        &mut self,
        permissions: &'a DocumentPermissions,
        scope_key: &str,
    ) -> Result<Option<u16>, DataContractError> {
        for (_, rule) in permissions.rules_granting(DocumentAction::Create) {
            for subject in &rule.subjects {
                self.step()?;
                let Some(role) = subject.role() else {
                    return Ok(None);
                };
                if self.scope_owner_role_key(role)?.as_deref() != Some(scope_key) {
                    return Ok(None);
                }
            }
        }
        Ok(Some(1))
    }

    /// The chain `leaf` is closed through given its source `source` with `permissions`, judged
    /// relative to `scope_key` (`None` for globally): one more than the highest chain of the
    /// subjects that create source documents and that may change what the leaf reads, with
    /// `$owner` and `$creator` standing for `owner_height`. Nothing it reads may sit under a
    /// moderator's field.
    fn source_height(
        &mut self,
        leaf: RoleLeaf<'a>,
        source: &'a DocumentTypeV2,
        permissions: &'a DocumentPermissions,
        scope_key: Option<&str>,
        owner_height: Option<u16>,
    ) -> Result<Option<u16>, DataContractError> {
        let reads = leaf.source_reads();
        let moderated = reads.iter().any(|read| {
            let top_level = read.split('.').next().unwrap_or(read);
            source.moderator_changeable_fields.contains(top_level)
        });
        if moderated {
            return Ok(None);
        }
        let creators: Vec<&'a Vec<PermissionSubject>> = permissions
            .rules_granting(DocumentAction::Create)
            .map(|(_, rule)| &rule.subjects)
            .collect();
        let Some(mut highest) = self.rules_height(creators, scope_key, owner_height)? else {
            return Ok(None);
        };
        for read in reads {
            // The owner of a source that never changes hands is fixed, and so are its creation
            // times; its update times, heights and revision move with every replace
            if read == OWNER_ID || system_value_is_frozen(read) || is_frozen(source, read) {
                continue;
            }
            let changers: Vec<&'a Vec<PermissionSubject>> = if read.starts_with('$') {
                permissions
                    .rules_granting(DocumentAction::Replace)
                    .map(|(_, rule)| &rule.subjects)
                    .collect()
            } else {
                let top_level = read.split('.').next().unwrap_or(read);
                changes_of(permissions, top_level, &source.moderator_changeable_fields).collect()
            };
            match self.rules_height(changers, scope_key, owner_height)? {
                Some(height) => highest = highest.max(height),
                None => return Ok(None),
            }
        }
        Ok(Some(highest.saturating_add(1)))
    }
}

/// The subjects of each replace rule of `permissions` covering the top-level property `field`.
fn changes_of<'a>(
    permissions: &'a DocumentPermissions,
    field: &'a str,
    moderator_fields: &'a BTreeSet<String>,
) -> impl Iterator<Item = &'a Vec<PermissionSubject>> + 'a {
    permissions
        .rules_granting(DocumentAction::Replace)
        .filter(move |(_, rule)| {
            rule.fields
                .as_ref()
                .is_some_and(|fields| fields.covers(field, moderator_fields))
        })
        .map(|(_, rule)| &rule.subjects)
}

/// Why a rule granting `actions` under `when` may not name an open role, `None` when it may: a
/// create alone needs no check; any other rule lists actions of one row of the owner check, and
/// its `when` is that check, or holds it as a direct child of a top-level `allOf`.
///
/// | actions | owner check |
/// |---|---|
/// | replace, update_price | `$actorId` equals `$old.$ownerId` |
/// | transfer | `$actorId` equals `$old.$ownerId`; `$ownerId` is the new owner there |
/// | delete, erase | `$actorId` equals `$ownerId`, the stored owner |
/// | purchase | refused: an owner never buys their own document |
fn owner_check_error(
    actions: &BTreeSet<DocumentAction>,
    when: Option<&PropertyConstraint>,
) -> Option<String> {
    if actions.len() == 1 && actions.contains(&DocumentAction::Create) {
        return None;
    }
    if actions.contains(&DocumentAction::Create) {
        return Some(
            "a rule naming it grants a create alone, which needs no owner check: declare the \
             other actions in a rule of their own"
                .to_string(),
        );
    }
    if actions.contains(&DocumentAction::Purchase) {
        return Some(
            "it may not be granted a purchase: the owner check would have the buyer own the \
             document already"
                .to_string(),
        );
    }
    let row = |action: &DocumentAction| match action {
        DocumentAction::Replace | DocumentAction::UpdatePrice => 0,
        DocumentAction::Transfer => 1,
        _ => 2,
    };
    let mut rows = actions.iter().map(row).collect::<BTreeSet<_>>();
    if rows.len() != 1 {
        return Some(
            "a rule naming it lists actions of one row of the owner check only (replace and \
             update_price, transfer, or delete and erase): no one check fits two"
                .to_string(),
        );
    }
    let owner = match rows.pop_first() {
        Some(2) => OWNER_ID,
        _ => STORED_OWNER_ID,
    };
    if carries_owner_check(when, owner) {
        return None;
    }
    Some(format!(
        "a rule naming it acts on the actor's own documents only: its when must be \
         {{ \"equal\": [\"$actorId\", \"{owner}\"] }}, or hold it as a direct child of a \
         top-level allOf"
    ))
}

/// Every reference of the contract `data_contract_id` consuming a document of a type of it that
/// has permissions needs that type to grant `$owner` an unconditional delete. A reference
/// naming the contract's own id is one within it.
fn validate_consumes(
    document_types: &BTreeMap<String, DocumentType>,
    types: &BTreeMap<&str, &DocumentTypeV2>,
    data_contract_id: Identifier,
) -> Result<(), DataContractError> {
    for (name, document_type) in document_types {
        for (holder, reference) in document_type.as_ref().reference_declarations() {
            let Some(target) = reference.target() else {
                continue;
            };
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    continue;
                };
                let consumes = declaration.lookup.is_some_and(|lookup| lookup.consume);
                // A `contractId` naming this contract is a reference within it
                let in_contract = declaration
                    .contract_id
                    .is_none_or(|contract_id| contract_id == data_contract_id);
                if !consumes || !in_contract {
                    continue;
                }
                let Some(consumed) = types.get(declaration.document_type_name) else {
                    continue;
                };
                let Some(permissions) = &consumed.permissions else {
                    continue;
                };
                let owner_deletes_unconditionally = permissions
                    .rules_granting(DocumentAction::Delete)
                    .any(|(_, rule)| rule.names(&PermissionSubject::Owner) && rule.when.is_none());
                if !owner_deletes_unconditionally {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" {}{at} consumes a document of \"{}\", which \
                         has permissions but grants $owner no unconditional delete: a consume \
                         deletes as the owner would, with no decision of its own",
                        holder.describe(),
                        declaration.document_type_name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// The commitment an `ownerRefersTo` or `creatorRefersTo` beside permissions finds is of a type
/// of the contract whose documents never change hands.
fn validate_commitment_targets(
    types: &BTreeMap<&str, &DocumentTypeV2>,
) -> Result<(), DataContractError> {
    for (name, document_type) in types {
        if document_type.permissions.is_none() {
            continue;
        }
        for (keyword, reference) in [
            (
                property_names::OWNER_REFERS_TO,
                &document_type.owner_reference,
            ),
            (
                property_names::CREATOR_REFERS_TO,
                &document_type.creator_reference,
            ),
        ] {
            let Some(target) = reference else {
                continue;
            };
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    continue;
                };
                let found = types.get(declaration.document_type_name);
                let never_changes_hands =
                    found.is_some_and(|found| !changes_hands(DocumentTypeRef::V2(found)));
                if !never_changes_hands {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" permissions is declared beside \
                         {keyword}{at}, which finds a commitment of \"{}\", whose documents may \
                         change hands: a commitment's type never transfers or trades",
                        declaration.document_type_name
                    )));
                }
            }
        }
    }
    Ok(())
}
