//! The member order check of a contract registered from its typed definitions: the answer
//! [`MemberPositionOrder::first_error_of_registration`](super::MemberPositionOrder::first_error_of_registration)
//! gives on the schemas the definitions write back to, read from the definitions themselves.
//!
//! At registration every object is one the contract gains, so only those rules apply: each
//! object lists its members at consecutive positions in map order, and each `$ref` points into
//! `$defs`, at a property schema whose objects do, without reaching itself or nesting deeper
//! than the parse admits. A definition keeps every `position` and every `$ref` as written.
//!
//! A `$ref` is resolved as the document type parser resolves it, `/` and `.` read alike: to a
//! definition of `$defs`, and from there through the members of an object (`properties`),
//! `items`, `contains`, and the keywords that hold a value. Where it leads into what a reference
//! (`refersTo`) or a literal holds, or to a literal that is an object or holds a `$ref`, the
//! check does not follow it and refuses it ([`NOT_FOLLOWED`]): no such `$ref` is admitted at
//! registration, which reads a `$ref` of a definition as `#/$defs/<name>` only.

use super::{
    members_not_at_consecutive_positions, nested_too_deep, reaches_its_own_schema,
    reference_refusal, through_reference, Judged, MemberPositionOrderError, NOT_INTO_DEFINITIONS,
    REACHES_NOTHING, REACHES_NO_PROPERTY_SCHEMA,
};
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::property::{
    Literal, Property, ValueType, ValueTypes,
};
use crate::data_contract::document_type::definition::v0::reference::Reference;
use crate::data_contract::document_type::definition::v0::support::{OneOrMany, OrderedMap};
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use platform_version::version::PlatformVersion;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// Why a `$ref` this check does not follow is refused.
pub(super) const NOT_FOLLOWED: &str =
    "the check of a typed definition follows a `$ref` through the members of an object, `items` \
     and `contains` only, and to a value no further";

/// [`MemberPositionOrder`](super::MemberPositionOrder) for a contract being registered from its
/// typed definitions, with the `$defs` the registration writes. See the module documentation.
pub struct DefinitionMemberPositionOrder<'a> {
    definitions: Option<&'a SchemaDefinitions>,
    /// As [`MemberPositionOrder`](super::MemberPositionOrder) holds it.
    max_depth: usize,
    deepest: Cell<usize>,
    cut_short: Cell<bool>,
    reference_nesting: Cell<usize>,
    /// What each value a `$ref` reaches was judged, by its address in the definitions.
    judged_gained_references: RefCell<BTreeMap<*const (), Judged>>,
    cut_short_references: RefCell<Vec<*const ()>>,
}

/// What a `$ref` reaches.
enum Reached<'a> {
    /// Nothing: the document type parser follows it to nothing.
    Nothing,
    /// A value that is no property schema (a map with a `type`).
    NoPropertySchema,
    /// A property schema of the grammar.
    Property(&'a Property),
    /// A property schema with nothing below it to walk: a reference naming one kind of target,
    /// or a literal map with a `type` that is not `object` and no `$ref`, by its address.
    Leaf(*const ()),
    /// A value this check does not follow ([`NOT_FOLLOWED`]).
    Unfollowed,
}

/// A value of a definition on the way a `$ref` resolves.
enum Node<'a> {
    Property(&'a Property),
    Members(&'a OrderedMap<Nested<Property>>),
    Reference(&'a Reference),
    Literal(&'a Literal),
    Literals(&'a [Literal]),
    /// A list of texts, of this many.
    Texts(usize),
    /// A map of the grammar holding no property schema (`dependentRequired`, `generatedFrom`,
    /// `encryptedFor`).
    Map,
    /// A text, a number or a boolean.
    Scalar,
}

impl<'a> DefinitionMemberPositionOrder<'a> {
    /// With the `$defs` the registration writes.
    pub fn new(
        definitions: Option<&'a SchemaDefinitions>,
        platform_version: &PlatformVersion,
    ) -> Self {
        Self {
            definitions,
            max_depth: platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .max_depth as usize,
            deepest: Cell::new(0),
            cut_short: Cell::new(false),
            reference_nesting: Cell::new(0),
            judged_gained_references: RefCell::new(BTreeMap::new()),
            cut_short_references: RefCell::new(Vec::new()),
        }
    }

    /// The first object of a contract being registered, in its document type definitions or its
    /// `$defs`, whose members' order is refused, as
    /// [`MemberPositionOrder::first_error_of_registration`](super::MemberPositionOrder::first_error_of_registration)
    /// refuses it in the schemas they write back to.
    pub fn first_error_of_registration<'d>(
        &self,
        document_definitions: impl IntoIterator<Item = &'d DocumentTypeDefinition>,
    ) -> Option<MemberPositionOrderError> {
        document_definitions
            .into_iter()
            .find_map(|definition| self.first_error_of_document_type(definition))
            .or_else(|| self.first_error_of_definitions().map(|(_, error)| error))
    }

    fn first_error_of_document_type(
        &self,
        definition: &DocumentTypeDefinition,
    ) -> Option<MemberPositionOrderError> {
        self.forget_answers_cut_short();
        let DocumentTypeDefinition::V0(definition) = definition;
        definition
            .properties
            .iter()
            .find_map(|(name, property)| self.first_error(property, name, 0))
    }

    /// The first `$defs` definition whose members' order is refused, with its name.
    pub fn first_error_of_definitions(&self) -> Option<(String, MemberPositionOrderError)> {
        self.forget_answers_cut_short();
        let SchemaDefinitions::V0(definitions) = self.definitions?;
        definitions.iter().find_map(|(name, definition)| {
            self.first_error(definition, &format!("$defs.{name}"), 0)
                .map(|error| (name.to_string(), error))
        })
    }

    fn first_error(
        &self,
        property: &'a Property,
        path: &str,
        depth: usize,
    ) -> Option<MemberPositionOrderError> {
        if let Some(refusal) = self.reached(depth, path) {
            return Some(refusal);
        }
        if let Some(reference) = &property.reference {
            return self.gained_reference_error(reference, path, depth);
        }
        if property.value_type != Some(ValueTypes::One(ValueType::Object)) {
            return None;
        }
        let members = property.properties.as_ref()?;
        if let Some(error) = members_not_at_consecutive_positions(
            members.iter().map(|(name, member)| (name, member.position)),
            path,
        ) {
            return Some(error);
        }
        members.iter().find_map(|(name, member)| {
            self.first_error(&member.0, &format!("{path}.{name}"), depth + 1)
        })
    }

    fn gained_reference_error(
        &self,
        reference: &str,
        path: &str,
        depth: usize,
    ) -> Option<MemberPositionOrderError> {
        if !reference.starts_with("#/$defs/") {
            return Some(reference_refusal(path, reference, NOT_INTO_DEFINITIONS));
        }
        let (key, property) = match self.resolve(reference) {
            Reached::Nothing => return Some(reference_refusal(path, reference, REACHES_NOTHING)),
            Reached::NoPropertySchema => {
                return Some(reference_refusal(
                    path,
                    reference,
                    REACHES_NO_PROPERTY_SCHEMA,
                ))
            }
            Reached::Unfollowed => return Some(reference_refusal(path, reference, NOT_FOLLOWED)),
            Reached::Property(property) => (std::ptr::from_ref(property).cast(), Some(property)),
            Reached::Leaf(key) => (key, None),
        };
        let error = self.judged_gained_reference(key, property, reference, depth);
        if self.reference_nesting.get() > 0 {
            error
        } else {
            error.map(|error| through_reference(error, path, reference))
        }
    }

    /// As `MemberPositionOrder::judged_gained_reference`: the value at `key`, a property
    /// schema, walked once.
    fn judged_gained_reference(
        &self,
        key: *const (),
        property: Option<&'a Property>,
        reference: &str,
        depth: usize,
    ) -> Option<MemberPositionOrderError> {
        let judged = self.judged_gained_references.borrow().get(&key).cloned();
        match judged {
            Some(Judged::Walking) => return Some(reaches_its_own_schema(reference)),
            Some(Judged::Done { error, height }) => {
                return self.reached(depth + 1 + height, reference).or(error);
            }
            None => {}
        }
        self.judged_gained_references
            .borrow_mut()
            .insert(key, Judged::Walking);
        let deepest_outside = self.deepest.replace(depth + 1);
        let cut_short_outside = self.cut_short.replace(false);
        self.reference_nesting.set(self.reference_nesting.get() + 1);
        let error = match property {
            Some(property) => self.first_error(property, reference, depth + 1),
            None => self.reached(depth + 1, reference),
        };
        self.reference_nesting
            .set(self.reference_nesting.get().saturating_sub(1));
        let deepest_inside = self.deepest.get();
        self.deepest.set(deepest_outside.max(deepest_inside));
        let cut_short = self.cut_short.get();
        self.cut_short.set(cut_short_outside || cut_short);
        self.judged_gained_references.borrow_mut().insert(
            key,
            Judged::Done {
                error: error.clone(),
                height: deepest_inside.saturating_sub(depth + 1),
            },
        );
        if cut_short {
            self.cut_short_references.borrow_mut().push(key);
        }
        error
    }

    fn reached(&self, depth: usize, path: &str) -> Option<MemberPositionOrderError> {
        self.deepest.set(self.deepest.get().max(depth));
        (depth > self.max_depth).then(|| {
            self.cut_short.set(true);
            nested_too_deep(path, self.max_depth)
        })
    }

    fn forget_answers_cut_short(&self) {
        let mut judged_gained_references = self.judged_gained_references.borrow_mut();
        for target in self.cut_short_references.borrow_mut().drain(..) {
            judged_gained_references.remove(&target);
        }
    }

    /// What `reference`, which starts with `#/$defs/`, reaches, as the document type parser
    /// resolves it in the `$defs` the definitions write back to
    /// (`DefinitionsRoot::resolve_as_parsed`).
    fn resolve(&self, reference: &str) -> Reached<'a> {
        let Some(path) = reference.strip_prefix("#/") else {
            return Reached::Nothing;
        };
        let path = path.replace('/', ".");
        let mut segments = path.splitn(3, '.');
        let (Some("$defs"), Some(name)) = (segments.next(), segments.next()) else {
            return Reached::Unfollowed;
        };
        // The parser's array syntax on a name reaches a list, which no definition is
        let plain_name = !name.contains('[') || matches!(array_path(name), Ok(None));
        let definition = match self.definitions {
            Some(SchemaDefinitions::V0(definitions)) if plain_name => definitions.get(name),
            _ => None,
        };
        let Some(definition) = definition else {
            return Reached::Nothing;
        };
        let mut node = Node::Property(definition);
        for segment in segments.next().into_iter().flat_map(|rest| rest.split('.')) {
            node = match step(node, segment) {
                Ok(Some(next)) => next,
                Ok(None) => return Reached::Nothing,
                Err(()) => return Reached::Unfollowed,
            };
        }
        reached(node)
    }
}

/// The value `segment` of a `$ref` leads to from `node`, as `Value::get_value_at_path` takes
/// one step: `Ok(None)` where it leads to nothing, `Err` where this check does not follow it.
fn step<'a>(node: Node<'a>, segment: &str) -> Result<Option<Node<'a>>, ()> {
    let Ok(array) = array_path(segment) else {
        return Ok(None);
    };
    match (node, array) {
        (Node::Property(property), None) => Ok(keyword(property, segment)),
        (Node::Property(property), Some((field, Some(index)))) => {
            Ok(match keyword(property, field) {
                Some(Node::Literals(literals)) => literals.get(index).map(Node::Literal),
                Some(Node::Texts(count)) => (index < count).then_some(Node::Scalar),
                _ => None,
            })
        }
        (Node::Members(members), None) => {
            Ok(members.get(segment).map(|member| Node::Property(&member.0)))
        }
        (Node::Literal(Literal::Map(entries)), None) => {
            Ok(entries.get(segment).map(|entry| Node::Literal(&entry.0)))
        }
        (Node::Literal(Literal::Map(entries)), Some((field, Some(index)))) => {
            Ok(match entries.get(field).map(|entry| &entry.0) {
                Some(Literal::List(members)) => {
                    members.get(index).map(|member| Node::Literal(&member.0))
                }
                _ => None,
            })
        }
        (Node::Reference(_), _) | (Node::Map, _) => Err(()),
        // A step into a list or a scalar, or a list's syntax without an index, reaches nothing
        _ => Ok(None),
    }
}

/// What a `$ref` reaches at `node`.
fn reached(node: Node<'_>) -> Reached<'_> {
    match node {
        Node::Property(property) => match property.value_type {
            Some(ValueTypes::One(_)) => Reached::Property(property),
            _ => Reached::NoPropertySchema,
        },
        Node::Reference(reference) => match reference.target {
            Some(OneOrMany::One(_)) => Reached::Leaf(std::ptr::from_ref(reference).cast()),
            _ => Reached::NoPropertySchema,
        },
        Node::Literal(literal @ Literal::Map(entries)) => {
            match entries.get("type").map(|entry| &entry.0) {
                Some(Literal::Text(kind)) => {
                    if kind == "object" || entries.get("$ref").is_some() {
                        Reached::Unfollowed
                    } else {
                        Reached::Leaf(std::ptr::from_ref(literal).cast())
                    }
                }
                _ => Reached::NoPropertySchema,
            }
        }
        Node::Members(_)
        | Node::Literal(_)
        | Node::Literals(_)
        | Node::Texts(_)
        | Node::Map
        | Node::Scalar => Reached::NoPropertySchema,
    }
}

/// The value the keyword `key` of `property` holds, as the schema it writes back to holds it.
fn keyword<'a>(property: &'a Property, key: &str) -> Option<Node<'a>> {
    Some(match key {
        "type" => match property.value_type.as_ref()? {
            ValueTypes::One(_) => Node::Scalar,
            ValueTypes::AnyOf(kinds) => Node::Texts(kinds.len()),
        },
        "properties" => Node::Members(property.properties.as_ref()?),
        "items" => Node::Property(&property.items.as_ref()?.0),
        "contains" => Node::Property(&property.contains.as_ref()?.0),
        "refersTo" => Node::Reference(&property.refers_to.as_ref()?.0),
        "const" => Node::Literal(property.constant.as_ref()?),
        "enum" => Node::Literals(property.allowed_values.as_ref()?),
        "examples" => Node::Literals(property.examples.as_ref()?),
        "required" => Node::Texts(property.required.as_ref()?.len()),
        "dependentRequired" => {
            property.dependent_required.as_ref()?;
            Node::Map
        }
        "generatedFrom" => {
            property.generated_from.as_ref()?;
            Node::Map
        }
        "encryptedFor" => {
            property.encrypted_for.as_ref()?;
            Node::Map
        }
        other => {
            if !property.declared_keywords().contains(&other) {
                return None;
            }
            Node::Scalar
        }
    })
}

/// How `text` reads as the parser's array syntax, `name[index]`, as `Value::get_value_at_path`
/// reads a segment: `Ok(None)` when it is no such syntax, `Err` when its index is no integer.
fn array_path(text: &str) -> Result<Option<(&str, Option<usize>)>, ()> {
    let Some(open_bracket) = text.rfind('[') else {
        return Ok(None);
    };
    let (Some(field), Some(inside)) = (
        text.get(..open_bracket),
        text.get(open_bracket + 1..)
            .and_then(|rest| rest.strip_suffix(']')),
    ) else {
        return Ok(None);
    };
    if field.is_empty() || !field.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Ok(None);
    }
    if inside.is_empty() {
        return Ok(Some((field, None)));
    }
    inside
        .parse::<usize>()
        .map(|index| Some((field, Some(index))))
        .map_err(|_| ())
}
