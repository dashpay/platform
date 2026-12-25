//! A property, the properties of an object, and the contract's definitions.
//!
//! A property holds every keyword a property schema may, so the grammar closes it as the
//! schema check does. The element of a typed array takes fewer, which is checked here, as
//! is every keyword that needs another, and every value whose text, length or range the
//! grammar leaves free.

use super::super::native_schema::{
    is_integer, number_below, ARRAY_ITEM_KEYS, IDENTIFIER_MEDIA_TYPE, PATTERN_SIZE_LIMIT,
    SYSTEM_PROPERTIES,
};
use super::{
    json_number, number_is, references, Checked, Place, IDENTIFIER_BYTES, MAX_PARAMS,
    MAX_PATTERNED_LENGTH, MAX_PROPERTIES,
};
#[cfg(test)]
use crate::data_contract::document_type::class_methods::shared_validation::testing::{
    GRAMMAR, PATTERNS,
};
use crate::data_contract::document_type::definition::v0::property::{
    referred_definition_name, Literal, Property, SystemFunction, ValueType, ValueTypes,
    DEFINITIONS_POINTER,
};
use crate::data_contract::document_type::definition::v0::reference::ReferenceTarget;
use crate::data_contract::document_type::definition::v0::support::{
    Number, OneOrMany, OrderedMap, SortedMap,
};
use crate::data_contract::document_type::property::integer_type_names;
use crate::data_contract::document_type::schema::validation_schema::validator_regex_within;

/// Checks the contract's `definitions`, each a property a `$ref` may name.
pub(super) fn definitions(place: &Place<'_>, definitions: &SortedMap<Property>) -> Checked {
    #[cfg(test)]
    GRAMMAR.set(GRAMMAR.get() + 1);
    for (name, property) in definitions.iter() {
        place.at(name, |place| references_name_definitions(place, property))?;
    }
    property_map(place, definitions.iter(), definitions.len())
}

/// The one rule of a definition that the schema check does not make of a schema: a `$ref`
/// of `property`, or of a schema `property` holds at any depth, names one of the contract's
/// definitions, `#/$defs/<name>`. A schema's `$ref` is a pointer into its JSON, which may
/// lead to any value of it, a literal or a rule included; a definition is not JSON, and
/// holds a schema a `$ref` may name nowhere else.
fn references_name_definitions(place: &Place<'_>, property: &Property) -> Checked {
    if let Some(reference) = &property.reference {
        place.at("$ref", |place| {
            place.ensure(referred_definition_name(reference).is_some(), || {
                format!(
                    "\"{reference}\" does not name a definition of the contract, \
                         `{DEFINITIONS_POINTER}<name>`"
                )
            })
        })?;
    }
    for (keyword, below) in [("items", &property.items), ("contains", &property.contains)] {
        if let Some(below) = below {
            place.at(keyword, |place| references_name_definitions(place, below))?;
        }
    }
    if let Some(members) = &property.properties {
        place.at("properties", |place| {
            for (name, member) in members.iter() {
                place.at(name, |place| references_name_definitions(place, member))?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// The document type's own `properties`: a system property with any keywords whose patterns
/// compile, the others named by words, 1 to 100 of them.
pub(super) fn document_properties(place: &Place<'_>, properties: &OrderedMap<Property>) -> Checked {
    for (name, property) in properties.iter() {
        place.at(name, |place| {
            references_name_definitions(place, property)?;
            if SYSTEM_PROPERTIES.contains(&name) {
                return compiled_patterns(place, property);
            }
            place.word(name)?;
            property_schema(place, property)
        })?;
    }
    place.count(properties.len(), 1, Some(MAX_PROPERTIES))
}

/// A map of properties named by words, 1 to 100 of them: an object's `properties` and the
/// contract's definitions.
fn property_map<'p>(
    place: &Place<'_>,
    properties: impl Iterator<Item = (&'p str, &'p Property)>,
    count: usize,
) -> Checked {
    for (name, property) in properties {
        place.at(name, |place| {
            place.word(name)?;
            property_schema(place, property)
        })?;
    }
    place.count(count, 1, Some(MAX_PROPERTIES))
}

/// Whether `property` declares `type` as the one kind `value_type`.
fn is_of_type(property: &Property, value_type: ValueType) -> bool {
    matches!(&property.value_type, Some(ValueTypes::One(declared)) if *declared == value_type)
}

/// Requires `property` to declare `type` as `value_type` when it declares a `type`.
#[track_caller]
fn type_when_declared(place: &Place<'_>, property: &Property, value_type: ValueType) -> Checked {
    place.ensure(
        property.value_type.is_none() || is_of_type(property, value_type),
        || format!("requires `type` to be `{}`", value_type.name()),
    )
}

/// Requires `property` to declare `type` as `value_type`.
#[track_caller]
fn of_type(place: &Place<'_>, property: &Property, value_type: ValueType) -> Checked {
    place.ensure(is_of_type(property, value_type), || {
        format!("requires `type` to be `{}`", value_type.name())
    })
}

/// Requires `property` to declare `type` as one of the integer types.
#[track_caller]
fn of_an_integer_type(place: &Place<'_>, property: &Property) -> Checked {
    place.ensure(
        matches!(&property.value_type, Some(ValueTypes::One(declared)) if declared.names_an_integer_type()),
        || {
            format!(
                "requires `type` to be an integer type, one of {}",
                integer_type_names()
            )
        },
    )
}

/// Whether `property` is an identifier: a byte array of the identifier media type.
fn has_identifier_media_type(property: &Property) -> bool {
    property.content_media_type.as_deref() == Some(IDENTIFIER_MEDIA_TYPE)
}

/// A property: each keyword with the rules of its value, then the keywords each needs.
fn property_schema(place: &Place<'_>, property: &Property) -> Checked {
    for (keyword, anchor) in [("$id", &property.id), ("$ref", &property.reference)] {
        if let Some(anchor) = anchor {
            place.at(keyword, |place| {
                place.ensure(anchor.starts_with('#'), || {
                    format!("\"{anchor}\" does not start with `#`")
                })
            })?;
        }
    }
    if let Some(items) = &property.items {
        place.at("items", |place| array_item(place, items))?;
    }
    if let Some(encrypted_for) = &property.encrypted_for {
        place.at("encryptedFor", |place| {
            for (keyword, name) in [
                ("recipient", &encrypted_for.recipient),
                ("recipientKey", &encrypted_for.recipient_key),
                ("senderKey", &encrypted_for.sender_key),
            ] {
                place.at(keyword, |place| place.short_text(name))?;
            }
            Ok(())
        })?;
    }
    if let Some(reference) = &property.refers_to {
        place.at("refersTo", |place| references::refers_to(place, reference))?;
    }
    if let Some(contains) = &property.contains {
        place.at("contains", |place| compiled_patterns(place, contains))?;
    }
    if let Some(additional) = property.additional_properties {
        place.at("additionalProperties", |place| {
            place.ensure(!additional, || {
                "an object holds no member it does not declare: only `false`".to_string()
            })
        })?;
    }
    if let Some(members) = &property.properties {
        place.at("properties", |place| {
            property_map(
                place,
                members.iter().map(|(name, member)| (name, &member.0)),
                members.len(),
            )
        })?;
    }
    if let Some(dependent) = &property.dependent_required {
        place.at("dependentRequired", |place| {
            place.count(dependent.len(), 1, None)?;
            for (name, names) in dependent.iter() {
                place.at(name, |place| place.distinct_texts(names))?;
            }
            Ok(())
        })?;
    }
    if let Some(members) = &property.allowed_values {
        place.at("enum", |place| {
            place.count(members.len(), 1, None)?;
            place.distinct_values(members)
        })?;
    }
    if let Some(distinct_from) = &property.distinct_from {
        place.at("distinctFrom", |place| place.short_text(distinct_from))?;
    }
    if let Some(max_bytes) = property.max_bytes {
        place.at("maxBytes", |place| {
            place.ensure(max_bytes >= 1, || "is at least 1".to_string())
        })?;
    }
    if let Some(generated_from) = &property.generated_from {
        place.at("generatedFrom", |place| {
            // `sys.random.uniform` takes no parameters. Where `random_generated_from` does not
            // admit it the schema check does not know the name, so neither does this one
            let draws_at_random = generated_from.function == SystemFunction::RandomUniform;
            if draws_at_random {
                place.at("function", |place| {
                    place.ensure(place.admits_random_generated_from(), || {
                        "names a function this protocol version does not admit".to_string()
                    })
                })?;
            }
            place.at("params", |place| {
                if draws_at_random {
                    place.count(generated_from.params.len(), 0, Some(0))?;
                } else {
                    place.count(generated_from.params.len(), 1, Some(MAX_PARAMS))?;
                }
                for (index, param) in generated_from.params.iter().enumerate() {
                    place.at(index, |place| place.short_text(param))?;
                }
                Ok(())
            })
        })?;
    }
    if let Some(required_since) = property.required_since {
        place.at("requiredSince", |place| {
            place.ensure(required_since >= 1, || "is at least 1".to_string())
        })?;
    }
    if let Some(required) = &property.required {
        place.at("required", |place| place.distinct_texts(required))?;
    }
    if let Some(ValueTypes::AnyOf(kinds)) = &property.value_type {
        place.at("type", |place| {
            let names: Vec<&str> = kinds.iter().map(|kind| kind.name()).collect();
            place.count(names.len(), 1, None)?;
            place.distinct_texts(&names)
        })?;
    }
    value_keywords(place, property)?;
    integer_type(place, property)?;
    property_dependencies(place, property)?;
    property_conditions(place, property)
}

/// The integer type of a property, or of the element of a typed array, each a value that is
/// stored: it names the type it is stored as, where a schema of protocol version 15 and below
/// wrote `integer` and left the type to its bounds, and its `minimum`, `maximum`, `enum` and
/// `const` are whole numbers inside that type. A `contains` stores nothing and is not held
/// to this: `integer` there is any whole number.
fn integer_type(place: &Place<'_>, property: &Property) -> Checked {
    let Some(ValueTypes::One(value_type)) = property.value_type else {
        return Ok(());
    };
    place.at("type", |place| {
        place.ensure(value_type != ValueType::Integer, || {
            format!(
                "`integer` names no type a value is stored as: it is one of {}",
                integer_type_names()
            )
        })
    })?;
    if !value_type.names_an_integer_type() {
        return Ok(());
    }
    let outside = || {
        format!(
            "is not a whole number of the type {}",
            value_type.integer_type_description()
        )
    };
    let holds = |number: Number| {
        json_number(number).is_some_and(|number| value_type.holds_whole_number(&number))
    };
    for (keyword, bound) in [("minimum", property.minimum), ("maximum", property.maximum)] {
        if let Some(bound) = bound {
            place.at(keyword, |place| place.ensure(holds(bound), outside))?;
        }
    }
    let holds_literal = |literal: &Literal| match literal {
        Literal::Unsigned(integer) => holds(Number::Unsigned(*integer)),
        Literal::Signed(integer) => holds(Number::Signed(*integer)),
        Literal::Float(number) => holds(Number::Float(*number)),
        _ => false,
    };
    if let Some(members) = &property.allowed_values {
        place.at("enum", |place| {
            for (index, member) in members.iter().enumerate() {
                place.at(index, |place| place.ensure(holds_literal(member), outside))?;
            }
            Ok(())
        })?;
    }
    if let Some(constant) = &property.constant {
        place.at("const", |place| {
            place.ensure(holds_literal(constant), outside)
        })?;
    }
    Ok(())
}

/// The keywords a property and the element of a typed array share whose values the grammar
/// leaves free: `multipleOf` above zero and a `pattern` that compiles.
fn value_keywords(place: &Place<'_>, property: &Property) -> Checked {
    if let Some(divisor) = property.multiple_of {
        place.at("multipleOf", |place| {
            let positive = json_number(divisor)
                .is_some_and(|number| !number_below(&number, 0) && number.as_f64() != Some(0.));
            place.ensure(positive, || "is above zero".to_string())
        })?;
    }
    if let Some(pattern) = &property.pattern {
        place.at("pattern", |place| compiled_pattern(place, pattern))?;
    }
    Ok(())
}

/// A pattern that compiles under the size limit the schema check compiles one under.
#[track_caller]
fn compiled_pattern(place: &Place<'_>, pattern: &str) -> Checked {
    #[cfg(test)]
    PATTERNS.set(PATTERNS.get() + 1);
    place.ensure(
        validator_regex_within(pattern, Some(PATTERN_SIZE_LIMIT)).is_some(),
        || format!("\"{pattern}\" is not a regular expression that compiles"),
    )
}

/// The keywords one keyword of a property needs beside it.
fn property_dependencies(place: &Place<'_>, property: &Property) -> Checked {
    if property.byte_array.is_some() {
        place.at("byteArray", |place| {
            type_when_declared(place, property, ValueType::Array)
        })?;
    }
    if property.items.is_some() {
        place.at("items", |place| of_type(place, property, ValueType::Array))?;
    }
    if has_identifier_media_type(property) {
        place.at("contentMediaType", |place| {
            identifier_sizes(place, property)?;
            place.excludes(property.unique_items.is_some(), "uniqueItems")
        })?;
    }
    patterned_length(place, property)?;
    if property.distinct_from.is_some() {
        place.at("distinctFrom", |place| identifier_array(place, property))?;
    }
    if property.max_bytes.is_some() {
        place.at("maxBytes", |place| {
            of_type(place, property, ValueType::String)
        })?;
    }
    if let Some(generated_from) = &property.generated_from {
        place.at("generatedFrom", |place| {
            if matches!(
                generated_from.function,
                SystemFunction::TokenDecimals | SystemFunction::RandomUniform
            ) {
                of_an_integer_type(place, property)?;
            } else {
                of_type(place, property, ValueType::String)?;
            }
            place.excludes(property.reference.is_some(), "$ref")
        })?;
    }
    if let Some(reference) = &property.refers_to {
        place.at("refersTo", |place| {
            if reference.identity_property.is_some() {
                // A key id is stored in 32 bits, whatever its contract's `sizedIntegerTypes`
                // says: the type a property with these bounds was given before it named one
                of_type(place, property, ValueType::U32)?;
                place.ensure(
                    property
                        .minimum
                        .is_some_and(|minimum| number_is(minimum, 0.)),
                    || "requires `minimum` to be 0".to_string(),
                )?;
                place.ensure(
                    property
                        .maximum
                        .is_some_and(|maximum| number_is(maximum, f64::from(u32::MAX))),
                    || format!("requires `maximum` to be {}", u32::MAX),
                )
            } else if reference.find_by.is_some() {
                let string = is_of_type(property, ValueType::String);
                let bytes = is_of_type(property, ValueType::Array) && property.byte_array.is_some();
                place.ensure(string || bytes, || {
                    "a reference with `findBy` is on a string or a byte array".to_string()
                })
            } else {
                identifier_array(place, property)
            }
        })?;
    }
    if property.encrypted_for.is_some() {
        place.at("encryptedFor", |place| {
            of_type(place, property, ValueType::Array)?;
            place.requires(property.byte_array.is_some(), "byteArray")?;
            place.excludes(property.content_media_type.is_some(), "contentMediaType")
        })?;
    }
    Ok(())
}

/// A `maxLength` of at most 50000 beside a `pattern` or a `format`.
fn patterned_length(place: &Place<'_>, property: &Property) -> Checked {
    if property.pattern.is_none() && property.format.is_none() {
        return Ok(());
    }
    place.at("maxLength", |place| {
        place.ensure(
            property
                .max_length
                .is_some_and(|max_length| max_length <= MAX_PATTERNED_LENGTH),
            || format!("is declared, at most {MAX_PATTERNED_LENGTH}, beside a pattern or a format"),
        )
    })
}

/// `byteArray`, and `minItems` and `maxItems` both 32.
fn identifier_sizes(place: &Place<'_>, property: &Property) -> Checked {
    place.requires(property.byte_array.is_some(), "byteArray")?;
    for (keyword, size) in [
        ("minItems", property.min_items),
        ("maxItems", property.max_items),
    ] {
        place.ensure(size == Some(IDENTIFIER_BYTES), || {
            format!("requires `{keyword}` to be {IDENTIFIER_BYTES}")
        })?;
    }
    Ok(())
}

/// An identifier: `type: array`, `byteArray`, the identifier media type and 32 items. The
/// last two the media type requires of a property and of an element on its own
/// ([`identifier_sizes`]), so they are not asked again here.
fn identifier_array(place: &Place<'_>, property: &Property) -> Checked {
    of_type(place, property, ValueType::Array)?;
    place.ensure(has_identifier_media_type(property), || {
        format!("requires `contentMediaType` to be `{IDENTIFIER_MEDIA_TYPE}`")
    })
}

/// The conditions on a property as a whole: an object's members each with a `position`, an
/// object with `properties` and `additionalProperties` unless it is a `$ref`, and an array
/// with what its kind takes.
fn property_conditions(place: &Place<'_>, property: &Property) -> Checked {
    if is_of_type(property, ValueType::Object) {
        if let Some(members) = &property.properties {
            place.at("properties", |place| {
                for (name, member) in members.iter() {
                    place.at(name, |place| {
                        place.requires(member.position.is_some(), "position")
                    })?;
                }
                Ok(())
            })?;
        }
    }
    if (property.value_type.is_none() || is_of_type(property, ValueType::Object))
        && property.reference.is_none()
    {
        place.requires(property.properties.is_some(), "properties")?;
        place.requires(
            property.additional_properties.is_some(),
            "additionalProperties",
        )?;
    }
    if is_of_type(property, ValueType::Array) {
        if property.byte_array.is_some() {
            place.excludes(property.items.is_some(), "items")?;
        } else {
            place.excludes(property.content_media_type.is_some(), "contentMediaType")?;
            place.requires(property.items.is_some(), "items")?;
            place.requires(property.max_items.is_some(), "maxItems")?;
        }
    }
    Ok(())
}

/// The kinds an element of a typed array may be, beside an integer type.
const ELEMENT_TYPES: [ValueType; 4] = [
    ValueType::Number,
    ValueType::String,
    ValueType::Boolean,
    ValueType::Array,
];

/// The element of a typed array: its keywords, their values, and the ones each needs.
fn array_item(place: &Place<'_>, items: &Property) -> Checked {
    // An element without a `type` is refused below, by the kinds an element may be
    for keyword in items.declared_keywords() {
        place.ensure(ARRAY_ITEM_KEYS.contains(&keyword), || {
            format!("the element of an array does not take `{keyword}`")
        })?;
    }
    let element_type = match &items.value_type {
        Some(ValueTypes::One(element_type)) => Some(*element_type),
        _ => None,
    };
    // An element of `integer`, which names no type, is refused with the others below, as a
    // property's is (`integer_type`)
    place.at("type", |place| {
        place.ensure(
            element_type.is_some_and(|element_type| {
                element_type.is_whole_number() || ELEMENT_TYPES.contains(&element_type)
            }),
            || "an element is an integer, a number, a string, a boolean or bytes".to_string(),
        )
    })?;
    if let Some(members) = &items.allowed_values {
        place.at("enum", |place| {
            place.count(members.len(), 1, None)?;
            place.distinct_values(members)
        })?;
    }
    if let Some(distinct_from) = &items.distinct_from {
        place.at("distinctFrom", |place| place.short_text(distinct_from))?;
    }
    if let Some(max_bytes) = items.max_bytes {
        place.at("maxBytes", |place| {
            place.ensure(max_bytes >= 1, || "is at least 1".to_string())
        })?;
    }
    if let Some(reference) = &items.refers_to {
        place.at("refersTo", |place| {
            references::refers_to(place, reference)?;
            place.at("type", |place| {
                place.ensure(
                    !matches!(
                        reference.target,
                        Some(OneOrMany::One(ReferenceTarget::IdentityPublicKey))
                    ),
                    || "an element may not refer to an identity public key".to_string(),
                )
            })
        })?;
    }
    value_keywords(place, items)?;
    integer_type(place, items)?;
    if items.refers_to.is_some() || items.distinct_from.is_some() {
        identifier_array(place, items)?;
    }
    if items.max_bytes.is_some() {
        place.at("maxBytes", |place| of_type(place, items, ValueType::String))?;
    }
    if items.byte_array.is_some() {
        place.at("byteArray", |place| {
            type_when_declared(place, items, ValueType::Array)
        })?;
    }
    if has_identifier_media_type(items) {
        place.at("contentMediaType", |place| identifier_sizes(place, items))?;
    }
    patterned_length(place, items)?;
    if element_type == Some(ValueType::Array) {
        place.excludes(items.allowed_values.is_some(), "enum")?;
        place.requires(items.byte_array.is_some(), "byteArray")?;
    }
    if let (Some(element_type), Some(members)) = (element_type, &items.allowed_values) {
        place.at("enum", |place| {
            for (index, member) in members.iter().enumerate() {
                place.at(index, |place| {
                    place.ensure(is_of_element_type(member, element_type), || {
                        format!("a member is not of type `{}`", element_type.name())
                    })
                })?;
            }
            Ok(())
        })?;
    }
    // The bounds of an integer element are whole numbers of its type (`integer_type`)
    Ok(())
}

/// Whether `number` is an integer as the schema check reads one: a float with no fraction is.
fn is_integer_number(number: Number) -> bool {
    json_number(number).is_some_and(|number| is_integer(&number))
}

/// Whether `member`, a member of an element's `enum`, is of `element_type`.
fn is_of_element_type(member: &Literal, element_type: ValueType) -> bool {
    match element_type {
        ValueType::String => matches!(member, Literal::Text(_)),
        ValueType::Boolean => matches!(member, Literal::Boolean(_)),
        ValueType::Number => matches!(
            member,
            Literal::Unsigned(_) | Literal::Signed(_) | Literal::Float(_)
        ),
        integer if integer.is_whole_number() => match member {
            Literal::Unsigned(_) | Literal::Signed(_) => true,
            Literal::Float(number) => is_integer_number(Number::Float(*number)),
            _ => false,
        },
        _ => true,
    }
}

/// A schema the schema check reads only for its patterns, a `contains` or a system
/// property's: each `pattern` compiles, down `items`, `contains` and `properties`.
fn compiled_patterns(place: &Place<'_>, property: &Property) -> Checked {
    if let Some(pattern) = &property.pattern {
        place.at("pattern", |place| compiled_pattern(place, pattern))?;
    }
    for (keyword, below) in [("items", &property.items), ("contains", &property.contains)] {
        if let Some(below) = below {
            place.at(keyword, |place| compiled_patterns(place, below))?;
        }
    }
    if let Some(members) = &property.properties {
        place.at("properties", |place| {
            for (name, member) in members.iter() {
                place.at(name, |place| compiled_patterns(place, member))?;
            }
            Ok(())
        })?;
    }
    Ok(())
}
