//! The properties of a document type read from its typed definition.
//!
//! What stands here stands where `parse_document_properties` reads the schema: which
//! properties the type has and in what order, and which of them, at any depth, are required or
//! transient. Each property is still built from the schema the definition writes back for it,
//! which the first function here hands over beside the property's name.

use crate::data_contract::document_type::class_methods::apply_required_since::DeclaredRequiredSince;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_value_error;
use crate::data_contract::document_type::class_methods::parse_typed_array::parse_typed_array_from_definition;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    keyword_on_a_typed_array, DeclaredMaxBytes, DeclaredText,
};
use crate::data_contract::document_type::definition::v0::property::{EncryptedFor, Property};
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property::{
    DocumentPropertyType, DocumentPropertyTypeParsingOptions,
};
use crate::data_contract::document_type::property_names;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// What a document type is built from when it is built from its typed definition: the
/// definition, and the definitions of its contract (`$defs`), which a property may refer to.
#[derive(Clone, Copy)]
pub(in crate::data_contract::document_type::class_methods) struct TypedSource<'a> {
    /// The definition of the document type.
    pub(in crate::data_contract::document_type::class_methods) definition:
        &'a DocumentTypeDefinitionV0,
    /// The definitions of the contract, by name.
    pub(in crate::data_contract::document_type::class_methods) definitions:
        Option<&'a SortedMap<Property>>,
}

/// A property of a definition as the walk of the properties carries it beside the schema
/// written back for it: the property, and the source its `$ref`s are resolved in.
#[derive(Clone, Copy)]
pub(in crate::data_contract::document_type::class_methods) struct TypedProperty<'a> {
    source: TypedSource<'a>,
    property: &'a Property,
}

/// Where a `$ref` has got to in a definition, one component of its path at a time.
enum Referred<'a> {
    /// At the root: the document type, with the contract's definitions beside it.
    Root,
    /// Among the contract's definitions (`$defs`).
    Definitions,
    /// Among the properties of the document type.
    PropertiesOfTheType,
    /// At a property.
    Property(&'a Property),
    /// Among the members of an object.
    Members(&'a Property),
}

impl<'a> TypedProperty<'a> {
    /// A top-level property of the document type `source` defines.
    pub(super) fn of_the_document_type(source: TypedSource<'a>, property: &'a Property) -> Self {
        TypedProperty { source, property }
    }

    /// The member `name` of this object, which the schema written back for it holds as its
    /// member number `index`. The schema is written member by member in the order the
    /// definition declares them, so the member is found at that place without a search; where
    /// it is not there, it is looked up by its name.
    pub(super) fn member_at(self, index: usize, name: &str) -> Result<Self, DataContractError> {
        let members = self.property.properties.as_ref();
        members
            .and_then(|members| members.iter().nth(index))
            .filter(|(declared, _)| *declared == name)
            .map(|(_, member)| member)
            .or_else(|| members.and_then(|members| members.get(name)))
            .map(|member| TypedProperty {
                source: self.source,
                property: &member.0,
            })
            .ok_or_else(|| {
                DataContractError::InvalidContractStructure(format!(
                    "the definition holds no member \"{name}\" its written schema holds"
                ))
            })
    }

    /// The property this one's `$ref` refers to. `schema_ref` is followed as
    /// `resolve_uri` follows it in a schema, one component of its path at a time, from the
    /// document type with the contract's definitions beside it: `#/$defs/<name>` is a
    /// definition of the contract and `#/properties/<name>` a property of the type, and from a
    /// property, `properties/<name>` is a member, `items` the elements and `contains` what a
    /// list must contain.
    ///
    /// The caller has resolved `schema_ref` in the written schema first, so one that resolves
    /// nowhere is refused there. A `$ref` that leads to something that is no property of the
    /// definition (the literal of a `const` or of an `enum`, a keyword's value) is `None`: a
    /// schema can spell a property schema in such a place, a definition holds a literal
    /// there, and the walk goes on reading the schema written back for it, as it reads a
    /// schema's.
    pub(super) fn referred(self, schema_ref: &str) -> Result<Option<Self>, DataContractError> {
        let not_a_property = || {
            DataContractError::InvalidURI(format!(
                "the ref '{schema_ref}' does not refer to a property schema"
            ))
        };
        let path = schema_ref.strip_prefix("#/").ok_or_else(not_a_property)?;
        let mut at = Referred::Root;
        // As `resolve_uri` splits it: on `/`, and on a `.` within a component
        for component in path.replace('/', ".").split('.') {
            at = match at {
                Referred::Root => match component {
                    "$defs" => Referred::Definitions,
                    property_names::PROPERTIES => Referred::PropertiesOfTheType,
                    // A keyword of the type that holds no property
                    _ => return Ok(None),
                },
                Referred::Definitions => Referred::Property(
                    self.source
                        .definitions
                        .and_then(|definitions| definitions.get(component))
                        .ok_or_else(not_a_property)?,
                ),
                Referred::PropertiesOfTheType => Referred::Property(
                    self.source
                        .definition
                        .properties
                        .get(component)
                        .ok_or_else(not_a_property)?,
                ),
                Referred::Property(property) => match component {
                    property_names::PROPERTIES => Referred::Members(property),
                    "items" => Referred::Property(
                        property
                            .items
                            .as_ref()
                            .map(|items| &items.0)
                            .ok_or_else(not_a_property)?,
                    ),
                    "contains" => Referred::Property(
                        property
                            .contains
                            .as_ref()
                            .map(|contains| &contains.0)
                            .ok_or_else(not_a_property)?,
                    ),
                    // A keyword of the property that holds no property: `const`, `enum`
                    _ => return Ok(None),
                },
                Referred::Members(object) => Referred::Property(
                    object
                        .properties
                        .as_ref()
                        .and_then(|members| members.get(component))
                        .map(|member| &member.0)
                        .ok_or_else(not_a_property)?,
                ),
            };
        }
        Ok(match at {
            Referred::Property(property) => Some(TypedProperty {
                source: self.source,
                property,
            }),
            // The definitions, the properties of the type or the members of an object, which
            // are no property themselves
            _ => None,
        })
    }

    /// The typed array the property declares, `None` where it declares none, as
    /// `parse_typed_array` decides it from the property's schema. `inner_properties` is that
    /// schema.
    pub(super) fn typed_array(
        self,
        inner_properties: &BTreeMap<String, &Value>,
        options: &DocumentPropertyTypeParsingOptions,
        platform_version: &PlatformVersion,
    ) -> Result<Option<DocumentPropertyType>, DataContractError> {
        parse_typed_array_from_definition(
            self.property,
            inner_properties,
            options,
            platform_version,
        )
    }

    /// The type of the property where it is not a typed array, as
    /// `DocumentPropertyType::try_from_value_map` decides it from the property's schema.
    pub(super) fn property_type(
        self,
        options: &DocumentPropertyTypeParsingOptions,
    ) -> Result<DocumentPropertyType, DataContractError> {
        DocumentPropertyType::try_from_definition(self.property, options)
    }

    /// The keyword `declared` reads off a property, where this one declares it: on the
    /// property, or, for a typed array, on its `items`, and then refused on the array itself as
    /// `typed_array_items_keyword` refuses it in a schema.
    fn element_keyword<T>(
        self,
        property_type: &DocumentPropertyType,
        keyword: &str,
        binds: &str,
        declared: impl Fn(&'a Property) -> Option<T>,
    ) -> Result<Option<T>, DataContractError> {
        if !matches!(property_type, DocumentPropertyType::TypedArray(_)) {
            return Ok(declared(self.property));
        }
        if declared(self.property).is_some() {
            return Err(keyword_on_a_typed_array(keyword, binds));
        }
        Ok(self
            .property
            .items
            .as_ref()
            .and_then(|items| declared(&items.0)))
    }

    /// `maxBytes`, as the definition holds it for a property of the type `property_type`.
    pub(super) fn max_bytes(
        self,
        property_type: &DocumentPropertyType,
    ) -> Result<Option<DeclaredMaxBytes<'a>>, DataContractError> {
        Ok(self
            .element_keyword(
                property_type,
                property_names::MAX_BYTES,
                "bounds every element",
                |property| property.max_bytes,
            )?
            .map(DeclaredMaxBytes::Typed))
    }

    /// `distinctFrom`, as the definition holds it for a property of the type `property_type`.
    pub(super) fn distinct_from(
        self,
        property_type: &DocumentPropertyType,
    ) -> Result<Option<DeclaredText<'a>>, DataContractError> {
        Ok(self
            .element_keyword(
                property_type,
                property_names::DISTINCT_FROM,
                "applies to every element",
                |property| property.distinct_from.as_deref(),
            )?
            .map(DeclaredText::Typed))
    }

    /// The property of the definition, for a reader that takes several of its keywords.
    pub(super) fn property(self) -> &'a Property {
        self.property
    }

    /// `encryptedFor`, as the definition holds it.
    pub(super) fn encrypted_for(self) -> Option<&'a EncryptedFor> {
        self.property.encrypted_for.as_ref()
    }

    /// `requiredSince`, as the definition holds it.
    pub(super) fn required_since(self) -> Option<DeclaredRequiredSince<'static>> {
        self.property
            .required_since
            .map(DeclaredRequiredSince::Typed)
    }
}

/// A top-level property in the order of the positions: its name, the position it declares, the
/// schema the definition writes back for it, and the property of the definition.
pub(super) type PositionedProperty<'a, 'd> = (String, u64, &'a Value, &'d Property);

/// The top-level properties in the order of their positions, those at the same position in the
/// order they are declared, as `Value::inner_optional_index_map` orders the properties of a
/// schema. `schema_map` is the schema the definition writes back.
///
/// A property without a position is refused with the error the reader of a schema gives, in the
/// order it meets them: the first one declared.
pub(super) fn in_position_order<'a, 'd>(
    definition: &'d DocumentTypeDefinitionV0,
    schema_map: &'a [(Value, Value)],
) -> Result<Vec<PositionedProperty<'a, 'd>>, ProtocolError> {
    // The schema is written from the definition, property by property in the order they are
    // declared: the two are read side by side
    let mut written_properties =
        Value::get_optional_from_map(schema_map, property_names::PROPERTIES)
            .and_then(Value::as_map)
            .into_iter()
            .flatten();
    let not_the_written_schema = |name: &str| {
        ProtocolError::CorruptedCodeExecution(format!(
            "the schema written from a definition does not hold the property \"{name}\" where \
             the definition declares it"
        ))
    };
    let mut ordered = Vec::with_capacity(definition.properties.len());
    for (name, property) in definition.properties.iter() {
        let written = match written_properties.next() {
            Some((written_name, written)) if written_name.as_text() == Some(name) => written,
            _ => return Err(not_the_written_schema(name)),
        };
        let position = match property.position {
            Some(position) => position,
            // The schema written back holds no position either: its reader's refusal
            None => written
                .get_integer::<u64>(property_names::POSITION)
                .map_err(consensus_or_protocol_value_error)?,
        };
        ordered.push((name.to_string(), position, written, property));
    }
    if let Some((written_name, _)) = written_properties.next() {
        return Err(not_the_written_schema(
            written_name
                .as_text()
                .unwrap_or("of another kind than a name"),
        ));
    }
    // Stable, as the reader's sort of a schema's properties is
    ordered.sort_by_key(|(_, position, _, _)| *position);
    Ok(ordered)
}

/// The properties the type requires, at any depth: the names its `required` lists, and those
/// the `required` of each object lists, written `object.member`. As
/// `Value::inner_recursive_optional_array_of_strings` collects them from a schema, an object
/// reached through a `$ref` or held by a list is not looked into.
pub(super) fn required_fields(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    let mut required: BTreeSet<String> = definition.required.iter().flatten().cloned().collect();
    for (name, property) in definition.properties.iter() {
        required_members(&format!("{name}."), property, &mut required);
    }
    required
}

fn required_members(prefix: &str, property: &Property, required: &mut BTreeSet<String>) {
    required.extend(
        property
            .required
            .iter()
            .flatten()
            .map(|name| format!("{prefix}{name}")),
    );
    for (name, member) in property
        .properties
        .iter()
        .flat_map(|members| members.iter())
    {
        required_members(&format!("{prefix}{name}."), &member.0, required);
    }
}

/// The properties the type does not store with a document (`transient`). Only the document
/// type lists any: an object of a definition has no such keyword.
pub(super) fn transient_fields(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    definition.transient.iter().flatten().cloned().collect()
}
