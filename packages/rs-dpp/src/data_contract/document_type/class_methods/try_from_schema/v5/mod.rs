//! Document-type parser **generation 5**: generation 4 plus document permissions.
//!
//! A document type may declare `permissions` ([`DocumentPermissions`]), named rules granting
//! document actions to subjects, limited to top-level fields and to a condition, and its rules
//! may name the contract's shared roles (`config.roles`) as `@<name>`. Generation 5 reads the
//! keyword on every parse, validating or not, as every doctype-level keyword: the rules, their
//! subjects, actions and fields, their `when` conditions (`parse_permission_condition`), and
//! each role a rule names, compiled once for the contract's build ([`RoleCompilations`]) and
//! parsed with this type as the declaring one. Under full validation it then holds the rules to the type
//! ([`validate_document_type_permissions`]); what the rules and roles say about the contract's
//! other types is checked once all are parsed
//! ([`validate_contract_permissions`](crate::data_contract::document_type::class_methods::validate_permissions::validate_contract_permissions)).
//!
//! Under full validation it also holds the other contracts a type names, in its references and
//! in the roles its rules name, to `max_referenced_contracts_per_document`.
//!
//! Everything else is generation 4's, which this generation runs first.

mod referenced_contracts;
mod roles;

pub(in crate::data_contract::document_type::class_methods::try_from_schema) use roles::parse_role;

use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::shared_validation::TypedBuild;
use crate::data_contract::document_type::class_methods::validate_permissions::validate_document_type_permissions;
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinition, DocumentTypeDefinitionV0,
};
use crate::data_contract::document_type::held_definition::HeldDefinition;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, PermissionFields, PermissionRule, PermissionSubject,
    ALL_FIELDS, PERMISSIONS, RULE_ACTIONS, RULE_FIELDS, RULE_ROLES, RULE_WHEN,
};
use crate::data_contract::document_type::property_constraints::{
    is_rule_name, parse_permission_condition, stored_version_path,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value, ValueMapHelper};
use std::collections::{BTreeMap, BTreeSet};

use super::property_equality_kind;
use referenced_contracts::validate_other_contracts_named;

/// Parses a document type schema through the generation-5 grammar: generation 4's, then the
/// type's `permissions`.
///
/// `build` supplies the typed definition the type is built from, with the contract's typed
/// definitions, when it is built from one: every stage of generation 4 reads it, and
/// `permissions` is read from it too, as the definition writes it ([`written_permissions`]).
/// Otherwise `permissions` is read from `schema`. `roles` holds the shared roles the build of
/// the contract has compiled: a role this type names is compiled only if no type before it
/// named it.
///
/// This parser is reachable only from a protocol version whose tables select it: protocol
/// version 16.
#[allow(clippy::too_many_arguments)]
fn try_from_schema_generation_5(
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    contract_config_version: u16,
    name: &str,
    schema: Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    build: Option<TypedBuild<'_, '_>>,
    token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
    data_contact_config: &DataContractConfig,
    roles: &mut RoleCompilations,
    full_validation: bool,
    validation_operations: &mut impl Extend<ProtocolValidationOperation>,
    platform_version: &PlatformVersion,
) -> Result<DocumentTypeV2, ProtocolError> {
    let typed = build.as_ref().map(|build| build.source);
    let mut document_type = super::v4::try_from_schema_generation_4(
        data_contract_id,
        data_contract_system_version,
        contract_config_version,
        name,
        schema,
        schema_defs,
        build,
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
        roles,
        platform_version,
    )?;
    let declares_permissions = permissions.is_some();
    document_type.permissions = permissions;
    if full_validation && declares_permissions {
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
    if full_validation {
        validate_other_contracts_named(&document_type, name, platform_version)?;
    }
    Ok(document_type)
}

impl DocumentType {
    /// Dispatches to this module's generation-5 parser and wraps the result: the roles the type
    /// names are taken from `roles`, what the build of its contract has compiled, and compiled
    /// into it where no type before named them.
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
        roles: &mut RoleCompilations,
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
            roles,
            full_validation,
            validation_operations,
            platform_version,
        )
        .map(DocumentType::V2)
    }

    /// The generation-5 parse for a document type built from its typed definition: every
    /// stage reads the typed source in `build`, including its permissions. The document type
    /// keeps its definition, while the successful checks and compiled roles stay with the build.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract::document_type::class_methods) fn try_from_definition_through_generation_5(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        build: TypedBuild<'_, '_>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        roles: &mut RoleCompilations,
        full_validation: bool,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let definition = build.source.definition;
        let (not_read, not_read_defs) = super::v3::schema_not_read();
        try_from_schema_generation_5(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            not_read,
            not_read_defs.as_ref(),
            Some(build),
            token_configurations,
            data_contact_config,
            roles,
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
pub(in crate::data_contract::document_type::class_methods) fn permissions_error(
    type_name: &str,
    message: impl std::fmt::Display,
) -> DataContractError {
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
/// the config declares, compiled once for the build (`roles`) and parsed with this type as the
/// declaring one ([`roles::parse_role`]).
pub(super) fn parse_permissions(
    document_type: &DocumentTypeV2,
    declaration: Option<&Value>,
    type_name: &str,
    config: &DataContractConfig,
    roles: &mut RoleCompilations,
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
    // A rule names no subject twice: at most the system subjects and the declared roles
    let max_subjects = [
        PermissionSubject::CONTRACT_OWNER,
        PermissionSubject::OWNER,
        PermissionSubject::CREATOR,
        PermissionSubject::AUTHENTICATED,
    ]
    .len()
        + declared_roles.map_or(0, BTreeMap::len);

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
        let subjects = parse_subjects(subjects_value, max_subjects, &rule_error)?;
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
        let target = roles
            .compiled(&role, declaration.declaration(), platform_version)
            .map_err(|error| PermissionsError::Internal(Box::new(error)))?
            .map_err(|refusal| {
                DataContractError::InvalidContractStructure(format!(
                    "document type \"{type_name}\" names the role \"@{role}\", which {refusal}"
                ))
            })?
            .clone();
        roles::parse_role(document_type, type_name, &role, &target)?;
        parsed_roles.insert(role, target);
    }
    Ok(Some(DocumentPermissions {
        rules: parsed_rules,
        roles: parsed_roles,
    }))
}

/// The subjects of a rule, `value` being its `roles`: one subject or a non-empty list of
/// them, no two alike, so at most `max_subjects`, the subjects there are to name. A longer list
/// is refused by its length before any name is read; the repeats of a shorter one are found by a
/// set, in one pass.
fn parse_subjects(
    value: Option<&Value>,
    max_subjects: usize,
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
    if names.len() > max_subjects {
        return Err(rule_error(format!(
            "{RULE_ROLES} names {} subjects, but there are {max_subjects} to name: \
             {}, {}, {}, {} and the roles config.roles declares, each at most once",
            names.len(),
            PermissionSubject::CONTRACT_OWNER,
            PermissionSubject::OWNER,
            PermissionSubject::CREATOR,
            PermissionSubject::AUTHENTICATED,
        )));
    }
    let mut subjects = Vec::with_capacity(names.len());
    let mut named = BTreeSet::new();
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
        if !named.insert(subject.clone()) {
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
pub(in crate::data_contract::document_type::class_methods) fn may_be_absent(
    document_type: &DocumentTypeV2,
    path: &str,
) -> bool {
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

/// Whether the top-level property of `path`, a required one, is frozen once written on
/// `document_type`: the type's documents are never replaced, or `immutable` lists it without a
/// condition. An optional `deletableDocument` reference `immutable` lists may still be cleared by
/// a replace, which the caller rules out by refusing a property that may be absent first; it
/// refuses a field the type's moderators change on its own.
pub(in crate::data_contract::document_type::class_methods) fn required_property_is_frozen(
    document_type: &DocumentTypeV2,
    path: &str,
) -> bool {
    let top_level = path.split('.').next().unwrap_or(path);
    !document_type.documents_mutable || document_type.immutable_fields.contains(top_level)
}

#[cfg(test)]
mod tests;
