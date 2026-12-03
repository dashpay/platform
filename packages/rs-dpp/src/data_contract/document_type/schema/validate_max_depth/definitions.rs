//! The depth, `$ref` cycle and reference walk of [`validate_max_depth`](super::validate_max_depth)
//! over the schema a document type definition writes back to, read off the definition.
//!
//! Registration walks a document type's schema with the base schema added
//! (`DocumentType::enrich_with_base_schema`): the schema, its `required` without the system
//! timestamps, then `$schema`, then the contract's `$defs`. A type built from its definition is
//! held to the walk of the schema its definition writes back to. This walk gives that answer
//! from the definition and the contract's definitions, through the shape they are written in
//! ([`WrittenShape`]), without writing them: the same depth, size and first error, in the same
//! order, a `$ref` anywhere in them (a property's, or a key `$ref` in a literal or a map of
//! names) followed as the schema walk follows it.

use super::v2::{
    cycle_error, invalid_ref_error, max_depth_exceeded, not_a_json_pointer, ref_refused,
    unresolved_json_pointer,
};
use super::MaxDepthValidationResult;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::v0::written::{Written, WrittenShape};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property_names;
use crate::data_contract::document_type::schema::{array_index, json_pointer_of, unescape};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::serialized_version::property_names as contract_property_names;
use crate::validation::ConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

/// The key a schema walk follows a reference under.
const REF: &str = "$ref";

/// The walk of the schema `definition` writes back to with the base schema added, the contract's
/// `definitions` as its `$defs`: what [`validate_max_depth`](super::validate_max_depth) answers on
/// that schema. Without `definition`, the schema a contract of tokens alone is walked in: the
/// base schema added to an empty document schema.
///
/// Only generation 2 of the walk (protocol version 15 on) has this form: a definition is built
/// from protocol version 16.
pub(crate) fn validate_definition_max_depth(
    definition: Option<&DocumentTypeDefinitionV0>,
    definitions: Option<&SortedMap<Property>>,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<MaxDepthValidationResult>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_max_depth
    {
        2 => {
            let root = Enriched::new(definition, definitions, platform_version)?;
            Ok(validate_written_max_depth_v2(&root, platform_version))
        }
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_definition_max_depth".to_string(),
            known_versions: vec![2],
            received: version,
        }),
    }
}

/// The schema a definition is walked in: its own, with what the base schema adds.
pub(crate) struct Enriched<'a> {
    definition: Option<&'a DocumentTypeDefinitionV0>,
    definitions: Option<&'a SortedMap<Property>>,
    /// The definition's `required` without what the base schema drops from it.
    required: Vec<&'a str>,
    /// The `$schema` the base schema adds.
    schema_uri: &'static str,
}

impl<'a> Enriched<'a> {
    pub(crate) fn new(
        definition: Option<&'a DocumentTypeDefinitionV0>,
        definitions: Option<&'a SortedMap<Property>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut required = Vec::new();
        for field in definition
            .and_then(|definition| definition.required.as_ref())
            .into_iter()
            .flatten()
        {
            if !DocumentType::base_schema_drops_from_required(field, platform_version)? {
                required.push(field.as_str());
            }
        }
        Ok(Enriched {
            definition,
            definitions,
            required,
            schema_uri: DocumentType::base_schema_uri(platform_version)?,
        })
    }
}

impl WrittenShape for Enriched<'_> {
    fn written(&self) -> Written<'_> {
        // A group of keywords is written as an object, so the definition's entries are those
        let mut entries = match self.definition.map(|definition| definition.written()) {
            Some(Written::Map(entries)) => entries,
            _ => Vec::new(),
        };
        for (key, value) in entries.iter_mut() {
            if *key == property_names::REQUIRED {
                *value = Written::Array(
                    self.required
                        .iter()
                        .map(|field| Written::Scalar(Some(field)))
                        .collect(),
                );
            }
        }
        entries.push(("$schema", Written::Scalar(Some(self.schema_uri))));
        if let Some(definitions) = self.definitions {
            entries.push((
                contract_property_names::DEFINITIONS,
                Written::Of(definitions),
            ));
        }
        Written::Map(entries)
    }
}

/// Generation 2 of the walk (`validate_max_depth_v2`) over `root`, value for value: the same
/// values entered in the same order, so the same depth, size and first error. A value the walk
/// follows a `$ref` to is known by where it stands in `root`, the place a pointer reaches.
fn validate_written_max_depth_v2(
    root: &dyn WrittenShape,
    platform_version: &PlatformVersion,
) -> ConsensusValidationResult<MaxDepthValidationResult> {
    let max_allowed_depth = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .max_depth as usize;
    let mut values_depth_queue: Vec<(Written<'_>, usize)> = vec![(Written::Of(root), 0)];
    let mut max_reached_depth: usize = 0;
    let mut visited: BTreeSet<Vec<usize>> = BTreeSet::new();

    let mut size: u64 = 1; // the root is a value

    while let Some((value, depth)) = values_depth_queue.pop() {
        match value.read() {
            Written::Map(entries) => {
                let new_depth = depth + 1;
                if new_depth > max_allowed_depth {
                    return max_depth_exceeded(max_allowed_depth, max_reached_depth, size);
                }
                if max_reached_depth < new_depth {
                    max_reached_depth = new_depth
                }
                for (key, value) in entries {
                    size += 1;
                    let value = value.read();
                    if key == REF {
                        if let Written::Scalar(Some(uri)) = value {
                            let (resolved, place) = match resolve_json_pointer(root, uri) {
                                Ok(resolved) => resolved,
                                Err(error) => {
                                    return ref_refused(
                                        max_reached_depth,
                                        size,
                                        invalid_ref_error(uri, error),
                                    );
                                }
                            };
                            // A scalar target adds no depth, so it is not walked
                            if !is_nested(&resolved) {
                                continue;
                            }
                            if visited.contains(&place) {
                                return ref_refused(max_reached_depth, size, cycle_error(uri));
                            }
                            visited.insert(place);
                            values_depth_queue.push((resolved, new_depth));
                            continue;
                        }
                    }
                    if is_nested(&value) {
                        values_depth_queue.push((value, new_depth))
                    }
                }
            }
            Written::Array(elements) => {
                let new_depth = depth + 1;
                if new_depth > max_allowed_depth {
                    return max_depth_exceeded(max_allowed_depth, max_reached_depth, size);
                }
                if max_reached_depth < new_depth {
                    max_reached_depth = new_depth
                }
                for element in elements {
                    size += 1;
                    let element = element.read();
                    if is_nested(&element) {
                        values_depth_queue.push((element, new_depth))
                    }
                }
            }
            _ => {}
        }
    }

    ConsensusValidationResult::new_with_data(MaxDepthValidationResult {
        depth: max_reached_depth as u16, // Not possible this is bigger than u16 max
        size,
    })
}

/// Whether `value`, read, holds values: a map or a list.
fn is_nested(value: &Written<'_>) -> bool {
    matches!(value, Written::Map(_) | Written::Array(_))
}

/// The value the `$ref` `uri` points at in `root`, and where it stands: the place of each value
/// on the way in the map or list holding it. Refused as the schema walk refuses it.
fn resolve_json_pointer<'a>(
    root: &'a dyn WrittenShape,
    uri: &str,
) -> Result<(Written<'a>, Vec<usize>), DataContractError> {
    let pointer = json_pointer_of(uri).ok_or_else(|| not_a_json_pointer(uri))?;
    follow_written_pointer(root, pointer).ok_or_else(|| unresolved_json_pointer(uri))
}

/// [`follow_json_pointer`](crate::data_contract::document_type::schema::follow_json_pointer)
/// over the shape `root` is written in: `~1` is `/` and `~0` is `~` in a segment, an array index
/// has no sign and no leading zero, and a segment naming a repeated map key reaches its last
/// entry.
fn follow_written_pointer<'a>(
    root: &'a dyn WrittenShape,
    pointer: &str,
) -> Option<(Written<'a>, Vec<usize>)> {
    let Some(pointer) = pointer.strip_prefix('/') else {
        return pointer
            .is_empty()
            .then(|| (Written::Of(root).read(), Vec::new()));
    };
    let mut target = Written::Of(root);
    let mut place = Vec::new();
    for segment in pointer.split('/') {
        let (index, value) = match target.read() {
            Written::Map(entries) => {
                let key = unescape(segment);
                let index = entries.iter().rposition(|(entry, _)| **entry == *key)?;
                (index, entries.into_iter().nth(index)?.1)
            }
            Written::Array(elements) => {
                let index = array_index(segment)?;
                (index, elements.into_iter().nth(index)?)
            }
            _ => return None,
        };
        place.push(index);
        target = value;
    }
    Some((target.read(), place))
}

/// Where the schema `enriched` and the shape [`Enriched`] gives for `definition` and
/// `definitions` first differ, value for value: `None` where they are the same, the keys of a
/// map in order, the length of a list and a text included. For the tests that hold the shape to
/// the schema written back.
#[cfg(test)]
pub(crate) fn written_difference(
    definition: Option<&DocumentTypeDefinitionV0>,
    definitions: Option<&SortedMap<Property>>,
    enriched: &platform_value::Value,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let root = match Enriched::new(definition, definitions, platform_version) {
        Ok(root) => root,
        Err(error) => return Some(format!("no shape: {error}")),
    };
    shape_difference(Written::Of(&root), enriched, "#")
}

#[cfg(test)]
fn shape_difference(
    written: Written<'_>,
    value: &platform_value::Value,
    at: &str,
) -> Option<String> {
    use platform_value::Value;
    match (written.read(), value) {
        (Written::Map(entries), Value::Map(map)) => {
            if entries.len() != map.len() {
                return Some(format!(
                    "{at}: {} entries given, {} written",
                    entries.len(),
                    map.len()
                ));
            }
            entries
                .into_iter()
                .zip(map)
                .find_map(|((key, written), (written_key, value))| {
                    if written_key.as_text() != Some(key) {
                        return Some(format!("{at}: key {key} given, {written_key:?} written"));
                    }
                    shape_difference(written, value, &format!("{at}/{key}"))
                })
        }
        (Written::Array(elements), Value::Array(values)) => {
            if elements.len() != values.len() {
                return Some(format!(
                    "{at}: {} elements given, {} written",
                    elements.len(),
                    values.len()
                ));
            }
            elements
                .into_iter()
                .zip(values)
                .enumerate()
                .find_map(|(index, (written, value))| {
                    shape_difference(written, value, &format!("{at}/{index}"))
                })
        }
        (Written::Scalar(text), value) if !value.is_map() && !value.is_array() => {
            (text != value.as_text()).then(|| format!("{at}: {text:?} given, {value:?} written"))
        }
        (_, value) => Some(format!(
            "{at}: another kind of value given, {value:?} written"
        )),
    }
}
