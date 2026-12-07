//! The member rules that read a document type as it is written, read from its definition: the
//! answers the rules of the parent module give on the schema a definition writes back to.
//!
//! Three rules read more than the parsed types: the `required` lists an old type keeps
//! ([`DocumentTypeRef::validate_required_lists_kept`]), the objects holding a member an update
//! adds as required ([`holding_object_refusal`]), and the lists of what a contract gains
//! ([`DocumentTypeRef::first_unmeetable_gained_requirement`]). Each has its twin here, with the
//! same walk in the same order and the same refusals, reading [`Written`]: a document type's
//! definition, or a property's.
//!
//! A `$ref` of a definition names one of the contract's definitions, `#/$defs/<name>`, and
//! registration refuses any other. Where a walk follows one, it follows it by that name, and
//! one of any other form reaches nothing.

use super::{
    dotted_name_refusal, first_requiredness_change, member_path, object_members, AddedMembers,
    Holders, Parsed,
};
use crate::consensus::basic::data_contract::DataContractInvalidRequiredFieldsUpdateError;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::definition::v0::property::{
    referred_definition_name, Property, ValueType, ValueTypes,
};
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property::{DocumentProperty, DocumentPropertyType};
use crate::data_contract::document_type::property_names::{CONST, ENUM};
use crate::data_contract::document_type::schema::enrich_with_base_schema::v1::SYSTEM_GENERATED_FIELDS;
use crate::data_contract::document_type::typed_update_rule::{refuses, refuses_as};
use crate::data_contract::document_type::DocumentTypeRef;
use crate::validation::SimpleConsensusValidationResult;
use indexmap::IndexMap;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

/// A document type, or a property of one, as its definition writes it: what the rules of the
/// parent module read of a schema.
#[derive(Clone, Copy)]
pub(in crate::data_contract::document_type::methods::validate_update) enum Written<'a> {
    DocumentType(&'a DocumentTypeDefinitionV0),
    Property(&'a Property),
}

impl<'a> Written<'a> {
    /// The names of its `required` list.
    fn required_names(self) -> BTreeSet<&'a str> {
        let required = match self {
            Written::DocumentType(definition) => &definition.required,
            Written::Property(property) => &property.required,
        };
        required
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    }

    /// The `$ref` it writes.
    fn reference(self) -> Option<&'a str> {
        match self {
            Written::DocumentType(_) => None,
            Written::Property(property) => property.reference.as_deref(),
        }
    }

    fn has_ref(self) -> bool {
        self.reference().is_some()
    }

    fn max_properties(self) -> Option<u64> {
        match self {
            Written::DocumentType(definition) => definition.max_properties,
            Written::Property(property) => property.max_properties,
        }
    }

    /// The entries of its `properties` map as written, beside a `$ref` too.
    fn properties_as_written(self) -> BTreeMap<&'a str, Written<'a>> {
        match self {
            Written::DocumentType(definition) => definition
                .properties
                .iter()
                .map(|(name, property)| (name, Written::Property(property)))
                .collect(),
            Written::Property(property) => property
                .properties
                .iter()
                .flat_map(|members| members.iter())
                .map(|(name, member)| (name, Written::Property(&member.0)))
                .collect(),
        }
    }

    /// The members it describes inline, by name: none when it takes its members from a `$ref`.
    fn inline_members(self) -> BTreeMap<&'a str, Written<'a>> {
        if self.has_ref() {
            BTreeMap::new()
        } else {
            self.properties_as_written()
        }
    }

    /// Whether it declares one type other than `object` without a `$ref`.
    fn is_inline_scalar(self) -> bool {
        match self {
            Written::DocumentType(_) => false,
            Written::Property(property) => {
                property.reference.is_none()
                    && matches!(
                        property.value_type,
                        Some(ValueTypes::One(value_type)) if value_type != ValueType::Object
                    )
            }
        }
    }

    /// Whether it writes `additionalProperties: false`, as every document type does.
    fn closes_its_members(self) -> bool {
        match self {
            Written::DocumentType(_) => true,
            Written::Property(property) => property.additional_properties == Some(false),
        }
    }

    /// The keyword it declares for the whole object, `const` before `enum`, if it does.
    fn whole_object_keyword(self) -> Option<&'static str> {
        match self {
            Written::DocumentType(_) => None,
            Written::Property(property) => {
                if property.constant.is_some() {
                    Some(CONST)
                } else if property.allowed_values.is_some() {
                    Some(ENUM)
                } else {
                    None
                }
            }
        }
    }

    /// Its address, which tells one written schema from another.
    fn address(self) -> *const () {
        match self {
            Written::DocumentType(definition) => std::ptr::from_ref(definition).cast(),
            Written::Property(property) => std::ptr::from_ref(property).cast(),
        }
    }
}

impl DocumentTypeRef<'_> {
    /// [`Self::validate_required_lists_kept`] of a type held as its definition: `definition`
    /// is what this type was built from, `new_definition` what `new_document_type` was.
    pub(in crate::data_contract::document_type::methods::validate_update) fn validate_required_lists_kept_of_definitions(
        &self,
        definition: &DocumentTypeDefinitionV0,
        new_document_type: DocumentTypeRef,
        new_definition: &DocumentTypeDefinitionV0,
    ) -> SimpleConsensusValidationResult {
        match first_required_list_change(
            self.properties(),
            new_document_type.properties(),
            Written::DocumentType(definition),
            Written::DocumentType(new_definition),
            None,
            new_document_type.required_fields(),
        )
        .or_else(|| type_list_past_max_properties(Some(definition), new_definition))
        {
            Some(details) => SimpleConsensusValidationResult::new_with_error(
                DataContractInvalidRequiredFieldsUpdateError::new(self.name().clone(), details)
                    .into(),
            ),
            None => SimpleConsensusValidationResult::new(),
        }
    }

    /// [`Self::validate_member_requiredness_kept`] of a type held as its definition:
    /// `new_definition` is what `new_document_type` was built from.
    pub(in crate::data_contract::document_type::methods::validate_update) fn validate_member_requiredness_kept_of_definitions(
        &self,
        new_document_type: DocumentTypeRef,
        new_definition: &DocumentTypeDefinitionV0,
        new_contract_version: u32,
    ) -> SimpleConsensusValidationResult {
        match first_requiredness_change(
            self.properties(),
            new_document_type.properties(),
            None,
            &added_members(&new_document_type, new_definition, new_contract_version),
        ) {
            Some(details) => SimpleConsensusValidationResult::new_with_error(
                DataContractInvalidRequiredFieldsUpdateError::new(self.name().clone(), details)
                    .into(),
            ),
            None => SimpleConsensusValidationResult::new(),
        }
    }

    /// [`Self::first_unmeetable_gained_requirement`] of a type held as its definition:
    /// `definition` is what this type was built from, and `definitions` the contract's
    /// definitions as the registration or update writes them.
    pub(crate) fn first_unmeetable_gained_requirement_of_definitions(
        &self,
        definition: &DocumentTypeDefinitionV0,
        old: Option<DocumentTypeRef>,
        definitions: Option<&SortedMap<Property>>,
        new_contract_version: u32,
    ) -> Option<String> {
        let gained = GainedObjects { definitions };
        let written = Written::DocumentType(definition);
        let Some(old) = old else {
            return first_unmeetable_type_list(*self, definition)
                .or_else(|| {
                    first_requiredness_change(
                        &IndexMap::new(),
                        self.properties(),
                        None,
                        &added_members(self, definition, new_contract_version),
                    )
                })
                .or_else(|| {
                    gained.first_unmeetable_list_below(
                        &IndexMap::new(),
                        self.properties(),
                        vec![written],
                        None,
                    )
                });
        };
        gained.first_unmeetable_list_below(old.properties(), self.properties(), vec![written], None)
    }
}

/// [`AddedMembers::of`] for a type held as its definition.
fn added_members<'a>(
    new_document_type: &'a DocumentTypeRef,
    new_definition: &'a DocumentTypeDefinitionV0,
    new_contract_version: u32,
) -> AddedMembers<'a> {
    AddedMembers {
        required_fields: new_document_type.required_fields(),
        immutable: new_document_type
            .immutable_fields()
            .iter()
            .chain(new_document_type.immutable_field_conditions().keys())
            .map(String::as_str)
            .collect(),
        moderators_change_fields: !new_document_type.moderator_changeable_fields().is_empty(),
        holders: Holders::Definition(Written::DocumentType(new_definition)),
        new_contract_version,
    }
}

/// `first_required_list_change` of the parent module, of two types as their definitions
/// write them.
fn first_required_list_change(
    old: &IndexMap<String, DocumentProperty>,
    new: &IndexMap<String, DocumentProperty>,
    old_written: Written,
    new_written: Written,
    path: Option<&str>,
    new_required_fields: &BTreeSet<String>,
) -> Option<String> {
    let (old_names, new_names) = (old_written.required_names(), new_written.required_names());
    if let Some(path) = path {
        if refuses((old_written.has_ref() || new_written.has_ref()) && old_names != new_names) {
            return Some(format!(
                "the required written beside the $ref of '{path}' can not change: the object takes \
                 its members from a definition, which it gains only as optional"
            ));
        }
    }
    let list = path.map_or_else(
        || "the document type's required".to_string(),
        |path| format!("the required of '{path}'"),
    );
    if let Some(dotted) = new_names
        .difference(&old_names)
        .find(|name| refuses(name.contains('.')))
    {
        return Some(format!(
            "{list} can not gain the dotted name '{dotted}': a required list names the members \
             of its own object, and the document validator reads a dotted name as a property \
             named with a dot, which no document can hold"
        ));
    }
    if let Some(dotted) = old_names.difference(&new_names).find(|name| {
        refuses(name.contains('.') && !new_required_fields.contains(&member_path(path, name)))
    }) {
        return Some(format!(
            "{list} can not lose the dotted name '{dotted}' while no other required list names \
             the member: the type would stop requiring a member it stores as required"
        ));
    }
    if let Some(path) = path {
        if let Some(removed) = old_names
            .difference(&new_names)
            .find(|name| refuses(!name.contains('.')))
        {
            return Some(format!("removed required field '{path}.{removed}'"));
        }
        for added in new_names.difference(&old_names) {
            // A member the type already parses as required (through a dotted name in an
            // enclosing list) may be named here, which repairs a requirement the validator
            // could not read without changing how a document is stored
            if refuses_as(
                "an optional member named in a nested `required` list",
                old.get(*added).is_some_and(|member| !member.required),
            ) {
                return Some(format!(
                    "existing property '{path}.{added}' cannot become required"
                ));
            }
            if refuses(!new.contains_key(*added)) {
                return Some(format!(
                    "added required field '{path}.{added}' references an unknown property"
                ));
            }
        }
        if new_names.len() > old_names.len() {
            if let Some(max_properties) = new_written.max_properties() {
                if refuses(new_names.len() as u64 > max_properties) {
                    return Some(format!(
                        "the required of '{path}' would name {} members, more than the \
                         {max_properties} its object may hold (maxProperties), so no document \
                         could hold the object",
                        new_names.len()
                    ));
                }
            }
        }
    }
    let (old_member_schemas, new_member_schemas) =
        (old_written.inline_members(), new_written.inline_members());
    for (name, old_property) in old {
        let (
            DocumentPropertyType::Object(old_members),
            Some(DocumentPropertyType::Object(new_members)),
        ) = (
            &old_property.property_type,
            new.get(name).map(|property| &property.property_type),
        )
        else {
            continue;
        };
        let (Some(old_member_schema), Some(new_member_schema)) = (
            old_member_schemas.get(name.as_str()),
            new_member_schemas.get(name.as_str()),
        ) else {
            continue;
        };
        if let Some(change) = first_required_list_change(
            old_members,
            new_members,
            *old_member_schema,
            *new_member_schema,
            Some(&member_path(path, name)),
            new_required_fields,
        ) {
            return Some(change);
        }
    }
    // The `properties` written beside a `$ref` are not parsed, but the document validator reads
    // them, so an entry an update writes there, at any depth, holds no dotted name either
    if new_written.has_ref() {
        return first_dotted_name_in_entries_added(
            old_written,
            new_written,
            Some(old),
            Parsed::Object(new),
            path,
        );
    }
    None
}

/// `first_dotted_name_in_entries_added` of the parent module, of two schemas as definitions
/// write them.
fn first_dotted_name_in_entries_added(
    old_written: Written,
    new_written: Written,
    old_members: Option<&IndexMap<String, DocumentProperty>>,
    new: Parsed,
    path: Option<&str>,
) -> Option<String> {
    if new_written.is_inline_scalar() || matches!(new, Parsed::NotAnObject) {
        return None;
    }
    let old_entries = old_written.properties_as_written();
    new_written
        .properties_as_written()
        .into_iter()
        .find_map(|(name, entry)| {
            let entry_path = member_path(path, name);
            let old_member = old_members.and_then(|old_members| old_members.get(name));
            match old_entries.get(name) {
                Some(old_entry) => first_dotted_name_in_entries_added(
                    *old_entry,
                    entry,
                    object_members(old_member),
                    new.member(name),
                    Some(&entry_path),
                ),
                None if refuses(old_member.is_some()) => Some(format!(
                    "an entry can not be written beside the $ref for '{entry_path}', a member \
                     documents stored before hold: the document validator would hold them to it"
                )),
                None => first_unmeetable_list_in_entry(entry, &entry_path, new.member(name)),
            }
        })
}

/// `holding_object_refusal` of the parent module, read in the type as its definition writes
/// it.
pub(super) fn holding_object_refusal(written: Written, path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('.').collect();
    let mut current = written;
    for depth in 0..segments.len().saturating_sub(1) {
        let holder = *current.inline_members().get(segments[depth])?;
        let holder_path = || segments[..=depth].join(".");
        if refuses(holder.has_ref()) {
            return Some(format!(
                "'{}' takes its members from a $ref, through which members are added only as \
                 optional",
                holder_path()
            ));
        }
        let keyword = holder.whole_object_keyword();
        if refuses(keyword.is_some()) {
            return keyword.map(|keyword| {
                format!(
                    "'{}' declares {keyword} for the whole object, which a stored document \
                     holding the member may not meet",
                    holder_path()
                )
            });
        }
        current = holder;
    }
    None
}

/// `first_unmeetable_list_in_entry` of the parent module, of an entry as a definition writes
/// it.
fn first_unmeetable_list_in_entry(written: Written, path: &str, parsed: Parsed) -> Option<String> {
    if written.is_inline_scalar() || matches!(parsed, Parsed::NotAnObject) {
        return None;
    }
    let names = written.required_names();
    if let Some(dotted) = names.iter().find(|name| refuses(name.contains('.'))) {
        return Some(dotted_name_refusal(path, dotted));
    }
    if let Some(refusal) = past_max_properties(path, names.len(), [written]) {
        return Some(refusal);
    }
    written
        .properties_as_written()
        .into_iter()
        .find_map(|(name, entry)| {
            first_unmeetable_list_in_entry(
                entry,
                &member_path(Some(path), name),
                parsed.member(name),
            )
        })
}

/// `GainedObjects` of the parent module: the contract's definitions, where a `$ref` resolves
/// by the name it gives.
struct GainedObjects<'a> {
    definitions: Option<&'a SortedMap<Property>>,
}

impl<'a> GainedObjects<'a> {
    fn first_unmeetable_list_below(
        &self,
        old: &IndexMap<String, DocumentProperty>,
        new: &IndexMap<String, DocumentProperty>,
        schemas: Vec<Written<'a>>,
        path: Option<&str>,
    ) -> Option<String> {
        let read = self.schemas_read(schemas);
        // Built once for the level, on the first member that is an object
        let properties = OnceCell::new();
        new.iter().find_map(|(name, new_property)| {
            let DocumentPropertyType::Object(new_members) = &new_property.property_type else {
                return None;
            };
            let member_schemas =
                member_schemas(properties.get_or_init(|| properties_of(&read)), name);
            let path = member_path(path, name);
            match old.get(name).map(|property| &property.property_type) {
                Some(DocumentPropertyType::Object(old_members)) => self
                    .first_unmeetable_list_below(
                        old_members,
                        new_members,
                        member_schemas,
                        Some(&path),
                    ),
                Some(_) => None,
                None => {
                    self.first_unmeetable_list_of_gained_object(member_schemas, new_members, &path)
                }
            }
        })
    }

    fn first_unmeetable_list_of_gained_object(
        &self,
        schemas: Vec<Written<'a>>,
        members: &IndexMap<String, DocumentProperty>,
        path: &str,
    ) -> Option<String> {
        let read = self.schemas_read(schemas);
        let mut names = BTreeSet::new();
        for name in read.iter().flat_map(|written| written.required_names()) {
            if refuses(name.contains('.')) {
                return Some(dotted_name_refusal(path, name));
            }
            if refuses(!members.contains_key(name)) {
                return Some(format!(
                    "the required of '{path}' names '{name}', which is not one of its members, \
                     so no document can hold the object"
                ));
            }
            names.insert(name);
        }
        for written in read.iter().filter(|written| written.closes_its_members()) {
            let declared = written.properties_as_written();
            if let Some(undeclared) = names
                .iter()
                .find(|name| refuses(!declared.contains_key(**name)))
            {
                return Some(format!(
                    "the required of '{path}' names '{undeclared}', which a schema written for \
                     the object with additionalProperties false does not declare, so no document \
                     can hold the object"
                ));
            }
        }
        if let Some(refusal) = past_max_properties(path, names.len(), read.iter().copied()) {
            return Some(refusal);
        }
        // Built once for the level, on the first member that is an object
        let properties = OnceCell::new();
        members.iter().find_map(|(name, member)| {
            let DocumentPropertyType::Object(member_members) = &member.property_type else {
                return None;
            };
            self.first_unmeetable_list_of_gained_object(
                member_schemas(properties.get_or_init(|| properties_of(&read)), name),
                member_members,
                &member_path(Some(path), name),
            )
        })
    }

    /// Every schema the validator applies to an object written as `schemas`: each of them, and
    /// the definitions the chain of `$ref`s from it names, until one names none, one already
    /// read, or a definition the contract does not have.
    fn schemas_read(&self, schemas: Vec<Written<'a>>) -> Vec<Written<'a>> {
        let mut read: Vec<Written<'a>> = Vec::with_capacity(schemas.len() * 2);
        let mut seen: BTreeSet<*const ()> = BTreeSet::new();
        for schema in schemas {
            let mut current = schema;
            read.push(current);
            seen.insert(current.address());
            while let Some(target) = current
                .reference()
                .and_then(referred_definition_name)
                .and_then(|name| self.definitions?.get(name))
                .map(Written::Property)
            {
                if !seen.insert(target.address()) {
                    break;
                }
                read.push(target);
                current = target;
            }
        }
        read
    }
}

/// The `properties` of each schema of `read`, as written, in the order of `read`: what the
/// members of one object are looked up in. Built once for the object, since each lookup of a
/// member would otherwise build every one of them again.
fn properties_of<'a>(read: &[Written<'a>]) -> Vec<BTreeMap<&'a str, Written<'a>>> {
    read.iter()
        .map(|written| written.properties_as_written())
        .collect()
}

/// The schemas written for the member `name` of an object: the entries under that name of
/// `properties`, the `properties` of the schemas read for the object ([`properties_of`]), in
/// their order.
fn member_schemas<'a>(
    properties: &[BTreeMap<&'a str, Written<'a>>],
    name: &str,
) -> Vec<Written<'a>> {
    properties
        .iter()
        .filter_map(|properties| properties.get(name).copied())
        .collect()
}

/// `first_unmeetable_type_list` of the parent module, of a type the contract gains as its
/// definition writes it.
fn first_unmeetable_type_list(
    document_type: DocumentTypeRef,
    definition: &DocumentTypeDefinitionV0,
) -> Option<String> {
    if let Some(dotted) = Written::DocumentType(definition)
        .required_names()
        .into_iter()
        .find(|name| refuses(name.contains('.')))
    {
        return Some(format!(
            "the document type's required can not name the dotted name '{dotted}': a required \
             list names the members of its own object, and the document validator reads a \
             dotted name as a property named with a dot, which no document can hold"
        ));
    }
    if let Some(unknown) = validated_type_list(definition)
        .into_iter()
        .find(|name| refuses(!document_type.properties().contains_key(*name)))
    {
        return Some(format!(
            "the document type's required names '{unknown}', which is not one of its \
             properties, so no document of the type can be stored"
        ));
    }
    type_list_past_max_properties(None, definition)
}

/// The names of the own `required` of `definition` that the document validator holds a
/// document to: all but the system timestamps, which the validation schema leaves out.
fn validated_type_list(definition: &DocumentTypeDefinitionV0) -> BTreeSet<&str> {
    Written::DocumentType(definition)
        .required_names()
        .into_iter()
        .filter(|name| !SYSTEM_GENERATED_FIELDS.contains(name))
        .collect()
}

/// `type_list_past_max_properties` of the parent module, of a type as its definition writes
/// it.
fn type_list_past_max_properties(
    old: Option<&DocumentTypeDefinitionV0>,
    new: &DocumentTypeDefinitionV0,
) -> Option<String> {
    let max_properties = new.max_properties?;
    let count = validated_type_list(new).len();
    let grown_past_it = count as u64 > max_properties
        && old.is_none_or(|old| validated_type_list(old).len() < count);
    refuses(grown_past_it).then(|| {
        format!(
            "the document type's required names {count} properties, more than the \
             {max_properties} a document may hold (maxProperties), so no document of the type \
             could be stored"
        )
    })
}

/// `past_max_properties` of the parent module, of schemas as definitions write them.
fn past_max_properties<'a>(
    path: &str,
    count: usize,
    schemas: impl IntoIterator<Item = Written<'a>>,
) -> Option<String> {
    let max_properties = schemas
        .into_iter()
        .filter_map(Written::max_properties)
        .min()?;
    refuses(count as u64 > max_properties).then(|| {
        format!(
            "the required of '{path}' names {count} members, more than the {max_properties} its \
             object may hold (maxProperties), so no document could hold the object"
        )
    })
}
