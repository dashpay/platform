//! The properties of a document type read from its typed definition.
//!
//! What stands here stands where `parse_document_properties` reads the schema: which
//! properties the type has and in what order, and which of them, at any depth, are required or
//! transient. The walk of the properties of a definition (`insert_defined_values`) reads each
//! property and each member of an object from the definition, and a `$ref` leads it to the
//! contract's typed definition the reference names, the only schema a `$ref` of a definition may
//! name. It reads no schema.

use super::cycle_error;
use crate::data_contract::document_type::class_methods::apply_required_since::DeclaredRequiredSince;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_value_error;
use crate::data_contract::document_type::class_methods::parse_typed_array::parse_typed_array_from_definition;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    keyword_on_a_typed_array, DeclaredMaxBytes, DeclaredText,
};
use crate::data_contract::document_type::definition::v0::property::{
    names_no_definition, referred_definition_name, EncryptedFor, Property,
};
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property::{
    DocumentPropertyType, DocumentPropertyTypeParsingOptions,
};
use crate::data_contract::document_type::property_names;
use crate::data_contract::document_type::ContestedPatterns;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::serialized_version::property_names as contract_property_names;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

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
    /// When the build compiles the patterns of the type's contested indexes. Read by the
    /// build of the indexes alone: a reader of a type already built names
    /// [`ContestedPatterns::CompiledOnBuild`], the choice of every build but that of bytes
    /// nothing has authenticated, and nothing reads it there.
    pub(in crate::data_contract::document_type::class_methods) contested_patterns:
        ContestedPatterns,
}

/// A property of a definition as the walk of the properties carries it beside the schema
/// written back for it: the property, and the source its `$ref`s are resolved in.
#[derive(Clone, Copy)]
pub(in crate::data_contract::document_type::class_methods) struct TypedProperty<'a> {
    source: TypedSource<'a>,
    property: &'a Property,
}

impl<'a> TypedProperty<'a> {
    /// A top-level property of the document type `source` defines.
    pub(super) fn of_the_document_type(source: TypedSource<'a>, property: &'a Property) -> Self {
        TypedProperty { source, property }
    }

    /// The members of this object, in the order the definition declares them, each as the walk
    /// of the properties carries it.
    pub(super) fn members(self) -> impl Iterator<Item = (&'a str, Self)> {
        let source = self.source;
        self.property
            .properties
            .iter()
            .flat_map(|members| members.iter())
            .map(move |(name, member)| {
                (
                    name,
                    TypedProperty {
                        source,
                        property: &member.0,
                    },
                )
            })
    }

    /// The property this one's `$ref` refers to, where it declares one: the definition of the
    /// contract the `$ref` names, read from the contract's definitions by its name.
    /// `referred_on_the_way` holds the names of the definitions followed on the way here, and
    /// takes this one.
    ///
    /// A `$ref` of a definition names one of the contract's definitions, `#/$defs/<name>`, and
    /// nothing else: one of any other form is refused by its form first ([`names_no_definition`]),
    /// before anything is resolved. One of that form is refused as the walk of a schema refuses it
    /// in the schema it is written in (`resolve_uri`, then `enter_ref`): a name the contract has no
    /// definition of, or one already followed on the way here, which would never end.
    pub(super) fn referred(
        self,
        referred_on_the_way: &mut Vec<&'a str>,
    ) -> Result<Self, DataContractError> {
        let Some(reference) = self.property.reference.as_deref() else {
            return Ok(self);
        };
        let name =
            referred_definition_name(reference).ok_or_else(|| names_no_definition(reference))?;
        // What `resolve_uri` gives where it reads `#/$defs/<name>`, the path `$defs.<name>`, in a
        // schema whose `$defs` are there only where the contract has definitions
        let unresolved = |part: &str| -> DataContractError {
            platform_value::Error::StructureError(format!(
                "unable to get property {part} in {}.{name}",
                contract_property_names::DEFINITIONS
            ))
            .into()
        };
        let definitions = self
            .source
            .definitions
            .ok_or_else(|| unresolved(contract_property_names::DEFINITIONS))?;
        let property = definitions.get(name).ok_or_else(|| unresolved(name))?;
        if referred_on_the_way.contains(&name) {
            return Err(cycle_error(reference));
        }
        referred_on_the_way.push(name);
        Ok(TypedProperty {
            source: self.source,
            property,
        })
    }

    /// The typed array the property declares, `None` where it declares none, as
    /// `parse_typed_array` decides it from the property's schema.
    pub(super) fn typed_array(
        self,
        options: &DocumentPropertyTypeParsingOptions,
        platform_version: &PlatformVersion,
    ) -> Result<Option<DocumentPropertyType>, DataContractError> {
        parse_typed_array_from_definition(self.property, options, platform_version)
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

/// A top-level property in the order of the positions: its name, the position it declares, and
/// the property of the definition.
pub(super) type PositionedProperty<'d> = (String, u64, &'d Property);

/// The top-level properties in the order of their positions, those at the same position in the
/// order they are declared, as `Value::inner_optional_index_map` orders the properties of a
/// schema.
///
/// A property without a position is refused with the error the reader of a schema gives, in the
/// order it meets them: the first one declared.
pub(super) fn in_position_order(
    definition: &DocumentTypeDefinitionV0,
) -> Result<Vec<PositionedProperty<'_>>, ProtocolError> {
    let mut ordered = Vec::with_capacity(definition.properties.len());
    for (name, property) in definition.properties.iter() {
        let position = property.position.ok_or_else(|| {
            // What the reader of a schema gives for a property schema without `position`
            consensus_or_protocol_value_error(platform_value::Error::StructureError(format!(
                "{} not found in map",
                property_names::POSITION
            )))
        })?;
        ordered.push((name.to_string(), position, property));
    }
    // Stable, as the reader's sort of a schema's properties is
    ordered.sort_by_key(|(_, position, _)| *position);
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
