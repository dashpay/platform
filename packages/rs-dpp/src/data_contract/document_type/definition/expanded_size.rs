//! The size a contract's document types expand to when every reference to one of the
//! contract's definitions is written out in place.
//!
//! A definition shared through `$defs` is written once, and built into every document type
//! that refers to it and into every definition that does, so the bytes a contract carries do
//! not bound what its document types are built from. This measures that, from the typed
//! definitions, before anything is built: each definition is measured once, with what the
//! definitions it refers to expand to, so the measure costs the size of the contract.
//! Protocol version 16 holds a contract to `max_expanded_definitions_size` on it.

use super::v0::property::Property;
use super::v0::support::SortedMap;
use super::v0::written::{Written, WrittenShape};
use super::{DocumentTypeDefinition, SchemaDefinitions};
#[cfg(feature = "validation")]
use crate::consensus::basic::data_contract::DataContractExpandedDefinitionsSizeExceededError;
#[cfg(feature = "validation")]
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::schema::{json_pointer_of, unescape};
use crate::data_contract::serialized_version::property_names::DEFINITIONS;
use crate::data_contract::DocumentName;
#[cfg(feature = "validation")]
use crate::version::PlatformVersion;
use crate::ProtocolError;
use bincode::enc::write::SizeWriter;
use bincode::Encode;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use std::collections::BTreeMap;

/// The key a reference is written under.
const REF: &str = "$ref";

/// The bytes the document types `document_definitions` encode to, each `$ref` to one of the
/// contract's `definitions` counted at the size that definition expands to: its own encoded
/// bytes, each `$ref` it holds counted the same way. That is about what the document types
/// would encode to were every reference written out in place, the bytes of the references
/// themselves counted too.
///
/// A `$ref` that names no definition of the contract, or that leads back to a definition
/// being measured, adds nothing: registration refuses both, by its walk of the definitions.
/// Definitions no document type refers to add nothing either: no document type is built from
/// them.
pub fn expanded_definitions_size(
    document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
    definitions: Option<&SchemaDefinitions>,
) -> Result<u64, ProtocolError> {
    let expanded = match definitions {
        Some(SchemaDefinitions::V0(definitions)) => expanded_sizes(definitions)?,
        None => BTreeMap::new(),
    };
    let mut total: u64 = 0;
    for DocumentTypeDefinition::V0(definition) in document_definitions.values() {
        total = total.saturating_add(encoded_size(definition)?);
        for name in referred_definitions(definition) {
            total = total.saturating_add(expanded.get(name.as_str()).copied().unwrap_or(0));
        }
    }
    Ok(total)
}

/// The refusal of a contract whose document types `document_definitions`, with the contract's
/// `definitions`, expand past `max_expanded_definitions_size` ([`expanded_definitions_size`]):
/// `None` where they are within it, and at a protocol version that sets no cap.
///
/// Registration and update run it before anything of the definitions is built, and a mempool
/// before its parse, with the same refusal.
#[cfg(feature = "validation")]
pub fn first_expanded_definitions_size_error(
    document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
    definitions: Option<&SchemaDefinitions>,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, ProtocolError> {
    let Some(max_expanded_size) = platform_version.system_limits.max_expanded_definitions_size
    else {
        return Ok(None);
    };
    let expanded_size = expanded_definitions_size(document_definitions, definitions)?;
    Ok((expanded_size > u64::from(max_expanded_size)).then(|| {
        DataContractExpandedDefinitionsSizeExceededError::new(expanded_size, max_expanded_size)
            .into()
    }))
}

/// The size each of `definitions` expands to, by name. Each is measured once, after the
/// definitions it refers to, by a walk that keeps its own stack, so a long chain of
/// definitions referring to one another takes no stack of the thread's.
fn expanded_sizes(definitions: &SortedMap<Property>) -> Result<BTreeMap<&str, u64>, ProtocolError> {
    let referred: BTreeMap<&str, Vec<String>> = definitions
        .iter()
        .map(|(name, definition)| (name, referred_definitions(definition)))
        .collect();
    let own: BTreeMap<&str, u64> = definitions
        .iter()
        .map(|(name, definition)| Ok((name, encoded_size(definition)?)))
        .collect::<Result<_, ProtocolError>>()?;

    let mut expanded: BTreeMap<&str, u64> = BTreeMap::new();
    // A definition whose measure has begun and not ended: one reached again from within it
    // leads back to it
    let mut measuring: BTreeMap<&str, ()> = BTreeMap::new();
    for (start, _) in definitions.iter() {
        // (the definition, whether what it refers to is measured)
        let mut to_measure: Vec<(&str, bool)> = vec![(start, false)];
        while let Some((name, referred_measured)) = to_measure.pop() {
            if expanded.contains_key(name) {
                continue;
            }
            let Some(refers_to) = referred.get(name) else {
                continue;
            };
            if referred_measured {
                let mut size = own.get(name).copied().unwrap_or(0);
                for target in refers_to {
                    // A definition not yet measured here is one being measured, which this
                    // leads back to, or none of the contract's: both add nothing
                    size = size.saturating_add(expanded.get(target.as_str()).copied().unwrap_or(0));
                }
                measuring.remove(name);
                expanded.insert(name, size);
                continue;
            }
            if measuring.insert(name, ()).is_some() {
                continue;
            }
            to_measure.push((name, true));
            for target in refers_to {
                if let Some((target, _)) = referred.get_key_value(target.as_str()) {
                    if !expanded.contains_key(target) && !measuring.contains_key(target) {
                        to_measure.push((target, false));
                    }
                }
            }
        }
    }
    Ok(expanded)
}

/// The names of the contract's definitions `value` refers to, once for each `$ref` naming
/// one, in the order they are written. A `$ref` that is not `#/$defs/<name>` names none.
fn referred_definitions(value: &dyn WrittenShape) -> Vec<String> {
    let mut names = Vec::new();
    let mut to_read: Vec<Written<'_>> = vec![Written::Of(value)];
    while let Some(value) = to_read.pop() {
        match value.read() {
            Written::Map(entries) => {
                for (key, value) in entries.into_iter().rev() {
                    let value = value.read();
                    match value {
                        Written::Scalar(Some(uri)) if key == REF => {
                            if let Some(name) = definition_named(uri) {
                                names.push(name);
                            }
                        }
                        Written::Map(_) | Written::Array(_) => to_read.push(value),
                        Written::Scalar(_) | Written::Of(_) => {}
                    }
                }
            }
            Written::Array(elements) => {
                for element in elements.into_iter().rev() {
                    let element = element.read();
                    if matches!(element, Written::Map(_) | Written::Array(_)) {
                        to_read.push(element);
                    }
                }
            }
            Written::Scalar(_) | Written::Of(_) => {}
        }
    }
    names.reverse();
    names
}

/// The definition `uri` names: `<name>` of `#/$defs/<name>`, its escapes read.
fn definition_named(uri: &str) -> Option<String> {
    let pointer = json_pointer_of(uri)?.strip_prefix('/')?;
    let (first, name) = pointer.split_once('/')?;
    if *unescape(first) != *DEFINITIONS || name.contains('/') {
        return None;
    }
    Some(unescape(name).into_owned())
}

/// The bytes `value` encodes to, counted without writing them.
fn encoded_size(value: &impl Encode) -> Result<u64, ProtocolError> {
    let mut written = SizeWriter::default();
    bincode::encode_into_writer(value, &mut written, PLATFORM_BINCODE_CONFIG).map_err(|error| {
        ProtocolError::PlatformSerializationError(format!(
            "unable to size a typed definition: {error}"
        ))
    })?;
    Ok(written.bytes_written as u64)
}

#[cfg(all(test, feature = "json-conversion"))]
mod tests {
    use super::*;
    use crate::version::PlatformVersion;
    use platform_value::Value;
    use serde_json::json;

    fn encoded(value: &impl Encode) -> u64 {
        bincode::encode_to_vec(value, PLATFORM_BINCODE_CONFIG)
            .expect("expected to encode")
            .len() as u64
    }

    fn document_type(schema: serde_json::Value) -> DocumentTypeDefinition {
        DocumentTypeDefinition::try_from_schema(&Value::from(schema), PlatformVersion::latest())
            .expect("expected the schema to read as a definition")
    }

    fn definitions(schema_defs: serde_json::Value) -> SchemaDefinitions {
        let schema_defs = Value::from(schema_defs)
            .into_btree_string_map()
            .expect("expected a map of definitions");
        SchemaDefinitions::try_from_schema_defs(&schema_defs, PlatformVersion::latest())
            .expect("expected the `$defs` to read as definitions")
    }

    fn own_size(definitions: &SchemaDefinitions, name: &str) -> u64 {
        let SchemaDefinitions::V0(entries) = definitions;
        let (_, definition) = entries
            .iter()
            .find(|(entry, _)| *entry == name)
            .expect("expected the definition");
        encoded(definition)
    }

    fn referring(name: &str, position: u32) -> serde_json::Value {
        json!({ "$ref": format!("#/$defs/{name}"), "position": position })
    }

    fn object(properties: serde_json::Value) -> serde_json::Value {
        json!({ "type": "object", "properties": properties, "additionalProperties": false })
    }

    /// A document type refers to a definition that refers to another twice: the second is
    /// counted each time it is referred to, through the first. Each document type that refers
    /// to the first counts all of it again, and one that refers to none counts its own bytes.
    #[test]
    fn should_count_each_reference_at_the_size_its_definition_expands_to() {
        let shared = definitions(json!({
            "leaf": object(json!({ "v": { "type": "integer", "position": 0 } })),
            "twice": object(json!({ "a": referring("leaf", 0), "b": referring("leaf", 1) })),
        }));
        let leaf = own_size(&shared, "leaf");
        let twice = own_size(&shared, "twice") + 2 * leaf;

        let referring_type = document_type(object(json!({ "p": referring("twice", 0) })));
        let plain_type = document_type(object(json!({ "q": { "type": "string", "position": 0 } })));
        let document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition> = [
            ("one".to_string(), referring_type.clone()),
            ("two".to_string(), referring_type.clone()),
            ("plain".to_string(), plain_type.clone()),
        ]
        .into_iter()
        .collect();
        let DocumentTypeDefinition::V0(referring_v0) = &referring_type;
        let DocumentTypeDefinition::V0(plain_v0) = &plain_type;

        assert_eq!(
            expanded_definitions_size(&document_definitions, Some(&shared))
                .expect("expected to measure"),
            2 * (encoded(referring_v0) + twice) + encoded(plain_v0)
        );
        // Without the contract's definitions the references name nothing, and add nothing
        assert_eq!(
            expanded_definitions_size(&document_definitions, None).expect("expected to measure"),
            2 * encoded(referring_v0) + encoded(plain_v0)
        );
    }

    /// A reference to a definition the contract does not have, and one leading back to a
    /// definition being measured, add nothing: registration refuses both, by its walk.
    #[test]
    fn should_add_nothing_for_a_reference_to_no_definition_or_back_to_one_being_measured() {
        let cyclic = definitions(json!({
            "a": object(json!({ "next": referring("b", 0) })),
            "b": object(json!({ "back": referring("a", 0), "gone": referring("missing", 1) })),
        }));
        let referring_type = document_type(object(json!({ "p": referring("a", 0) })));
        let DocumentTypeDefinition::V0(referring_v0) = &referring_type;
        let document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition> =
            [("one".to_string(), referring_type.clone())]
                .into_iter()
                .collect();
        assert_eq!(
            expanded_definitions_size(&document_definitions, Some(&cyclic))
                .expect("expected to measure"),
            encoded(referring_v0) + own_size(&cyclic, "a") + own_size(&cyclic, "b")
        );
    }

    /// A chain of definitions, each referring to the next, is measured once each, by a walk
    /// that keeps its own stack: 4,000 of them on a test thread's stack.
    #[test]
    fn should_measure_a_long_chain_of_definitions_once_each_without_the_threads_stack() {
        let count = 4_000;
        let chain: serde_json::Map<String, serde_json::Value> = (0..count)
            .map(|link| {
                let properties = if link + 1 < count {
                    json!({ "next": referring(&format!("d{}", link + 1), 0) })
                } else {
                    json!({ "end": { "type": "integer", "position": 0 } })
                };
                (format!("d{link}"), object(properties))
            })
            .collect();
        let chain = definitions(serde_json::Value::Object(chain));
        let referring_type = document_type(object(json!({ "p": referring("d0", 0) })));
        let DocumentTypeDefinition::V0(referring_v0) = &referring_type;
        let document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition> =
            [("one".to_string(), referring_type.clone())]
                .into_iter()
                .collect();
        let links: u64 = (0..count)
            .map(|link| own_size(&chain, &format!("d{link}")))
            .sum();
        assert_eq!(
            expanded_definitions_size(&document_definitions, Some(&chain))
                .expect("expected to measure"),
            encoded(referring_v0) + links
        );
    }

    /// A reference names a definition as `#/$defs/<name>` alone, its escapes read; a pointer
    /// into a definition, or anywhere else, names none.
    #[test]
    fn should_read_the_definition_a_reference_names() {
        assert_eq!(definition_named("#/$defs/a").as_deref(), Some("a"));
        assert_eq!(
            definition_named("#/$defs/a~1b~0c").as_deref(),
            Some("a/b~c")
        );
        assert_eq!(definition_named("#/$defs/a/properties/b"), None);
        assert_eq!(definition_named("#/properties/a"), None);
        assert_eq!(definition_named("#/$defs"), None);
        assert_eq!(definition_named("#/~0defs/a"), None);
        assert_eq!(definition_named("#/%24defs/a"), None);
        assert_eq!(definition_named("$defs/a"), None);
    }

    /// Protocol version 16 refuses a contract whose document types expand past
    /// `max_expanded_definitions_size`, with the size they expand to; one within it, and every
    /// contract at a version that sets no cap, is refused nothing.
    #[cfg(feature = "validation")]
    #[test]
    fn should_refuse_document_types_expanding_past_the_cap_where_one_is_set() {
        use crate::consensus::basic::BasicError;

        let latest = PlatformVersion::latest();
        let max = latest
            .system_limits
            .max_expanded_definitions_size
            .expect("expected the latest version to cap expanded definitions");
        let shared = definitions(json!({
            "leaf": object(json!({ "v": { "type": "integer", "position": 0 } })),
        }));
        let referring_type = document_type(object(json!({ "p": referring("leaf", 0) })));
        let document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition> =
            [("one".to_string(), referring_type)].into_iter().collect();
        let size = expanded_definitions_size(&document_definitions, Some(&shared))
            .expect("expected to measure");
        assert!(size < u64::from(max));
        assert_eq!(
            first_expanded_definitions_size_error(&document_definitions, Some(&shared), latest)
                .expect("expected to check"),
            None
        );

        let mut lowered = latest.clone();
        lowered.system_limits.max_expanded_definitions_size = Some(size as u32 - 1);
        let refusal =
            first_expanded_definitions_size_error(&document_definitions, Some(&shared), &lowered)
                .expect("expected to check");
        assert!(
            matches!(
                &refusal,
                Some(ConsensusError::BasicError(
                    BasicError::DataContractExpandedDefinitionsSizeExceededError(error)
                )) if error.expanded_size() == size && error.max_expanded_size() == size as u32 - 1
            ),
            "{refusal:?}"
        );

        let mut uncapped = lowered.clone();
        uncapped.system_limits.max_expanded_definitions_size = None;
        assert_eq!(
            first_expanded_definitions_size_error(&document_definitions, Some(&shared), &uncapped)
                .expect("expected to check"),
            None
        );
        for protocol_version in 1..16 {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the version");
            assert_eq!(
                platform_version.system_limits.max_expanded_definitions_size, None,
                "protocol version {protocol_version}"
            );
        }
    }
}
