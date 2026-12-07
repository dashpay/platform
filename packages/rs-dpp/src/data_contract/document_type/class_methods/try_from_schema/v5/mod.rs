//! Document-type parser **generation 5**: generation 4 plus document permissions.
//!
//! A document type may declare `permissions` ([`DocumentPermissions`]), named rules granting
//! document actions to subjects, limited to top-level fields and to a condition, and its rules
//! may name the contract's shared roles (`config.roles`) as `@<name>`. Generation 5 reads the
//! keyword on every parse, validating or not, as every doctype-level keyword: the rules, their
//! subjects, actions and fields, their `when` conditions (`parse_permission_condition`), and
//! each role a rule names, parsed with this type as the declaring one. Under full validation it
//! then holds the rules to the type ([`validate_document_type_permissions`]); what the rules
//! and roles say about the contract's other types is checked once all are parsed
//! ([`contract::validate_contract_permissions`]).
//!
//! Everything else is generation 4's, which this generation runs first.

pub(in crate::data_contract) mod contract;
mod roles;

pub use contract::{
    role_source_error, role_where_referenced_side_error, where_referenced_side_unread_error,
    RoleWhereEntry, RoleWhereRefusal,
};
pub use roles::compile_role;

use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinition, DocumentTypeDefinitionV0,
};
use crate::data_contract::document_type::held_definition::HeldDefinition;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, PermissionFields, PermissionRule, PermissionSubject,
    ACTOR_ID, ALL_FIELDS, PERMISSIONS, RULE_ACTIONS, RULE_FIELDS, RULE_ROLES, RULE_WHEN,
};
use crate::data_contract::document_type::property::{
    names_the_writer, DocumentPropertyReferenceTarget, LookupKeyParam, LookupKeySource,
    WhereCondition, WhereContainsBound, WhereNotEqualBound,
};
use crate::data_contract::document_type::property_constraints::{
    is_rule_name, parse_permission_condition, stored_version_path, ConstraintComparison,
    PropertyConstraint,
};
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{
    property_names, ContestedPatterns, DocumentType, DocumentTypeRef,
};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::document::property_names::{CREATED_AT, CREATOR_ID, ID, OWNER_ID};
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value, ValueMapHelper};
use std::collections::{BTreeMap, BTreeSet};

use super::{aggregate_state_reads, property_equality_kind, validate_property_constraint_reads};

/// Parses a document type schema through the generation-5 grammar: generation 4's, then the
/// type's `permissions`.
///
/// `typed` is the typed definition the type is built from, with the contract's typed
/// definitions, when it is built from one: every stage of generation 4 reads it, and
/// `permissions` is read from it too, as the definition writes it ([`written_permissions`]).
/// Otherwise `permissions` is read from `schema`.
///
/// This parser is reachable only from a protocol version whose tables select it; none does
/// yet, only the mock version exercising document permissions (`TEST_PLATFORM_V5`).
#[allow(clippy::too_many_arguments)]
fn try_from_schema_generation_5(
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    contract_config_version: u16,
    name: &str,
    schema: Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    typed: Option<TypedSource<'_>>,
    token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
    data_contact_config: &DataContractConfig,
    full_validation: bool,
    validation_operations: &mut impl Extend<ProtocolValidationOperation>,
    platform_version: &PlatformVersion,
) -> Result<DocumentTypeV2, ProtocolError> {
    let mut document_type = super::v4::try_from_schema_generation_4(
        data_contract_id,
        data_contract_system_version,
        contract_config_version,
        name,
        schema,
        schema_defs,
        typed,
        token_configurations,
        data_contact_config,
        full_validation,
        validation_operations,
        platform_version,
    )?;
    let written = match typed {
        Some(typed) => written_permissions(typed.definition)?,
        None => None,
    };
    let declaration = match (typed, &written) {
        (Some(_), written) => written.as_ref(),
        // A schema that is not an object carries no keyword: the core parser refuses it
        (None, _) => document_type
            .schema
            .to_map()
            .ok()
            .and_then(|schema_map| schema_map.get_optional_key(PERMISSIONS)),
    };
    let permissions = parse_permissions(
        &document_type,
        declaration,
        name,
        data_contact_config,
        platform_version,
    )?;
    let Some(permissions) = permissions else {
        return Ok(document_type);
    };
    document_type.permissions = Some(permissions);
    if full_validation {
        validate_document_type_permissions(
            &document_type,
            name,
            schema_defs,
            typed,
            data_contract_system_version,
            contract_config_version,
            platform_version,
        )?;
    }
    Ok(document_type)
}

impl DocumentType {
    /// Dispatches to this module's generation-5 parser and wraps the result.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract::document_type::class_methods) fn try_from_schema_v5(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        schema: Value,
        schema_defs: Option<&BTreeMap<String, Value>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        try_from_schema_generation_5(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            schema,
            schema_defs,
            None,
            token_configurations,
            data_contact_config,
            full_validation,
            validation_operations,
            platform_version,
        )
        .map(DocumentType::V2)
    }

    /// The generation-5 parse for a document type built from its typed definition: every
    /// stage reads `definition` and the contract's `definitions`, its `permissions` included,
    /// and is handed no schema and no `$defs`. The document type keeps `definition` and holds no
    /// schema, as generation 4 builds one. `contested_patterns` says whether the patterns of its
    /// contested indexes are compiled as they are read.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract::document_type::class_methods) fn try_from_definition_through_generation_5(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        definition: &DocumentTypeDefinitionV0,
        definitions: Option<&SortedMap<Property>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        contested_patterns: ContestedPatterns,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let (not_read, not_read_defs) = super::v3::schema_not_read();
        try_from_schema_generation_5(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            not_read,
            not_read_defs.as_ref(),
            Some(TypedSource {
                definition,
                definitions,
                contested_patterns,
            }),
            token_configurations,
            data_contact_config,
            full_validation,
            validation_operations,
            platform_version,
        )
        .map(|mut v2| {
            // The type holds its definition in place of a schema, whatever the parse was
            // handed for the schema it does not read
            v2.schema = Value::Null;
            v2.definition = Some(HeldDefinition::new(DocumentTypeDefinition::V0(
                definition.clone(),
            )));
            DocumentType::V2(v2)
        })
    }
}

/// The refusal of the type `type_name`'s `permissions`, `message` saying why.
fn permissions_error(type_name: &str, message: impl std::fmt::Display) -> DataContractError {
    DataContractError::InvalidContractStructure(format!(
        "document type \"{type_name}\" {PERMISSIONS} {message}"
    ))
}

/// Why [`parse_permissions`] reads no permissions of a type: a refusal of its schema, or a table
/// selecting this parser without a condition parser, an internal error.
pub(super) enum PermissionsError {
    Refused(DataContractError),
    Internal(Box<ProtocolError>),
}

impl From<DataContractError> for PermissionsError {
    fn from(error: DataContractError) -> Self {
        PermissionsError::Refused(error)
    }
}

impl From<PermissionsError> for ProtocolError {
    fn from(error: PermissionsError) -> Self {
        match error {
            PermissionsError::Refused(error) => consensus_or_protocol_data_contract_error(error),
            PermissionsError::Internal(error) => *error,
        }
    }
}

/// The `permissions` of `definition` as the definition writes them back to its schema, `None`
/// when it declares none. The parse reads a definition's rules from it, so that one is read
/// as the schema it writes back to is.
fn written_permissions(
    definition: &DocumentTypeDefinitionV0,
) -> Result<Option<Value>, PermissionsError> {
    definition
        .permissions
        .as_ref()
        .map(|rules| {
            serde_json::to_value(rules).map(Value::from).map_err(|error| {
                // The definition was held to writing back before the build
                PermissionsError::Internal(Box::new(ProtocolError::CorruptedCodeExecution(
                    format!("the permissions of a definition that writes back do not write: {error}"),
                )))
            })
        })
        .transpose()
}

/// Reads `declaration`, the `permissions` keyword of `document_type`, named `type_name`, whose
/// contract's config is `config`: `None` when the type declares none. The rules' shape is checked here,
/// on every parse: an object of rules by name (an empty one grants nothing), each naming one
/// subject or a list of them, no two alike, a list of actions, no two alike, `fields` exactly
/// when it grants a create or a replace, and an optional `when`; each role a rule names is one
/// the config declares, parsed with this type as the declaring one ([`roles::parse_role`]).
pub(super) fn parse_permissions(
    document_type: &DocumentTypeV2,
    declaration: Option<&Value>,
    type_name: &str,
    config: &DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<Option<DocumentPermissions>, PermissionsError> {
    let Some(declaration) = declaration else {
        return Ok(None);
    };
    let error = |message: String| permissions_error(type_name, message);
    let Value::Map(rules) = declaration else {
        return Err(error("must be an object of rules by name".to_string()).into());
    };
    let contested = document_type
        .indices
        .values()
        .any(|index| index.contested_index.is_some());
    let property_kind =
        |path: &str| property_equality_kind(&document_type.flattened_properties, path);
    let absent_able = |path: &str| may_be_absent(document_type, path);
    let declared_roles = config.roles();

    let mut parsed_rules = BTreeMap::new();
    let mut named_roles = BTreeMap::new();
    for (name, rule) in rules {
        let Some(name) = name.as_text().filter(|name| is_rule_name(name)) else {
            return Err(error(format!(
                "names a rule \"{}\", but a rule name is 1 to 64 letters, digits or underscores",
                name.non_qualified_string_representation()
            ))
            .into());
        };
        let rule_error = |message: String| error(format!("rule \"{name}\" {message}"));
        let Value::Map(entries) = rule else {
            return Err(rule_error("must be an object".to_string()).into());
        };
        let mut subjects_value = None;
        let mut actions_value = None;
        let mut fields_value = None;
        let mut when_value = None;
        for (key, value) in entries {
            let slot = match key.as_text() {
                Some(RULE_ROLES) => &mut subjects_value,
                Some(RULE_ACTIONS) => &mut actions_value,
                Some(RULE_FIELDS) => &mut fields_value,
                Some(RULE_WHEN) => &mut when_value,
                _ => {
                    return Err(rule_error(format!(
                        "declares \"{}\", but a rule declares only {RULE_ROLES}, {RULE_ACTIONS}, \
                         {RULE_FIELDS} and {RULE_WHEN}",
                        key.non_qualified_string_representation()
                    ))
                    .into())
                }
            };
            if slot.replace(value).is_some() {
                return Err(rule_error(format!(
                    "declares \"{}\" twice",
                    key.non_qualified_string_representation()
                ))
                .into());
            }
        }
        let subjects = parse_subjects(subjects_value, &rule_error)?;
        for role in subjects.iter().filter_map(PermissionSubject::role) {
            let Some(declaration) = declared_roles.and_then(|roles| roles.get(role)) else {
                return Err(rule_error(format!(
                    "names the role \"@{role}\", which the contract's config.roles does not \
                     declare"
                ))
                .into());
            };
            named_roles.insert(role.to_string(), declaration);
        }
        let actions = parse_actions(actions_value, &rule_error)?;
        let fields = parse_fields(fields_value, &actions, &rule_error)?;
        let when = match when_value {
            Some(condition) => Some(
                parse_permission_condition(
                    condition,
                    &actions,
                    contested,
                    type_name,
                    &property_kind,
                    &absent_able,
                    platform_version,
                )
                .map_err(|error| PermissionsError::Internal(Box::new(error)))?
                .map_err(|message| rule_error(format!("{RULE_WHEN} {message}")))?,
            ),
            None => None,
        };
        let rule = PermissionRule {
            subjects,
            actions,
            fields,
            when,
        };
        if parsed_rules.insert(name.to_string(), rule).is_some() {
            return Err(error(format!("declares rule \"{name}\" twice")).into());
        }
    }

    let mut parsed_roles = BTreeMap::new();
    for (role, declaration) in named_roles {
        let target = roles::compile_role(declaration.declaration(), platform_version)
            .map_err(|error| PermissionsError::Internal(Box::new(error)))?
            .map_err(|refusal| {
                DataContractError::InvalidContractStructure(format!(
                    "document type \"{type_name}\" names the role \"@{role}\", which {refusal}"
                ))
            })?;
        let target = roles::parse_role(document_type, type_name, &role, &target)?;
        parsed_roles.insert(role, target);
    }
    Ok(Some(DocumentPermissions {
        rules: parsed_rules,
        roles: parsed_roles,
    }))
}

/// The subjects of a rule, `value` being its `roles`: one subject or a non-empty list of
/// them, no two alike.
fn parse_subjects(
    value: Option<&Value>,
    rule_error: &dyn Fn(String) -> DataContractError,
) -> Result<Vec<PermissionSubject>, DataContractError> {
    let Some(value) = value else {
        return Err(rule_error(format!(
            "must name its subjects in {RULE_ROLES}"
        )));
    };
    let names: Vec<&Value> = match value {
        Value::Text(_) => vec![value],
        Value::Array(names) if !names.is_empty() => names.iter().collect(),
        _ => {
            return Err(rule_error(format!(
                "{RULE_ROLES} must be one subject or a non-empty list of subjects"
            )))
        }
    };
    let mut subjects = Vec::with_capacity(names.len());
    for name in names {
        let subject = name
            .as_text()
            .and_then(PermissionSubject::from_wire_name)
            .ok_or_else(|| {
                rule_error(format!(
                    "{RULE_ROLES} names \"{}\", which is no subject: a subject is \
                     {}, {}, {}, {} or @ and the name of a role of the contract",
                    name.non_qualified_string_representation(),
                    PermissionSubject::CONTRACT_OWNER,
                    PermissionSubject::OWNER,
                    PermissionSubject::CREATOR,
                    PermissionSubject::AUTHENTICATED,
                ))
            })?;
        if subjects.contains(&subject) {
            return Err(rule_error(format!("{RULE_ROLES} names {subject} twice")));
        }
        subjects.push(subject);
    }
    Ok(subjects)
}

/// The actions of a rule, `value` being its `actions`: a non-empty list, no two alike, each
/// spelled as `tokenCost` spells its keys, or `erase`.
fn parse_actions(
    value: Option<&Value>,
    rule_error: &dyn Fn(String) -> DataContractError,
) -> Result<BTreeSet<DocumentAction>, DataContractError> {
    let Some(Value::Array(names)) = value else {
        return Err(rule_error(format!(
            "must list the actions it grants in {RULE_ACTIONS}"
        )));
    };
    if names.is_empty() {
        return Err(rule_error(format!("{RULE_ACTIONS} must list an action")));
    }
    let mut actions = BTreeSet::new();
    for name in names {
        let action = name
            .as_text()
            .and_then(DocumentAction::from_wire_name)
            .ok_or_else(|| {
                rule_error(format!(
                    "{RULE_ACTIONS} lists \"{}\", which is no action: an action is one of {}",
                    name.non_qualified_string_representation(),
                    DocumentAction::ALL
                        .iter()
                        .map(|action| action.wire_name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        if !actions.insert(action) {
            return Err(rule_error(format!("{RULE_ACTIONS} lists {action} twice")));
        }
    }
    Ok(actions)
}

/// The fields of a rule granting `actions`, `value` being its `fields`: required when it grants
/// a create or a replace and refused otherwise; exactly `["*"]`, or a non-empty list of
/// top-level property names, no two alike, none a `$` name. Whether the names are properties
/// of the type is checked under full validation.
fn parse_fields(
    value: Option<&Value>,
    actions: &BTreeSet<DocumentAction>,
    rule_error: &dyn Fn(String) -> DataContractError,
) -> Result<Option<PermissionFields>, DataContractError> {
    let takes_fields = actions.iter().any(|action| action.takes_fields());
    let Some(value) = value else {
        if takes_fields {
            return Err(rule_error(format!(
                "grants a create or a replace, so it must list the top-level properties it \
                 covers in {RULE_FIELDS}, or [\"{ALL_FIELDS}\"]"
            )));
        }
        return Ok(None);
    };
    if !takes_fields {
        return Err(rule_error(format!(
            "lists {RULE_FIELDS}, but grants neither a create nor a replace, which alone set or \
             change properties"
        )));
    }
    let Value::Array(names) = value else {
        return Err(rule_error(format!(
            "{RULE_FIELDS} must be a list of top-level property names"
        )));
    };
    if names.is_empty() {
        return Err(rule_error(format!(
            "{RULE_FIELDS} must list a property, or [\"{ALL_FIELDS}\"]"
        )));
    }
    let mut fields = BTreeSet::new();
    for name in names {
        let Some(field) = name.as_text() else {
            return Err(rule_error(format!(
                "{RULE_FIELDS} must be a list of top-level property names"
            )));
        };
        if field == ALL_FIELDS {
            if names.len() != 1 {
                return Err(rule_error(format!(
                    "{RULE_FIELDS} lists \"{ALL_FIELDS}\" beside names: it is written alone"
                )));
            }
            return Ok(Some(PermissionFields::All));
        }
        if field.starts_with('$') || field.contains('.') || field.is_empty() {
            return Err(rule_error(format!(
                "{RULE_FIELDS} lists \"{field}\", but a field is a top-level property of the \
                 type: no $ name, which no write sets, and no dotted path"
            )));
        }
        if !fields.insert(field.to_string()) {
            return Err(rule_error(format!("{RULE_FIELDS} lists \"{field}\" twice")));
        }
    }
    Ok(Some(PermissionFields::Named(fields)))
}

/// Whether `document_type` may hold a document without the value at `path`, read through
/// `$old.` or not: a property one of whose enclosing names is not required. A system value is
/// never left out: the owner, the actor, the id and the revision are always there, and a time
/// or height a condition may read at all is one the type requires
/// ([`validate_property_constraint_reads`] refuses any other), which every write sets on
/// create and keeps.
fn may_be_absent(document_type: &DocumentTypeV2, path: &str) -> bool {
    let path = stored_version_path(path).unwrap_or(path);
    if path.starts_with('$') {
        return false;
    }
    let mut prefix = String::new();
    for segment in path.split('.') {
        if !prefix.is_empty() {
            prefix.push('.');
        }
        prefix.push_str(segment);
        if !document_type.required_fields.contains(&prefix) {
            return true;
        }
    }
    false
}

/// Whether the top-level property of `path` is frozen once written on `document_type`: the
/// type's documents are never replaced, or `immutable` lists it without a condition.
fn is_frozen(document_type: &DocumentTypeV2, path: &str) -> bool {
    let top_level = path.split('.').next().unwrap_or(path);
    !document_type.documents_mutable || document_type.immutable_fields.contains(top_level)
}

/// Whether the system value `name` of a document is fixed once the document is written: its
/// id, its creator and the times and heights of its creation.
fn system_value_is_frozen(name: &str) -> bool {
    matches!(name, ID | CREATOR_ID) || name.starts_with(CREATED_AT)
}

/// Whether the type's documents can change hands: transferred or traded.
fn changes_hands(document_type: DocumentTypeRef) -> bool {
    document_type.documents_transferable() != Transferable::Never
        || document_type.trade_mode() != TradeMode::None
}

/// The registration checks of `document_type`'s permissions against the type itself, under
/// full validation, versioned on `validate_permissions`.
#[allow(clippy::too_many_arguments)]
fn validate_document_type_permissions(
    document_type: &DocumentTypeV2,
    type_name: &str,
    schema_defs: Option<&BTreeMap<String, Value>>,
    typed: Option<TypedSource<'_>>,
    data_contract_system_version: u16,
    contract_config_version: u16,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        Some(0) => validate_document_type_permissions_v0(
            document_type,
            type_name,
            schema_defs,
            typed,
            data_contract_system_version,
            contract_config_version,
            platform_version,
        )
        .map_err(consensus_or_protocol_data_contract_error),
        // Only parser generation 5 reaches this check, and a table selecting it selects a
        // generation here: anything else is a mis-built table, an internal error
        None => Err(ProtocolError::UnknownVersionError(
            "validate_permissions is not active at a protocol version whose parser reads \
             permissions"
                .to_string(),
        )),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_document_type_permissions".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// The checks of [`validate_document_type_permissions`], generation 0:
///
/// * the type is neither indexOnly nor private, declares no `creationRestrictionMode` (the
///   create rules answer who creates) and no `canBeDeleted: "onlyWhenConsumed"`;
/// * at most `max_permission_rules_per_document_type` rules, each granting only what the type
///   can do (`replace` a mutable type, `delete` a deletable one, `erase` an erasable one,
///   `transfer` a transferable one, `update_price` and `purchase` a traded one), covering only
///   its top-level properties and none its moderators change;
/// * `$owner` and `$creator`, who on a create are the writer, never in a create rule, and
///   `$creator` only where the type records a creator, or never changes hands;
/// * each `when` reads what a `propertyConstraints` rule may read of the type, within the
///   limits on rules and totals;
/// * no reference reads `$ownerId` where the writer stands, which on a type with permissions
///   is the document's owner: the writer is `$actorId` ([`owner_read_as_the_writer`]);
/// * an `ownerRefersTo` or `creatorRefersTo` is in commitment form, every leaf finding a
///   document of the writer's by a function over the referring document; whether the found
///   type never changes hands is checked with the contract's other types;
/// * a type whose moderators delete has a create rule for someone beside the contract owner,
///   as a shortcut type needs a creation mode other than the contract owner's or nobody's.
#[allow(clippy::too_many_arguments)]
fn validate_document_type_permissions_v0(
    document_type: &DocumentTypeV2,
    type_name: &str,
    schema_defs: Option<&BTreeMap<String, Value>>,
    typed: Option<TypedSource<'_>>,
    data_contract_system_version: u16,
    contract_config_version: u16,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let error = |message: String| permissions_error(type_name, message);
    let Some(permissions) = &document_type.permissions else {
        return Ok(());
    };
    let limits = &platform_version.system_limits;
    let max_rules = limits.max_permission_rules_per_document_type;
    if permissions.rules.len() > usize::from(max_rules) {
        return Err(error(format!(
            "declares {} rules, above the maximum of {max_rules}",
            permissions.rules.len()
        )));
    }

    if document_type.index_only {
        return Err(error(
            "is declared on an indexOnly type, whose deletes rebuild its entries with the \
             signer as their owner"
                .to_string(),
        ));
    }
    if document_type.private_document.is_some() {
        return Err(error(
            "is declared on a private type, whose documents no one replaces or deletes".to_string(),
        ));
    }
    let declares_creation_mode = document_type
        .schema
        .to_map()
        .ok()
        .and_then(|map| {
            map.get_optional_key(property_names::CREATION_RESTRICTION_MODE)
                .map(|_| ())
        })
        .is_some();
    if declares_creation_mode {
        return Err(error(format!(
            "is declared beside {}, which answers who creates: the create rules answer it on a \
             type with permissions",
            property_names::CREATION_RESTRICTION_MODE
        )));
    }
    if document_type.documents_deleted_only_when_consumed {
        return Err(error(
            "is declared on a type whose documents are deleted only when consumed: a consume \
             into a type with permissions needs its owner's unconditional delete, which needs \
             `canBeDeleted: true`"
                .to_string(),
        ));
    }

    let as_ref = DocumentTypeRef::V2(document_type);
    let records_creator = as_ref
        .should_use_creator_id(
            data_contract_system_version,
            contract_config_version,
            platform_version,
        )
        .map_err(|error| DataContractError::Unsupported(error.to_string()))?;
    let moderator_fields = &document_type.moderator_changeable_fields;
    let max_nodes = limits.max_property_constraint_nodes;
    let mut aggregates = BTreeSet::new();
    for (name, rule) in &permissions.rules {
        let rule_error = |message: String| error(format!("rule \"{name}\" {message}"));
        for action in &rule.actions {
            let capable = match action {
                DocumentAction::Create => true,
                DocumentAction::Replace => document_type.documents_mutable,
                DocumentAction::Delete => document_type.documents_can_be_deleted,
                DocumentAction::Erase => document_type.documents_can_be_erased,
                DocumentAction::Transfer => {
                    document_type.documents_transferable != Transferable::Never
                }
                DocumentAction::UpdatePrice | DocumentAction::Purchase => {
                    document_type.trade_mode != TradeMode::None
                }
            };
            if !capable {
                return Err(rule_error(format!(
                    "grants {action}, which the type can not do: a rule never widens what a \
                     type's documents can be"
                )));
            }
        }
        if let Some(PermissionFields::Named(fields)) = &rule.fields {
            for field in fields {
                if !document_type.properties.contains_key(field) {
                    return Err(rule_error(format!(
                        "{RULE_FIELDS} lists \"{field}\", which is no top-level property of \
                         the type"
                    )));
                }
                if moderator_fields.contains(field) {
                    return Err(rule_error(format!(
                        "{RULE_FIELDS} lists \"{field}\", which the type's moderators change \
                         (moderatorAbilities.changeFields): no rule grants a moderator's field"
                    )));
                }
            }
        }
        if rule.grants(DocumentAction::Create) {
            for subject in [PermissionSubject::Owner, PermissionSubject::Creator] {
                if rule.names(&subject) {
                    return Err(rule_error(format!(
                        "grants a create to {subject}, who on a create is the writer, so it \
                         would grant every identity: name {} instead",
                        PermissionSubject::AUTHENTICATED
                    )));
                }
            }
        }
        if rule.names(&PermissionSubject::Creator) && changes_hands(as_ref) && !records_creator {
            return Err(rule_error(format!(
                "names {}, but the type's documents change hands and its contract records no \
                 creator for them",
                PermissionSubject::CREATOR
            )));
        }
        if let Some(when) = &rule.when {
            let subject = format!("rule \"{name}\" {RULE_WHEN}");
            validate_property_constraint_reads(
                document_type,
                schema_defs,
                typed,
                &subject,
                &when.with_actor_read_as_owner(),
                true,
                false,
                &error,
            )?;
            let nodes = when.node_count();
            if nodes > usize::from(max_nodes) {
                return Err(rule_error(format!(
                    "{RULE_WHEN} has {nodes} nodes, above the maximum of {max_nodes}"
                )));
            }
            if let Some((repeat, earlier)) = when.repeated_condition() {
                return Err(rule_error(format!(
                    "{RULE_WHEN} at {repeat} repeats the condition at {earlier}"
                )));
            }
            aggregates.extend(when.aggregate_reads());
        }
    }
    let max_aggregates = limits.max_property_constraint_aggregates;
    let aggregate_count = aggregates
        .into_iter()
        .map(|read| aggregate_state_reads(read, &document_type.flattened_properties))
        .fold(0usize, usize::saturating_add);
    if aggregate_count > usize::from(max_aggregates) {
        return Err(error(format!(
            "reads {aggregate_count} distinct countOf and sumOf totals in its conditions, above \
             the maximum of {max_aggregates}"
        )));
    }

    // Each role the rules name is looked up for every action it judges: its leaves count
    // against the type's reference budget. Its expression is held to the limits of any once
    // the contract is parsed, with every declared role
    let max_references = limits.max_references_per_document;
    let declared_references = as_ref
        .reference_declarations()
        .map(|(_, reference)| reference.max_references())
        .fold(0u32, u32::saturating_add);
    let role_leaves = permissions
        .roles
        .values()
        .map(|target| u32::try_from(target.leaves_with_paths().len()).unwrap_or(u32::MAX))
        .fold(0u32, u32::saturating_add);
    let references = declared_references.saturating_add(role_leaves);
    if references > u32::from(max_references) {
        return Err(error(format!(
            "names roles of {role_leaves} leaves, which with the type's references read up to \
             {references} documents per action, above the maximum of {max_references}"
        )));
    }

    if let Some(refusal) = owner_read_as_the_writer(document_type) {
        return Err(error(refusal));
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
        if let Some((leaf, reason)) = membership_leaf(target, document_type.data_contract_id) {
            let at = if leaf.is_empty() {
                String::new()
            } else {
                format!(" {leaf}")
            };
            return Err(error(format!(
                "is declared beside {keyword}{at} in membership form, which answers who writes: \
                 {reason}. Declare who writes as a role in the create rules instead"
            )));
        }
    }

    if document_type.documents_can_be_deleted_by_moderators {
        let others_create = permissions
            .rules_granting(DocumentAction::Create)
            .any(|(_, rule)| {
                rule.subjects
                    .iter()
                    .any(|subject| *subject != PermissionSubject::ContractOwner)
            });
        if !others_create {
            return Err(error(
                "is declared on a type whose moderators delete, but no create rule names anyone \
                 beside the contract owner, whose documents moderators do not delete"
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// Where a reference of `document_type`, a type with permissions, reads `$ownerId` where the
/// writer stands, the rest of a refusal naming the type, `None` when none does: a `findBy`
/// source, a param of a `findBy` or `validWhen` function, the referring side of a `where`
/// equality, the bound of a `notEqual` or a `contains`. On a type with permissions `$ownerId`
/// is the document's owner, and the writer is `$actorId`. `contractRequirements.owner` is no
/// such place: it states that the document's owner owns the contract named, a fact about the
/// document, which is read against its owner.
fn owner_read_as_the_writer(document_type: &DocumentTypeV2) -> Option<String> {
    for (holder, reference) in DocumentTypeRef::V2(document_type).reference_declarations() {
        let Some(target) = reference.target() else {
            continue;
        };
        for (leaf_path, leaf) in target.leaves_with_paths() {
            let Some(place) = owner_as_writer_in_leaf(leaf) else {
                continue;
            };
            let at = if leaf_path.is_empty() {
                String::new()
            } else {
                format!(" {leaf_path}")
            };
            return Some(format!(
                "is declared beside a reference on \"{}\"{at} that reads \"{OWNER_ID}\" as the \
                 writer, {place}: on a type with permissions \"{OWNER_ID}\" is the document's \
                 owner, and the writer is \"{ACTOR_ID}\"",
                holder.path()
            ));
        }
    }
    None
}

/// Where the reference leaf `leaf` reads `$ownerId` as the writer, `None` when it does not.
fn owner_as_writer_in_leaf(leaf: &DocumentPropertyReferenceTarget) -> Option<String> {
    let (agreement, conditions, lookup) = match leaf {
        DocumentPropertyReferenceTarget::PermanentDocument {
            property_agreement,
            where_conditions,
            ..
        }
        | DocumentPropertyReferenceTarget::DeletableDocument {
            property_agreement,
            where_conditions,
            ..
        }
        | DocumentPropertyReferenceTarget::ModeratedDocument {
            property_agreement,
            where_conditions,
            ..
        } => (property_agreement, where_conditions, None),
        DocumentPropertyReferenceTarget::PermanentDocumentLookup {
            property_agreement,
            where_conditions,
            lookup,
            ..
        }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup {
            property_agreement,
            where_conditions,
            lookup,
            ..
        } => (property_agreement, where_conditions, Some(lookup)),
        DocumentPropertyReferenceTarget::ListElement(list) => {
            (&list.property_agreement, &list.where_conditions, None)
        }
        _ => return None,
    };
    if let Some(referenced) = agreement.get(OWNER_ID) {
        return Some(format!("as where \"{referenced}\" compares it"));
    }
    for (referenced, condition) in conditions {
        if matches!(
            condition,
            WhereCondition::NotEqual(WhereNotEqualBound::Writer)
                | WhereCondition::Contains(WhereContainsBound::Writer)
        ) {
            return Some(format!("as the bound of where \"{referenced}\""));
        }
    }
    let lookup = lookup?;
    for (key, source) in &lookup.keys {
        match source {
            LookupKeySource::OwnerId => return Some(format!("as the source of findBy \"{key}\"")),
            LookupKeySource::Hash(function)
                if function.params.contains(&LookupKeyParam::Writer) =>
            {
                return Some(format!("as a param of findBy \"{key}\""))
            }
            _ => {}
        }
    }
    lookup
        .choose_first
        .as_ref()
        .filter(|choose_first| {
            choose_first
                .valid_when
                .params
                .contains(&LookupKeyParam::Writer)
        })
        .map(|_| "as a param of chooseFirst validWhen".to_string())
}

/// The first leaf of the `ownerRefersTo` or `creatorRefersTo` `target` in membership form,
/// with why; `None` when every leaf is in commitment form, as far as the declaring type can
/// tell: a document lookup whose `findBy` holds a function reading a property of the referring
/// document, finding a document of the writer's own (a `findBy` or `where` entry
/// `"$ownerId": "$ownerId"`), in the contract `data_contract_id` (a `contractId` naming it is a
/// reference within it). That the found type never changes hands is checked with the
/// contract's other types ([`contract`]).
fn membership_leaf(
    target: &DocumentPropertyReferenceTarget,
    data_contract_id: Identifier,
) -> Option<(String, &'static str)> {
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let reason = match leaf.as_any_document_reference() {
            Some(declaration) => match declaration.lookup {
                Some(lookup) => {
                    let reads_document = lookup
                        .hash_key()
                        .is_some_and(|(_, key)| key.properties_read().next().is_some());
                    let writers_own = lookup
                        .keys
                        .get(OWNER_ID)
                        .is_some_and(LookupKeySource::is_writer)
                        || declaration
                            .property_agreement
                            .iter()
                            .any(|(referring, referenced)| {
                                names_the_writer(referring) && referenced == OWNER_ID
                            });
                    if !reads_document {
                        Some(
                            "its findBy holds no function reading a property of the referring \
                             document, so it finds a document by the writer alone",
                        )
                    } else if !writers_own {
                        Some("it does not find a document of the writer's own")
                    } else if declaration
                        .contract_id
                        .is_some_and(|contract_id| contract_id != data_contract_id)
                    {
                        Some("it finds a document of another contract")
                    } else {
                        None
                    }
                }
                None => Some("it finds a document by id, not by findBy"),
            },
            None => Some("it holds of the writer, whatever the document says"),
        };
        if let Some(reason) = reason {
            return Some((leaf_path, reason));
        }
    }
    None
}

/// Whether `condition` is, or holds as a direct child of a top-level `allOf`, the equality
/// of `$actorId` and `owner` (`$old.$ownerId` or `$ownerId`), either way round.
fn carries_owner_check(condition: Option<&PropertyConstraint>, owner: &str) -> bool {
    let is_check = |condition: &PropertyConstraint| match condition {
        PropertyConstraint::IdentifierCompareProperties {
            comparison,
            left,
            right,
        } => {
            *comparison == ConstraintComparison::Equal
                && ((left == ACTOR_ID && right == owner) || (left == owner && right == ACTOR_ID))
        }
        _ => false,
    };
    match condition {
        None => false,
        Some(PropertyConstraint::AllOf(conditions)) => conditions.iter().any(is_check),
        Some(condition) => is_check(condition),
    }
}

/// The `creationRestrictionMode` a shortcut type closes its creation with: the contract
/// owner's alone.
fn shortcut_creation_is_contract_owners(document_type: DocumentTypeRef) -> bool {
    document_type.creation_restriction_mode() == CreationRestrictionMode::OwnerOnly
}

#[cfg(test)]
mod tests;
