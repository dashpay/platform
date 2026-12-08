//! What a value, an owner or a creator refers to.
//!
//! The grammar closes a reference to its keywords and each keyword to the kind of its value,
//! a target to the kinds there are and a comparison, a function or a condition to its names.
//! What is checked here is the text of each name and path, the length of each list, the
//! keywords that go together and those that do not, and which of them a reference takes
//! where it sits: on a property, on the elements of an array, as an operand of `anyOf` or
//! `allOf`, or as `ownerRefersTo` or `creatorRefersTo`.

use super::super::native_schema::{
    is_path, SchemaRules, REFERRING_DOCUMENT_PREFIX, TIMESTAMP_PROPERTIES,
};
use super::{
    is_short_path, Checked, Place, MAX_LISTED, MAX_NAME_CHARS, MAX_PARAMS, MAX_SHORT_TEXT_CHARS,
    MAX_WHERE_IN,
};
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::reference::{
    ChooseFirstOrder, ConditionSubject, ConditionValue, ContractId, ContractRequirements,
    DocumentTypeRequirements, KeyRequirements, LookupConstraints, LookupFunction, LookupSource,
    Reference, ReferenceTarget, RequiredCombination, RequiredProperties, RequiredProperty,
    RequiredTerm, TypeCondition, WhereComparison, WhereCondition,
};
use crate::data_contract::document_type::definition::v0::support::{
    NameOrConstant, OneOrMany, OrderedMap, Scalar,
};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// The kinds of document a reference naming its target through the referring document
/// points at.
const DYNAMIC_TARGET_KINDS: [ReferenceTarget; 2] = [
    ReferenceTarget::PermanentDocument,
    ReferenceTarget::ModeratedDocument,
];

/// The kinds an operand of `anyOf` or `allOf`, an owner and a creator may refer to.
const NAMED_TARGET_KINDS: [ReferenceTarget; 3] = [
    ReferenceTarget::Identity,
    ReferenceTarget::PermanentDocument,
    ReferenceTarget::DeletableDocument,
];

/// The one kind `reference` refers to, when it names one rather than a list.
fn one_target(reference: &Reference) -> Option<ReferenceTarget> {
    match &reference.target {
        Some(OneOrMany::One(target)) => Some(*target),
        _ => None,
    }
}

/// Whether `text` is read from the referring document: `$self.<property>`.
fn is_read_from_referring_document(text: &str) -> bool {
    text.starts_with(REFERRING_DOCUMENT_PREFIX)
}

/// Whether `reference` names its target through the referring document: its `contractId` or
/// its `documentType` is read from it, or it carries `documentTypeRequirements`.
fn names_its_target(reference: &Reference) -> bool {
    reference.document_type_requirements.is_some()
        || matches!(&reference.contract_id, Some(ContractId::Text(text)) if is_read_from_referring_document(text))
        || reference
            .document_type
            .as_deref()
            .is_some_and(is_read_from_referring_document)
}

/// `"$self.<property>"`: a top-level property of the referring document, a word after the
/// prefix.
fn read_from_referring_document(place: &Place<'_>, text: &str) -> Checked {
    let property = text.strip_prefix(REFERRING_DOCUMENT_PREFIX);
    place.ensure(property.is_some(), || {
        format!(
            "\"{text}\" is not read from the referring document \
             (`{REFERRING_DOCUMENT_PREFIX}<property>`)"
        )
    })?;
    match property {
        Some(property) => place.word(property),
        None => Ok(()),
    }
}

/// A reference: its keywords, their placement and the grammar of each.
pub(super) fn refers_to(place: &Place<'_>, reference: &Reference) -> Checked {
    if reference.any_of.is_some() || reference.all_of.is_some() {
        place.ensure(reference.declared_keywords().len() <= 1, || {
            "a reference with `anyOf` or `allOf` takes no other keyword".to_string()
        })?;
    } else {
        place.requires(reference.target.is_some(), "type")?;
    }
    let reads_its_target = names_its_target(reference);
    if let Some(OneOrMany::Many(kinds)) = &reference.target {
        place.at("type", |place| {
            place.ensure(reads_its_target, || {
                "only a reference naming its target through the referring document lists \
                 kinds"
                    .to_string()
            })?;
            for (index, kind) in kinds.iter().enumerate() {
                place.at(index, |place| {
                    place.ensure(DYNAMIC_TARGET_KINDS.contains(kind), || {
                        format!("`{}` is not a kind such a reference lists", kind.name())
                    })
                })?;
            }
            let names: Vec<&str> = kinds.iter().map(|kind| kind.name()).collect();
            place.count(
                names.len(),
                DYNAMIC_TARGET_KINDS.len(),
                Some(DYNAMIC_TARGET_KINDS.len()),
            )?;
            place.distinct_texts(&names)
        })?;
    }
    for (combinator, operands) in [("anyOf", &reference.any_of), ("allOf", &reference.all_of)] {
        if let Some(operands) = operands {
            place.at(combinator, |place| {
                reference_operands(place, combinator, operands)
            })?;
        }
    }
    if let Some(contract_id) = &reference.contract_id {
        place.at("contractId", |place| named_contract(place, contract_id))?;
    }
    if let Some(document_type) = &reference.document_type {
        place.at("documentType", |place| {
            named_document_type(place, document_type)
        })?;
    }
    if let Some(requirements) = &reference.document_type_requirements {
        place.at("documentTypeRequirements", |place| {
            document_type_requirements(place, requirements)
        })?;
    }
    if let Some(requirements) = &reference.contract_requirements {
        place.at("contractRequirements", |place| {
            contract_requirements(place, requirements)
        })?;
    }
    for (keyword, path) in [
        ("keyIdProperty", &reference.key_id_property),
        ("inList", &reference.in_list),
    ] {
        if let Some(path) = path {
            place.at(keyword, |place| place.property_path(path))?;
        }
    }
    if let Some(identity) = &reference.identity_property {
        place.at("identityProperty", |place| {
            if matches!(identity.as_str(), "$ownerId" | "$creatorId") {
                Ok(())
            } else {
                place.property_path(identity)
            }
        })?;
    }
    if let Some(requirements) = &reference.key_requirements {
        place.at("keyRequirements", |place| {
            key_requirements(place, requirements)
        })?;
    }
    if let Some(find_by) = &reference.find_by {
        place.at("findBy", |place| lookup_keys(place, find_by))?;
    }
    if let Some(conditions) = &reference.conditions {
        place.at("where", |place| where_entries(place, conditions))?;
    }
    if let Some(constraints) = &reference.constraints {
        place.at("constraints", |place| {
            lookup_constraints(place, constraints)
        })?;
    }
    placement(place, reference)
}

/// The contract a reference names: read from the referring document, or a contract id in
/// base58.
fn named_contract(place: &Place<'_>, contract_id: &ContractId) -> Checked {
    match contract_id {
        ContractId::Text(text) if is_read_from_referring_document(text) => {
            read_from_referring_document(place, text)
        }
        ContractId::Text(text) => {
            let length = text.chars().count();
            let base58 = text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'));
            place.ensure((32..=44).contains(&length) && base58, || {
                format!("\"{text}\" is not a contract id")
            })
        }
        ContractId::Bytes(_) => Ok(()),
    }
}

/// The document type a reference names: read from the referring document, or a name.
fn named_document_type(place: &Place<'_>, document_type: &str) -> Checked {
    if is_read_from_referring_document(document_type) {
        read_from_referring_document(place, document_type)
    } else {
        place.word(document_type)
    }
}

/// `findBy`: 1 to 10 keys, each a short text, and where each takes its value from.
fn lookup_keys(place: &Place<'_>, find_by: &OrderedMap<LookupSource>) -> Checked {
    place.count(find_by.len(), 1, Some(MAX_LISTED))?;
    for (name, source) in find_by.iter() {
        place.at(name, |place| {
            place.short_text(name)?;
            lookup_source(place, source)
        })?;
    }
    Ok(())
}

/// `where`: 1 to 10 entries, each keyed by a property, `$ownerId`, `$creatorId` or `$id`, and
/// what each compares the referenced value with.
fn where_entries(place: &Place<'_>, conditions: &OrderedMap<WhereCondition>) -> Checked {
    place.count(conditions.len(), 1, Some(MAX_LISTED))?;
    for (name, condition) in conditions.iter() {
        place.at(name, |place| {
            place.ensure(
                name.chars().count() <= MAX_SHORT_TEXT_CHARS
                    && (is_path(name) || matches!(name, "$ownerId" | "$creatorId" | "$id")),
                || format!("\"{name}\" is not a property, `$ownerId`, `$creatorId` or `$id`"),
            )?;
            where_condition(place, condition)
        })?;
    }
    Ok(())
}

/// Why the leaf `reference` of a shared role breaks the shape a reference keeps, `None` where
/// it keeps it: the rules [`refers_to`] makes of the keywords a role leaf takes, `contractId`,
/// `documentType`, `inList`, `findBy` and `where`, checked in that order, under the rules that
/// read `$actorId` as the writer. Each is a rule of the grammar, whatever the protocol version,
/// so a role compiles only within the shape an `ownerRefersTo` is held to: an `in` of at most 30
/// values, lists and names of bounded length. The refusal names where in the leaf the rule is
/// broken.
pub(in crate::data_contract::document_type::class_methods) fn role_leaf_shape_refusal(
    reference: &Reference,
    platform_version: &PlatformVersion,
) -> Result<Option<String>, ProtocolError> {
    let root = Place::root("", SchemaRules::Protocol15WithPermissions, platform_version);
    let checked = (|| {
        if let Some(contract_id) = &reference.contract_id {
            root.at("contractId", |place| named_contract(place, contract_id))?;
        }
        if let Some(document_type) = &reference.document_type {
            root.at("documentType", |place| {
                named_document_type(place, document_type)
            })?;
        }
        if let Some(path) = &reference.in_list {
            root.at("inList", |place| place.property_path(path))?;
        }
        if let Some(find_by) = &reference.find_by {
            root.at("findBy", |place| lookup_keys(place, find_by))?;
        }
        if let Some(conditions) = &reference.conditions {
            root.at("where", |place| where_entries(place, conditions))?;
        }
        Ok(())
    })();
    match checked {
        Ok(()) => Ok(None),
        Err(ProtocolError::ConsensusError(error)) => match error.as_ref() {
            ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error)) => {
                Ok(Some(format!(
                    "breaks the shape of a reference at {}: {}",
                    error.path(),
                    error.message()
                )))
            }
            _ => Err(ProtocolError::ConsensusError(error)),
        },
        Err(error) => Err(error),
    }
}

/// Which keywords of `reference` go together, and which do not.
fn placement(place: &Place<'_>, reference: &Reference) -> Checked {
    let target = one_target(reference);
    if reference.constraints.is_some() || reference.consume.is_some() {
        place.requires(reference.find_by.is_some(), "findBy")?;
        place.excludes(reference.in_list.is_some(), "inList")?;
    }
    let chooses_first = reference
        .constraints
        .as_ref()
        .is_some_and(|constraints| constraints.choose_first.is_some());
    if reference.consume.is_some() || chooses_first {
        place.ensure(target == Some(ReferenceTarget::DeletableDocument), || {
            "`consume` and `chooseFirst` take a `deletableDocument`".to_string()
        })?;
    }
    if names_its_target(reference) {
        // `type` is declared here: without `anyOf` or `allOf` a reference requires it, and
        // with either it holds no `contractId`, `documentType` or `documentTypeRequirements`
        place.requires(reference.contract_id.is_some(), "contractId")?;
        place.requires(reference.document_type.is_some(), "documentType")?;
        if let Some(target) = target {
            place.at("type", |place| {
                place.ensure(DYNAMIC_TARGET_KINDS.contains(&target), || {
                    format!(
                        "a reference naming its target through the referring document \
                         refers to a permanent or a moderated document, not a `{}`",
                        target.name()
                    )
                })
            })?;
        }
        if let Some(contract_id) = &reference.contract_id {
            place.at("contractId", |place| {
                place.ensure(matches!(contract_id, ContractId::Text(_)), || {
                    "both the contract and the document type are read from the referring \
                     document"
                        .to_string()
                })?;
                match contract_id {
                    ContractId::Text(text) => read_from_referring_document(place, text),
                    ContractId::Bytes(_) => Ok(()),
                }
            })?;
        }
        if let Some(document_type) = &reference.document_type {
            place.at("documentType", |place| {
                read_from_referring_document(place, document_type)
            })?;
        }
        place.excludes(reference.find_by.is_some(), "findBy")?;
        place.excludes(reference.conditions.is_some(), "where")?;
        // `inList`, `consume` and `constraints` each require `findBy`, refused just above
    } else if matches!(
        target,
        Some(
            ReferenceTarget::PermanentDocument
                | ReferenceTarget::DeletableDocument
                | ReferenceTarget::ModeratedDocument
        )
    ) {
        place.requires(reference.document_type.is_some(), "documentType")?;
    } else {
        place.excludes(reference.contract_id.is_some(), "contractId")?;
        place.excludes(reference.document_type.is_some(), "documentType")?;
        place.excludes(reference.find_by.is_some(), "findBy")?;
        place.excludes(reference.conditions.is_some(), "where")?;
    }
    if target == Some(ReferenceTarget::ModeratedDocument) {
        place.excludes(reference.find_by.is_some(), "findBy")?;
    }
    if reference.in_list.is_some() {
        place.requires(reference.find_by.is_some(), "findBy")?;
        place.ensure(target == Some(ReferenceTarget::PermanentDocument), || {
            "`inList` takes a `permanentDocument`".to_string()
        })?;
        if let Some(find_by) = &reference.find_by {
            place.at("findBy", |place| {
                place.requires(find_by.get("$id").is_some(), "$id")?;
                place.count(find_by.len(), 0, Some(1))
            })?;
        }
    }
    if reference
        .find_by
        .as_ref()
        .is_some_and(|find_by| find_by.get("$id").is_some())
    {
        place.requires(reference.in_list.is_some(), "inList")?;
    }
    if target == Some(ReferenceTarget::IdentityPublicKey) {
        place.ensure(
            reference.key_id_property.is_some() != reference.identity_property.is_some(),
            || {
                "an `identityPublicKey` reference takes exactly one of `keyIdProperty` and \
                 `identityProperty`"
                    .to_string()
            },
        )?;
    } else {
        place.excludes(reference.key_id_property.is_some(), "keyIdProperty")?;
        place.excludes(reference.identity_property.is_some(), "identityProperty")?;
        place.excludes(reference.key_requirements.is_some(), "keyRequirements")?;
    }
    if target != Some(ReferenceTarget::Contract) {
        place.excludes(
            reference.contract_requirements.is_some(),
            "contractRequirements",
        )?;
    }
    Ok(())
}

/// `contractRequirements`: at least one, and each age from 1 second.
fn contract_requirements(place: &Place<'_>, requirements: &ContractRequirements) -> Checked {
    place.ensure(!requirements.declared_keywords().is_empty(), || {
        "requires nothing".to_string()
    })?;
    for (keyword, seconds) in [
        ("minimumAgeSeconds", requirements.minimum_age_seconds),
        (
            "minimumSecondsSinceUpdate",
            requirements.minimum_seconds_since_update,
        ),
    ] {
        if let Some(seconds) = seconds {
            place.at(keyword, |place| {
                place.ensure(seconds >= 1, || "is at least 1 second".to_string())
            })?;
        }
    }
    Ok(())
}

/// `keyRequirements`: at least one, and `boundTo` a word.
fn key_requirements(place: &Place<'_>, requirements: &KeyRequirements) -> Checked {
    place.ensure(!requirements.declared_keywords().is_empty(), || {
        "requires nothing".to_string()
    })?;
    if let Some(bound_to) = &requirements.bound_to {
        place.at("boundTo", |place| place.word(bound_to))?;
    }
    Ok(())
}

/// The operands of a reference's `anyOf` or `allOf`: two or more, none twice, each a
/// reference to an identity or a document named in the schema.
fn reference_operands(
    place: &Place<'_>,
    combinator: &str,
    operands: &[Nested<Reference>],
) -> Checked {
    place.count(operands.len(), 2, None)?;
    place.distinct_values(operands)?;
    for (index, operand) in operands.iter().enumerate() {
        place.at(index, |place| {
            refers_to(place, operand)?;
            let same = match combinator {
                "anyOf" => operand.any_of.is_some(),
                _ => operand.all_of.is_some(),
            };
            place.excludes(same, combinator)?;
            // An operand's `identityProperty` is refused by `refers_to`: an operand refers to
            // an identity or a document, never to an identity's key
            names_its_target_in_the_schema(place, operand)?;
            named_target_kind(place, operand)?;
            if one_target(operand) == Some(ReferenceTarget::DeletableDocument) {
                place.requires(operand.find_by.is_some(), "findBy")?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// `ownerRefersTo` or `creatorRefersTo`: a reference to an identity, or to a document found
/// by `findBy`, named in the schema.
pub(super) fn owner(place: &Place<'_>, reference: &Reference) -> Checked {
    refers_to(place, reference)?;
    // An owner naming its target through the referring document is refused without asking
    // so: it must refer to a permanent document (its kind here, and the kinds such a
    // reference takes), which needs `findBy` here and may not have one there
    named_target_kind(place, reference)?;
    if matches!(
        one_target(reference),
        Some(ReferenceTarget::PermanentDocument | ReferenceTarget::DeletableDocument)
    ) {
        place.requires(reference.find_by.is_some(), "findBy")?;
    }
    Ok(())
}

/// A `type`, when declared, of one kind: an identity, a permanent or a deletable document.
fn named_target_kind(place: &Place<'_>, reference: &Reference) -> Checked {
    if reference.target.is_none() {
        return Ok(());
    }
    place.at("type", |place| {
        place.ensure(
            one_target(reference).is_some_and(|target| NAMED_TARGET_KINDS.contains(&target)),
            || "refers to an identity, a permanent or a deletable document".to_string(),
        )
    })
}

/// Refuses a reference naming its target through the referring document where one names it
/// in the schema.
fn names_its_target_in_the_schema(place: &Place<'_>, reference: &Reference) -> Checked {
    // `documentTypeRequirements` is one of the ways a reference names its target so
    place.ensure(!names_its_target(reference), || {
        "a reference here names its contract and document type in the schema, not through \
         the referring document"
            .to_string()
    })
}

/// Whether `text` is `.`, the writer ([`Place::is_writer_name`]) or a short property path:
/// what a lookup reads.
fn is_lookup_read(place: &Place<'_>, text: &str) -> bool {
    text == "." || place.is_writer_name(text) || is_short_path(text)
}

/// Where a `findBy` entry takes its value from.
fn lookup_source(place: &Place<'_>, source: &LookupSource) -> Checked {
    match source {
        LookupSource::Property(text) => place.ensure(is_lookup_read(place, text), || {
            format!("\"{text}\" is not `.`, `$ownerId` or a property path")
        }),
        LookupSource::Function(function) => lookup_function(place, function),
    }
}

/// A function a lookup key is computed with: 1 to 16 parameters, each a read or a literal of
/// 1 to 64 characters.
fn lookup_function(place: &Place<'_>, function: &LookupFunction) -> Checked {
    place.at("params", |place| {
        place.count(function.params.len(), 1, Some(MAX_PARAMS))?;
        for (index, param) in function.params.iter().enumerate() {
            place.at(index, |place| match param {
                NameOrConstant::Name(text) => place.ensure(is_lookup_read(place, text), || {
                    format!("\"{text}\" is not `.`, `$ownerId` or a property path")
                }),
                NameOrConstant::Constant(constant) => {
                    place.text_length(&constant.constant, 1, Some(MAX_NAME_CHARS))
                }
            })?;
        }
        Ok(())
    })
}

/// What a `where` entry compares the referenced value with.
fn where_condition(place: &Place<'_>, condition: &WhereCondition) -> Checked {
    match condition {
        WhereCondition::Property(text) => place
            .ensure(place.is_writer_name(text) || is_short_path(text), || {
                format!("\"{text}\" is not `$ownerId` or a property path")
            }),
        WhereCondition::Comparison(comparison) => where_comparison(place, comparison),
    }
}

/// Whether `text` is a short text that `admits`.
fn short_text_admitted(text: &str, admits: impl Fn(&str) -> bool) -> bool {
    (1..=MAX_SHORT_TEXT_CHARS).contains(&text.chars().count()) && admits(text)
}

fn where_comparison(place: &Place<'_>, comparison: &WhereComparison) -> Checked {
    match comparison {
        WhereComparison::Const(_) => Ok(()),
        WhereComparison::NotEqual(operand) => place.at("notEqual", |place| match operand {
            NameOrConstant::Name(text) => place.ensure(
                short_text_admitted(text, |text| place.is_writer_name(text) || is_path(text)),
                || format!("\"{text}\" is not `$ownerId` or a property path"),
            ),
            NameOrConstant::Constant(_) => Ok(()),
        }),
        WhereComparison::In(members) => place.at("in", |place| {
            let of_one_kind = members
                .iter()
                .all(|member| matches!(member, Scalar::Integer(_)))
                || members
                    .iter()
                    .all(|member| matches!(member, Scalar::Boolean(_)))
                || members
                    .iter()
                    .all(|member| matches!(member, Scalar::Text(_)));
            place.ensure(of_one_kind, || {
                "the members are all integers, all booleans or all texts".to_string()
            })?;
            place.count(members.len(), 2, Some(MAX_WHERE_IN))?;
            place.distinct_values(members)
        }),
        WhereComparison::GreaterThan(bound)
        | WhereComparison::GreaterThanOrEqual(bound)
        | WhereComparison::LessThan(bound)
        | WhereComparison::LessThanOrEqual(bound) => {
            let operator = match comparison {
                WhereComparison::GreaterThan(_) => "greaterThan",
                WhereComparison::GreaterThanOrEqual(_) => "greaterThanOrEqual",
                WhereComparison::LessThan(_) => "lessThan",
                _ => "lessThanOrEqual",
            };
            place.at(operator, |place| match bound {
                NameOrConstant::Name(text) => place.ensure(
                    short_text_admitted(text, |text| {
                        TIMESTAMP_PROPERTIES.contains(&text) || is_path(text)
                    }),
                    || format!("\"{text}\" is not a timestamp or a property path"),
                ),
                NameOrConstant::Constant(_) => Ok(()),
            })
        }
        WhereComparison::Contains(text) => place.at("contains", |place| {
            place.ensure(
                short_text_admitted(text, |text| place.is_writer_name(text) || is_path(text)),
                || format!("\"{text}\" is not `$ownerId` or a property path"),
            )
        }),
        WhereComparison::ContainsAll(text) => {
            place.at("containsAll", |place| place.property_path(text))
        }
    }
}

/// `constraints`: at least one, `minimumAgeBlocks` from 1, and `chooseFirst` with paths and
/// an ordering of 1 to 10 steps.
fn lookup_constraints(place: &Place<'_>, constraints: &LookupConstraints) -> Checked {
    place.ensure(!constraints.declared_keywords().is_empty(), || {
        "constrains nothing".to_string()
    })?;
    if let Some(blocks) = constraints.minimum_age_blocks {
        place.at("minimumAgeBlocks", |place| {
            place.ensure(blocks >= 1, || "is at least 1 block".to_string())
        })?;
    }
    if let Some(choose_first) = &constraints.choose_first {
        place.at("chooseFirst", |place| {
            place.at("among", |place| place.property_path(&choose_first.among))?;
            place.at("validWhen", |place| {
                let valid_when = &choose_first.valid_when;
                place.at(&valid_when.name, |place| {
                    // A property path is 1 to 256 characters already
                    place.property_path(&valid_when.name)?;
                    lookup_function(place, &valid_when.value)
                })
            })?;
            place.at("by", |place| {
                place.count(choose_first.by.len(), 1, Some(MAX_LISTED))?;
                for (index, order) in choose_first.by.iter().enumerate() {
                    place.at(index, |place| match order {
                        ChooseFirstOrder::Property(text) => place.short_text(text),
                        ChooseFirstOrder::Directed(directed) => place.short_text(&directed.name),
                    })?;
                }
                Ok(())
            })
        })?;
    }
    Ok(())
}

/// `documentTypeRequirements`: named slots, which of them must be filled, and a condition on
/// the type as a whole.
fn document_type_requirements(
    place: &Place<'_>,
    requirements: &DocumentTypeRequirements,
) -> Checked {
    place.at("properties", |place| {
        place.count(requirements.properties.len(), 1, None)?;
        for (name, slot) in requirements.properties.iter() {
            place.at(name, |place| {
                place.text_length(name, 1, Some(MAX_NAME_CHARS))?;
                requirement_slot(place, slot)
            })?;
        }
        Ok(())
    })?;
    if let Some(require) = &requirements.require {
        place.at("require", |place| match require {
            RequiredProperties::One(name) => place.word(name),
            RequiredProperties::Combination(combination) => {
                slot_combinator(place, combination, true)
            }
        })?;
    }
    if let Some(when) = &requirements.when {
        place.at("when", |place| slot_condition(place, when))?;
    }
    Ok(())
}

/// One slot of `documentTypeRequirements.properties`.
fn requirement_slot(place: &Place<'_>, slot: &RequiredProperty) -> Checked {
    place.at("name", |place| {
        if is_read_from_referring_document(&slot.name) {
            read_from_referring_document(place, &slot.name)
        } else {
            place.text_length(&slot.name, 1, Some(MAX_NAME_CHARS))
        }
    })?;
    if let Some(max_bytes) = slot.max_bytes {
        place.at("maxBytes", |place| {
            place.ensure(max_bytes >= 1, || "is at least 1".to_string())
        })?;
    }
    if let Some(distinct_from) = &slot.distinct_from {
        place.at("distinctFrom", |place| match distinct_from {
            OneOrMany::One(other) => place.word(other),
            OneOrMany::Many(others) => {
                place.count(others.len(), 1, None)?;
                place.distinct_texts(others)?;
                for (index, other) in others.iter().enumerate() {
                    place.at(index, |place| place.word(other))?;
                }
                Ok(())
            }
        })?;
    }
    if let Some(when) = &slot.when {
        place.at("when", |place| slot_condition(place, when))?;
    }
    Ok(())
}

/// A condition on the referenced document type or one of its properties.
fn slot_condition(place: &Place<'_>, condition: &TypeCondition) -> Checked {
    match condition {
        TypeCondition::Equal(left, right) | TypeCondition::NotEqual(left, right) => {
            let key = match condition {
                TypeCondition::Equal(..) => "equal",
                _ => "notEqual",
            };
            place.at(key, |place| {
                place.at(0, |place| condition_value(place, left, true))?;
                place.at(1, |place| condition_value(place, right, true))
            })
        }
        TypeCondition::In(_, members) | TypeCondition::NotIn(_, members) => {
            let key = match condition {
                TypeCondition::In(..) => "in",
                _ => "notIn",
            };
            place.at(key, |place| {
                place.at(1, |place| {
                    let maximum = place.max_requirement_condition_text_length();
                    for (index, member) in members.iter().enumerate() {
                        place.at(index, |place| place.text_length(member, 1, Some(maximum)))?;
                    }
                    place.count(members.len(), 2, None)?;
                    place.distinct_texts(members)
                })
            })
        }
        TypeCondition::Contains(_, value) => place.at("contains", |place| {
            place.at(1, |place| condition_value(place, value, false))
        }),
        TypeCondition::AnyOf(conditions) | TypeCondition::AllOf(conditions) => {
            let any = matches!(condition, TypeCondition::AnyOf(_));
            let key = if any { "anyOf" } else { "allOf" };
            place.at(key, |place| {
                for (index, inner) in conditions.iter().enumerate() {
                    place.at(index, |place| {
                        slot_condition(place, inner)?;
                        let same = if any {
                            matches!(inner.0, TypeCondition::AnyOf(_))
                        } else {
                            matches!(inner.0, TypeCondition::AllOf(_))
                        };
                        place.excludes(same, key)
                    })?;
                }
                place.count(conditions.len(), 2, None)?;
                place.distinct_values(conditions)
            })
        }
        TypeCondition::Not(inner) => place.at("not", |place| {
            slot_condition(place, inner)?;
            place.ensure(
                !matches!(inner.0, TypeCondition::Not(_) | TypeCondition::NotIn(..)),
                || "`not` does not negate a `not` or a `notIn`".to_string(),
            )
        }),
        TypeCondition::Present(_) | TypeCondition::Absent(_) => Ok(()),
        TypeCondition::IfThen(condition, consequence) => place.at("ifThen", |place| {
            place.at(0, |place| slot_condition(place, condition))?;
            place.at(1, |place| slot_condition(place, consequence))
        }),
        TypeCondition::IfThenElse(condition, consequence, alternative) => {
            place.at("ifThenElse", |place| {
                place.at(0, |place| slot_condition(place, condition))?;
                place.at(1, |place| slot_condition(place, consequence))?;
                place.at(2, |place| slot_condition(place, alternative))
            })
        }
    }
}

/// A string a condition compares: `$property`, `$kind` where `kind_admitted`, or a literal of
/// 1 to the longest condition text characters.
fn condition_value(place: &Place<'_>, value: &ConditionValue, kind_admitted: bool) -> Checked {
    match value {
        ConditionValue::Subject(ConditionSubject::PropertyName) => Ok(()),
        ConditionValue::Subject(ConditionSubject::Kind) => place.ensure(kind_admitted, || {
            "only `$property` is compared here".to_string()
        }),
        ConditionValue::Constant(constant) => place.at("const", |place| {
            let maximum = place.max_requirement_condition_text_length();
            place.text_length(&constant.constant, 1, Some(maximum))
        }),
    }
}

/// `anyOf` or `allOf` over slots: two or more terms, none twice, each a slot name or, at the
/// top level alone, the other combinator over slot names.
fn slot_combinator(
    place: &Place<'_>,
    combination: &RequiredCombination,
    top_level: bool,
) -> Checked {
    let (key, terms) = match combination {
        RequiredCombination::AnyOf(terms) => ("anyOf", terms),
        RequiredCombination::AllOf(terms) => ("allOf", terms),
    };
    place.at(key, |place| {
        place.count(terms.len(), 2, None)?;
        for (index, term) in terms.iter().enumerate() {
            place.at(index, |place| match term {
                RequiredTerm::Property(name) => place.word(name),
                RequiredTerm::Combination(inner) => {
                    place.ensure(top_level, || {
                        "a combination nests one level at most".to_string()
                    })?;
                    let same = matches!(
                        (&inner.0, combination),
                        (RequiredCombination::AnyOf(_), RequiredCombination::AnyOf(_))
                            | (RequiredCombination::AllOf(_), RequiredCombination::AllOf(_))
                    );
                    place.excludes(same, key)?;
                    slot_combinator(place, inner, false)
                }
            })?;
        }
        place.distinct_values(terms)
    })
}
