//! A `refersTo` whose target the referring document names, read from a typed definition: the
//! typed twins of the readers of a schema in the parent module, each named after the reader it
//! stands for.
//!
//! A definition's declaration has the shape of the grammar already, so the refusals of shape
//! those readers make cannot arise here. Every other refusal is made as the reader makes it of
//! the schema the definition writes back to, in the same order: the slots are walked by their
//! names in order, as the reader walks the keys of `properties`.

use super::{
    is_word_name, kind_name, refused, SlotConditionLimits, DYNAMIC_KEYS, DYNAMIC_KIND_NAMES,
};
use crate::data_contract::config::moderation::ModerationAbility;
use crate::data_contract::document_type::definition::v0::reference::{
    ConditionList as DefinedConditionList, ConditionSetting as DefinedConditionSetting,
    ConditionSubject as DefinedConditionSubject, ConditionValue as DefinedConditionValue,
    ContractId as DefinedContractId, DocumentTypeRequirements as DefinedRequirements,
    Reference as DefinedReference, RequiredCombination, RequiredProperties,
    RequiredProperty as DefinedRequiredProperty, RequiredTerm,
    TypeCondition as DefinedTypeCondition,
};
use crate::data_contract::document_type::definition::v0::support::OneOrMany;
use crate::data_contract::document_type::property::{
    DocumentTypeRequirements, DynamicDocumentReference, DynamicDocumentReferenceKind,
    RequiredPropertySlot, SlotCondition, SlotConditionList, SlotConditionSetting,
    SlotConditionValue, SlotConditions, SlotPropertyName, SlotRequirement, SlotRequirementTerm,
    SlotValue, ANY_PROPERTY_NAME, REFERRING_DOCUMENT_PREFIX, SLOT_CONDITION_ELECTED_ABILITIES,
    SLOT_CONDITION_KIND, SLOT_CONDITION_PROPERTY,
};
use crate::data_contract::document_type::property_names;
use crate::data_contract::errors::DataContractError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// A declaration that names its target through the referring document
/// (`parse_dynamic_document_reference`).
pub(in crate::data_contract::document_type::class_methods::try_from_schema) fn dynamic_document_reference(
    reference: &DefinedReference,
    platform_version: &PlatformVersion,
) -> Result<DynamicDocumentReference, DataContractError> {
    let (kind, reference_type) = match &reference.target {
        Some(OneOrMany::One(target)) => match target.name() {
            "permanentDocument" => (DynamicDocumentReferenceKind::Permanent, "permanentDocument"),
            "moderatedDocument" => (DynamicDocumentReferenceKind::Moderated, "moderatedDocument"),
            other => {
                return Err(refused(format!(
                    "{other} refersTo reads no contractId or documentType from the referring \
                     document and takes no documentTypeRequirements: only a \
                     permanentDocument or a moderatedDocument reference names its target \
                     through the referring document, since only those document types \
                     promise their documents stay"
                )))
            }
        },
        Some(OneOrMany::Many(kinds)) => {
            let listed: BTreeSet<&str> = kinds.iter().map(|kind| kind.name()).collect();
            if kinds.len() != DYNAMIC_KIND_NAMES.len()
                || listed != BTreeSet::from(DYNAMIC_KIND_NAMES)
            {
                return Err(refused(
                    "a refersTo type list holds permanentDocument and moderatedDocument, once \
                     each: a reference naming its target through the referring document \
                     points into a type of either kind, or names one kind alone"
                        .to_string(),
                ));
            }
            (
                DynamicDocumentReferenceKind::PermanentOrModerated,
                "permanentDocument or moderatedDocument",
            )
        }
        None => {
            return Err(DataContractError::ValueWrongType(
                "refersTo type must be a string, or the list of permanentDocument and \
                 moderatedDocument"
                    .to_string(),
            ))
        }
    };

    // The first of its keys, in their order, that such a declaration does not take
    let mut declared = reference.declared_keywords();
    declared.sort_unstable();
    if let Some(key) = declared
        .into_iter()
        .find(|key| *key != property_names::TYPE && !DYNAMIC_KEYS.contains(key))
    {
        return Err(refused(format!(
            "{reference_type} refersTo naming its target through the referring document does \
             not take {key}: the referenced document type is not known until a document is \
             written"
        )));
    }

    let property = |key: &str, declared: Option<&str>| -> Result<String, DataContractError> {
        let read = declared
            .and_then(|text| text.strip_prefix(REFERRING_DOCUMENT_PREFIX))
            .ok_or_else(|| {
                refused(format!(
                    "{reference_type} refersTo naming its target through the referring \
                     document reads both contractId and documentType from it: {key} must be \
                     \"{REFERRING_DOCUMENT_PREFIX}<a top-level property>\""
                ))
            })?;
        if !is_word_name(read) {
            return Err(refused(format!(
                "{reference_type} refersTo {key} must read a top-level property, \
                 \"{REFERRING_DOCUMENT_PREFIX}\" followed by a name of 1 to 64 letters, digits \
                 or underscores"
            )));
        }
        Ok(read.to_string())
    };
    let contract_id_property = property(
        property_names::CONTRACT_ID,
        match &reference.contract_id {
            Some(DefinedContractId::Text(text)) => Some(text.as_str()),
            _ => None,
        },
    )?;
    let document_type_property = property(
        property_names::DOCUMENT_TYPE,
        reference.document_type.as_deref(),
    )?;
    if contract_id_property == document_type_property {
        return Err(refused(format!(
            "{reference_type} refersTo contractId and documentType read the same property, \
             \"{contract_id_property}\""
        )));
    }

    let requirements = reference
        .document_type_requirements
        .as_ref()
        .map(|requirements| document_type_requirements(requirements, platform_version))
        .transpose()?;

    Ok(DynamicDocumentReference {
        kind,
        contract_id_property,
        document_type_property,
        requirements,
    })
}

/// `documentTypeRequirements` (`parse_document_type_requirements`).
fn document_type_requirements(
    requirements: &DefinedRequirements,
    platform_version: &PlatformVersion,
) -> Result<DocumentTypeRequirements, DataContractError> {
    let declared_slots: BTreeMap<&str, &DefinedRequiredProperty> =
        requirements.properties.iter().collect();
    let max_slots = platform_version
        .system_limits
        .max_document_type_requirement_slots as usize;
    if declared_slots.is_empty() || declared_slots.len() > max_slots {
        return Err(refused(format!(
            "documentTypeRequirements properties must hold 1 to {max_slots} slots, got {}",
            declared_slots.len()
        )));
    }

    let slots = declared_slots
        .iter()
        .map(|(slot_name, declared)| {
            if !is_word_name(slot_name) {
                return Err(refused(format!(
                    "documentTypeRequirements slot \"{slot_name}\" must be named with 1 to 64 \
                     letters, digits or underscores"
                )));
            }
            Ok((
                slot_name.to_string(),
                slot(slot_name, declared, platform_version)?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;

    for (slot_name, slot) in &slots {
        if let Some(other) = slot
            .distinct_from
            .iter()
            .find(|other| *other == slot_name || !slots.contains_key(*other))
        {
            return Err(refused(format!(
                "documentTypeRequirements slot \"{slot_name}\" distinctFrom \"{other}\" must \
                 name another slot of the same properties"
            )));
        }
    }

    let require = requirements
        .require
        .as_ref()
        .map(|declared| require(declared, &slots))
        .transpose()?;

    let when = requirements
        .when
        .as_ref()
        .map(|when| {
            let mut nodes = 0;
            let condition = slot_condition(
                when,
                "documentTypeRequirements",
                &mut nodes,
                SlotConditionLimits::of(platform_version),
            )?;
            if condition.reads_the_property() {
                return Err(refused(format!(
                    "documentTypeRequirements when is judged for the document type as a \
                     whole and reads no \"{SLOT_CONDITION_PROPERTY}\": a condition on a property \
                     belongs on the slot the property fills"
                )));
            }
            Ok(condition)
        })
        .transpose()?;

    Ok(DocumentTypeRequirements {
        slots,
        require,
        when,
    })
}

/// A slot of `documentTypeRequirements.properties` (`parse_slot`).
fn slot(
    slot_name: &str,
    declared: &DefinedRequiredProperty,
    platform_version: &PlatformVersion,
) -> Result<RequiredPropertySlot, DataContractError> {
    let at = || format!("documentTypeRequirements slot \"{slot_name}\"");

    let named_wrongly = || {
        refused(format!(
            "{} needs a name: \"$any\", a property name of 1 to 64 letters, digits or \
             underscores, or \"{REFERRING_DOCUMENT_PREFIX}<a string property of the referring \
             document>\"",
            at()
        ))
    };
    let name = match declared.name.as_str() {
        ANY_PROPERTY_NAME => SlotPropertyName::Any,
        name if is_word_name(name) => SlotPropertyName::Named(name.to_string()),
        name => SlotPropertyName::FromProperty(
            name.strip_prefix(REFERRING_DOCUMENT_PREFIX)
                .filter(|property| is_word_name(property))
                .ok_or_else(named_wrongly)?
                .to_string(),
        ),
    };

    let byte_array = declared.byte_array.is_some();
    let value_kind = match (declared.value_type.name(), byte_array) {
        ("string", false) => SlotValue::String,
        ("identifier", false) => SlotValue::Identifier,
        ("integer", false) => SlotValue::Integer,
        ("boolean", false) => SlotValue::Boolean,
        ("array", true) => SlotValue::ByteArray,
        _ => {
            return Err(refused(format!(
                "{} needs a type: \"string\", \"identifier\", \"integer\", \"boolean\", or \
                 \"array\" with \"byteArray\": true",
                at()
            )))
        }
    };

    let max_bytes = declared
        .max_bytes
        .map(|max_bytes| {
            if !matches!(value_kind, SlotValue::String | SlotValue::ByteArray) {
                return Err(refused(format!(
                    "{} maxBytes bounds a string or a byte array, not a {}",
                    at(),
                    value_kind.wire_name()
                )));
            }
            if max_bytes == 0 {
                return Err(refused(format!(
                    "{} maxBytes must be an integer from 1 to 4294967295",
                    at()
                )));
            }
            Ok(max_bytes)
        })
        .transpose()?;

    let distinct_from = match &declared.distinct_from {
        None => BTreeSet::new(),
        Some(OneOrMany::One(other)) => BTreeSet::from([other.clone()]),
        Some(OneOrMany::Many(names)) if !names.is_empty() => {
            let distinct: BTreeSet<String> = names.iter().cloned().collect();
            if distinct.len() != names.len() {
                return Err(refused(format!("{} distinctFrom names a slot twice", at())));
            }
            distinct
        }
        Some(OneOrMany::Many(_)) => {
            return Err(refused(format!(
                "{} distinctFrom must be a slot name or a list of at least one slot name",
                at()
            )))
        }
    };

    let when = declared
        .when
        .as_ref()
        .map(|when| {
            let mut nodes = 0;
            slot_condition(
                when,
                &at(),
                &mut nodes,
                SlotConditionLimits::of(platform_version),
            )
        })
        .transpose()?;

    Ok(RequiredPropertySlot {
        name,
        value: value_kind,
        max_bytes,
        distinct_from,
        when,
    })
}

/// A string a slot's `when` compares (`slot_condition_value`).
fn condition_value(
    value: &DefinedConditionValue,
    at: &str,
    max_length: usize,
) -> Result<SlotConditionValue, DataContractError> {
    match value {
        DefinedConditionValue::Subject(DefinedConditionSubject::Kind) => {
            Ok(SlotConditionValue::Kind)
        }
        DefinedConditionValue::Subject(DefinedConditionSubject::PropertyName) => {
            Ok(SlotConditionValue::PropertyName)
        }
        DefinedConditionValue::Constant(constant) => {
            let text = &constant.constant;
            if (1..=max_length).contains(&text.chars().count()) {
                return Ok(SlotConditionValue::Constant(text.clone()));
            }
            // As the schema holds it, for the refusal that shows it
            let written = Value::Map(vec![(
                Value::Text("const".to_string()),
                Value::Text(text.clone()),
            )]);
            Err(refused(format!(
                "{at} when compares \"{SLOT_CONDITION_KIND}\", \"{SLOT_CONDITION_PROPERTY}\" or {{ \
                 \"const\": <a string of 1 to {max_length} characters> }}, \
                 got {written}"
            )))
        }
    }
}

fn subject_value(subject: DefinedConditionSubject) -> SlotConditionValue {
    match subject {
        DefinedConditionSubject::Kind => SlotConditionValue::Kind,
        DefinedConditionSubject::PropertyName => SlotConditionValue::PropertyName,
    }
}

/// The conditions of an `anyOf`, `allOf`, `ifThen` or `ifThenElse`, or the one of a `not`
/// (`parse_slot_conditions`).
fn slot_conditions<'a>(
    conditions: impl IntoIterator<Item = &'a DefinedTypeCondition>,
    at: &str,
    nodes: &mut usize,
    limits: SlotConditionLimits,
) -> Result<SlotConditions, DataContractError> {
    conditions
        .into_iter()
        .map(|condition| slot_condition(condition, at, nodes, limits))
        .collect::<Result<Vec<_>, _>>()
        .map(SlotConditions::new)
}

/// A slot's `when`, or a condition inside one (`parse_slot_condition`).
fn slot_condition(
    condition: &DefinedTypeCondition,
    at: &str,
    nodes: &mut usize,
    limits: SlotConditionLimits,
) -> Result<SlotCondition, DataContractError> {
    *nodes += 1;
    let too_large = || {
        refused(format!(
            "{at} when is made of more than {} conditions, counting each string an in or a \
             notIn lists",
            limits.nodes
        ))
    };
    if *nodes > limits.nodes {
        return Err(too_large());
    }

    match condition {
        DefinedTypeCondition::Equal(left, right) | DefinedTypeCondition::NotEqual(left, right) => {
            let key = if matches!(condition, DefinedTypeCondition::Equal(..)) {
                "equal"
            } else {
                "notEqual"
            };
            let left = condition_value(left, at, limits.text_length)?;
            let right = condition_value(right, at, limits.text_length)?;
            match (&left, &right) {
                (SlotConditionValue::Kind, SlotConditionValue::Constant(constant))
                | (SlotConditionValue::Constant(constant), SlotConditionValue::Kind) => {
                    kind_name(constant, at)?
                }
                (SlotConditionValue::PropertyName, SlotConditionValue::Constant(_))
                | (SlotConditionValue::Constant(_), SlotConditionValue::PropertyName) => {}
                _ => {
                    return Err(refused(format!(
                        "{at} when {key} compares \"{SLOT_CONDITION_KIND}\" or \
                         \"{SLOT_CONDITION_PROPERTY}\" with a {{ \"const\": ... }}"
                    )))
                }
            }
            Ok(if key == "equal" {
                SlotCondition::Equal(left, right)
            } else {
                SlotCondition::NotEqual(left, right)
            })
        }
        DefinedTypeCondition::In(subject, listed)
        | DefinedTypeCondition::NotIn(subject, listed) => {
            let key = if matches!(condition, DefinedTypeCondition::In(..)) {
                "in"
            } else {
                "notIn"
            };
            let value = subject_value(*subject);
            *nodes = nodes.saturating_add(listed.len());
            if *nodes > limits.nodes {
                return Err(too_large());
            }
            let among = Some(listed)
                .filter(|listed| listed.len() >= 2)
                .and_then(|listed| {
                    let texts = listed
                        .iter()
                        .map(|text| {
                            Some(text)
                                .filter(|text| {
                                    (1..=limits.text_length).contains(&text.chars().count())
                                })
                                .cloned()
                        })
                        .collect::<Option<BTreeSet<String>>>()?;
                    (texts.len() == listed.len()).then_some(texts)
                })
                .ok_or_else(|| {
                    refused(format!(
                        "{at} when {key} takes a string and a list of two or more distinct \
                         strings of 1 to {} characters",
                        limits.text_length
                    ))
                })?;
            if value == SlotConditionValue::Kind {
                for constant in &among {
                    kind_name(constant, at)?;
                }
            }
            Ok(if key == "in" {
                SlotCondition::In(value, among)
            } else {
                SlotCondition::NotIn(value, among)
            })
        }
        DefinedTypeCondition::Contains(list, needle) => {
            let list = match list {
                DefinedConditionList::DeletionKeptFields => SlotConditionList::DeletionKeptFields,
                DefinedConditionList::ModeratorChangeableFields => {
                    SlotConditionList::ModeratorChangeableFields
                }
                DefinedConditionList::ElectedAbilities => SlotConditionList::ElectedAbilities,
            };
            let needle = condition_value(needle, at, limits.text_length)?;
            if list == SlotConditionList::ElectedAbilities {
                let names_an_ability = matches!(
                    &needle,
                    SlotConditionValue::Constant(name)
                        if ModerationAbility::ALL.iter().any(|ability| ability.as_str() == name)
                );
                if !names_an_ability {
                    return Err(refused(format!(
                        "{at} when contains looks in \"{SLOT_CONDITION_ELECTED_ABILITIES}\" for \
                         a {{ \"const\": ... }} naming an ability: {}",
                        ModerationAbility::ALL
                            .iter()
                            .map(ModerationAbility::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                return Ok(SlotCondition::Contains(list, needle));
            }
            if needle == SlotConditionValue::Kind {
                return Err(refused(format!(
                    "{at} when contains looks for \"{SLOT_CONDITION_PROPERTY}\" or a {{ \"const\": \
                     ... }} in {}, which lists properties, not for the kind of the type",
                    list.wire_name()
                )));
            }
            Ok(SlotCondition::Contains(list, needle))
        }
        DefinedTypeCondition::Not(negated) => {
            if matches!(
                &negated.0,
                DefinedTypeCondition::Not(_) | DefinedTypeCondition::NotIn(..)
            ) {
                return Err(refused(format!(
                    "{at} when not holds a not or a notIn: write the condition it negates, or in"
                )));
            }
            slot_conditions([&negated.0], at, nodes, limits).map(SlotCondition::Not)
        }
        DefinedTypeCondition::AnyOf(operands) | DefinedTypeCondition::AllOf(operands) => {
            let any = matches!(condition, DefinedTypeCondition::AnyOf(_));
            let key = if any { "anyOf" } else { "allOf" };
            if operands.len() < 2 {
                return Err(refused(format!(
                    "{at} when {key} takes two or more conditions"
                )));
            }
            if operands.iter().any(|operand| {
                matches!(
                    (&operand.0, any),
                    (DefinedTypeCondition::AnyOf(_), true)
                        | (DefinedTypeCondition::AllOf(_), false)
                )
            }) {
                return Err(refused(format!(
                    "{at} when {key} holds another {key}: list its conditions in the outer one"
                )));
            }
            let conditions =
                slot_conditions(operands.iter().map(|operand| &operand.0), at, nodes, limits)?;
            let listed = conditions.conditions();
            if listed
                .iter()
                .enumerate()
                .any(|(index, condition)| listed[..index].contains(condition))
            {
                return Err(refused(format!(
                    "{at} when {key} lists the same condition twice"
                )));
            }
            Ok(if any {
                SlotCondition::AnyOf(conditions)
            } else {
                SlotCondition::AllOf(conditions)
            })
        }
        DefinedTypeCondition::IfThen(condition, consequence) => {
            slot_conditions([&condition.0, &consequence.0], at, nodes, limits)
                .map(SlotCondition::IfThen)
        }
        DefinedTypeCondition::IfThenElse(condition, consequence, alternative) => slot_conditions(
            [&condition.0, &consequence.0, &alternative.0],
            at,
            nodes,
            limits,
        )
        .map(SlotCondition::IfThenElse),
        DefinedTypeCondition::Present(setting) => Ok(SlotCondition::Present(setting_of(*setting))),
        DefinedTypeCondition::Absent(setting) => Ok(SlotCondition::Absent(setting_of(*setting))),
    }
}

fn setting_of(setting: DefinedConditionSetting) -> SlotConditionSetting {
    match setting {
        DefinedConditionSetting::DeleteWithin => SlotConditionSetting::DeleteWithin,
        DefinedConditionSetting::DeleteSettled => SlotConditionSetting::DeleteSettled,
        DefinedConditionSetting::SettledApproversPredateDocument => {
            SlotConditionSetting::SettledApproversPredateDocument
        }
    }
}

/// The terms of a combination and whether it is an `anyOf`, where it lists two or more
/// (`combinator_operands`).
fn operands_of(combination: &RequiredCombination) -> Option<(bool, &[RequiredTerm])> {
    let (any, terms) = match combination {
        RequiredCombination::AnyOf(terms) => (true, terms),
        RequiredCombination::AllOf(terms) => (false, terms),
    };
    (terms.len() >= 2).then_some((any, terms.as_slice()))
}

/// `require` (`parse_require`).
fn require(
    declared: &RequiredProperties,
    slots: &BTreeMap<String, RequiredPropertySlot>,
) -> Result<SlotRequirement, DataContractError> {
    let shape = || {
        refused(
            "documentTypeRequirements require must be a slot name, or anyOf or allOf over two \
             or more terms, each a slot name or the other combinator over two or more slot \
             names"
                .to_string(),
        )
    };
    let slot = |name: &str| -> Result<String, DataContractError> {
        if !slots.contains_key(name) {
            return Err(refused(format!(
                "documentTypeRequirements require names \"{name}\", which is not a slot of \
                 properties"
            )));
        }
        Ok(name.to_string())
    };
    let repeated = |what: &str| {
        refused(format!(
            "documentTypeRequirements require names {what} twice: each slot is named once in \
             a group, and each term once"
        ))
    };
    let requirement = match declared {
        RequiredProperties::One(name) => SlotRequirement::Slot(slot(name)?),
        RequiredProperties::Combination(combination) => {
            let (any, operands) = operands_of(combination).ok_or_else(shape)?;
            let mut seen: BTreeSet<BTreeSet<String>> = BTreeSet::new();
            let terms = operands
                .iter()
                .map(|operand| {
                    let inner = match operand {
                        RequiredTerm::Property(name) => {
                            let name = slot(name)?;
                            if !seen.insert(BTreeSet::from([name.clone()])) {
                                return Err(repeated(&format!("the slot \"{name}\"")));
                            }
                            return Ok(SlotRequirementTerm::Slot(name));
                        }
                        RequiredTerm::Combination(inner) => &inner.0,
                    };
                    let (inner_any, inner_operands) = operands_of(inner).ok_or_else(shape)?;
                    if inner_any == any {
                        return Err(shape());
                    }
                    let group = inner_operands
                        .iter()
                        .map(|term| match term {
                            RequiredTerm::Property(name) => slot(name),
                            RequiredTerm::Combination(_) => Err(shape()),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let members: BTreeSet<String> = group.iter().cloned().collect();
                    if members.len() != group.len() {
                        return Err(repeated("a slot in one group"));
                    }
                    if !seen.insert(members) {
                        return Err(repeated("a group of slots"));
                    }
                    Ok(SlotRequirementTerm::Group(group))
                })
                .collect::<Result<Vec<_>, DataContractError>>()?;
            if any {
                SlotRequirement::AnyOf(terms)
            } else {
                SlotRequirement::AllOf(terms)
            }
        }
    };

    let named: BTreeSet<&str> = requirement.slots().into_iter().collect();
    if let Some(unnamed) = slots.keys().find(|slot| !named.contains(slot.as_str())) {
        return Err(refused(format!(
            "documentTypeRequirements require does not name the slot \"{unnamed}\": every slot \
             of properties is part of the condition, or is left out of properties"
        )));
    }
    Ok(requirement)
}
