//! Generation 0 of the validation schema's builder, read from a document type's typed
//! definition (protocol version 16): the [`ValidationSchema`] that
//! [`ValidationSchema::try_from_root_v0`] builds of the schema the definition writes back to,
//! with the contract's `$defs` and the base schema added, built from the typed fields. No
//! schema is written.
//!
//! It follows the builder of a schema function for function, so the two can be read side by
//! side: [`ValidationSchema::try_from_definition_v0`] is `try_from_root_v0`,
//! [`Written::build_root`] and [`build_property`] are `build_node` on the document schema and
//! on a property schema, [`Written::resolve_reference`] is `resolve_reference`, and
//! [`Written::refuse_identifiers_that_may_move_a_reference`] is its namesake. Each keyword is
//! read in the order the definition writes it, and every refusal is made by the function the
//! builder of a schema makes it with, so a definition is refused where its schema is, with the
//! same refusal.
//!
//! A `$ref` of a definition names a definition of the contract, `#/$defs/<name>`, and nothing
//! else ([`referred_definition_name`]): registration refuses a definition holding another. The
//! document type parser and the validator reach the same definition through such a reference,
//! so the parser's reading of a property's `$ref` needs no check here. A `$ref` of any other
//! form that reaches this builder is refused ([`names_no_definition`]), where the builder of a
//! schema follows its pointer.
//!
//! The base schema is read from no typed field. It adds `$schema` and `$defs`, which no keyword
//! of the validation schema reads, and drops the system times and heights from the document
//! type's `required` ([`DocumentType::base_schema_drops_from_required`]).
//!
//! Every walk here recurses as deep as the definition nests, which decoding a definition,
//! reading one from a schema and writing one as a schema each bound
//! ([`MAX_DEFINITION_DEPTH`](crate::data_contract::document_type::definition::v0::nested::MAX_DEFINITION_DEPTH)).

use super::*;
#[cfg(test)]
use crate::data_contract::document_type::class_methods::shared_validation::testing::{
    IDENTIFIERS, UNCACHED,
};
use crate::data_contract::document_type::definition::v0::abilities::Immutable;
use crate::data_contract::document_type::definition::v0::property::{
    names_no_definition, referred_definition_name, EncryptedFor as DeclaredEncryptedFor, Literal,
    ValueType, ValueTypes,
};
use crate::data_contract::document_type::definition::v0::reference::{
    LookupSource, Reference, WhereCondition,
};
use crate::data_contract::document_type::definition::v0::rule::{
    AggregateBinding, AggregateFilter, CountOf, Expression, Operation, Rule, SumOf,
};
use crate::data_contract::document_type::definition::v0::support::OrderedMap;
use crate::data_contract::document_type::definition::SchemaDefinitions;
use crate::data_contract::document_type::property::{EncryptedForRecipient, EncryptionScheme};
use std::ptr;

impl ValidationSchema {
    /// Generation 0 of the builder of a typed definition: [`Self::try_from_definition`].
    pub(in crate::data_contract::document_type::schema::validation_schema) fn try_from_definition_v0(
        definition: &DocumentTypeDefinitionV0,
        definitions: Option<&SortedMap<Property>>,
        shared: Option<&mut SharedValidation<'_>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        // The schema a definition writes back to always converts to the JSON the validator
        // compiles: its numbers are finite or 64-bit and its keys are text
        let written = Written::new(definition, definitions, platform_version)?;
        // A definition names the integer type a value is stored as wherever it is built
        let mut reached = Reached {
            integer_type_names: true,
            ..Default::default()
        };
        let root_node = written.build_root(&mut reached)?;
        written.refuse_identifiers_that_may_move_a_reference(shared)?;
        let mut references = BTreeMap::new();
        // As the builder of a schema: each definition a reference reaches is built once in
        // each reading that reaches it, and every reference reaching it shares the node
        let mut built = BTreeSet::new();
        let mut nodes: BTreeMap<usize, Arc<SchemaNode>> = BTreeMap::new();
        while let Some((reference, reading)) = reached.pending.pop_front() {
            let target = written.resolve_reference(&reference)?;
            let address = std::ptr::from_ref(target).addr();
            if built.insert((address, reading)) {
                let node = build_property(target, reading, &mut reached)
                    .map_err(|error| reached_through(error, &reference))?;
                nodes.entry(address).or_insert_with(|| Arc::new(node));
            }
            if let Some(node) = nodes.get(&address) {
                references
                    .entry(reference)
                    .or_insert_with(|| Arc::clone(node));
            }
        }
        Ok(Self {
            root: root_node,
            references,
        })
    }
}

/// The schema a definition writes back to, with the base schema added, as the builder reads it.
struct Written<'a> {
    definition: &'a DocumentTypeDefinitionV0,
    /// The contract's definitions, which the base schema adds as `$defs`.
    definitions: Option<&'a SortedMap<Property>>,
    /// The document type's `required` without the names the base schema drops from it.
    required: Option<Vec<&'a String>>,
}

impl<'a> Written<'a> {
    fn new(
        definition: &'a DocumentTypeDefinitionV0,
        definitions: Option<&'a SortedMap<Property>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let required = match &definition.required {
            Some(required) => {
                let mut kept = Vec::with_capacity(required.len());
                for name in required {
                    if !DocumentType::base_schema_drops_from_required(name, platform_version)? {
                        kept.push(name);
                    }
                }
                Some(kept)
            }
            None => None,
        };
        Ok(Written {
            definition,
            definitions,
            required,
        })
    }

    // ---- reading a schema ----

    /// `build_node` on the document schema, which consensus reads as the document schema:
    /// no `$ref` of a definition reaches it.
    fn build_root(&self, reached: &mut Reached) -> Result<SchemaNode, DataContractError> {
        let definition = self.definition;
        let reading = Reading::Document;
        // A definition names no key twice, so the refusals of a repeated `properties` or
        // `required` have nothing to read. Of the meta-schema's refusals at the root, only a
        // `required` naming an entry twice can be met: the definition writes `type` as
        // `object`, its annotations as text, and no other key the meta-schema checks there,
        // and the base schema adds a `$schema` that is a URI and `$defs` as an object
        if let Some(required) = &self.required {
            if repeats_an_entry(required.iter().map(|name| name.as_str())) {
                return Err(meta_schema_refusal(REQUIRED));
            }
        }
        // The keys of the document schema that are no keyword (`indices`,
        // `documentsMutable`, `$schema`, `$defs`, ...) are none the validator compiles either
        let has_reference = false;
        let mut node = SchemaNode::default();
        read(reading, SchemaKeyword::Any(AnyKeyword::Type), has_reference)?;
        node.types = Some(JsonTypes::One(JsonType::Object));
        let below = read(
            reading,
            SchemaKeyword::Object(ObjectKeyword::Properties),
            has_reference,
        )?;
        let object = node.object.get_or_insert_with(Default::default);
        object.properties = Some(
            definition
                .properties
                .iter()
                .map(|(name, property)| {
                    Ok((name.to_string(), build_property(property, below, reached)?))
                })
                .collect::<Result<_, DataContractError>>()?,
        );
        read(
            reading,
            SchemaKeyword::Object(ObjectKeyword::AdditionalProperties),
            has_reference,
        )?;
        object.additional_properties = Some(false);
        if let Some(required) = &self.required {
            read(
                reading,
                SchemaKeyword::Object(ObjectKeyword::Required),
                has_reference,
            )?;
            object.required = Some(required.iter().map(|name| name.to_string()).collect());
        }
        if definition.description.is_some() {
            read(
                reading,
                SchemaKeyword::Annotation(AnnotationKeyword::Description),
                has_reference,
            )?;
        }
        if let Some(min_properties) = definition.min_properties {
            read(
                reading,
                SchemaKeyword::Object(ObjectKeyword::MinProperties),
                has_reference,
            )?;
            object.min_properties = Some(min_properties);
        }
        if let Some(max_properties) = definition.max_properties {
            read(
                reading,
                SchemaKeyword::Object(ObjectKeyword::MaxProperties),
                has_reference,
            )?;
            object.max_properties = Some(max_properties);
        }
        if let Some(dependent) = &definition.dependent_required {
            read(
                reading,
                SchemaKeyword::Object(ObjectKeyword::DependentRequired),
                has_reference,
            )?;
            object.dependent_required = Some(dependent_required(dependent)?);
        }
        if definition.comment.is_some() {
            read(
                reading,
                SchemaKeyword::Annotation(AnnotationKeyword::Comment),
                has_reference,
            )?;
        }
        Ok(node)
    }

    // ---- identifiers ----

    /// `refuse_identifiers_that_may_move_a_reference` on the written schema. Its root holds no
    /// `$id`: a definition has no such keyword there.
    fn refuse_identifiers_that_may_move_a_reference(
        &self,
        shared: Option<&mut SharedValidation<'_>>,
    ) -> Result<(), DataContractError> {
        self.refuse_identifiers_that_are_not_plain_names()?;
        let Some(definitions) = self.definitions else {
            return Ok(());
        };
        // Only the shared map is independent of the document type. Keep it
        // available for reference resolution even after its identifiers pass.
        #[cfg(test)]
        let shared = shared.filter(|_| !UNCACHED.get());
        let shared = shared.filter(|checks| {
            let SchemaDefinitions::V0(entries) = checks.definitions;
            ptr::eq(entries, definitions)
        });
        if shared
            .as_ref()
            .is_some_and(|checks| checks.identifiers_checked)
        {
            return Ok(());
        }
        #[cfg(test)]
        IDENTIFIERS.set(IDENTIFIERS.get() + 1);
        refuse_identifiers_of_properties(definitions.iter())?;
        if let Some(checks) = shared {
            checks.identifiers_checked = true;
        }
        Ok(())
    }

    /// `refuse_identifiers_that_are_not_plain_names` on the document type, in the order it
    /// is written: every `$id` the schema holds as text, outside the values of `enum` and
    /// `const` and of any entry so named. Only a property's `$id`, an example, a `findBy` or
    /// a `where` of a reference, and the filter of an aggregate of a rule can hold one; the
    /// other keywords hold no map that names an `$id` with a text.
    fn refuse_identifiers_that_are_not_plain_names(&self) -> Result<(), DataContractError> {
        let definition = self.definition;
        refuse_identifiers_of_properties(definition.properties.iter())?;
        for entry in definition.immutable.iter().flatten() {
            if let Immutable::When(when) = entry {
                refuse_identifiers_of_rule(&when.when)?;
            }
        }
        for rules in [
            &definition.property_constraints,
            &definition.delete_constraints,
        ]
        .into_iter()
        .flatten()
        {
            for (name, rule) in rules.iter() {
                if !is_instance_data(name) {
                    refuse_identifiers_of_rule(rule)?;
                }
            }
        }
        if let Some(rule) = &definition.retracted_when {
            refuse_identifiers_of_rule(rule)?;
        }
        for reference in [&definition.owner_refers_to, &definition.creator_refers_to]
            .into_iter()
            .flatten()
        {
            refuse_identifiers_of_reference(reference)?;
        }
        Ok(())
    }

    // ---- resolving a reference ----

    /// `resolve_reference` on the written schema: the definition of the contract a `$ref`
    /// names. Refuses a `$ref` of any other form, and one naming a definition the contract does
    /// not have, as the builder of a schema refuses a pointer that reaches nothing.
    fn resolve_reference(&self, reference: &str) -> Result<&'a Property, DataContractError> {
        let name =
            referred_definition_name(reference).ok_or_else(|| names_no_definition(reference))?;
        self.definitions
            .and_then(|definitions| definitions.get(name))
            .ok_or_else(|| does_not_resolve(reference))
    }
}

// ---- reading a property ----

/// Refuses `keyword` where consensus does not check it on a node read as `reading`, as
/// `build_node` does, and says how the schema it holds is read.
fn read(
    reading: Reading,
    keyword: SchemaKeyword,
    has_reference: bool,
) -> Result<Reading, DataContractError> {
    if !reading.checks(keyword, has_reference) {
        return Err(not_checked_there(keyword.name(), reading));
    }
    Ok(reading.below(keyword, has_reference))
}

/// `build_node` on a property schema, read by consensus as `reading`: each keyword the
/// property holds, in the order the definition writes them, and every `$ref` queued.
fn build_property(
    property: &Property,
    reading: Reading,
    reached: &mut Reached,
) -> Result<SchemaNode, DataContractError> {
    let has_reference = property.reference.is_some();
    let read_keyword = |keyword| read(reading, keyword, has_reference);
    let mut node = SchemaNode::default();
    if let Some(types) = &property.value_type {
        read_keyword(SchemaKeyword::Any(AnyKeyword::Type))?;
        node.types = Some(json_types(types)?);
    }
    if property.position.is_some() {
        read_keyword(SchemaKeyword::Storage(StorageKeyword::Position))?;
    }
    if let Some(max_length) = property.max_length {
        read_keyword(SchemaKeyword::String(StringKeyword::MaxLength))?;
        node.string.get_or_insert_with(Default::default).max_length = Some(max_length);
    }
    if let Some(min_length) = property.min_length {
        read_keyword(SchemaKeyword::String(StringKeyword::MinLength))?;
        node.string.get_or_insert_with(Default::default).min_length = Some(min_length);
    }
    if property.byte_array.is_some() {
        read_keyword(SchemaKeyword::Array(ArrayKeyword::ByteArray))?;
        node.array.get_or_insert_with(Default::default).byte_array = true;
    }
    if let Some(min_items) = property.min_items {
        read_keyword(SchemaKeyword::Array(ArrayKeyword::MinItems))?;
        node.array.get_or_insert_with(Default::default).min_items = Some(min_items);
    }
    if let Some(max_items) = property.max_items {
        read_keyword(SchemaKeyword::Array(ArrayKeyword::MaxItems))?;
        node.array.get_or_insert_with(Default::default).max_items = Some(max_items);
    }
    if property.content_media_type.is_some() {
        read_keyword(SchemaKeyword::Storage(StorageKeyword::ContentMediaType))?;
    }
    if let Some(members) = &property.properties {
        let below = read_keyword(SchemaKeyword::Object(ObjectKeyword::Properties))?;
        // A definition names no member twice: the refusal of a repeated one reads nothing
        let object = node.object.get_or_insert_with(Default::default);
        object.properties = Some(
            members
                .iter()
                .map(|(name, member)| {
                    Ok((name.to_string(), build_property(&member.0, below, reached)?))
                })
                .collect::<Result<_, DataContractError>>()?,
        );
    }
    if let Some(required) = &property.required {
        read_keyword(SchemaKeyword::Object(ObjectKeyword::Required))?;
        node.object.get_or_insert_with(Default::default).required = Some(required.clone());
    }
    if let Some(additional_properties) = property.additional_properties {
        read_keyword(SchemaKeyword::Object(ObjectKeyword::AdditionalProperties))?;
        node.object
            .get_or_insert_with(Default::default)
            .additional_properties = Some(additional_properties);
    }
    if let Some(pattern) = &property.pattern {
        read_keyword(SchemaKeyword::String(StringKeyword::Pattern))?;
        let string = node.string.get_or_insert_with(Default::default);
        // Its syntax only, as the builder of a schema reads it
        if !validator_regex_parses(pattern) {
            return Err(pattern_refusal(pattern));
        }
        string.pattern = Some(pattern.clone());
    }
    if let Some(format) = property.format {
        read_keyword(SchemaKeyword::Format(FormatKeyword::Format))?;
        let held = node.format.get_or_insert_with(Default::default);
        let format_name = format.name();
        held.format =
            Some(validator_format(format_name).ok_or_else(|| unknown_format(format_name))?);
    }
    if let Some(minimum) = property.minimum {
        read_keyword(SchemaKeyword::Number(NumberKeyword::Minimum))?;
        node.number.get_or_insert_with(Default::default).minimum = Some(minimum.to_value());
    }
    if let Some(maximum) = property.maximum {
        read_keyword(SchemaKeyword::Number(NumberKeyword::Maximum))?;
        node.number.get_or_insert_with(Default::default).maximum = Some(maximum.to_value());
    }
    if let Some(members) = &property.allowed_values {
        read_keyword(SchemaKeyword::Any(AnyKeyword::Enum))?;
        node.enum_values = Some(members.iter().map(Literal::to_value).collect());
    }
    if let Some(items) = &property.items {
        let below = read_keyword(SchemaKeyword::Array(ArrayKeyword::Items))?;
        let array = node.array.get_or_insert_with(Default::default);
        array.items = Some(Box::new(build_property(&items.0, below, reached)?));
    }
    if let Some(reference) = &property.reference {
        let below = read_keyword(SchemaKeyword::Any(AnyKeyword::Ref))?;
        reached.pending.push_back((reference.clone(), below));
        node.reference = Some(reference.clone());
    }
    if property.description.is_some() {
        read_keyword(SchemaKeyword::Annotation(AnnotationKeyword::Description))?;
    }
    if let Some(max_bytes) = property.max_bytes {
        read_keyword(SchemaKeyword::String(StringKeyword::MaxBytes))?;
        node.string.get_or_insert_with(Default::default).max_bytes = Some(u64::from(max_bytes));
    }
    if property.refers_to.is_some() {
        read_keyword(SchemaKeyword::Relationship(RelationshipKeyword::RefersTo))?;
    }
    if property.distinct_from.is_some() {
        read_keyword(SchemaKeyword::Relationship(
            RelationshipKeyword::DistinctFrom,
        ))?;
    }
    if property.required_since.is_some() {
        read_keyword(SchemaKeyword::Storage(StorageKeyword::RequiredSince))?;
    }
    if property.generated_from.is_some() {
        read_keyword(SchemaKeyword::Relationship(
            RelationshipKeyword::GeneratedFrom,
        ))?;
    }
    if let Some(encrypted_for) = &property.encrypted_for {
        read_keyword(SchemaKeyword::Format(FormatKeyword::EncryptedFor))?;
        node.format
            .get_or_insert_with(Default::default)
            .encrypted_for = Some(declared_encrypted_for(encrypted_for)?);
    }
    if let Some(unique_items) = property.unique_items {
        read_keyword(SchemaKeyword::Array(ArrayKeyword::UniqueItems))?;
        node.array.get_or_insert_with(Default::default).unique_items = Some(unique_items);
    }
    if let Some(contains) = &property.contains {
        let below = read_keyword(SchemaKeyword::Array(ArrayKeyword::Contains))?;
        let array = node.array.get_or_insert_with(Default::default);
        array.contains = Some(Box::new(build_property(&contains.0, below, reached)?));
    }
    if let Some(constant) = &property.constant {
        read_keyword(SchemaKeyword::Any(AnyKeyword::Const))?;
        node.constant = Some(constant.to_value());
    }
    if let Some(bound) = property.exclusive_maximum {
        read_keyword(SchemaKeyword::Number(NumberKeyword::ExclusiveMaximum))?;
        node.number
            .get_or_insert_with(Default::default)
            .exclusive_maximum = Some(bound.to_value());
    }
    if let Some(bound) = property.exclusive_minimum {
        read_keyword(SchemaKeyword::Number(NumberKeyword::ExclusiveMinimum))?;
        node.number
            .get_or_insert_with(Default::default)
            .exclusive_minimum = Some(bound.to_value());
    }
    if let Some(divisor) = property.multiple_of {
        read_keyword(SchemaKeyword::Number(NumberKeyword::MultipleOf))?;
        node.number.get_or_insert_with(Default::default).multiple_of = Some(divisor.to_value());
    }
    if let Some(max_properties) = property.max_properties {
        read_keyword(SchemaKeyword::Object(ObjectKeyword::MaxProperties))?;
        node.object
            .get_or_insert_with(Default::default)
            .max_properties = Some(max_properties);
    }
    if let Some(min_properties) = property.min_properties {
        read_keyword(SchemaKeyword::Object(ObjectKeyword::MinProperties))?;
        node.object
            .get_or_insert_with(Default::default)
            .min_properties = Some(min_properties);
    }
    if let Some(dependent) = &property.dependent_required {
        read_keyword(SchemaKeyword::Object(ObjectKeyword::DependentRequired))?;
        let object = node.object.get_or_insert_with(Default::default);
        object.dependent_required = Some(dependent_required(dependent)?);
    }
    if property.examples.is_some() {
        read_keyword(SchemaKeyword::Annotation(AnnotationKeyword::Examples))?;
    }
    if property.comment.is_some() {
        read_keyword(SchemaKeyword::Annotation(AnnotationKeyword::Comment))?;
    }
    if property.id.is_some() {
        read_keyword(SchemaKeyword::Resolution(ResolutionKeyword::Id))?;
    }
    Ok(node)
}

/// `types` on a property's `type`.
fn json_types(types: &ValueTypes) -> Result<JsonTypes, DataContractError> {
    let json_type = |value_type: &ValueType| {
        let name = value_type.name();
        JsonType::from_name(name).ok_or_else(|| unknown_type(name))
    };
    Ok(match types {
        ValueTypes::One(value_type) => JsonTypes::One(json_type(value_type)?),
        ValueTypes::AnyOf(value_types) => JsonTypes::AnyOf(
            value_types
                .iter()
                .map(json_type)
                .collect::<Result<_, _>>()?,
        ),
    })
}

/// A `dependentRequired` as `build_node` reads it: refused when it lists a name twice for one
/// property.
fn dependent_required(
    dependent: &OrderedMap<Vec<String>>,
) -> Result<BTreeMap<String, Vec<String>>, DataContractError> {
    let name: &str = ObjectKeyword::DependentRequired.into();
    dependent
        .iter()
        .map(|(property_name, names)| {
            if repeats_an_entry(names.iter().map(String::as_str)) {
                return Err(listed_twice(name, property_name));
            }
            Ok((property_name.to_string(), names.clone()))
        })
        .collect()
}

/// `encryptedFor` as the document type parser reads it. The definition holds a scheme by its
/// name, one the parser knows.
fn declared_encrypted_for(
    declared: &DeclaredEncryptedFor,
) -> Result<EncryptedFor, DataContractError> {
    let scheme_name = declared.scheme.name();
    let scheme = EncryptionScheme::from_wire_name(scheme_name).ok_or_else(|| {
        structure_error(format!(
            "`encryptedFor` is malformed: no scheme is named `{scheme_name}`"
        ))
    })?;
    Ok(EncryptedFor {
        recipient: EncryptedForRecipient::from_path(&declared.recipient),
        recipient_key: declared.recipient_key.clone(),
        sender_key: declared.sender_key.clone(),
        scheme,
    })
}

// ---- identifiers below the root ----

/// The identifiers of named properties: each property not named `enum` or `const`.
fn refuse_identifiers_of_properties<'p>(
    properties: impl Iterator<Item = (&'p str, &'p Property)>,
) -> Result<(), DataContractError> {
    for (name, property) in properties {
        if !is_instance_data(name) {
            refuse_identifiers_of_property(property)?;
        }
    }
    Ok(())
}

/// The identifiers of a property schema, in the order its keywords are written. Its `enum`
/// and `const` are instance data.
fn refuse_identifiers_of_property(property: &Property) -> Result<(), DataContractError> {
    if let Some(members) = &property.properties {
        refuse_identifiers_of_properties(members.iter().map(|(name, member)| (name, &member.0)))?;
    }
    if let Some(items) = &property.items {
        refuse_identifiers_of_property(&items.0)?;
    }
    if let Some(reference) = &property.refers_to {
        refuse_identifiers_of_reference(&reference.0)?;
    }
    if let Some(contains) = &property.contains {
        refuse_identifiers_of_property(&contains.0)?;
    }
    for example in property.examples.iter().flatten() {
        refuse_identifiers_of_literal(example)?;
    }
    if let Some(id) = &property.id {
        refuse_an_identifier_that_is_not_a_plain_name(id)?;
    }
    Ok(())
}

/// The identifiers of a literal: an `$id` entry holding a text, in any map of it.
fn refuse_identifiers_of_literal(literal: &Literal) -> Result<(), DataContractError> {
    match literal {
        Literal::Map(entries) => {
            for (key, entry) in entries.iter() {
                if is_instance_data(key) {
                    continue;
                }
                if let ("$id", Literal::Text(id)) = (key, &entry.0) {
                    refuse_an_identifier_that_is_not_a_plain_name(id)?;
                }
                refuse_identifiers_of_literal(&entry.0)?;
            }
            Ok(())
        }
        Literal::List(members) => members
            .iter()
            .try_for_each(|member| refuse_identifiers_of_literal(&member.0)),
        _ => Ok(()),
    }
}

/// The identifiers of a reference: the property a `findBy` or a `where` names for the
/// referred document's `$id`, and those of the references it combines.
fn refuse_identifiers_of_reference(reference: &Reference) -> Result<(), DataContractError> {
    for (key, source) in reference.find_by.iter().flat_map(OrderedMap::iter) {
        if let ("$id", LookupSource::Property(id)) = (key, source) {
            refuse_an_identifier_that_is_not_a_plain_name(id)?;
        }
    }
    for (key, condition) in reference.conditions.iter().flat_map(OrderedMap::iter) {
        if let ("$id", WhereCondition::Property(id)) = (key, condition) {
            refuse_an_identifier_that_is_not_a_plain_name(id)?;
        }
    }
    for combined in reference
        .any_of
        .iter()
        .flatten()
        .chain(reference.all_of.iter().flatten())
    {
        refuse_identifiers_of_reference(&combined.0)?;
    }
    Ok(())
}

/// The identifiers of a rule: the property the filter of a `countOf` or a `sumOf` binds the
/// counted type's `$id` to, in the order the operands are written.
fn refuse_identifiers_of_rule(rule: &Rule) -> Result<(), DataContractError> {
    match rule {
        Rule::Equal(left, right)
        | Rule::NotEqual(left, right)
        | Rule::LessThan(left, right)
        | Rule::LessThanOrEqual(left, right)
        | Rule::GreaterThan(left, right)
        | Rule::GreaterThanOrEqual(left, right)
        | Rule::StartsWith(left, right)
        | Rule::EndsWith(left, right) => {
            refuse_identifiers_of_expression(left)?;
            refuse_identifiers_of_expression(right)
        }
        Rule::In(expression, _) | Rule::NotIn(expression, _) | Rule::Contains(_, expression) => {
            refuse_identifiers_of_expression(expression)
        }
        Rule::Present(_) | Rule::Absent(_) => Ok(()),
        Rule::AnyOf(rules) | Rule::AllOf(rules) => rules
            .iter()
            .try_for_each(|rule| refuse_identifiers_of_rule(&rule.0)),
        Rule::Not(rule) => refuse_identifiers_of_rule(&rule.0),
        Rule::IfThen(condition, consequence) => {
            refuse_identifiers_of_rule(&condition.0)?;
            refuse_identifiers_of_rule(&consequence.0)
        }
        Rule::IfThenElse(condition, consequence, alternative) => {
            refuse_identifiers_of_rule(&condition.0)?;
            refuse_identifiers_of_rule(&consequence.0)?;
            refuse_identifiers_of_rule(&alternative.0)
        }
    }
}

fn refuse_identifiers_of_expression(expression: &Expression) -> Result<(), DataContractError> {
    let Expression::Operation(operation) = expression else {
        return Ok(());
    };
    match operation {
        Operation::Add(operands)
        | Operation::Multiply(operands)
        | Operation::Min(operands)
        | Operation::Max(operands) => operands
            .iter()
            .try_for_each(|operand| refuse_identifiers_of_expression(&operand.0)),
        Operation::Subtract(left, right)
        | Operation::Divide(left, right)
        | Operation::Modulo(left, right)
        | Operation::Power(left, right) => {
            refuse_identifiers_of_expression(&left.0)?;
            refuse_identifiers_of_expression(&right.0)
        }
        Operation::Abs(operand) => refuse_identifiers_of_expression(&operand.0),
        Operation::CountOf(CountOf::Filtered(_, filter))
        | Operation::SumOf(SumOf::Filtered(_, _, filter)) => refuse_identifiers_of_filter(filter),
        Operation::CountOf(CountOf::Every(_))
        | Operation::SumOf(SumOf::Every(_, _))
        | Operation::Referenced(_, _)
        | Operation::IfAbsent(_, _)
        | Operation::Length(_)
        | Operation::ByteLength(_)
        | Operation::Count(_)
        | Operation::CountPresent(_)
        | Operation::ByteAt(_, _)
        | Operation::Const(_) => Ok(()),
    }
}

fn refuse_identifiers_of_filter(filter: &AggregateFilter) -> Result<(), DataContractError> {
    for (key, binding) in filter.iter() {
        if let ("$id", AggregateBinding::Property(id)) = (key, binding) {
            refuse_an_identifier_that_is_not_a_plain_name(id)?;
        }
    }
    Ok(())
}
