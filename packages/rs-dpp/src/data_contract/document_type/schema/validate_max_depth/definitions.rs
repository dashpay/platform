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

use super::shared_definitions::SharedDefinitions;
use super::v2::{
    cycle_error, invalid_ref_error, max_depth_exceeded, not_a_json_pointer, ref_refused,
    unresolved_json_pointer,
};
use super::MaxDepthValidationResult;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::v0::written::{Written, WrittenShape};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property_names;
use crate::data_contract::document_type::schema::{array_index, json_pointer_of};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::serialized_version::property_names as contract_property_names;
use crate::validation::ConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

/// The key a schema walk follows a reference under.
pub(super) const REF: &str = "$ref";

#[cfg(test)]
thread_local! {
    /// How many times the walk ran on this thread.
    static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times the walk of a definition ran on this thread, for the tests that hold a
/// contract to being answered without one walk for each of its document types.
#[cfg(test)]
pub(crate) fn definition_walks() -> usize {
    WALKS.with(|walks| walks.get())
}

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
            Ok(walk_written_v2(&root, max_allowed_depth(platform_version)))
        }
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_definition_max_depth".to_string(),
            known_versions: vec![2],
            received: version,
        }),
    }
}

/// The first error [`validate_definition_max_depth`] gives the document types
/// `document_definitions` of one contract, each walked in turn with the contract's
/// `definitions`: `None` where it accepts them all.
///
/// The walk enters the definitions whole for each document type. Here they are read once
/// ([`SharedDefinitions`]), and a document type they show the walk accepts is not walked. Any
/// other is, and the walk gives the error, so the answer is the walk's. A contract no longer
/// costs the number of its document types times the size of its definitions: its maps and
/// lists are each read once. Following a `$ref` still costs what the maps on its way are wide,
/// once for each distinct `$ref` into the definitions.
pub(crate) fn first_definition_max_depth_error<'a>(
    document_definitions: impl IntoIterator<Item = &'a DocumentTypeDefinitionV0>,
    definitions: Option<&'a SortedMap<Property>>,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, ProtocolError> {
    let mut document_definitions = document_definitions.into_iter().peekable();
    if document_definitions.peek().is_none() {
        return Ok(None);
    }
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_max_depth
    {
        2 => {}
        // Refused as the walk of one definition refuses it, which this stands in for
        version => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_definition_max_depth".to_string(),
                known_versions: vec![2],
                received: version,
            })
        }
    }
    let max_allowed_depth = max_allowed_depth(platform_version);
    let mut shared =
        definitions.and_then(|definitions| SharedDefinitions::read(definitions, max_allowed_depth));
    for definition in document_definitions {
        let root = Enriched::new(Some(definition), definitions, platform_version)?;
        if shared.as_mut().is_some_and(|shared| shared.accepts(&root)) {
            continue;
        }
        let walked = walk_written_v2(&root, max_allowed_depth);
        if let Some(error) = walked.errors.into_iter().next() {
            return Ok(Some(error));
        }
    }
    Ok(None)
}

/// The same shortcut as the contract walk, taken lazily as each type reaches
/// registration's depth check. Only the definitions are shared: a pointer in them
/// can lead into a different root each time.
#[cfg(feature = "validation")]
#[derive(Default)]
pub(in crate::data_contract::document_type) struct DefinitionDepth<'a>(
    Option<SharedDefinitions<'a>>,
);

#[cfg(feature = "validation")]
impl<'a> DefinitionDepth<'a> {
    /// A negative answer always leaves the verdict and first error to the exact walk.
    pub(in crate::data_contract::document_type) fn accepts(
        &mut self,
        definition: &DocumentTypeDefinitionV0,
        definitions: &'a SortedMap<Property>,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        if platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .validate_max_depth
            != 2
        {
            return Ok(false);
        }
        if self.0.is_none() {
            self.0 = SharedDefinitions::read(definitions, max_allowed_depth(platform_version));
        }
        let Some(shared) = &mut self.0 else {
            return Ok(false);
        };
        let root = Enriched::new(Some(definition), Some(definitions), platform_version)?;
        Ok(shared.accepts(&root))
    }
}

/// The depth the walk refuses a map or a list past.
fn max_allowed_depth(platform_version: &PlatformVersion) -> usize {
    platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .max_depth as usize
}

/// The schema a definition is walked in: its own, with what the base schema adds.
pub(crate) struct Enriched<'a> {
    definition: Option<&'a DocumentTypeDefinitionV0>,
    definitions: Option<&'a SortedMap<Property>>,
    /// The definition's `required` without what the base schema drops from it.
    required: Required<'a>,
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
            required: Required(required),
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
                *value = Written::Of(&self.required);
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

/// The `required` of a document type as the base schema leaves it: a list of names, which may be
/// long, so it is written only where the walk enters it, and gives one name to a pointer.
struct Required<'a>(Vec<&'a str>);

impl WrittenShape for Required<'_> {
    fn written(&self) -> Written<'_> {
        Written::Array(
            self.0
                .iter()
                .map(|field| Written::Scalar(Some(field)))
                .collect(),
        )
    }

    fn child(&self, segment: &str) -> Option<(usize, Written<'_>)> {
        let index = array_index(segment)?;
        let field = self.0.get(index)?;
        Some((index, Written::Scalar(Some(field))))
    }
}

/// Generation 2 of the walk (`validate_max_depth_v2`) over `root`, value for value: the same
/// values entered in the same order, so the same depth, size and first error. A value the walk
/// follows a `$ref` to is known by where it stands in `root`, the place a pointer reaches. A
/// map or a list deeper than `max_allowed_depth` is refused.
pub(super) fn walk_written_v2(
    root: &dyn WrittenShape,
    max_allowed_depth: usize,
) -> ConsensusValidationResult<MaxDepthValidationResult> {
    #[cfg(test)]
    WALKS.with(|walks| walks.set(walks.get() + 1));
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
pub(super) fn is_nested(value: &Written<'_>) -> bool {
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
/// entry. Each segment asks the value it stands in for one child ([`Written::child`]), so a list
/// or a map of names on the way is not written to be searched.
pub(super) fn follow_written_pointer<'a>(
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
        let (index, value) = target.child(segment)?;
        place.push(index);
        target = value;
    }
    Some((target.read(), place))
}

/// Where the schema `enriched` and the shape [`Enriched`] gives for `definition` and
/// `definitions` first differ, value for value: `None` where they are the same, the keys of a
/// map in order, the length of a list and a text included. For the tests that hold the shape to
/// the schema written back.
///
/// It also holds, for every value of the shape a typed field gives, the child a pointer segment
/// finds in it ([`WrittenShape::child`]) to the entry or element found by writing them all: the
/// same place and the same value for each, and none for a name or an index it does not hold.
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
    let field = match &written {
        Written::Of(field) => Some(*field),
        _ => None,
    };
    match (written.read(), value) {
        (Written::Map(entries), Value::Map(map)) => {
            if entries.len() != map.len() {
                return Some(format!(
                    "{at}: {} entries given, {} written",
                    entries.len(),
                    map.len()
                ));
            }
            if let Some(difference) = field.and_then(|field| {
                child_difference(
                    field,
                    entries
                        .iter()
                        .map(|(key, entry)| (key.replace('~', "~0").replace('/', "~1"), entry)),
                    "\u{0}no such name",
                    at,
                )
            }) {
                return Some(difference);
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
            if let Some(difference) = field.and_then(|field| {
                child_difference(
                    field,
                    elements
                        .iter()
                        .enumerate()
                        .map(|(index, element)| (index.to_string(), element)),
                    &elements.len().to_string(),
                    at,
                )
            }) {
                return Some(difference);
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

/// Where the child `field` gives for a pointer segment differs from the entry or element
/// `children` holds under it, each at its place, or where `field` gives a child for `absent`,
/// a segment it holds nothing under.
#[cfg(test)]
fn child_difference<'a, 'w: 'a>(
    field: &dyn WrittenShape,
    children: impl Iterator<Item = (String, &'a Written<'w>)>,
    absent: &str,
    at: &str,
) -> Option<String> {
    for (place, (segment, expected)) in children.enumerate() {
        match field.child(&segment) {
            Some((found_place, found)) if found_place == place && same_value(&found, expected) => {}
            Some((found_place, _)) => {
                return Some(format!(
                    "{at}/{segment}: a pointer finds another value, or the value at place \
                     {found_place} where it stands at {place}"
                ));
            }
            None => return Some(format!("{at}/{segment}: a pointer finds no value")),
        }
    }
    field
        .child(absent)
        .map(|_| format!("{at}/{absent}: a pointer finds a value where there is none"))
}

/// Whether two values of a shape are the same value: the same typed field, the same text, or a
/// map or a list built in place of the same values.
#[cfg(test)]
fn same_value(one: &Written<'_>, other: &Written<'_>) -> bool {
    match (one, other) {
        (Written::Of(one), Written::Of(other)) => std::ptr::addr_eq(*one, *other),
        (Written::Scalar(one), Written::Scalar(other)) => one == other,
        (Written::Map(one), Written::Map(other)) => {
            one.len() == other.len()
                && one
                    .iter()
                    .zip(other)
                    .all(|((key, one), (other_key, other))| {
                        key == other_key && same_value(one, other)
                    })
        }
        (Written::Array(one), Written::Array(other)) => {
            one.len() == other.len()
                && one
                    .iter()
                    .zip(other)
                    .all(|(one, other)| same_value(one, other))
        }
        _ => false,
    }
}
