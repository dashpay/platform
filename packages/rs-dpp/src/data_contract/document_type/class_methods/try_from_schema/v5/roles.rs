//! The shared roles of a contract (`config.roles`), as a document type naming one reads it.
//!
//! A role is declared in the typed definition's reference grammar ([`Reference`]), the
//! grammar `ownerRefersTo` takes, limited to what an identity can be found by and without its
//! `type`: a leaf names only the document it finds (`documentType`, an optional `contractId`,
//! `findBy`, `where`, `inList`). It is a document found by `findBy` through a unique index, the
//! element of a list (`inList`), or found by the by-id form roles alone take (`findBy` exactly
//! `{ "$id": p }`); or an `anyOf` or `allOf` of those. Which kind the found document is,
//! permanent or deletable, is its type's own, read at registration
//! ([`role_source_error`](super::contract::role_source_error)); a type whose documents leave
//! state only through a moderator's recorded removal is none a role finds.
//!
//! **The actor.** `"$actorId"` names the acting identity, the identity that signs the
//! transition: as the `findBy` source the lookup finds by, exactly once, and in `where` as the
//! value of an equality keyed by `$ownerId`, `$creatorId` or an identifier property of the
//! found document (a writer gate, at most one), or the bound of a `notEqual` or a `contains`. A
//! by-id leaf names it in its `where` only, so its `where` must hold exactly one such
//! equality. `"."` names nothing in a role. A role keyed on the document's owner would admit any
//! writer whenever the owner is a member, so `"$ownerId"` and `"$creatorId"` are refused as
//! values everywhere in a role: as a `findBy` source and as a `where` value. As the referenced
//! side they stay: a `findBy` key and a `where` key compared with the actor
//! (`{ "$ownerId": "$actorId" }`), each reading the found document's own owner or creator. A
//! role is a lookup, so it neither consumes nor ages what it finds, holds no function, which
//! would make it a commitment, and names its document itself, never from the acted-on one
//! (`"$self.<property>"`). A `where` may bound a value by a system time of the acted-on document
//! only through its creation times, which never change; any other changes with every write.
//!
//! Every value a role reads of the acted-on document (a `findBy` source, a `where` value or
//! bound, the id property of a by-id leaf, the `$id` of an `inList`'s document) must be required,
//! frozen once written and not under a field its moderators change: the role reads the stored
//! document after a create, and a grantee must not be able to repoint it in one write and qualify
//! in the next.
//!
//! **Compiled, then judged.** A config holds a role as declared; reading one checks the
//! grammar's shape only. Registration compiles it ([`compile_role`]): it refuses what the
//! grammar holds and a role does not take, then reads each leaf through the shared reference
//! parse, which reads `"$actorId"` as the appended actor variants (`apply_property_reference`
//! 2). It judges the compiled role ([`role_target_refusal`]), with each document type naming it
//! ([`parse_role`]), and under full validation holds it to the version's limits on a reference
//! expression.

use super::super::apply_property_reference;
use super::{is_frozen, may_be_absent};
use crate::data_contract::document_type::definition::v0::reference::{
    ContractId, LookupSource, Reference, WhereComparison, WhereCondition as DeclaredWhere,
};
use crate::data_contract::document_type::definition::v0::support::{
    Constant, Integer, NameOrConstant, Scalar,
};
use crate::data_contract::document_type::permissions::{
    RoleDocumentById, RoleLeaf, RoleOperands, RoleTarget, ACTOR_ID,
    MAX_ROLE_EXPRESSION_DECODE_DEPTH,
};
use crate::data_contract::document_type::property::{
    is_transient, DocumentPropertyReferenceTarget, DocumentPropertyType, DocumentReferenceLookup,
    LookupKeySource, ReferenceCombinator, WhereBoundRead, REFERRING_DOCUMENT_PREFIX,
};
use crate::data_contract::document_type::property_constraints::SystemProperty;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{CREATOR_ID, ID, OWNER_ID};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Value;
use std::collections::BTreeMap;

/// Why a leaf is not one a role takes.
const NOT_A_ROLE_LEAF: &str = "is not one a role takes: a document found by findBy, the element \
     of a list (inList), or a document found by id with findBy { \"$id\": property }";

/// Why a role's lookup may not consume or constrain what it finds.
const CONSUMES_OR_CONSTRAINS: &str =
    "declares consume or constraints: a role only looks up what it finds";

/// The message of a refusal of the reference grammar, without the prefix naming its kind.
fn refusal_message(error: DataContractError) -> String {
    match error {
        DataContractError::InvalidContractStructure(message) => message,
        error => error.to_string(),
    }
}

/// The longest role name.
const MAX_ROLE_NAME_LENGTH: usize = 64;

/// The `where` orderings, whose bound may be a system time of the acted-on document.
const WHERE_ORDERINGS: [&str; 4] = [
    "greaterThan",
    "greaterThanOrEqual",
    "lessThan",
    "lessThanOrEqual",
];

/// 2^52: from it on a float's step is 1 or more, so a float read one step off the number
/// written is still a whole number; below it, a whole number one step off is not one.
const EXACT_FLOAT_INTEGERS: f64 = 4_503_599_627_370_496.0;

/// Whether `name` can name a role: a letter, then up to 63 letters, digits, underscores or
/// hyphens.
pub(super) fn is_role_name(name: &str) -> bool {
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

/// Whether `name` is the document's owner or creator, which a role never reads as a value.
fn is_owner_value(name: &str) -> bool {
    matches!(name, OWNER_ID | CREATOR_ID)
}

/// The role `declaration`, compiled: each leaf read through the shared reference parse of
/// `platform_version`, which reads the actor (`apply_property_reference` 2 and later). The inner
/// `Err` is the refusal of a declaration no role takes (see the module documentation): a
/// keyword of the reference grammar a role does not take, the document's owner as a value, the
/// actor named other than as `"$actorId"`, a lookup that consumes or constrains, a function, a
/// target named from the acted-on document, a number written as a float of magnitude 2^52 or
/// more, an `anyOf` or `allOf` of fewer than two operands, directly inside the same combinator
/// or beside another keyword, one nested deeper than [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`], the
/// bound the compiled role is read back from bytes under, and whatever the reference parse
/// refuses; it is the rest of a message naming the role. The outer `Err` is an internal error:
/// a table selecting a reference parse that does not read the actor.
pub fn compile_role(
    declaration: &Reference,
    platform_version: &PlatformVersion,
) -> Result<Result<RoleTarget, String>, ProtocolError> {
    let reads_the_actor = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
        .is_some_and(|version| version >= 2);
    if !reads_the_actor {
        return Err(ProtocolError::UnknownVersionError(format!(
            "a shared role is compiled through apply_property_reference 2 or later, which reads \
             the actor; protocol version {} selects {:?}",
            platform_version.protocol_version,
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .apply_property_reference
        )));
    }
    compile_node(declaration, "", 0, platform_version)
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

/// Where `path` sits, for a message: empty at the top, ` at <path>` below it.
fn located(path: &str) -> String {
    if path.is_empty() {
        String::new()
    } else {
        format!(" at {path}")
    }
}

/// `message` about the node at `path`, as the rest of a message naming the role.
fn at_path(path: &str, message: impl std::fmt::Display) -> String {
    format!("{} {message}", located(path))
        .trim_start()
        .to_string()
}

/// One node of a role at `path`, inside `depth` combinators: an `anyOf` or `allOf` of two or
/// more operands, none of them directly the same combinator (which says what one flat list
/// says), declaring nothing beside it; or a leaf. A combinator past
/// [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`] is refused before any operand is read, so the compiled
/// role always reads back from bytes.
fn compile_node(
    reference: &Reference,
    path: &str,
    depth: usize,
    platform_version: &PlatformVersion,
) -> Result<Result<RoleTarget, String>, ProtocolError> {
    let (combinator, operands) = match (&reference.any_of, &reference.all_of) {
        (None, None) => return compile_leaf(reference, path, platform_version),
        (Some(_), Some(_)) => {
            return Ok(Err(at_path(
                path,
                "declares both anyOf and allOf: one combinator holds the operands",
            )))
        }
        (Some(operands), None) => (ReferenceCombinator::AnyOf, operands),
        (None, Some(operands)) => (ReferenceCombinator::AllOf, operands),
    };
    let depth = depth + 1;
    let max_depth = MAX_ROLE_EXPRESSION_DECODE_DEPTH;
    if depth > max_depth {
        return Ok(Err(format!(
            "declares a reference expression nested {depth} deep, above the maximum of \
             {max_depth}"
        )));
    }
    let name = combinator.wire_name();
    let here = if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    };
    if reference.declared_keywords().len() != 1 {
        return Ok(Err(format!(
            "at {here} declares nothing beside {name}: every other key belongs to one of its \
             operands"
        )));
    }
    if operands.len() < 2 {
        return Ok(Err(format!(
            "at {here} must list at least two operands: a single one is declared on its own"
        )));
    }
    let mut compiled = Vec::with_capacity(operands.len());
    for (index, operand) in operands.iter().enumerate() {
        let operand = &operand.0;
        let operand_path = format!("{here}[{index}]");
        let same_combinator = match combinator {
            ReferenceCombinator::AnyOf => operand.any_of.is_some(),
            ReferenceCombinator::AllOf => operand.all_of.is_some(),
        };
        if same_combinator {
            return Ok(Err(format!(
                "at {operand_path} is an {name} directly inside an {name}, which says what one \
                 flat list says: list its operands in the outer {name}"
            )));
        }
        match compile_node(operand, &operand_path, depth, platform_version)? {
            Ok(target) => compiled.push(target),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let operands = RoleOperands::new(compiled);
    Ok(Ok(match combinator {
        ReferenceCombinator::AnyOf => RoleTarget::AnyOf(operands),
        ReferenceCombinator::AllOf => RoleTarget::AllOf(operands),
    }))
}

/// Why the leaf `reference` declares what no role leaf takes, `None` when it declares none of
/// it: the keywords of a target a role does not have, a lookup that consumes or constrains, a
/// target named from the acted-on document, a function, the document's owner as a value, the
/// actor named other than as `"$actorId"`, or a number written as a float of magnitude 2^52 or
/// more.
fn leaf_declaration_refusal(reference: &Reference) -> Option<String> {
    if reference.target.is_some() {
        return Some(
            "declares \"type\": a role leaf names only the document it finds (documentType, \
             contractId, findBy, where, inList), and registration reads which kind it is from \
             its type"
                .to_string(),
        );
    }
    if reference.consume.is_some() || reference.constraints.is_some() {
        return Some(CONSUMES_OR_CONSTRAINS.to_string());
    }
    let foreign_keyword = [
        (
            "contractRequirements",
            reference.contract_requirements.is_some(),
        ),
        ("keyIdProperty", reference.key_id_property.is_some()),
        ("identityProperty", reference.identity_property.is_some()),
        ("keyRequirements", reference.key_requirements.is_some()),
        (
            "documentTypeRequirements",
            reference.document_type_requirements.is_some(),
        ),
    ]
    .into_iter()
    .find_map(|(keyword, declared)| declared.then_some(keyword));
    if let Some(keyword) = foreign_keyword {
        return Some(format!(
            "declares \"{keyword}\", which no role leaf takes: a role leaf names only the \
             document it finds (documentType, contractId, findBy, where, inList)"
        ));
    }
    let names_from_the_document = matches!(
        &reference.contract_id,
        Some(ContractId::Text(text)) if text.starts_with(REFERRING_DOCUMENT_PREFIX)
    ) || reference
        .document_type
        .as_ref()
        .is_some_and(|name| name.starts_with(REFERRING_DOCUMENT_PREFIX));
    if names_from_the_document {
        return Some(format!(
            "names its document from the acted-on document (\"{}<property>\"): a role names \
             the contract and type it finds in",
            REFERRING_DOCUMENT_PREFIX
        ));
    }
    find_by_refusal(reference)
        .or_else(|| where_refusal(reference))
        .or_else(|| rounded_number_refusal(reference))
}

/// Why the `findBy` of the leaf `reference` names a source no role takes, `None` when it
/// names none: a function, `"."`, the document's owner or creator, or the found document's
/// owner or creator read as other than the actor.
fn find_by_refusal(reference: &Reference) -> Option<String> {
    for (key, source) in reference.find_by.iter().flat_map(|find_by| find_by.iter()) {
        let source = match source {
            LookupSource::Function(function) => {
                let reads_owner = function.params.iter().any(
                    |param| matches!(param, NameOrConstant::Name(name) if is_owner_value(name)),
                );
                return Some(if reads_owner {
                    format!(
                        "computes findBy \"{key}\" from the document's owner or creator: a role \
                         keyed on them would admit any writer whenever they are a member"
                    )
                } else {
                    format!(
                        "computes findBy \"{key}\" with a function: a role is a lookup of the \
                         acting identity, not a commitment"
                    )
                });
            }
            LookupSource::Property(source) => source.as_str(),
        };
        if source == "." {
            return Some(format!(
                "takes findBy \"{key}\" from \".\", which names nothing in a role: the acting \
                 identity is \"{ACTOR_ID}\""
            ));
        }
        if is_owner_value(source) {
            return Some(format!(
                "takes findBy \"{key}\" from \"{source}\": a role finds the acting identity, \
                 \"{ACTOR_ID}\", and one keyed on the document's owner or creator would admit any \
                 writer whenever they are a member"
            ));
        }
        if is_owner_value(key) && source != ACTOR_ID {
            return Some(format!(
                "finds by the found document's \"{key}\" from \"{source}\": a role reads the \
                 found document's owner or creator only as the acting identity, \"{ACTOR_ID}\""
            ));
        }
    }
    None
}

/// Why the `where` of the leaf `reference` reads what no role reads, `None` when it reads
/// none of it: the document's owner or creator as a value or a bound, the actor in more than
/// one equality or as an ordering's bound, the found document's owner or creator compared with
/// other than the actor.
fn where_refusal(reference: &Reference) -> Option<String> {
    let entries: Vec<(&str, &DeclaredWhere)> = reference
        .conditions
        .iter()
        .flat_map(|conditions| conditions.iter())
        .collect();
    let actor_equalities = entries
        .iter()
        .filter(|(_, entry)| matches!(entry, DeclaredWhere::Property(value) if value == ACTOR_ID))
        .count();
    if actor_equalities > 1 {
        return Some(format!(
            "names the acting identity, \"{ACTOR_ID}\", by {actor_equalities} equalities: at most \
             one may"
        ));
    }
    for (key, entry) in entries {
        match entry {
            DeclaredWhere::Property(referring) if is_owner_value(referring) => {
                return Some(format!(
                    "compares where \"{key}\" with \"{referring}\", the document's owner or \
                     creator: in a role the acting identity is \"{ACTOR_ID}\", and one bound to \
                     the owner would admit any writer whenever the owner qualifies"
                ))
            }
            DeclaredWhere::Property(referring) if is_owner_value(key) && referring != ACTOR_ID => {
                return Some(format!(
                    "compares the found document's \"{key}\" with \"{referring}\": a role reads \
                     the found document's owner or creator only as the acting identity, \
                     \"{ACTOR_ID}\""
                ))
            }
            DeclaredWhere::Property(_) => {}
            DeclaredWhere::Comparison(_) if is_owner_value(key) => {
                return Some(format!(
                    "bounds the found document's \"{key}\" by a condition: a role reads the \
                     found document's owner or creator only as the acting identity, \
                     {{ \"{key}\": \"{ACTOR_ID}\" }}"
                ))
            }
            DeclaredWhere::Comparison(comparison) => {
                let bound = match comparison {
                    WhereComparison::NotEqual(NameOrConstant::Name(bound))
                    | WhereComparison::Contains(bound) => Some(("value", bound.as_str())),
                    WhereComparison::GreaterThan(NameOrConstant::Name(bound))
                    | WhereComparison::GreaterThanOrEqual(NameOrConstant::Name(bound))
                    | WhereComparison::LessThan(NameOrConstant::Name(bound))
                    | WhereComparison::LessThanOrEqual(NameOrConstant::Name(bound)) => {
                        Some(("ordering", bound.as_str()))
                    }
                    _ => None,
                };
                match bound {
                    Some((_, bound)) if is_owner_value(bound) => {
                        return Some(format!(
                            "bounds where \"{key}\" by \"{bound}\", the document's owner or \
                             creator: in a role the acting identity is \"{ACTOR_ID}\""
                        ))
                    }
                    Some(("ordering", bound)) if bound == ACTOR_ID => {
                        return Some(format!(
                            "orders where \"{key}\" by \"{ACTOR_ID}\", an identity, which no \
                             ordering compares"
                        ))
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

/// Why the `where` of the leaf `reference` compares with a number written as a float of
/// magnitude 2^52 or more, `None` when it does not. JSON reads an integer past 64 bits, or one
/// written with an exponent or a fraction, as a float: rounded (`i64::MIN - 1` reads as
/// `i64::MIN`, `9007199254740993e0` as 2^53), and by serde_json's default parse up to a step off
/// (`9007199254740991.0` reads as 9007199254740990). From 2^52 on such a float may be another
/// whole number than the one written, so a role takes none; below it, a step off is no whole
/// number, which the grammar refuses. An integer is written as one, within 64 bits, which the
/// grammar holds as written.
fn rounded_number_refusal(reference: &Reference) -> Option<String> {
    let rounded = |integer: &Integer| match integer {
        Integer::Whole(whole) if whole.get().abs() >= EXACT_FLOAT_INTEGERS => Some(whole.get()),
        _ => None,
    };
    let scalar = |scalar: &Scalar| match scalar {
        Scalar::Integer(integer) => rounded(integer),
        Scalar::Boolean(_) | Scalar::Text(_) => None,
    };
    for (key, entry) in reference
        .conditions
        .iter()
        .flat_map(|conditions| conditions.iter())
    {
        let DeclaredWhere::Comparison(comparison) = entry else {
            continue;
        };
        let float = match comparison {
            WhereComparison::Const(literal)
            | WhereComparison::NotEqual(NameOrConstant::Constant(Constant { constant: literal })) => {
                scalar(literal)
            }
            WhereComparison::In(literals) => literals.iter().find_map(scalar),
            WhereComparison::GreaterThan(NameOrConstant::Constant(bound))
            | WhereComparison::GreaterThanOrEqual(NameOrConstant::Constant(bound))
            | WhereComparison::LessThan(NameOrConstant::Constant(bound))
            | WhereComparison::LessThanOrEqual(NameOrConstant::Constant(bound)) => {
                rounded(&bound.constant)
            }
            _ => None,
        };
        if let Some(float) = float {
            return Some(format!(
                "compares where \"{key}\" with {float}, read as a float of magnitude 2^52 or \
                 more, which may not be the integer written: write an integer as one, within 64 \
                 bits"
            ));
        }
    }
    None
}

/// The leaf `reference` at `path`, compiled: a by-id leaf (`findBy` exactly `{ "$id": p }`
/// without `inList`) as the document by id the acted-on document's `p` holds, any other as the
/// reference the shared parse reads, with the actor's `findBy` source standing where the
/// reference's own value does (a role is evaluated for the actor, as an `ownerRefersTo` is for
/// the owner) and held as [`LookupKeySource::ActorId`].
fn compile_leaf(
    reference: &Reference,
    path: &str,
    platform_version: &PlatformVersion,
) -> Result<Result<RoleTarget, String>, ProtocolError> {
    if let Some(refusal) = leaf_declaration_refusal(reference) {
        return Ok(Err(at_path(path, refusal)));
    }
    let id_source = reference
        .find_by
        .as_ref()
        .and_then(|find_by| find_by.get(ID))
        .map(|source| match source {
            LookupSource::Property(property) => Some(property.as_str()),
            LookupSource::Function(_) => None,
        });
    let by_id = reference.in_list.is_none() && id_source.is_some();
    if by_id {
        let id_property = id_source
            .flatten()
            .filter(|_| {
                reference
                    .find_by
                    .as_ref()
                    .is_some_and(|find_by| find_by.iter().count() == 1)
            })
            .filter(|source| !source.is_empty() && !source.starts_with('$') && *source != ".");
        let Some(id_property) = id_property else {
            return Ok(Err(at_path(
                path,
                "finds a document by id, but its findBy must be exactly { \"$id\": property }, \
                 the property of the acted-on document holding the id",
            )));
        };
        let id_property = id_property.to_string();
        return Ok(
            compile_reference(reference, false, "deletableDocument", platform_version)?
                .and_then(|target| match target {
                    DocumentPropertyReferenceTarget::DeletableDocument {
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                    } => Ok(RoleTarget::ById(RoleDocumentById {
                        contract_id,
                        document_type_name,
                        id_property,
                        property_agreement,
                        where_conditions,
                    })),
                    _ => Err(NOT_A_ROLE_LEAF.to_string()),
                })
                .map_err(|refusal| at_path(path, refusal)),
        );
    }
    if reference.find_by.is_none() && reference.in_list.is_none() {
        return Ok(Err(at_path(path, NOT_A_ROLE_LEAF)));
    }
    let names_the_actor = reference
        .find_by
        .iter()
        .flat_map(|find_by| find_by.iter())
        .filter(
            |(_, source)| matches!(source, LookupSource::Property(source) if source == ACTOR_ID),
        )
        .count();
    if reference.in_list.is_none() && names_the_actor != 1 {
        return Ok(Err(at_path(
            path,
            format!(
                "finds by \"{ACTOR_ID}\" {names_the_actor} times: a role's findBy names the \
                 acting identity exactly once, as the source of one key"
            ),
        )));
    }
    // A role leaf names no kind: a lookup is read as the reference that promises nothing about
    // its document leaving state, a `deletableDocument`, and one with `inList`, which only a
    // `permanentDocument` takes, as that. Registration admits the found type by its own kind
    let reference_type = if reference.in_list.is_some() {
        "permanentDocument"
    } else {
        "deletableDocument"
    };
    Ok(
        compile_reference(reference, true, reference_type, platform_version)?
            .and_then(|target| match target {
                DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
                | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
                | DocumentPropertyReferenceTarget::ListElement(_) => {
                    Ok(RoleTarget::Lookup(with_actor_found_by(target)))
                }
                _ => Err(NOT_A_ROLE_LEAF.to_string()),
            })
            .map_err(|refusal| at_path(path, refusal)),
    )
}

/// The leaf `reference` read by the shared reference parse as a `reference_type` reference on
/// an identifier: its `findBy` kept when `keeps_find_by`, the actor's source written `"."`, and
/// a contract id written as its bytes read as an identifier.
fn compile_reference(
    reference: &Reference,
    keeps_find_by: bool,
    reference_type: &str,
    platform_version: &PlatformVersion,
) -> Result<Result<DocumentPropertyReferenceTarget, String>, ProtocolError> {
    let declaration = Reference {
        find_by: None,
        ..reference.clone()
    };
    let mut value = match platform_value::to_value(&declaration) {
        Ok(value) => value,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let Value::Map(entries) = &mut value else {
        return Ok(Err(NOT_A_ROLE_LEAF.to_string()));
    };
    entries.push((
        Value::Text(property_names::TYPE.to_string()),
        Value::Text(reference_type.to_string()),
    ));
    if let Some(ContractId::Bytes(bytes)) = &reference.contract_id {
        for (key, entry) in entries.iter_mut() {
            if key.as_text() == Some(property_names::CONTRACT_ID) {
                *entry = Value::Identifier(bytes.0);
            }
        }
    }
    if keeps_find_by {
        if let Some(find_by) = &reference.find_by {
            let sources = find_by
                .iter()
                .map(|(key, source)| {
                    let source = match source {
                        LookupSource::Property(source) if source == ACTOR_ID => {
                            Value::Text(".".to_string())
                        }
                        LookupSource::Property(source) => Value::Text(source.clone()),
                        // Refused before: a role holds no function
                        LookupSource::Function(_) => Value::Null,
                    };
                    (Value::Text(key.to_string()), source)
                })
                .collect();
            entries.push((
                Value::Text(property_names::FIND_BY.to_string()),
                Value::Map(sources),
            ));
        }
    }
    let inner_properties = BTreeMap::from([(property_names::REFERS_TO.to_string(), &value)]);
    match apply_property_reference(
        &inner_properties,
        DocumentPropertyType::Identifier,
        platform_version,
    ) {
        Ok(DocumentPropertyType::IdentifierWithReference(target)) => Ok(Ok(target)),
        Ok(_) => Ok(Err(
            "must declare what the acting identity is found by, in the grammar ownerRefersTo \
             takes"
                .to_string(),
        )),
        // Only a mis-built table selects a reference parse no version knows
        Err(DataContractError::Unsupported(message)) => {
            Err(ProtocolError::UnknownVersionError(message))
        }
        Err(error) => Ok(Err(refusal_message(error))),
    }
}

/// `target`, a role's lookup read with the actor's source written `"."`, with that source held
/// as the actor: `"."` names nothing else in a role.
fn with_actor_found_by(
    mut target: DocumentPropertyReferenceTarget,
) -> DocumentPropertyReferenceTarget {
    let lookup: Option<&mut DocumentReferenceLookup> = match &mut target {
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { lookup, .. }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { lookup, .. } => Some(lookup),
        _ => None,
    };
    if let Some(lookup) = lookup {
        for source in lookup.keys.values_mut() {
            if *source == LookupKeySource::ReferenceValue {
                *source = LookupKeySource::ActorId;
            }
        }
    }
    target
}

/// `lookup`, a role's, as the referring-side rules of a lookup read it: evaluated for the
/// actor, which stands where the reference's own value does, as an `ownerRefersTo`'s lookup is
/// evaluated for the owner.
fn as_evaluated_for_the_actor(lookup: &DocumentReferenceLookup) -> DocumentReferenceLookup {
    let mut lookup = lookup.clone();
    for source in lookup.keys.values_mut() {
        if *source == LookupKeySource::ActorId {
            *source = LookupKeySource::ReferenceValue;
        }
    }
    lookup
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

/// The values `leaf` reads of the acted-on document, as property paths: its `findBy` sources,
/// the referring side of its `where` equalities and its `where` bounds, the id property of a
/// by-id leaf and the `$id` source of an `inList`. The actor is no value of the document.
fn document_reads<'a>(leaf: RoleLeaf<'a>) -> Vec<&'a str> {
    let mut reads = Vec::new();
    match leaf {
        RoleLeaf::Lookup(target) => {
            if let Some(lookup) = target
                .as_any_document_reference()
                .and_then(|declaration| declaration.lookup)
            {
                reads.extend(lookup.referring_properties());
            }
        }
        RoleLeaf::ById(by_id) => reads.push(by_id.id_property.as_str()),
    }
    if let Some(pairs) = leaf.property_agreement() {
        reads.extend(
            pairs
                .keys()
                .map(String::as_str)
                .filter(|referring| *referring != ACTOR_ID),
        );
    }
    if let Some(conditions) = leaf.where_conditions() {
        reads.extend(
            conditions
                .values()
                .filter_map(|condition| match condition.bound_read() {
                    Some(WhereBoundRead::Property(path)) => Some(path),
                    _ => None,
                }),
        );
    }
    reads
}

/// The role `role`, `target` as [`compile_role`] compiles it, as the document type `declaring`, named
/// `type_name`, reads it: a role registration takes ([`role_target_refusal`]); every value it
/// reads of the acted-on document a stored (not transient), required single value of the type,
/// frozen once written and not under a field the type's moderators change; the id property of a
/// by-id leaf an identifier; a creation time a `where` bounds by one the type records.
pub(super) fn parse_role(
    declaring: &DocumentTypeV2,
    type_name: &str,
    role: &str,
    target: &RoleTarget,
) -> Result<RoleTarget, DataContractError> {
    let error = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "document type \"{type_name}\" names the role \"@{role}\", which {message}"
        ))
    };
    if let Some(refusal) = role_target_refusal(target) {
        return Err(error(refusal));
    }
    let declaring_ref = DocumentTypeRef::V2(declaring);
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let at = located(&leaf_path);
        let refuse = |message: String| error(format!("{at} {message}").trim_start().to_string());
        match leaf {
            RoleLeaf::Lookup(lookup_target) => {
                if let Some(list) = lookup_target.as_list_element_reference() {
                    if let Some(reason) = list.referring_side_error(declaring_ref) {
                        return Err(refuse(format!("inList: {reason}")));
                    }
                } else if let Some(lookup) = lookup_target
                    .as_any_document_reference()
                    .and_then(|declaration| declaration.lookup)
                {
                    if let Some(reason) = as_evaluated_for_the_actor(lookup)
                        .referring_side_error(declaring_ref, ACTOR_ID)
                    {
                        return Err(refuse(format!("findBy: {reason}")));
                    }
                }
            }
            RoleLeaf::ById(by_id) => {
                let identifier = declaring
                    .flattened_properties
                    .get(&by_id.id_property)
                    .is_some_and(|property| property.property_type.is_identifier());
                if !identifier {
                    return Err(refuse(format!(
                        "finds a document by the id \"{}\" holds, which is no identifier \
                         property of the type",
                        by_id.id_property
                    )));
                }
            }
        }
        for (_, condition) in leaf.where_conditions().into_iter().flatten() {
            if let Some(WhereBoundRead::System(property)) = condition.bound_read() {
                if !declaring.required_fields.contains(property.name()) {
                    return Err(refuse(format!(
                        "bounds a where entry by {}, which the type does not record: list it \
                         in required",
                        property.name()
                    )));
                }
            }
        }
        for path in document_reads(leaf) {
            if !declaring.flattened_properties.contains_key(path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which is no property of the type"
                )));
            }
            if is_transient(declaring_ref, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which is transient, or inside a transient object: a \
                     stored document never holds it, so the role would read it absent on every \
                     action but the create"
                )));
            }
            if may_be_absent(declaring, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which the type does not require, with every object \
                     around it: the role reads it of every document it judges"
                )));
            }
            if !is_frozen(declaring, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which the type's documents may change: a value a role \
                     reads of the document must be frozen once written (immutable without a \
                     condition), or a grantee could repoint the role"
                )));
            }
            let top_level = path.split('.').next().unwrap_or(path);
            if declaring.moderator_changeable_fields.contains(top_level) {
                return Err(refuse(format!(
                    "reads \"{path}\", which sits under \"{top_level}\", a field the type's \
                     moderators change: no role reads a moderator's field"
                )));
            }
        }
    }
    Ok(target.clone())
}
