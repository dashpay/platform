//! `refersTo` read from a typed definition: the typed twins of the readers of a schema's
//! `refersTo` in the parent module, each named after the reader it stands for.
//!
//! A definition's reference has the shape of the grammar already, so the refusals of shape a
//! schema's reader makes cannot arise here. Every other refusal is made here as that reader
//! makes it of the schema the definition writes back to, in the same order: where the reader
//! walks the keys of an object it walks them sorted, and so does its twin, whatever order the
//! definition keeps them in. The tests that build document types both ways hold the two
//! together, refusal for refusal.

use super::actor_reference;
use super::dynamic_reference;
use super::{
    doctype_reference_target, expression_leaf_refusal_reason, parse_where_referring_property,
    refuse_doctype_reference_type, MAX_PROPERTY_PATH_LENGTH,
};
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::property::Property as DefinedProperty;
use crate::data_contract::document_type::definition::v0::reference::{
    ChooseFirst as DefinedChooseFirst, ChooseFirstOrder as DefinedChooseFirstOrder,
    ContractId as DefinedContractId, Direction as DefinedDirection,
    LookupFunction as DefinedLookupFunction, LookupSource as DefinedLookupSource,
    Reference as DefinedReference, WhereComparison as DefinedWhereComparison,
    WhereCondition as DefinedWhereCondition,
};
use crate::data_contract::document_type::definition::v0::support::{
    Integer as DefinedInteger, NameOrConstant, Number as DefinedNumber, OneOrMany,
    Scalar as DefinedScalar,
};
use crate::data_contract::document_type::property::defined_integer;
use crate::data_contract::document_type::property::lookup_preimage::LookupKeyParam;
use crate::data_contract::document_type::property::reference_where::{
    WHERE_CONST, WHERE_CONTAINS, WHERE_CONTAINS_ALL, WHERE_NOT_EQUAL,
};
use crate::data_contract::document_type::property_constraints::SystemProperty;
use crate::data_contract::document_type::reference_lookup::{
    LOOKUP_REFERENCE_VALUE, MAX_CHOOSE_FIRST_ORDER, MAX_LOOKUP_KEYS, MAX_LOOKUP_PATH_LENGTH,
};
use crate::data_contract::document_type::{
    is_referenced_system_agreement_property, is_referring_system_agreement_property,
    property_names, ChooseFirstOrder, ContractReferenceModeration, ContractReferenceOwner,
    ContractReferenceRequirements, DocumentPropertyReferenceTarget, DocumentPropertyType,
    DocumentReferenceLookup, IdentityKeyReferenceRequirements, KeyIdReference,
    KeyReferenceIdentityProperty, ListElementReference, LookupChooseFirst, LookupHashKey,
    LookupKeySource, ReferenceCombinator, ReferenceOperands, WhereCondition, WhereContainsBound,
    WhereLiteral, WhereNotEqualBound, WhereOrdering, WhereOrderingBound, REFERRING_DOCUMENT_PREFIX,
};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{ID, OWNER_ID};
use crate::identity::Purpose;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// The keyword a function of a `findBy` is declared under, named in its refusals.
const FIND_BY_FUNCTION: &str = "findBy";

fn invalid(message: impl Into<String>) -> DataContractError {
    DataContractError::InvalidContractStructure(message.into())
}

/// The refusal a schema's reader makes of a string keyword it must hold and does not.
fn absent_text(key: &str) -> DataContractError {
    DataContractError::ValueWrongType(
        platform_value::Error::StructureError(format!("unable to get str property {key}"))
            .to_string(),
    )
}

/// The `refersTo` a property of a definition declares.
pub(super) fn declared_reference(property: &DefinedProperty) -> Option<&DefinedReference> {
    property.refers_to.as_deref().map(|reference| &reference.0)
}

/// The `type` of a declaration as a schema's reader reads it: one name. A declaration without
/// one, or listing several, is refused as that reader refuses the value it finds.
fn reference_type(reference: &DefinedReference) -> Result<&'static str, DataContractError> {
    match &reference.target {
        Some(OneOrMany::One(target)) => Ok(target.name()),
        Some(OneOrMany::Many(_)) => Err(DataContractError::ValueWrongType(
            platform_value::Error::StructureError(format!(
                "{} must be a string",
                property_names::TYPE
            ))
            .to_string(),
        )),
        None => Err(absent_text(property_names::TYPE)),
    }
}

/// The combinator a declaration names through its key, with its operands: `anyOf` before
/// `allOf`, as `reference_combinator_of` finds them.
fn combinator_of(
    reference: &DefinedReference,
) -> Option<(
    ReferenceCombinator,
    &[impl std::ops::Deref<Target = DefinedReference>],
)> {
    reference
        .any_of
        .as_deref()
        .map(|operands| (ReferenceCombinator::AnyOf, operands))
        .or(reference
            .all_of
            .as_deref()
            .map(|operands| (ReferenceCombinator::AllOf, operands)))
}

/// Whether a declaration names its target through the referring document
/// (`dynamic_reference::declares_dynamic_target`).
pub(super) fn declares_dynamic_target(reference: &DefinedReference) -> bool {
    let reads = |text: &str| text.strip_prefix(REFERRING_DOCUMENT_PREFIX).is_some();
    let contract_id_reads =
        matches!(&reference.contract_id, Some(DefinedContractId::Text(text)) if reads(text));
    let document_type_reads = reference.document_type.as_deref().is_some_and(reads);
    match &reference.target {
        Some(OneOrMany::One(target)) => {
            dynamic_reference::DOCUMENT_REFERENCE_TYPES.contains(&target.name())
                && contract_id_reads
        }
        Some(OneOrMany::Many(_)) => contract_id_reads || document_type_reads,
        None => false,
    }
}

fn declares_dynamic_target_anywhere(reference: &DefinedReference) -> bool {
    declares_dynamic_target(reference)
        || [&reference.any_of, &reference.all_of]
            .into_iter()
            .flatten()
            .flatten()
            .any(|operand| declares_dynamic_target_anywhere(operand))
}

/// Refuses a dynamic target where a reference cannot be one
/// (`dynamic_reference::refuse_dynamic_target`).
pub(super) fn refuse_dynamic_target(
    reference: Option<&DefinedReference>,
    place: &str,
) -> Result<(), DataContractError> {
    if reference.is_some_and(declares_dynamic_target_anywhere) {
        return Err(dynamic_reference::dynamic_target_not_allowed(place));
    }
    Ok(())
}

/// Whether `property_type` carrying `reference` is a revealed reference
/// (`is_revealed_declaration`).
pub(super) fn is_revealed_declaration(
    property_type: &DocumentPropertyType,
    reference: &DefinedReference,
) -> bool {
    matches!(
        property_type,
        DocumentPropertyType::String(_) | DocumentPropertyType::ByteArray(_)
    ) && reference.find_by.is_some()
}

fn is_identity_public_key_reference(reference: &DefinedReference) -> bool {
    matches!(&reference.target, Some(OneOrMany::One(target)) if target.name() == "identityPublicKey")
}

fn is_identifier(property_type: &DocumentPropertyType) -> bool {
    matches!(
        property_type,
        DocumentPropertyType::Identifier | DocumentPropertyType::IdentifierWithReference(_)
    )
}

/// The `minimum` and the `maximum` a property declares beside its reference, which the key id
/// form of a reference reads.
type DeclaredBounds<'a> = (Option<&'a DefinedNumber>, Option<&'a DefinedNumber>);

fn declared_bounds(property: &DefinedProperty) -> DeclaredBounds<'_> {
    (property.minimum.as_ref(), property.maximum.as_ref())
}

/// Version 0 of `apply_property_reference`, of a definition's property
/// (`apply_property_reference_v0`).
pub(super) fn apply_property_reference_v0(
    bounds: DeclaredBounds<'_>,
    reference: Option<&DefinedReference>,
    property_type: DocumentPropertyType,
) -> Result<DocumentPropertyType, DataContractError> {
    let Some(reference) = reference else {
        return Ok(property_type);
    };

    if is_revealed_declaration(&property_type, reference) {
        return Ok(property_type);
    }

    if matches!(property_type, DocumentPropertyType::TypedArray(_)) {
        let message = if is_identity_public_key_reference(reference) {
            "identityPublicKey refersTo is not allowed on a typed array or on its elements: it \
             pairs one key id with the reference, which cannot pair with many elements"
        } else {
            "refersTo on a typed array belongs on its items, where it applies to every element"
        };
        return Err(invalid(message));
    }

    if let Some((combinator, operands)) = combinator_of(reference) {
        if !is_identifier(&property_type) {
            return Err(invalid(format!(
                "refersTo {} is only allowed on identifier properties",
                combinator.wire_name()
            )));
        }
        return Ok(DocumentPropertyType::IdentifierWithReference(
            reference_expression(reference, combinator, operands, "")?,
        ));
    }

    let reference_type = reference_type(reference)?;

    validate_reference_target_keys(reference, reference_type)?;

    if let Some(identity_property) = &reference.identity_property {
        return apply_key_id_reference_v0(
            bounds,
            reference,
            reference_type,
            identity_property,
            property_type,
        );
    }

    if !is_identifier(&property_type) {
        return Err(invalid(
            "refersTo is only allowed on identifier properties, except an identityPublicKey \
             reference with identityProperty, which sits on the key id property, and a document \
             reference whose findBy reads a string or byte array property's value",
        ));
    }

    Ok(DocumentPropertyType::IdentifierWithReference(
        reference_target(reference, reference_type)?,
    ))
}

/// Version 0 of the revealed reference of a string or byte array property
/// (`apply_revealed_reference_v0`).
pub(super) fn apply_revealed_reference_v0(
    reference: Option<&DefinedReference>,
    property_type: &DocumentPropertyType,
) -> Result<Option<DocumentPropertyReferenceTarget>, DataContractError> {
    let Some(reference) =
        reference.filter(|reference| is_revealed_declaration(property_type, reference))
    else {
        return Ok(None);
    };
    let refused = || {
        invalid(
            "refersTo on a string or byte array property must be a permanentDocument or \
             deletableDocument reference found by a findBy reading the value, as \".\" or a \
             param of its function: the value is not an id",
        )
    };
    if combinator_of(reference).is_some() || reference.identity_property.is_some() {
        return Err(refused());
    }
    let reference_type = reference_type(reference)?;
    if !matches!(reference_type, "permanentDocument" | "deletableDocument") {
        return Err(refused());
    }
    validate_reference_target_keys(reference, reference_type)?;
    let target = reference_target(reference, reference_type)?;
    let found_by_find_by = target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup)
        .is_some();
    if !found_by_find_by {
        return Err(refused());
    }
    Ok(Some(target))
}

/// Version 0 of the reference of the elements of a typed array (`apply_element_reference_v0`).
pub(super) fn apply_element_reference_v0(
    items: &DefinedProperty,
    element_type: DocumentPropertyType,
) -> Result<DocumentPropertyType, DataContractError> {
    let Some(reference) = declared_reference(items) else {
        return Ok(element_type);
    };
    if !matches!(element_type, DocumentPropertyType::Identifier) {
        return Err(invalid(
            "refersTo is only allowed on identifier elements of a typed array",
        ));
    }
    if is_identity_public_key_reference(reference) {
        return Err(invalid(
            "identityPublicKey refersTo is not allowed on the elements of a typed array: it pairs \
             one key id with the reference, which cannot pair with many elements",
        ));
    }
    apply_property_reference_v0(declared_bounds(items), Some(reference), element_type)
}

/// A reference expression (`parse_reference_expression`).
fn reference_expression(
    declaration: &DefinedReference,
    combinator: ReferenceCombinator,
    operand_references: &[impl std::ops::Deref<Target = DefinedReference>],
    path: &str,
) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
    let name = combinator.wire_name();
    let here = if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    };
    if declaration.declared_keywords().len() != 1 {
        return Err(invalid(format!(
            "refersTo {here} declares nothing beside {name}: every other key belongs to one of \
             its operands"
        )));
    }
    if operand_references.len() < 2 {
        return Err(invalid(format!(
            "refersTo {here} must list at least two operands: a single one is declared on its own"
        )));
    }

    let mut operands = Vec::with_capacity(operand_references.len());
    for (index, operand_reference) in operand_references.iter().enumerate() {
        let operand_reference: &DefinedReference = operand_reference;
        let operand_path = format!("{here}[{index}]");
        let operand = match combinator_of(operand_reference) {
            Some((inner, _)) if inner == combinator => {
                return Err(invalid(format!(
                    "refersTo {operand_path} is an {name} directly inside an {name}, which says \
                     what one flat list says: list its operands in the outer {name}"
                )));
            }
            Some((inner, inner_operands)) => {
                reference_expression(operand_reference, inner, inner_operands, &operand_path)?
            }
            None => reference_expression_leaf(operand_reference, &operand_path)?,
        };
        operands.push(operand);
    }
    let operands = ReferenceOperands::new(operands);
    Ok(match combinator {
        ReferenceCombinator::AnyOf => DocumentPropertyReferenceTarget::AnyOf(operands),
        ReferenceCombinator::AllOf => DocumentPropertyReferenceTarget::AllOf(operands),
    })
}

/// A leaf of a reference expression (`parse_reference_expression_leaf`).
fn reference_expression_leaf(
    declaration: &DefinedReference,
    path: &str,
) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
    let reference_type = reference_type(declaration)?;
    let deletable_lookup = reference_type == "deletableDocument" && declaration.find_by.is_some();
    let refusal = if deletable_lookup {
        None
    } else {
        expression_leaf_refusal_reason(reference_type)
    };
    if let Some(reason) = refusal {
        return Err(invalid(format!(
            "refersTo {path} is a reference of type {reference_type}, which a reference \
             expression does not take: {reason}"
        )));
    }
    if declaration.identity_property.is_some() {
        return Err(invalid(format!(
            "refersTo {path}: {reference_type} refersTo does not take identityProperty"
        )));
    }
    validate_reference_target_keys(declaration, reference_type)?;
    reference_target(declaration, reference_type)
}

/// The keys of a single target against its `type` (`validate_reference_target_keys`). The
/// keywords a protocol version 14 beta spelled a reference with are no keywords of a
/// definition.
fn validate_reference_target_keys(
    reference: &DefinedReference,
    reference_type: &str,
) -> Result<(), DataContractError> {
    if reference_type != "contract" && reference.contract_requirements.is_some() {
        return Err(invalid(format!(
            "{reference_type} refersTo does not take contractRequirements"
        )));
    }

    if reference_type != "identityPublicKey" && reference.key_requirements.is_some() {
        return Err(invalid(format!(
            "{reference_type} refersTo does not take keyRequirements"
        )));
    }

    if reference.find_by.is_some()
        && !matches!(reference_type, "permanentDocument" | "deletableDocument")
    {
        let reason = if reference_type == "moderatedDocument" {
            "a moderator's removal frees the unique index keys of the document it found, so \
             the same key could find another document; refer to the document by its id"
        } else {
            "it is only allowed on permanentDocument and deletableDocument references"
        };
        return Err(invalid(format!(
            "{reference_type} refersTo does not take {}: {reason}",
            property_names::FIND_BY
        )));
    }
    if reference.conditions.is_some()
        && !matches!(
            reference_type,
            "permanentDocument" | "moderatedDocument" | "deletableDocument"
        )
    {
        return Err(invalid(format!(
            "{reference_type} refersTo does not take {}: it is only allowed on \
             permanentDocument, moderatedDocument and deletableDocument references",
            property_names::WHERE
        )));
    }

    if reference.in_list.is_some() && reference_type != "permanentDocument" {
        return Err(invalid(format!(
            "{reference_type} refersTo does not take inList: only a permanentDocument reference, \
             whose document is never deleted, names a list the value must be in"
        )));
    }

    if let Some(keyword) = [
        (property_names::CONSTRAINTS, reference.constraints.is_some()),
        (property_names::CONSUME, reference.consume.is_some()),
    ]
    .into_iter()
    .find_map(|(keyword, declared)| declared.then_some(keyword))
    {
        if reference.find_by.is_none() {
            return Err(invalid(format!(
                "{reference_type} refersTo does not take {keyword} without findBy: it describes \
                 the document findBy finds when the referring document is created"
            )));
        }
    }

    Ok(())
}

/// The id a declaration holds for the contract of the document it refers to: its text read
/// as a schema's reader reads it, base58, or its 32 bytes, which that reader takes as they
/// are.
fn contract_id(contract_id: &DefinedContractId) -> Result<Identifier, DataContractError> {
    match contract_id {
        DefinedContractId::Text(text) => Value::Text(text.clone())
            .to_identifier()
            .map_err(|e| DataContractError::ValueWrongType(e.to_string())),
        DefinedContractId::Bytes(bytes) => Ok(Identifier::new(bytes.0)),
    }
}

/// The document type a document reference names (`parse_document_reference_type`).
fn document_reference_type(
    reference: &DefinedReference,
    reference_type: &str,
) -> Result<(Option<Identifier>, String), DataContractError> {
    let contract_id = reference
        .contract_id
        .as_ref()
        .map(contract_id)
        .transpose()?;

    let document_type_name = reference
        .document_type
        .as_deref()
        .ok_or_else(|| absent_text(property_names::DOCUMENT_TYPE))?;

    if document_type_name.is_empty() || document_type_name.len() > 64 {
        return Err(invalid(format!(
            "{reference_type} refersTo documentType must be between 1 and 64 characters"
        )));
    }
    Ok((contract_id, document_type_name.to_string()))
}

/// A single target declaration (`parse_reference_target`).
fn reference_target(
    reference: &DefinedReference,
    reference_type: &str,
) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
    let target = match reference_type {
        "identity" => DocumentPropertyReferenceTarget::Identity,
        "contract" => DocumentPropertyReferenceTarget::Contract {
            contract_requirements: contract_reference_requirements(reference)?,
        },
        "token" => DocumentPropertyReferenceTarget::Token,
        "moderatedDocument" => {
            let (contract_id, document_type_name) =
                document_reference_type(reference, reference_type)?;
            let (property_agreement, where_conditions) = where_of(reference, reference_type)?;
            let gates = property_agreement
                .iter()
                .filter(|(referring_property, _)| {
                    is_referring_system_agreement_property(referring_property)
                })
                .map(|(_, referenced_property)| referenced_property)
                .chain(
                    where_conditions
                        .iter()
                        .filter(|(_, condition)| {
                            matches!(
                                condition,
                                WhereCondition::NotEqual(WhereNotEqualBound::Writer)
                            )
                        })
                        .map(|(referenced_property, _)| referenced_property),
                );
            if let Some(referenced_property) = gates
                .into_iter()
                .find(|referenced_property| !matches!(referenced_property.as_str(), OWNER_ID | ID))
            {
                return Err(invalid(format!(
                    "moderatedDocument refersTo where compares the writer with \
                     \"{referenced_property}\": a writer is checked on every replace, and \
                     once a moderator removes the document only its $ownerId and $id are sure \
                     to be in its removal record, so the writer may be compared with those \
                     alone"
                )));
            }
            DocumentPropertyReferenceTarget::ModeratedDocument {
                contract_id,
                document_type_name,
                property_agreement,
                where_conditions,
            }
        }
        document_target @ ("permanentDocument" | "deletableDocument") => {
            let (contract_id, document_type_name) =
                document_reference_type(reference, document_target)?;

            let (property_agreement, where_conditions) = where_of(reference, document_target)?;

            if reference.in_list.is_some() {
                let Some(find_by) = &reference.find_by else {
                    return Err(invalid(
                        "permanentDocument refersTo inList needs findBy { \"$id\": <the property \
                         holding the document's id> }: the value is an element of the list, not \
                         the id of the document holding it",
                    ));
                };
                return Ok(DocumentPropertyReferenceTarget::ListElement(
                    list_element_reference(
                        reference,
                        find_by.iter().collect(),
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                    )?,
                ));
            }

            let Some(find_by) = &reference.find_by else {
                return Ok(match document_target {
                    "permanentDocument" => DocumentPropertyReferenceTarget::PermanentDocument {
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                    },
                    _ => DocumentPropertyReferenceTarget::DeletableDocument {
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                    },
                });
            };
            let lookup = find_by_of(reference, find_by.iter().collect())?;
            match document_target {
                "permanentDocument" => {
                    if lookup.consume {
                        return Err(invalid(
                            "permanentDocument refersTo cannot consume the document findBy \
                             finds, which is never deleted: consume needs a deletableDocument \
                             reference",
                        ));
                    }
                    if lookup.choose_first.is_some() {
                        return Err(invalid(
                            "permanentDocument refersTo does not take chooseFirst: the \
                             commitments it reads must expire, and a permanent document never \
                             leaves state: chooseFirst needs a deletableDocument reference",
                        ));
                    }
                    DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                        lookup,
                    }
                }
                _ => {
                    if lookup.consume
                        && property_agreement.get(OWNER_ID).map(String::as_str) != Some(OWNER_ID)
                    {
                        return Err(invalid(
                            "deletableDocument refersTo may consume the document findBy finds \
                             only when the writer owns it: declare the where entry \
                             \"$ownerId\": \"$ownerId\"",
                        ));
                    }
                    DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                        contract_id,
                        document_type_name,
                        property_agreement,
                        where_conditions,
                        lookup,
                    }
                }
            }
        }
        "identityPublicKey" => {
            let key_id_property = reference
                .key_id_property
                .as_deref()
                .ok_or_else(|| absent_text(property_names::KEY_ID_PROPERTY))?;

            if key_id_property.is_empty() || key_id_property.len() > MAX_PROPERTY_PATH_LENGTH {
                return Err(invalid(format!(
                    "identityPublicKey refersTo keyIdProperty must be between 1 and \
                     {MAX_PROPERTY_PATH_LENGTH} characters"
                )));
            }

            DocumentPropertyReferenceTarget::IdentityPublicKey {
                key_id_property: key_id_property.to_string(),
                key_requirements: identity_key_reference_requirements(reference)?,
            }
        }
        other => return Err(invalid(format!("invalid refersTo type {other}"))),
    };

    Ok(target)
}

/// A parsed `where`, as `parse_where` returns it.
type ParsedWhere = (BTreeMap<String, String>, BTreeMap<String, WhereCondition>);

/// The `where` of a document reference (`parse_where`), its entries in the order of their
/// keys.
fn where_of(
    reference: &DefinedReference,
    document_target: &str,
) -> Result<ParsedWhere, DataContractError> {
    let Some(declared) = &reference.conditions else {
        return Ok((BTreeMap::new(), BTreeMap::new()));
    };
    let where_map: BTreeMap<&str, &DefinedWhereCondition> = declared.iter().collect();
    if where_map.is_empty() || where_map.len() > 10 {
        return Err(invalid(format!(
            "{document_target} refersTo where must compare between 1 and 10 properties"
        )));
    }
    let mut pairs = BTreeMap::new();
    let mut conditions = BTreeMap::new();
    for (referenced_property, value) in where_map {
        if referenced_property.is_empty() || referenced_property.len() > MAX_PROPERTY_PATH_LENGTH {
            return Err(invalid(format!(
                "refersTo where property paths must be between 1 and {MAX_PROPERTY_PATH_LENGTH} \
                 characters"
            )));
        }
        if referenced_property.starts_with('$')
            && !is_referenced_system_agreement_property(referenced_property)
        {
            return Err(invalid(
                "refersTo where keys must name a property of the referenced document type or \
                 one of its $ownerId, $creatorId and $id system properties",
            ));
        }
        let referring_property = match value {
            DefinedWhereCondition::Comparison(comparison) => {
                let condition = where_condition(referenced_property, comparison)?;
                conditions.insert(referenced_property.to_string(), condition);
                continue;
            }
            DefinedWhereCondition::Property(referring_property) => referring_property,
        };
        let referring_property =
            parse_where_referring_property(referenced_property, referring_property)?;
        if pairs
            .insert(
                referring_property.to_string(),
                referenced_property.to_string(),
            )
            .is_some()
        {
            return Err(invalid(format!(
                "refersTo where compares \"{referring_property}\" twice: each referring value may \
                 be compared once"
            )));
        }
    }
    Ok((pairs, conditions))
}

/// A literal of a definition as the value a schema holds for it.
fn written_scalar(scalar: &DefinedScalar) -> Value {
    match scalar {
        DefinedScalar::Boolean(flag) => Value::Bool(*flag),
        DefinedScalar::Integer(integer) => written_integer(integer),
        DefinedScalar::Text(text) => Value::Text(text.clone()),
    }
}

/// An integer of a definition as the value a schema holds for it.
fn written_integer(integer: &DefinedInteger) -> Value {
    match integer {
        DefinedInteger::Unsigned(integer) => Value::U64(*integer),
        DefinedInteger::Signed(integer) => Value::I64(integer.get()),
        DefinedInteger::Whole(number) => Value::Float(number.get()),
    }
}

/// The condition a `where` entry declares (`parse_where_condition`).
fn where_condition(
    referenced_property: &str,
    comparison: &DefinedWhereComparison,
) -> Result<WhereCondition, DataContractError> {
    let invalid = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "refersTo where \"{referenced_property}\" {message}"
        ))
    };
    let literal = |value: &Value, at: &str| {
        WhereLiteral::from_value(value).ok_or_else(|| {
            invalid(format!(
                "{at} must be an integer, true, false or a string (a base58 identifier for an \
                 identifier, hex for a byte array)"
            ))
        })
    };
    let identifier_side = referenced_property.starts_with('$');
    let ordering = |ordering: WhereOrdering, bound: &NameOrConstant<DefinedInteger>| {
        let ordering_key = ordering.wire_name();
        if identifier_side {
            return Err(invalid(format!(
                "orders an identifier, which {ordering_key} does not: an ordering compares \
                 integers"
            )));
        }
        let bound = match bound {
            NameOrConstant::Name(path) if path == OWNER_ID => {
                return Err(invalid(format!(
                    "orders by $ownerId, an identifier, which {ordering_key} does not: an \
                     ordering compares integers"
                )));
            }
            NameOrConstant::Name(path) => match SystemProperty::from_name(path) {
                Some(property) => WhereOrderingBound::System(property),
                None => WhereOrderingBound::Property(
                    parse_where_referring_property(referenced_property, path)?.to_string(),
                ),
            },
            NameOrConstant::Constant(constant) => match literal(
                &written_integer(&constant.constant),
                &format!("{ordering_key}.const"),
            )? {
                WhereLiteral::Integer(integer) => WhereOrderingBound::Constant(integer),
                _ => {
                    return Err(invalid(format!(
                        "{ordering_key}.const must be an integer: an ordering compares \
                         integers"
                    )))
                }
            },
        };
        Ok(WhereCondition::Ordering { ordering, bound })
    };
    match comparison {
        DefinedWhereComparison::Const(scalar) => Ok(WhereCondition::Constant(literal(
            &written_scalar(scalar),
            WHERE_CONST,
        )?)),
        DefinedWhereComparison::NotEqual(body) => {
            let bound = match body {
                NameOrConstant::Name(path) if path == OWNER_ID => WhereNotEqualBound::Writer,
                NameOrConstant::Name(path) => WhereNotEqualBound::Property(
                    parse_where_referring_property(referenced_property, path)?.to_string(),
                ),
                NameOrConstant::Constant(constant) => WhereNotEqualBound::Constant(literal(
                    &written_scalar(&constant.constant),
                    &format!("{WHERE_NOT_EQUAL}.const"),
                )?),
            };
            Ok(WhereCondition::NotEqual(bound))
        }
        DefinedWhereComparison::In(values) => {
            if values.len() < 2 {
                return Err(invalid("in must list two or more values".to_string()));
            }
            let mut literals = Vec::with_capacity(values.len());
            let mut first_kind = None;
            for (index, value) in values.iter().enumerate() {
                let parsed = literal(&written_scalar(value), &format!("in[{index}]"))?;
                let kind = std::mem::discriminant(&parsed);
                if *first_kind.get_or_insert(kind) != kind {
                    return Err(invalid(format!(
                        "in[{index}] is of another kind than in[0]: the values an in lists are \
                         all integers, all booleans or all strings"
                    )));
                }
                if literals.contains(&parsed) {
                    return Err(invalid(format!("in[{index}] repeats an earlier value")));
                }
                literals.push(parsed);
            }
            Ok(WhereCondition::In(literals))
        }
        DefinedWhereComparison::Contains(path) => {
            if identifier_side {
                return Err(invalid(format!(
                    "reads {WHERE_CONTAINS} of an identifier, which is one value: \
                     {WHERE_CONTAINS} reads a typed array"
                )));
            }
            let bound = if path == OWNER_ID {
                WhereContainsBound::Writer
            } else {
                WhereContainsBound::Property(
                    parse_where_referring_property(referenced_property, path)?.to_string(),
                )
            };
            Ok(WhereCondition::Contains(bound))
        }
        DefinedWhereComparison::ContainsAll(path) => {
            if identifier_side {
                return Err(invalid(format!(
                    "reads {WHERE_CONTAINS_ALL} of an identifier, which is one value: \
                     {WHERE_CONTAINS_ALL} reads a typed array"
                )));
            }
            if path == OWNER_ID {
                return Err(invalid(
                    "containsAll reads $ownerId, the writer, which is one identifier: \
                     containsAll reads a typed array of the referring document type, and \
                     contains the writer"
                        .to_string(),
                ));
            }
            Ok(WhereCondition::ContainsAll(
                parse_where_referring_property(referenced_property, path)?.to_string(),
            ))
        }
        DefinedWhereComparison::GreaterThan(bound) => ordering(WhereOrdering::GreaterThan, bound),
        DefinedWhereComparison::GreaterThanOrEqual(bound) => {
            ordering(WhereOrdering::GreaterThanOrEqual, bound)
        }
        DefinedWhereComparison::LessThan(bound) => ordering(WhereOrdering::LessThan, bound),
        DefinedWhereComparison::LessThanOrEqual(bound) => {
            ordering(WhereOrdering::LessThanOrEqual, bound)
        }
    }
}

/// A reference to a list the value must be an element of (`parse_list_element_reference`).
fn list_element_reference(
    reference: &DefinedReference,
    find_by: BTreeMap<&str, &DefinedLookupSource>,
    contract_id: Option<Identifier>,
    document_type_name: String,
    mut property_agreement: BTreeMap<String, String>,
    where_conditions: BTreeMap<String, WhereCondition>,
) -> Result<ListElementReference, DataContractError> {
    if reference.constraints.is_some() || reference.consume.is_some() {
        return Err(invalid(
            "permanentDocument refersTo inList does not take constraints or consume: they \
             describe a document findBy finds by a key, and inList checks that a list holds the \
             value",
        ));
    }
    let document_id_property = match find_by.get(ID) {
        Some(DefinedLookupSource::Property(property)) if find_by.len() == 1 => {
            Some(property.as_str())
        }
        _ => None,
    }
    .ok_or_else(|| {
        invalid(
            "permanentDocument refersTo inList finds the document holding the list by its $id: \
             findBy must be exactly { \"$id\": <the property holding the document's id> }",
        )
    })?;
    if document_id_property.starts_with('$')
        || document_id_property == LOOKUP_REFERENCE_VALUE
        || document_id_property.is_empty()
        || document_id_property.len() > MAX_PROPERTY_PATH_LENGTH
    {
        return Err(invalid(
            "permanentDocument refersTo inList findBy $id must read a property of the referring \
             document type: no document has the writer's id, and the value itself is the list \
             element",
        ));
    }
    if property_agreement
        .values()
        .any(|referenced| referenced.as_str() == ID)
        || where_conditions.contains_key(ID)
    {
        return Err(invalid(
            "permanentDocument refersTo inList compares $id in findBy, so where may not compare \
             it again",
        ));
    }
    if property_agreement
        .insert(document_id_property.to_string(), ID.to_string())
        .is_some()
    {
        return Err(invalid(format!(
            "permanentDocument refersTo inList reads \"{document_id_property}\" in findBy and \
             in where: each referring value may be compared once"
        )));
    }

    let in_list = reference
        .in_list
        .as_deref()
        .ok_or_else(|| absent_text(property_names::IN_LIST))?;
    if in_list.is_empty() || in_list.len() > MAX_PROPERTY_PATH_LENGTH || in_list.starts_with('$') {
        return Err(invalid(format!(
            "permanentDocument refersTo inList must be a property path of 1 to \
             {MAX_PROPERTY_PATH_LENGTH} characters"
        )));
    }

    Ok(ListElementReference {
        contract_id,
        document_type_name,
        property_agreement,
        where_conditions,
        in_list: in_list.to_string(),
    })
}

/// A function a lookup key is computed with, declared under `keyword`
/// (`LookupHashKey::from_value_of`).
fn lookup_hash_key(
    function: &DefinedLookupFunction,
    keyword: &str,
) -> Result<LookupHashKey, DataContractError> {
    let hash = LookupHashKey::hash_named(function.function.name(), keyword)?;
    LookupHashKey::checked_param_count(function.params.len(), keyword)?;
    let params = function
        .params
        .iter()
        .map(|param| match param {
            NameOrConstant::Name(path) => LookupKeyParam::named(path, keyword),
            NameOrConstant::Constant(constant) => {
                LookupKeyParam::constant(&constant.constant, keyword)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LookupHashKey {
        function: hash,
        params,
    })
}

/// The `findBy` of a document reference (`parse_find_by`), its entries in the order of their
/// keys.
fn find_by_of(
    reference: &DefinedReference,
    find_by: BTreeMap<&str, &DefinedLookupSource>,
) -> Result<DocumentReferenceLookup, DataContractError> {
    if find_by.is_empty() || find_by.len() > MAX_LOOKUP_KEYS {
        return Err(invalid(format!(
            "refersTo findBy must name between 1 and {MAX_LOOKUP_KEYS} properties, those of a \
             unique index of the referenced document type"
        )));
    }
    if find_by.contains_key(ID) {
        return Err(invalid(
            "refersTo findBy $id names the document by id: leave findBy out when the value is \
             the document's $id, or declare inList to find the document holding a list",
        ));
    }

    let mut keys = BTreeMap::new();
    let mut computed_keys = 0;
    for (index_property, declared_source) in find_by {
        if index_property.is_empty() || index_property.len() > MAX_LOOKUP_PATH_LENGTH {
            return Err(invalid(format!(
                "refersTo findBy property names must be between 1 and {MAX_LOOKUP_PATH_LENGTH} \
                 characters"
            )));
        }
        let source = match declared_source {
            DefinedLookupSource::Function(function) => {
                if index_property.starts_with('$') {
                    return Err(invalid(format!(
                        "refersTo findBy function \"{index_property}\" must fill a schema \
                         property of the referenced document type, which the function computes"
                    )));
                }
                computed_keys += 1;
                if computed_keys > 1 {
                    return Err(invalid("refersTo findBy holds at most one function"));
                }
                LookupKeySource::Hash(lookup_hash_key(function, FIND_BY_FUNCTION)?)
            }
            DefinedLookupSource::Property(source) => LookupKeySource::from_wire_name(source)?,
        };
        keys.insert(index_property.to_string(), source);
    }

    let lookup = DocumentReferenceLookup::new(keys);

    let reference_value_uses = lookup.reference_value_uses();
    let allowed_uses: &[usize] = if computed_keys == 1 { &[0, 1] } else { &[1] };
    if !allowed_uses.contains(&reference_value_uses) {
        return Err(invalid(format!(
            "refersTo findBy must read \".\", the reference's own value, exactly once, found \
             {reference_value_uses}"
        )));
    }

    let constraints = reference.constraints.as_ref();
    if constraints.is_some_and(|constraints| constraints.declared_keywords().is_empty()) {
        return Err(invalid(
            "refersTo constraints holds minimumAgeBlocks, chooseFirst or both",
        ));
    }
    let minimum_age_blocks = constraints.and_then(|constraints| constraints.minimum_age_blocks);
    if minimum_age_blocks == Some(0) {
        return Err(invalid("refersTo minimumAgeBlocks must be at least 1"));
    }
    let consume = reference.consume.is_some();
    let choose_first = constraints
        .and_then(|constraints| constraints.choose_first.as_ref())
        .map(choose_first_of)
        .transpose()?;
    Ok(DocumentReferenceLookup {
        minimum_age_blocks,
        consume,
        choose_first,
        ..lookup
    })
}

/// The `chooseFirst` of a document reference's `constraints` (`parse_choose_first`).
fn choose_first_of(
    choose_first: &DefinedChooseFirst,
) -> Result<LookupChooseFirst, DataContractError> {
    let refused = |reason: String| invalid(format!("refersTo chooseFirst {reason}"));
    let is_schema_property = |property: &str| {
        !property.is_empty()
            && property.len() <= MAX_LOOKUP_PATH_LENGTH
            && !property.starts_with('$')
    };
    let among = choose_first.among.as_str();
    if !is_schema_property(among) {
        return Err(refused(format!(
            "names in \"among\" the schema property of the referenced document type, of 1 to \
             {MAX_LOOKUP_PATH_LENGTH} characters, that the findBy function fills"
        )));
    }
    let valid_when_property = choose_first.valid_when.name.as_str();
    if !is_schema_property(valid_when_property) {
        return Err(refused(format!(
            "among \"{among}\" names in \"validWhen\" a schema property of the referenced \
             document type of 1 to {MAX_LOOKUP_PATH_LENGTH} characters, not {valid_when_property:?}"
        )));
    }
    let entries = &choose_first.by;
    if entries.is_empty() || entries.len() > MAX_CHOOSE_FIRST_ORDER {
        return Err(refused(format!(
            "among \"{among}\" orders by 1 to {MAX_CHOOSE_FIRST_ORDER} properties"
        )));
    }
    let mut by: Vec<ChooseFirstOrder> = Vec::with_capacity(entries.len());
    for entry in entries {
        let (name, ascending) = match entry {
            DefinedChooseFirstOrder::Property(name) => (name, true),
            DefinedChooseFirstOrder::Directed(directed) => (
                &directed.name,
                match directed.value {
                    DefinedDirection::Asc => true,
                    DefinedDirection::Desc => false,
                },
            ),
        };
        if name.is_empty() || name.len() > MAX_LOOKUP_PATH_LENGTH {
            return Err(refused(format!(
                "among \"{among}\" orders by a property name, ascending, or by {{ \"<name>\": \
                 \"asc\" }} or {{ \"<name>\": \"desc\" }}"
            )));
        }
        if name == among || by.iter().any(|order| &order.property == name) {
            return Err(refused(format!(
                "among \"{among}\" orders by \"{name}\" twice, or by the property it groups by"
            )));
        }
        if by.last().is_some_and(|order| order.property == ID) {
            return Err(refused(format!(
                "among \"{among}\" orders by {ID} last only: the entries of an index are kept by \
                 it after every one of its properties"
            )));
        }
        by.push(ChooseFirstOrder {
            property: name.clone(),
            ascending,
        });
    }
    if let Some((last, before)) = by.split_last() {
        let ids_ascending = before.last().is_none_or(|order| order.ascending);
        if last.property == ID && last.ascending != ids_ascending {
            let direction = |ascending: bool| if ascending { "asc" } else { "desc" };
            let after = match before.last() {
                Some(order) => format!(
                    "after \"{}\" {}",
                    order.property,
                    direction(order.ascending)
                ),
                None => "alone".to_string(),
            };
            return Err(refused(format!(
                "among \"{among}\" orders by {ID} {} {after}: an index keeps the documents equal \
                 on its properties by {ID} in the direction of its last, and the scan reads them \
                 that way, so a last {ID} runs in the direction of the property before it \
                 (asc alone)",
                direction(last.ascending)
            )));
        }
    }
    Ok(LookupChooseFirst {
        among: among.to_string(),
        valid_when_property: valid_when_property.to_string(),
        valid_when: lookup_hash_key(&choose_first.valid_when.value, property_names::CHOOSE_FIRST)?,
        by,
    })
}

/// An `identityPublicKey` declaration on the key id property (`apply_key_id_reference_v0`).
fn apply_key_id_reference_v0(
    (declared_minimum, declared_maximum): DeclaredBounds<'_>,
    reference: &DefinedReference,
    reference_type: &str,
    identity_property_name: &str,
    property_type: DocumentPropertyType,
) -> Result<DocumentPropertyType, DataContractError> {
    if reference_type != "identityPublicKey" {
        return Err(invalid(format!(
            "{reference_type} refersTo does not take identityProperty"
        )));
    }
    if reference.key_id_property.is_some() {
        return Err(invalid(
            "identityPublicKey refersTo takes either keyIdProperty, on the identity \
             property, or identityProperty, on the key id property, not both",
        ));
    }
    let identity_property = KeyReferenceIdentityProperty::from_wire_name(identity_property_name)
        .ok_or_else(|| {
            invalid(format!(
                "identityPublicKey refersTo identityProperty {identity_property_name:?} is \
                 invalid, expected one of {:?} or a property path of 1 to 256 characters",
                KeyReferenceIdentityProperty::SYSTEM_WIRE_NAMES
            ))
        })?;
    let minimum = declared_minimum.map(defined_integer::<i64>).transpose()?;
    let maximum = declared_maximum.map(defined_integer::<i64>).transpose()?;
    let is_key_id_range = minimum == Some(0) && maximum == Some(i64::from(u32::MAX));
    if !property_type.is_integer() || !is_key_id_range {
        return Err(invalid(
            "identityPublicKey refersTo with identityProperty is only allowed on a key id \
             property: an integer with minimum 0 and maximum 4294967295",
        ));
    }
    Ok(DocumentPropertyType::KeyIdWithReference(KeyIdReference {
        identity_property,
        key_requirements: identity_key_reference_requirements(reference)?,
    }))
}

/// The `contractRequirements` of a `contract` reference
/// (`parse_contract_reference_requirements`), each requirement in the order of its key.
fn contract_reference_requirements(
    reference: &DefinedReference,
) -> Result<ContractReferenceRequirements, DataContractError> {
    let Some(declared) = &reference.contract_requirements else {
        return Ok(ContractReferenceRequirements::default());
    };
    if declared.declared_keywords().is_empty() {
        return Err(invalid(
            "contract refersTo contractRequirements must declare at least one requirement",
        ));
    }
    let seconds = |field: &str, seconds: u32| {
        if seconds == 0 {
            Err(invalid(format!(
                "contract refersTo contractRequirements {field} must be at least 1"
            )))
        } else {
            Ok(seconds)
        }
    };
    // In the order of the keys: keepsHistory, minimumAgeSeconds, minimumSecondsSinceUpdate,
    // moderation, owner, ownerProtected, readonly
    let keeps_history = declared.keeps_history.map(|_| true);
    let minimum_age_seconds = declared
        .minimum_age_seconds
        .map(|declared| seconds(property_names::MINIMUM_AGE_SECONDS, declared))
        .transpose()?;
    let minimum_seconds_since_update = declared
        .minimum_seconds_since_update
        .map(|declared| seconds(property_names::MINIMUM_SECONDS_SINCE_UPDATE, declared))
        .transpose()?;
    let moderation = declared
        .moderation
        .map(|moderation| {
            let name = moderation.name();
            ContractReferenceModeration::from_wire_name(name).ok_or_else(|| {
                invalid(format!(
                    "contract refersTo contractRequirements moderation {name:?} is unknown, expected one of {:?}",
                    ContractReferenceModeration::WIRE_NAMES
                ))
            })
        })
        .transpose()?;
    let owner = declared
        .owner
        .map(|owner| {
            let name = owner.name();
            ContractReferenceOwner::from_wire_name(name).ok_or_else(|| {
                invalid(format!(
                    "contract refersTo contractRequirements owner {name:?} is unknown, expected \"self\" or \"other\""
                ))
            })
        })
        .transpose()?;
    Ok(ContractReferenceRequirements {
        moderation,
        minimum_age_seconds,
        minimum_seconds_since_update,
        owner,
        readonly: declared.readonly.map(|_| true),
        keeps_history,
        owner_protected: declared.owner_protected,
    })
}

/// The `keyRequirements` of an `identityPublicKey` reference
/// (`parse_identity_key_reference_requirements`), each requirement in the order of its key.
fn identity_key_reference_requirements(
    reference: &DefinedReference,
) -> Result<IdentityKeyReferenceRequirements, DataContractError> {
    let Some(declared) = &reference.key_requirements else {
        return Ok(IdentityKeyReferenceRequirements::default());
    };
    if declared.declared_keywords().is_empty() {
        return Err(invalid(
            "identityPublicKey refersTo keyRequirements must declare at least one requirement",
        ));
    }
    // In the order of the keys: boundTo, purpose
    let bound_to = declared
        .bound_to
        .as_ref()
        .map(|document_type_name| {
            if document_type_name.is_empty() || document_type_name.len() > 64 {
                return Err(invalid(
                    "identityPublicKey refersTo keyRequirements boundTo must be between 1 \
                     and 64 characters",
                ));
            }
            Ok(document_type_name.clone())
        })
        .transpose()?;
    let purpose = declared
        .purpose
        .map(|purpose| {
            let name = purpose.name();
            // The purposes a user's key can carry: every one but SYSTEM
            Purpose::from_wire_name(name)
                .filter(|purpose| Purpose::full_range().contains(purpose))
                .ok_or_else(|| {
                    invalid(format!(
                        "identityPublicKey refersTo keyRequirements purpose {name:?} is unknown, expected one of {:?}",
                        Purpose::full_range().map(|purpose| purpose.wire_name())
                    ))
                })
        })
        .transpose()?;
    Ok(IdentityKeyReferenceRequirements { purpose, bound_to })
}

/// `apply_property_reference` of a definition's property: the dispatch on the version of the
/// keyword a schema's goes through, version 1 reading a target the referring document names
/// as `apply_property_reference_v1` does.
pub(in crate::data_contract::document_type::class_methods) fn apply_defined_property_reference(
    property: &DefinedProperty,
    property_type: DocumentPropertyType,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyType, DataContractError> {
    let reference = declared_reference(property);
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
    {
        None => Ok(property_type),
        Some(0) => apply_property_reference_v0(declared_bounds(property), reference, property_type),
        Some(1) => apply_defined_property_reference_v1(property, property_type, platform_version),
        Some(2) => {
            let read = reference
                .map(actor_reference::defined_actor_read_as_writer)
                .transpose()?
                .flatten();
            let Some((rewritten, actor_reads)) = read else {
                return apply_defined_property_reference_v1(
                    property,
                    property_type,
                    platform_version,
                );
            };
            match apply_defined_property_reference_v1(
                &with_reference(property, rewritten),
                property_type,
                platform_version,
            )? {
                DocumentPropertyType::IdentifierWithReference(target) => Ok(
                    DocumentPropertyType::IdentifierWithReference(actor_reads.restore(target)?),
                ),
                // A string or byte array keeps its type: its reference is the revealed one
                property_type => Ok(property_type),
            }
        }
        Some(version) => Err(DataContractError::Unsupported(format!(
            "apply_property_reference version {version} is not supported"
        ))),
    }
}

/// Version 1 of [`apply_defined_property_reference`]: version 0, plus a target the referring
/// document names, on an identifier property alone.
fn apply_defined_property_reference_v1(
    property: &DefinedProperty,
    property_type: DocumentPropertyType,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyType, DataContractError> {
    let reference = declared_reference(property);
    if let Some(dynamic) = reference.filter(|reference| declares_dynamic_target(reference)) {
        if !is_identifier(&property_type) {
            return Err(invalid(
                "a refersTo reading its contractId and documentType from the referring \
                 document is only allowed on identifier properties: its value is the \
                 referenced document's id",
            ));
        }
        return Ok(DocumentPropertyType::IdentifierWithReference(
            DocumentPropertyReferenceTarget::DynamicDocument(
                dynamic_reference::typed::dynamic_document_reference(dynamic, platform_version)?,
            ),
        ));
    }
    refuse_dynamic_target(reference, "in a reference expression")?;
    apply_property_reference_v0(declared_bounds(property), reference, property_type)
}

/// `property` with `reference` as its `refersTo`.
fn with_reference(property: &DefinedProperty, reference: DefinedReference) -> DefinedProperty {
    DefinedProperty {
        refers_to: Some(Box::new(Nested(reference))),
        ..property.clone()
    }
}

/// `apply_revealed_reference` of a definition's property.
pub(in crate::data_contract::document_type::class_methods) fn apply_defined_revealed_reference(
    property: &DefinedProperty,
    property_type: &DocumentPropertyType,
    platform_version: &PlatformVersion,
) -> Result<Option<DocumentPropertyReferenceTarget>, DataContractError> {
    let reference = declared_reference(property);
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
    {
        None => Ok(None),
        Some(0) => apply_revealed_reference_v0(reference, property_type),
        Some(1) => apply_defined_revealed_reference_v1(reference, property_type),
        Some(2) => {
            let read = reference
                .filter(|reference| is_revealed_declaration(property_type, reference))
                .map(actor_reference::defined_actor_read_as_writer)
                .transpose()?
                .flatten();
            let Some((rewritten, actor_reads)) = read else {
                return apply_defined_revealed_reference_v1(reference, property_type);
            };
            apply_defined_revealed_reference_v1(Some(&rewritten), property_type)?
                .map(|target| actor_reads.restore(target))
                .transpose()
        }
        Some(version) => Err(DataContractError::Unsupported(format!(
            "apply_property_reference version {version} is not supported"
        ))),
    }
}

/// Version 1 of [`apply_defined_revealed_reference`]: version 0, refusing a target the
/// referring document names.
fn apply_defined_revealed_reference_v1(
    reference: Option<&DefinedReference>,
    property_type: &DocumentPropertyType,
) -> Result<Option<DocumentPropertyReferenceTarget>, DataContractError> {
    refuse_dynamic_target(
        reference.filter(|reference| is_revealed_declaration(property_type, reference)),
        "on a string or byte array property",
    )?;
    apply_revealed_reference_v0(reference, property_type)
}

/// `apply_element_reference` of the `items` of a definition's typed array.
pub(in crate::data_contract::document_type::class_methods) fn apply_defined_element_reference(
    items: &DefinedProperty,
    element_type: DocumentPropertyType,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyType, DataContractError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
    {
        None => Ok(element_type),
        Some(0) => apply_element_reference_v0(items, element_type),
        Some(1) => apply_defined_element_reference_v1(items, element_type),
        Some(2) => {
            let read = declared_reference(items)
                .map(actor_reference::defined_actor_read_as_writer)
                .transpose()?
                .flatten();
            let Some((rewritten, actor_reads)) = read else {
                return apply_defined_element_reference_v1(items, element_type);
            };
            match apply_defined_element_reference_v1(
                &with_reference(items, rewritten),
                element_type,
            )? {
                DocumentPropertyType::IdentifierWithReference(target) => Ok(
                    DocumentPropertyType::IdentifierWithReference(actor_reads.restore(target)?),
                ),
                element_type => Ok(element_type),
            }
        }
        Some(version) => Err(DataContractError::Unsupported(format!(
            "apply_element_reference version {version} is not supported"
        ))),
    }
}

/// Version 1 of [`apply_defined_element_reference`]: version 0, refusing a target the
/// referring document names.
fn apply_defined_element_reference_v1(
    items: &DefinedProperty,
    element_type: DocumentPropertyType,
) -> Result<DocumentPropertyType, DataContractError> {
    refuse_dynamic_target(
        declared_reference(items),
        "on the elements of a typed array",
    )?;
    apply_element_reference_v0(items, element_type)
}

/// One of a document type's own `refersTo` keywords, `keyword`, of a definition
/// (`parse_doctype_reference`): the declaration goes through the rules of one declared on an
/// identifier property, and is then held to what an identity can be.
pub(in crate::data_contract::document_type::class_methods) fn defined_doctype_reference(
    declaration: Option<&DefinedReference>,
    keyword: &str,
    value: &str,
    documents_mutable: bool,
    platform_version: &PlatformVersion,
) -> Result<Option<DocumentPropertyReferenceTarget>, DataContractError> {
    let Some(version) = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .apply_property_reference
    else {
        return Ok(None);
    };
    let Some(declaration) = declaration else {
        return Ok(None);
    };
    // Versions 1 and 2 read a target the referring document names on an identifier property
    // alone
    if matches!(version, 1 | 2) {
        refuse_dynamic_target(Some(declaration), &format!("in {keyword}"))?;
    }

    let reference_type = match &declaration.target {
        Some(OneOrMany::One(target)) => Some(target.name()),
        _ => None,
    };
    refuse_doctype_reference_type(reference_type, keyword, value)?;

    let applied = match version {
        0 | 1 => apply_property_reference_v0(
            (None, None),
            Some(declaration),
            DocumentPropertyType::Identifier,
        )?,
        2 => match actor_reference::defined_actor_read_as_writer(declaration)? {
            None => apply_property_reference_v0(
                (None, None),
                Some(declaration),
                DocumentPropertyType::Identifier,
            )?,
            Some((rewritten, actor_reads)) => match apply_property_reference_v0(
                (None, None),
                Some(&rewritten),
                DocumentPropertyType::Identifier,
            )? {
                DocumentPropertyType::IdentifierWithReference(target) => {
                    DocumentPropertyType::IdentifierWithReference(actor_reads.restore(target)?)
                }
                applied => applied,
            },
        },
        version => {
            return Err(DataContractError::Unsupported(format!(
                "apply_property_reference version {version} is not supported"
            )))
        }
    };
    let target = match applied {
        DocumentPropertyType::IdentifierWithReference(target) => target,
        DocumentPropertyType::Identifier => return Ok(None),
        _ => {
            return Err(invalid(format!(
                "{keyword} must declare what {value} refers to"
            )))
        }
    };
    doctype_reference_target(target, keyword, value, documents_mutable).map(Some)
}
