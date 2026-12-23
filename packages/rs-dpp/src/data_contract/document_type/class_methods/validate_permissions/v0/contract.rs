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

use super::super::facts::{changes_hands, is_frozen, system_value_is_frozen};
use super::{carries_owner_check, shortcut_creation_is_contract_owners};
use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::class_methods::compile_role::{
    is_role_name, role_target_refusal, RoleCompilations,
};
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::try_from_schema::v5::may_be_absent;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    validate_property_constraint_aggregates, AggregateRules, ContractDefinitions,
};
use crate::data_contract::document_type::class_methods::validate_permissions::role_leaves::{
    role_source_error, role_where_referenced_side_error,
};
use crate::data_contract::document_type::definition::v0::reference::Reference;
use crate::data_contract::document_type::definition::SchemaDefinitions;
use crate::data_contract::document_type::held_definition::HeldSchemaDefinitions;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters, PermissionSubject,
    RoleLeaf, RoleTarget, ACTOR_ID, PERMISSIONS,
};
use crate::data_contract::document_type::property::{
    DocumentReferenceKind, GeneratedFrom, LookupKeySource,
};
use crate::data_contract::document_type::property_constraints::{
    PropertyConstraint, STORED_OWNER_ID,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{
    property_names, ContractSchemaDefinitions, DocumentType, DocumentTypeRef,
};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::OWNER_ID;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::rc::Rc;

/// Each role `config` declares, compiled ([`RoleCompilations`]), or the refusal of its declaration.
type CompiledRoles = BTreeMap<String, Result<RoleTarget, String>>;

/// Each role `config` declares, compiled: what the parse of the document types compiled
/// (`roles`), and the roles no type names compiled here, once. The error is an internal one, a
/// table that compiles no role.
fn compiled_roles(
    config: &DataContractConfig,
    mut roles: RoleCompilations,
    platform_version: &PlatformVersion,
) -> Result<CompiledRoles, ProtocolError> {
    for (name, role) in config.roles().into_iter().flatten() {
        // A refusal is kept with the compile, and read with the others below
        let _ = roles.compiled(name, role.declaration(), platform_version)?;
    }
    Ok(roles.into_compiled())
}

/// Generation 0 of the limits of the shared roles `config` declares that are judged before any
/// is compiled: at most `max_contract_roles` roles, each named by a letter and up to 63 letters,
/// digits, underscores or hyphens, whose expression holds at most
/// `max_reference_expression_depth` combinators on any path to a leaf and at most
/// `max_reference_operands` operands in a list, the limits of the shipped references' check on
/// a role's own expressions. The rest of a role is judged once it is compiled.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn validate_declared_roles_v0(
    config: &DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let Some(declared) = config.roles() else {
        return Ok(());
    };
    let limits = &platform_version.system_limits;
    let structure = |message: String| DataContractError::InvalidContractStructure(message);
    let max_roles = limits.max_contract_roles;
    if declared.len() > usize::from(max_roles) {
        return Err(structure(format!(
            "config.roles declares {} roles, above the maximum of {max_roles}",
            declared.len()
        )));
    }
    for (name, role) in declared {
        if !is_role_name(name) {
            return Err(structure(format!(
                "config.roles names a role \"{name}\", but a role name is a letter, then up to \
                 63 letters, digits, underscores or hyphens"
            )));
        }
        if let Some(reason) = declared_expression_error(
            role.declaration(),
            limits.max_reference_expression_depth,
            limits.max_reference_operands,
        ) {
            return Err(structure(format!(
                "config.roles role \"{name}\" declares a reference {reason}"
            )));
        }
    }
    Ok(())
}

/// Why the role `declaration` breaks the limits on the shape of a reference expression, `None`
/// when it keeps them: at most `max_depth` combinators on any path to a leaf, at most
/// `max_operands` operands in a list, each list named by where it sits (`anyOf`,
/// `anyOf[1].allOf`). A list with both combinators is counted as each, and refused by the
/// compile.
fn declared_expression_error(
    declaration: &Reference,
    max_depth: u16,
    max_operands: u16,
) -> Option<String> {
    let depth = declared_expression_depth(declaration);
    if depth > usize::from(max_depth) {
        return Some(format!(
            "expression nested {depth} deep, above the maximum of {max_depth}"
        ));
    }
    // (the node, where it sits), in the order a walk reads the lists: each before its operands
    let mut to_read: Vec<(&Reference, String)> = vec![(declaration, String::new())];
    while let Some((node, path)) = to_read.pop() {
        let separator = if path.is_empty() { "" } else { "." };
        let mut operand_lists = Vec::new();
        for (combinator, operands) in [("anyOf", &node.any_of), ("allOf", &node.all_of)] {
            let Some(operands) = operands else {
                continue;
            };
            let here = format!("{path}{separator}{combinator}");
            let count = operands.len();
            if count > usize::from(max_operands) {
                return Some(format!(
                    "{here} of {count} operands, above the maximum of {max_operands}"
                ));
            }
            operand_lists.push((here, operands));
        }
        // Last pushed, first read: the operands of a list in their order, the lists in theirs
        for (here, operands) in operand_lists.into_iter().rev() {
            for (index, operand) in operands.iter().enumerate().rev() {
                to_read.push((&operand.0, format!("{here}[{index}]")));
            }
        }
    }
    None
}

/// How many `anyOf` and `allOf` sit on the longest path from `declaration` to a leaf.
fn declared_expression_depth(declaration: &Reference) -> usize {
    let mut deepest = 0;
    let mut to_read: Vec<(&Reference, usize)> = vec![(declaration, 0)];
    while let Some((node, depth)) = to_read.pop() {
        deepest = deepest.max(depth);
        for operands in [&node.any_of, &node.all_of].into_iter().flatten() {
            for operand in operands {
                to_read.push((&operand.0, depth + 1));
            }
        }
    }
    deepest
}

/// Generation 0 of the contract-wide permission checks: the roles `config` declares, compiled;
/// the totals the `when` of each rule reads, as a rule of the type reads them; then the roles
/// and rules across the contract ([`validate_roles_and_rules`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn validate_contract_permissions_v0(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    roles: RoleCompilations,
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    schema_defs: Option<&BTreeMap<String, Value>>,
    definitions: Option<ContractDefinitions<'_>>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let compiled_roles = compiled_roles(config, roles, platform_version)?;
    // A `when` reads its totals as a rule of the type does, one granting a create judging
    // that write
    validate_property_constraint_aggregates(
        document_types,
        schema_defs,
        definitions,
        &permission_aggregate_rules,
        platform_version,
    )
    .map_err(consensus_or_protocol_data_contract_error)?;
    // The contract's `$defs` as its types are built from them: its typed definitions for a
    // contract built from them, held once for the pass, its schemas otherwise. Only the check
    // of each role's sources reads them, so a contract compiling no role holds none
    let held = definitions
        .and_then(|definitions| definitions.definitions)
        .filter(|_| !compiled_roles.is_empty())
        .map(|definitions| HeldSchemaDefinitions::new(SchemaDefinitions::V0(definitions.clone())));
    let source_definitions = match (&held, definitions) {
        (Some(held), _) => ContractSchemaDefinitions::Definitions(held),
        (None, Some(_)) => ContractSchemaDefinitions::None,
        (None, None) => ContractSchemaDefinitions::of_schema_defs(schema_defs),
    };
    validate_roles_and_rules(
        document_types,
        config,
        &compiled_roles,
        data_contract_id,
        data_contract_system_version,
        source_definitions,
        platform_version,
    )
    .map_err(consensus_or_protocol_data_contract_error)
}

/// The checks of the roles and rules across the contract, its roles compiled
/// (`compiled_roles`).
fn validate_roles_and_rules(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    compiled_roles: &CompiledRoles,
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    source_definitions: ContractSchemaDefinitions,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let limits = &platform_version.system_limits;
    let structure = |message: String| DataContractError::InvalidContractStructure(message);
    let mut budget = StepBudget::new(limits.max_role_classification_steps);

    // The roles as the config declares them, each compiled, borrowed from the compilation. Their
    // number, names and the shape of each expression were judged before any was compiled
    // ([`validate_declared_roles_v0`])
    let mut roles: BTreeMap<&str, &RoleTarget> = BTreeMap::new();
    if config.roles().is_some() {
        for (name, compiled) in compiled_roles {
            let target = compiled
                .as_ref()
                .map_err(|refusal| structure(format!("config.roles role \"{name}\" {refusal}")))?;
            if let Some(refusal) = role_target_refusal(target) {
                return Err(structure(format!("config.roles role \"{name}\" {refusal}")));
            }
            budget.charge(target.leaf_count())?;
            // Every declared role, named by a rule or not, is a reference expression the
            // contract keeps, whose lists repeat no operand, as a reference's do
            if let Some(reason) = repeated_operand_error(target, data_contract_id) {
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
            definitions: source_definitions,
        };
        validate_role_sources(role, target, &types, &contract, platform_version)?;
    }
    // The index a role's lookup finds its members through, judged above for every declared role,
    // is judged again with each type naming the role, whose values fill the key beside the
    // acting identity, as an ownerRefersTo's is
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

    validate_local_lookups(document_types, &types, data_contract_id)?;
    validate_commitment_targets(&types)?;
    Ok(())
}

/// Why the role `target`, declared in the contract `contract_id`, repeats an operand, `None`
/// when it repeats none: no operand of a list repeats an earlier one of it, a leaf naming
/// `contract_id` taken as the same as one that omits it. The rule and message of the shipped
/// references' check, on a role's own expressions, which may hold the by-id leaves the shipped
/// grammar has no place for. The depth and the length of each list are judged before the role
/// is compiled ([`declared_expression_error`]).
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn repeated_operand_error(
    target: &RoleTarget,
    contract_id: Identifier,
) -> Option<String> {
    for (list_path, operands) in target.operand_lists() {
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
            contract.definitions,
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
/// its system and config versions and its `$defs`, in the form its types are built from.
struct SourceContract<'a> {
    id: Identifier,
    system_version: u16,
    config_version: u16,
    definitions: ContractSchemaDefinitions<'a>,
}

/// The steps the contract-wide checks of roles may take, `max_role_classification_steps`,
/// counted in the order the checks run: one per leaf of a role on each pass over it (reading
/// it, checking it against its source, judging it with each type naming it, classifying it
/// globally, and relative to each scope key it is judged for), and, in the [`Classifier`], one
/// per role and subject judged, an answer it remembers included, one per property a
/// `generatedFrom` function fills when its type is first read and when a leaf reads it, one per
/// property a leaf reads each time its source is judged, and one per rule of the source each
/// time its rules are read. Past the bound the contract is refused.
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

/// A role once each of its leaves is judged globally, which every scope key it is then judged
/// relative to starts from.
struct JudgedRole<'a> {
    /// The highest chain of the leaves closed globally, 0 when none is. A leaf closed globally
    /// is closed relative to any scope key through the same chain: what is closed relative to a
    /// key is never closed through a shorter one.
    closed_height: u16,
    /// The leaves not closed globally, in declared order.
    open_leaves: Vec<OpenLeaf<'a>>,
    /// The scope keys the role may be closed relative to: those every open leaf reads.
    scope_keys: BTreeSet<&'a str>,
}

/// A leaf not closed globally.
struct OpenLeaf<'a> {
    leaf: RoleLeaf<'a>,
    /// Whether the leaf is the whole role, as a scope-owner leaf must be.
    alone: bool,
    /// Its source and what it reads of it, `None` for a leaf that can be no staff leaf.
    source: Option<LeafSource<'a>>,
}

/// The source of a leaf, a type of this contract with permissions that never changes hands, and
/// what the leaf reads of it ([`Classifier::leaf_source`]).
struct LeafSource<'a> {
    source: &'a DocumentTypeV2,
    permissions: &'a DocumentPermissions,
    reads: BTreeSet<&'a str>,
}

/// The properties of a source a `generatedFrom` function fills that may change once written, by
/// path.
type ChangingGenerated<'a> = BTreeMap<&'a str, &'a GeneratedFrom>;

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
/// remembered, and a cycle found when a pair is met again while it is being classified. A leaf
/// is judged globally once, and then relative to the few scope keys every leaf open globally
/// reads ([`JudgedRole`]): relative to any other key one of them is open, and so is the role.
/// All of it is counted in steps of the contract's [`StepBudget`].
///
/// * **Closed** (no scope key). Every leaf is closed: it finds its members in this contract, in a
///   type neither transferable nor tradeable, reading nothing a moderator changes, whose
///   creators, and whoever may change what the leaf reads, are the contract owner or closed
///   roles; `$owner` and `$creator` too where every create rule names only the contract owner. A
///   shortcut source is closed when only its contract owner creates. A by-id leaf is never
///   closed.
/// * **Closed relative to `p`.** Every leaf is closed, or closed relative to `p`: a scope-owner
///   leaf (by id through `p`, of a permanent type of this contract that never changes hands, its
///   `where` only naming the actor as the found document's owner, not inside an expression), or
///   a staff leaf binding `k: "p"` on a type of this contract that never changes hands, `k`
///   required, frozen and not a moderator's field, whose creators and changers of what the leaf
///   reads are the contract owner, closed roles or roles closed relative to `k`; `$owner` and
///   `$creator` too where every create rule names only scope-owner roles relative to `k`.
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
    memo: BTreeMap<(&'a str, Option<&'a str>), Classification>,
    /// Each declared role, once its leaves are judged globally.
    judged: BTreeMap<&'a str, Rc<JudgedRole<'a>>>,
    /// The generated properties of each source a leaf finds, once read.
    generated: BTreeMap<&'a str, Rc<ChangingGenerated<'a>>>,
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
            judged: BTreeMap::new(),
            generated: BTreeMap::new(),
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
    fn is_closed(&mut self, role: &'a str) -> Result<bool, DataContractError> {
        if self.height(role, None)?.is_some() {
            return Ok(true);
        }
        let Some(judged) = self.judged.get(role).cloned() else {
            return Ok(false);
        };
        for key in &judged.scope_keys {
            if self.height(role, Some(key))?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The scope key of `role` when the role is a scope-owner leaf alone, `None` for any other.
    fn scope_owner_role_key(&mut self, role: &str) -> Result<Option<&'a str>, DataContractError> {
        self.step()?;
        let roles = self.roles;
        Ok(match roles.get(role) {
            Some(RoleTarget::ById(by_id)) => self.scope_owner_key(RoleLeaf::ById(by_id), true),
            Some(RoleTarget::Lookup(_) | RoleTarget::AnyOf(_) | RoleTarget::AllOf(_)) | None => {
                None
            }
        })
    }

    /// The chain the role `role` is closed through, globally (`key` `None`), or globally or
    /// relative to the scope key `key`; `None` when it is not.
    fn height(
        &mut self,
        role: &'a str,
        key: Option<&'a str>,
    ) -> Result<Option<u16>, DataContractError> {
        self.step()?;
        match self.memo.get(&(role, key)) {
            Some(Classification::Done(height)) => return Ok(*height),
            Some(Classification::InProgress) => return Ok(None),
            None => {}
        }
        self.memo.insert((role, key), Classification::InProgress);
        let height = match key {
            None => self.global_height(role)?,
            Some(key) => self.height_relative_to(role, key)?,
        };
        self.memo.insert((role, key), Classification::Done(height));
        Ok(height)
    }

    /// The chain the role `role` is closed through globally, each of its leaves judged and kept
    /// for the scope keys the role is then judged relative to ([`JudgedRole`]).
    fn global_height(&mut self, role: &'a str) -> Result<Option<u16>, DataContractError> {
        let roles = self.roles;
        let Some(target) = roles.get(role) else {
            return Ok(None);
        };
        self.budget.charge(target.leaf_count())?;
        let mut closed_height = 0;
        let mut open_leaves = Vec::new();
        // `None` until a leaf is open
        let mut scope_keys: Option<BTreeSet<&'a str>> = None;
        for (leaf_path, leaf) in target.leaves_with_paths() {
            let source = self.leaf_source(leaf)?;
            if let Some(height) = self.global_leaf_height(leaf, source.as_ref())? {
                closed_height = closed_height.max(height);
                continue;
            }
            let alone = leaf_path.is_empty();
            let mut leaf_keys = self.leaf_scope_keys(leaf, alone, source.as_ref());
            if let Some(keys) = &scope_keys {
                leaf_keys.retain(|key| keys.contains(key));
            }
            scope_keys = Some(leaf_keys);
            open_leaves.push(OpenLeaf {
                leaf,
                alone,
                source,
            });
        }
        let closed = open_leaves.is_empty() && closed_height <= self.max_depth;
        let judged = JudgedRole {
            closed_height,
            open_leaves,
            scope_keys: scope_keys.unwrap_or_default(),
        };
        self.judged.insert(role, Rc::new(judged));
        Ok(closed.then_some(closed_height))
    }

    /// The chain the role `role` is closed through, globally or relative to the scope key `key`.
    fn height_relative_to(
        &mut self,
        role: &'a str,
        key: &'a str,
    ) -> Result<Option<u16>, DataContractError> {
        if let Some(height) = self.height(role, None)? {
            return Ok(Some(height));
        }
        let Some(judged) = self.judged.get(role).cloned() else {
            return Ok(None);
        };
        if !judged.scope_keys.contains(key) {
            return Ok(None);
        }
        let mut highest = judged.closed_height;
        for open in &judged.open_leaves {
            self.step()?;
            let height = if self.scope_owner_key(open.leaf, open.alone) == Some(key) {
                Some(1)
            } else {
                self.staff_leaf_height(open, key)?
            };
            match height {
                Some(height) => highest = highest.max(height),
                None => return Ok(None),
            }
        }
        Ok(Some(highest).filter(|height| *height <= self.max_depth))
    }

    /// The scope keys the leaf `leaf`, whose source is `source`, may be closed relative to: the
    /// id property of a scope-owner leaf, or each property of the acted-on document a staff leaf
    /// binds a key of its source to.
    fn leaf_scope_keys(
        &self,
        leaf: RoleLeaf<'a>,
        alone: bool,
        source: Option<&LeafSource<'a>>,
    ) -> BTreeSet<&'a str> {
        if let Some(key) = self.scope_owner_key(leaf, alone) {
            return BTreeSet::from([key]);
        }
        if source.is_none() {
            return BTreeSet::new();
        }
        bound_keys(leaf).map(|(_, property)| property).collect()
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
    /// as the found document's owner and holding nothing else. What a further entry reads of the
    /// scope may change, which no check of this form judges, so a leaf holding one roots none.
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
        let nothing_else = by_id.property_agreement.len() == 1 && by_id.where_conditions.is_empty();
        (actor_owns && nothing_else).then_some(by_id.id_property.as_str())
    }

    /// The chain the subject `subject` of a source's rules stands for, `None` when it is not
    /// trusted: the contract owner (0); a closed role, or one closed relative to `scope_key` when
    /// the source is judged relative to it; `$owner` and `$creator` when `owner_height` says the
    /// source's owner is trusted.
    fn subject_height(
        &mut self,
        subject: &'a PermissionSubject,
        scope_key: Option<&'a str>,
        owner_height: Option<u16>,
    ) -> Result<Option<u16>, DataContractError> {
        self.step()?;
        Ok(match subject {
            PermissionSubject::ContractOwner => Some(0),
            PermissionSubject::Owner | PermissionSubject::Creator => owner_height,
            PermissionSubject::Authenticated => None,
            PermissionSubject::Role(role) => self.height(role, scope_key)?,
        })
    }

    /// The highest chain of the subjects of every rule `rules` lists, `None` when one is not
    /// trusted ([`Self::subject_height`]).
    fn rules_height(
        &mut self,
        rules: Vec<&'a Vec<PermissionSubject>>,
        scope_key: Option<&'a str>,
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

    /// The source of the lookup `leaf` and what the leaf reads of it, `None` unless the source
    /// is a type of this contract with permissions that never changes hands and nothing the leaf
    /// reads sits under a moderator's field. A property a `generatedFrom` function fills changes
    /// with its parameters, so the parameters of one the leaf reads, unless it never changes,
    /// count as read.
    fn leaf_source(
        &mut self,
        leaf: RoleLeaf<'a>,
    ) -> Result<Option<LeafSource<'a>>, DataContractError> {
        if matches!(leaf, RoleLeaf::ById(_)) {
            return Ok(None);
        }
        let Some(source) = self.local_source(leaf) else {
            return Ok(None);
        };
        let Some(permissions) = source.permissions.as_ref() else {
            return Ok(None);
        };
        let generated = self.changing_generated(leaf.document_type_name(), source)?;
        let own_reads = leaf.source_reads();
        let mut reads: BTreeSet<&'a str> = own_reads.iter().copied().collect();
        for read in own_reads {
            if let Some(declaration) = generated.get(read) {
                self.step()?;
                reads.extend(declaration.property_params());
            }
            let inside = format!("{read}.");
            let from_inside = (Bound::Included(inside.as_str()), Bound::Unbounded);
            for (path, declaration) in generated.range::<str, _>(from_inside) {
                if !path.starts_with(&inside) {
                    break;
                }
                self.step()?;
                reads.extend(declaration.property_params());
            }
        }
        let moderated = reads.iter().any(|read| {
            let top_level = read.split('.').next().unwrap_or(read);
            source.moderator_changeable_fields.contains(top_level)
        });
        Ok((!moderated).then_some(LeafSource {
            source,
            permissions,
            reads,
        }))
    }

    /// The generated properties of the source `source`, named `name`, that may change once
    /// written. Read once, a step per generated property.
    fn changing_generated(
        &mut self,
        name: &'a str,
        source: &'a DocumentTypeV2,
    ) -> Result<Rc<ChangingGenerated<'a>>, DataContractError> {
        if let Some(generated) = self.generated.get(name) {
            return Ok(Rc::clone(generated));
        }
        let fields = source.generated_from_fields();
        self.budget.charge(fields.len())?;
        let generated: Rc<ChangingGenerated<'a>> = Rc::new(
            fields
                .iter()
                .filter(|(path, _)| !is_frozen(source, path))
                .map(|(path, declaration)| (path.as_str(), declaration))
                .collect(),
        );
        self.generated.insert(name, Rc::clone(&generated));
        Ok(generated)
    }

    /// The chain the leaf `leaf` of a role, whose source is `leaf_source`, is closed through,
    /// globally.
    fn global_leaf_height(
        &mut self,
        leaf: RoleLeaf<'a>,
        leaf_source: Option<&LeafSource<'a>>,
    ) -> Result<Option<u16>, DataContractError> {
        let Some(leaf_source) = leaf_source else {
            // A shortcut source: its documents' owner is their creator, who is the contract
            // owner when only the contract owner creates, and the owner alone replaces them
            let shortcut = matches!(leaf, RoleLeaf::Lookup(_))
                && self.local_source(leaf).is_some_and(|source| {
                    source.permissions.is_none()
                        && shortcut_creation_is_contract_owners(DocumentTypeRef::V2(source))
                });
            return Ok(shortcut.then_some(1));
        };
        self.budget.charge(leaf_source.permissions.rules.len())?;
        let creates_only_contract_owner = leaf_source
            .permissions
            .rules_granting(DocumentAction::Create)
            .all(|(_, rule)| {
                rule.subjects
                    .iter()
                    .all(|subject| *subject == PermissionSubject::ContractOwner)
            });
        let owner_height = creates_only_contract_owner.then_some(0);
        self.source_height(leaf_source, None, owner_height)
    }

    /// The chain the leaf `open` is closed through relative to `scope_key`, as a staff leaf.
    fn staff_leaf_height(
        &mut self,
        open: &OpenLeaf<'a>,
        scope_key: &str,
    ) -> Result<Option<u16>, DataContractError> {
        let Some(leaf_source) = &open.source else {
            return Ok(None);
        };
        let source = leaf_source.source;
        let mut best: Option<u16> = None;
        for (source_key, property) in bound_keys(open.leaf) {
            if property != scope_key {
                continue;
            }
            // A field the source's moderators change is never frozen
            let key_holds = !may_be_absent(source, source_key) && is_frozen(source, source_key);
            if !key_holds {
                continue;
            }
            let owner_height =
                self.scope_owner_creates_only(leaf_source.permissions, source_key)?;
            if let Some(height) = self.source_height(leaf_source, Some(source_key), owner_height)? {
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
        self.budget.charge(permissions.rules.len())?;
        for (_, rule) in permissions.rules_granting(DocumentAction::Create) {
            for subject in &rule.subjects {
                self.step()?;
                let Some(role) = subject.role() else {
                    return Ok(None);
                };
                if self.scope_owner_role_key(role)? != Some(scope_key) {
                    return Ok(None);
                }
            }
        }
        Ok(Some(1))
    }

    /// The chain a leaf is closed through given its source and what it reads of it, judged
    /// relative to `scope_key` (`None` for globally): one more than the highest chain of the
    /// subjects that create source documents and that may change what the leaf reads, with
    /// `$owner` and `$creator` standing for `owner_height`.
    fn source_height(
        &mut self,
        leaf_source: &LeafSource<'a>,
        scope_key: Option<&'a str>,
        owner_height: Option<u16>,
    ) -> Result<Option<u16>, DataContractError> {
        let (source, permissions) = (leaf_source.source, leaf_source.permissions);
        // Each read is looked up, and the rules read for the creators
        self.budget.charge(leaf_source.reads.len())?;
        self.budget.charge(permissions.rules.len())?;
        let creators: Vec<&'a Vec<PermissionSubject>> = permissions
            .rules_granting(DocumentAction::Create)
            .map(|(_, rule)| &rule.subjects)
            .collect();
        let Some(mut highest) = self.rules_height(creators, scope_key, owner_height)? else {
            return Ok(None);
        };
        for read in leaf_source.reads.iter().copied() {
            // The owner of a source that never changes hands is fixed, and so are its creation
            // times; its update times, heights and revision move with every replace
            if read == OWNER_ID || system_value_is_frozen(read) || is_frozen(source, read) {
                continue;
            }
            self.budget.charge(permissions.rules.len())?;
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

/// Each key of its source the lookup leaf `leaf` binds to a property of the acted-on document,
/// with that property; none for a leaf that is no lookup.
fn bound_keys<'a>(leaf: RoleLeaf<'a>) -> impl Iterator<Item = (&'a str, &'a str)> {
    let lookup = match leaf {
        RoleLeaf::Lookup(target) => target
            .as_any_document_reference()
            .and_then(|declaration| declaration.lookup),
        RoleLeaf::ById(_) => None,
    };
    lookup
        .into_iter()
        .flat_map(|lookup| lookup.keys.iter())
        .filter_map(|(key, source)| match source {
            LookupKeySource::Property(property) => Some((key.as_str(), property.as_str())),
            _ => None,
        })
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

/// Every local lookup needs an index covering all its keys, even on a type without permissions.
/// Every reference of the contract `data_contract_id` consuming a document of a type of it that
/// has permissions needs that type to grant `$owner` an unconditional delete. A reference
/// naming the contract's own id is one within it. No create rule of the consuming type may total
/// the consumed type: its decision reads the totals before the create deletes what it consumes,
/// so it would count the document the create deletes.
fn validate_local_lookups(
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
                let Some(lookup) = declaration.lookup else {
                    continue;
                };
                // A `contractId` naming this contract is a reference within it
                let in_contract = declaration
                    .contract_id
                    .is_none_or(|contract_id| contract_id == data_contract_id);
                if !in_contract {
                    continue;
                }
                let at = if leaf_path.is_empty() {
                    String::new()
                } else {
                    format!(" {leaf_path}")
                };
                // The shared contract parser already resolved the index. As there, leave
                // a missing type or a reference of the wrong kind to state validation.
                if let Some(reason) = document_types
                    .get(declaration.document_type_name)
                    .filter(|source| source.document_reference_kind() == declaration.kind)
                    .and_then(|source| lookup.index_coverage_error(source.as_ref()))
                {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" {}{at} findBy: {reason}",
                        holder.describe()
                    )));
                }
                if !lookup.consume {
                    continue;
                }
                let totalling_rule = types
                    .get(name.as_str())
                    .and_then(|declaring| declaring.permissions.as_ref())
                    .and_then(|permissions| {
                        permissions
                            .rules_granting(DocumentAction::Create)
                            .find(|(_, rule)| {
                                rule.when.as_ref().is_some_and(|when| {
                                    when.aggregate_reads().iter().any(|read| {
                                        read.document_type == declaration.document_type_name
                                    })
                                })
                            })
                    });
                if let Some((rule_name, _)) = totalling_rule {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" permissions rule \"{rule_name}\" totals \"{}\", \
                         whose documents its create consumes through {}{at}: the decision would \
                         count the document the create deletes",
                        declaration.document_type_name,
                        holder.describe()
                    )));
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
