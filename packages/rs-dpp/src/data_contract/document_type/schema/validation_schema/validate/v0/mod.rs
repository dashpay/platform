//! Generation 0 of the native validator (`validation_schema` 0, protocol version 15): it
//! checks a document value against the [`ValidationSchema`] as the JSON Schema validator the document validator compiles
//! checks it against the schema the tree was built from.
//!
//! The value checked is the JSON the document validator converts a document's properties
//! to. Each keyword repeats the pinned fork's check, with the crates the fork uses where it
//! uses one: bounds compare exactly across the unsigned, signed and float readings of two
//! numbers (`num-cmp`); `multipleOf` divides in f64 and, when the quotient overflows,
//! decides on `fraction`'s reading of both numbers; `enum`, `const` and `uniqueItems`
//! compare as their [`SchemaNode`] fields say; a string's length counts its characters; a
//! `pattern` is searched for anywhere in the string; and each format reads a string as the
//! fork reads it (the `time` crate for dates, `url` for URIs, the standard library for IP
//! addresses). `maxBytes` and `encryptedFor` are not checked here: document validation
//! checks them in steps of their own, on the properties the document type parser builds.
//!
//! The walk stops at the first violation it meets, the one consensus reports, and meets
//! them in a fixed order, not in the order the schema writes its keywords, where the JSON
//! Schema validator lists them. A node's `$ref` is followed first, then `type`, `enum` and
//! `const`, then the keywords of the value's kind:
//! an object's declared properties in declared order, `additionalProperties`, `required`,
//! `minProperties`, `maxProperties` and `dependentRequired` by name; an array's `items`,
//! `contains`, `minItems`, `maxItems` and `uniqueItems`; a string's `minLength`,
//! `maxLength` and `pattern`; a number's bounds and `multipleOf`; then `format` and
//! `byteArray`. A value breaking one keyword gets the violation the JSON Schema validator
//! reports, and every violation is a `JsonSchemaError`, so the verdict and the error code
//! are the same; a value breaking several can get another violation first.

#[cfg(feature = "validation")]
use super::super::v0::{pattern_refusal, reached_through};
use super::super::{
    structure_error, validator_regex_parses, ArrayConstraints, JsonType, JsonTypes,
    NumberConstraints, ObjectConstraints, SchemaNode, StringConstraints, ValidationSchema,
    ValidatorFormat,
};
use super::{DocumentSchemaValidator, EnumViolationListing, PatternCell};
use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::consensus::basic::value_error::ValueError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use fraction::{BigFraction, BigUint};
use num_cmp::NumCmp;
use once_cell::sync::Lazy;
use platform_value::Value;
use regex::Regex;
use serde_json::{json, Map as JsonMap, Number as JsonNumber, Value as JsonValue};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::net::IpAddr;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use time::format_description::well_known::Rfc3339;
use url::Url;

#[cfg(all(test, feature = "validation"))]
mod tests;
// The same check of the platform values a document's properties are, which protocol version
// 16 runs: it reads this module's helpers and changes none
#[cfg(feature = "validation")]
mod match_fee;
mod value;

/// The array length up to which `uniqueItems` compares elements pairwise with the JSON
/// Schema validator's numeric equality; it compares a longer array's elements by their
/// JSON value instead.
pub(super) const UNIQUE_ITEMS_PAIRWISE_LIMIT: usize = 15;

/// The `enum` length up to which the walk compares a value with each allowed value in turn;
/// it looks a value up among a longer enum's values by [`MemberKey`] instead, which reaches
/// the same verdict.
pub(super) const ENUM_SCAN_LIMIT: usize = 16;

/// A date's digits, as the JSON Schema validator requires them besides the date parse,
/// which ignores missing zero padding.
static DATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}\z").expect("a literal pattern compiles"));

/// A time, as the JSON Schema validator's `time` format reads one.
static TIME: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^([01][0-9]|2[0-3]):([0-5][0-9]):([0-5][0-9])(\.[0-9]{6})?(([Zz])|([+|\-]([01][0-9]|2[0-3]):[0-5][0-9]))\z",
    )
    .expect("a literal pattern compiles")
});

impl DocumentSchemaValidator {
    /// Generation 0's validator of `schema`. Every `pattern` it holds is checked to parse,
    /// whatever built the schema, and none is compiled: a pattern is compiled the first time a
    /// value reaches it. Refuses a `pattern` that does not parse and a property declared
    /// twice, which the builder refuses already, and a chain of `$ref`s that returns to where
    /// it started without entering the value.
    pub(super) fn with_patterns_v0(
        schema: Arc<ValidationSchema>,
    ) -> Result<Self, DataContractError> {
        let mut patterns = BTreeMap::new();
        {
            let mut nodes: Vec<&SchemaNode> = vec![&schema.root];
            nodes.extend(schema.references.values().map(|node| node.as_ref()));
            while let Some(node) = nodes.pop() {
                if let Some(pattern) = node.string.as_deref().and_then(|s| s.pattern.as_ref()) {
                    if !patterns.contains_key(pattern) {
                        let parsed = PatternCell::parsed(pattern).ok_or_else(|| {
                            structure_error(format!(
                                "the JSON Schema validator compiles no `pattern` `{pattern}`"
                            ))
                        })?;
                        patterns.insert(pattern.clone(), parsed);
                    }
                }
                if let Some(object) = node.object.as_deref() {
                    // The walk counts the declared properties a value holds against its keys
                    let mut names = BTreeSet::new();
                    for (name, property) in object.properties.iter().flatten() {
                        if !names.insert(name) {
                            return Err(structure_error(format!(
                                "the property `{name}` is declared twice"
                            )));
                        }
                        nodes.push(property);
                    }
                }
                if let Some(array) = node.array.as_deref() {
                    nodes.extend(array.items.as_deref());
                    nodes.extend(array.contains.as_deref());
                }
            }
        }
        // Each `$ref` is followed at the same value: a chain longer than the references
        // held returns to one of them, and entering it would consume nothing of the value
        let references = &schema.references;
        for (address, start) in references {
            let mut node: &SchemaNode = start;
            let mut followed = 0;
            while let Some(next) = node
                .reference
                .as_ref()
                .and_then(|reference| references.get(reference))
            {
                followed += 1;
                if followed > references.len() {
                    return Err(structure_error(format!(
                        "`$ref` `{address}` leads to a cycle of references that consumes \
                         nothing of the value"
                    )));
                }
                node = next;
            }
        }
        Ok(Self {
            generation: 0,
            schema,
            patterns,
            #[cfg(feature = "validation")]
            nodes_leading_to_a_pattern: Default::default(),
        })
    }

    /// Generation 0's compile of every pattern, as registration compiles them: the patterns of
    /// the document schema, then those of each schema a `$ref` reaches, by reference, each
    /// schema's own pattern before those below it, a property's in declared order, then
    /// `items`, then `contains`. Refuses the first pattern that does not compile, as the
    /// builder refuses one that does not parse, saying which reference reached it.
    #[cfg(feature = "validation")]
    pub(super) fn compile_patterns_v0(&self) -> Result<(), DataContractError> {
        if let Some(pattern) = self.first_uncompiled_pattern(&self.schema.root) {
            return Err(pattern_refusal(pattern));
        }
        for (reference, node) in &self.schema.references {
            if let Some(pattern) = self.first_uncompiled_pattern(node) {
                return Err(reached_through(pattern_refusal(pattern), reference));
            }
        }
        Ok(())
    }

    /// The first pattern of `node` and the schemas below it, in the order
    /// [`Self::compile_patterns_v0`] compiles them, that does not compile.
    #[cfg(feature = "validation")]
    fn first_uncompiled_pattern<'n>(&self, node: &'n SchemaNode) -> Option<&'n str> {
        if let Some(pattern) = node.string.as_deref().and_then(|s| s.pattern.as_deref()) {
            if self
                .patterns
                .get(pattern)
                .and_then(PatternCell::regex)
                .is_none()
            {
                return Some(pattern);
            }
        }
        let properties = node
            .object
            .as_deref()
            .into_iter()
            .flat_map(|object| object.properties.iter().flatten())
            .map(|(_, property)| property);
        let array = node.array.as_deref();
        let items = array.and_then(|array| array.items.as_deref());
        let contains = array.and_then(|array| array.contains.as_deref());
        properties
            .chain(items)
            .chain(contains)
            .find_map(|below| self.first_uncompiled_pattern(below))
    }

    /// Generation 0's check of `instance`: the walk stops at the first violation it meets.
    /// Errs only on a cycle of `$ref`s that consumes nothing of the value, which
    /// [`Self::with_patterns_v0`] refuses.
    pub(super) fn validate_v0(
        &self,
        instance: &JsonValue,
        max_value_depth: Option<usize>,
        enum_listing: Option<EnumViolationListing>,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        let mut walk = Walk::new(self, false, max_value_depth);
        walk.enum_listing = enum_listing;
        walk.node(&self.schema.root, instance, 0, 0)?;
        if let Some(depth) = *walk.too_deep.borrow() {
            // Guarded only when a limit is set, so one is
            let max = max_value_depth.unwrap_or(depth);
            return Ok(Some(document_value_depth_error(depth, max)));
        }
        Ok(walk
            .violation
            .map(|violation| ConsensusError::BasicError(BasicError::JsonSchemaError(violation))))
    }
}

/// The error the document validator's depth check reports for a value nested past the
/// system maximum, which the walk returns for a value its own caller let past that check.
fn document_value_depth_error(actual: usize, max: usize) -> ConsensusError {
    ConsensusError::BasicError(BasicError::ValueError(ValueError::new_from_string(
        format!("document value depth {actual} exceeds system maximum {max}"),
    )))
}

/// One check of a value against the schema, stopping at the first failure it meets. The
/// lifetime `'i` is the checked value's: every value the walk descends into, and so every
/// key `held` records, is a borrow of the one value passed to [`Self::validate_v0`], which
/// outlives the walk, so a key in `held` never outlives what it identifies.
struct Walk<'v, 'i> {
    validator: &'v DocumentSchemaValidator,
    /// Whether the walk only asks whether the value matches, as the JSON Schema validator
    /// asks of each element against a `contains` schema: it builds no violation, and skips
    /// `byteArray`, whose match check accepts every value.
    matching_only: bool,
    /// Whether the walk met a failure: it has its answer and checks nothing more.
    failed: bool,
    instance_path: Vec<Segment<'v>>,
    schema_path: Vec<Segment<'v>>,
    /// The length of `schema_path` at each `$ref` the walk is inside, innermost last.
    reference_sites: Vec<usize>,
    /// The failure met, as the JSON Schema error reporting it, unless the walk only asks
    /// whether the value matches.
    violation: Option<JsonSchemaError>,
    /// The (value, schema node) pairs the walk has shown to hold, by address, shared with
    /// the walks a `contains` spawns. A value and a schema node are each a tree the walk
    /// borrows for the whole validation, so their addresses identify them, and a pair holds
    /// or not whatever path reaches it. `contains` and `items` can lead the walk to the same
    /// pair, and a schema a `$ref` reaches is one node however many references reach it, so
    /// without this a value nested `d` deep under both keywords is checked `2^d` times;
    /// recording each pair that holds checks it once.
    held: Rc<RefCell<HashSet<(usize, usize)>>>,
    /// The value-nesting depth past which the walk refuses the value, as the document
    /// validator's own depth check refuses it before the walk, or `None` for no limit. The
    /// walk descends into a value as deep as the value nests, so a self-referential schema
    /// that the depth check did not refuse (a contract stored before this version, whose
    /// schema the depth check does not re-read) could otherwise recurse as deep as the value.
    max_value_depth: Option<usize>,
    /// The value-nesting depth at which the walk first went past `max_value_depth`, shared
    /// with the walks a `contains` spawns so one going too deep refuses the whole value.
    too_deep: Rc<RefCell<Option<usize>>>,
    /// The allowed values of each `enum` longer than [`ENUM_SCAN_LIMIT`] the walk has met, by
    /// the address of the schema's list, as the keys it looks a value up by: built the first
    /// time the walk checks a value against the list, and shared with the walks a `contains`
    /// spawns, so each value costs one lookup however many values the list holds. Each list's
    /// keys are held with the deepest nesting any of them has.
    enum_members: Rc<RefCell<HashMap<usize, EnumMembers>>>,
    /// How much of an `enum`'s allowed values a violation lists, or `None` for all of them.
    enum_listing: Option<EnumViolationListing>,
    /// Ties the walk to the checked value's lifetime `'i`, so the borrow checker refuses a
    /// value that does not outlive the walk: every address in `held` stays valid while it is
    /// held, and a temporary can never be checked against the cache.
    instance: PhantomData<&'i JsonValue>,
}

/// A step of a path through the document or the schema, rendered only when a violation is
/// reported.
#[derive(Clone, Copy)]
enum Segment<'v> {
    Name(&'v str),
    Index(usize),
}

impl<'v, 'i> Walk<'v, 'i> {
    fn new(
        validator: &'v DocumentSchemaValidator,
        matching_only: bool,
        max_value_depth: Option<usize>,
    ) -> Self {
        Self {
            validator,
            matching_only,
            failed: false,
            instance_path: Vec::new(),
            schema_path: Vec::new(),
            reference_sites: Vec::new(),
            violation: None,
            held: Rc::new(RefCell::new(HashSet::new())),
            max_value_depth,
            too_deep: Rc::new(RefCell::new(None)),
            enum_members: Rc::new(RefCell::new(HashMap::new())),
            enum_listing: None,
            instance: PhantomData,
        }
    }

    /// A walk to match an element against a `contains` schema, sharing with this walk the
    /// pairs already shown to hold, the value-depth limit, and where the value first went too
    /// deep, so neither is rechecked or lost across the boundary.
    fn contains_walk(&self) -> Self {
        Self {
            validator: self.validator,
            matching_only: true,
            failed: false,
            instance_path: Vec::new(),
            schema_path: Vec::new(),
            reference_sites: Vec::new(),
            violation: None,
            held: Rc::clone(&self.held),
            max_value_depth: self.max_value_depth,
            too_deep: Rc::clone(&self.too_deep),
            enum_members: Rc::clone(&self.enum_members),
            enum_listing: None,
            instance: PhantomData,
        }
    }

    /// Whether the walk has its answer.
    fn done(&self) -> bool {
        self.failed
    }

    /// A violation of `keyword`, whose parameters and message `details` gives: built only
    /// for the first failure, and only when the walk reports it.
    fn fail(
        &mut self,
        keyword: &'static str,
        property_name: &str,
        details: impl FnOnce() -> (JsonValue, String),
    ) {
        self.fail_under(keyword, keyword, property_name, details);
    }

    /// [`Walk::fail`] for a violation of `keyword` the schema holds under `schema_keyword`,
    /// as a `dependentRequired` entry reports a missing property as `required`.
    fn fail_under(
        &mut self,
        schema_keyword: &'static str,
        keyword: &'static str,
        property_name: &str,
        details: impl FnOnce() -> (JsonValue, String),
    ) {
        if self.failed {
            return;
        }
        self.failed = true;
        if self.matching_only {
            return;
        }
        self.schema_path.push(Segment::Name(schema_keyword));
        let schema_path = pointer(&self.schema_path);
        self.schema_path.pop();
        let (params, message) = details();
        self.report(keyword, schema_path, params, property_name, message);
    }

    fn report(
        &mut self,
        keyword: &'static str,
        schema_path: String,
        params: JsonValue,
        property_name: &str,
        message: String,
    ) {
        self.failed = true;
        self.violation = Some(JsonSchemaError::new(
            message,
            keyword.to_string(),
            pointer(&self.instance_path),
            schema_path,
            params.into(),
            property_name.to_string(),
        ));
    }

    /// Checks `instance` against `node`, reached through `references_in_a_row` `$ref`s
    /// since the walk last entered a value.
    fn node(
        &mut self,
        node: &'v SchemaNode,
        instance: &'i JsonValue,
        references_in_a_row: usize,
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        // The value is a container nested past the depth the document validator allows. Its
        // own depth check refuses such a value before the walk, so this is reached only by a
        // caller that skipped it; the walk stops here rather than recurse as deep as the
        // value, and the value is refused as the depth check refuses it. Only a container is
        // counted and checked, as the depth check counts only maps and arrays and gives each
        // top-level property the full budget, so the two agree on which value is too deep.
        if (instance.is_array() || instance.is_object())
            && self.max_value_depth.is_some_and(|max| value_depth > max)
        {
            let mut too_deep = self.too_deep.borrow_mut();
            if too_deep.is_none() {
                *too_deep = Some(value_depth);
            }
            self.failed = true;
            return Ok(());
        }
        // A pair already shown to hold holds again: `contains` and `items`, and the schemas
        // a `$ref` reaches, can lead the walk back to the same value and schema node, and the
        // walk's verdict on a pair is the pair's alone, so checking it once is enough. Only a
        // pair that held is recorded, so this changes no verdict and reports the same first
        // violation: the walk still reaches each failure the first way it would.
        let pair = (
            instance as *const JsonValue as usize,
            node as *const SchemaNode as usize,
        );
        if self.held.borrow().contains(&pair) {
            return Ok(());
        }
        self.node_inner(node, instance, references_in_a_row, value_depth)?;
        if !self.failed {
            self.held.borrow_mut().insert(pair);
        }
        Ok(())
    }

    fn node_inner(
        &mut self,
        node: &'v SchemaNode,
        instance: &'i JsonValue,
        references_in_a_row: usize,
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        if let Some(reference) = &node.reference {
            let validator = self.validator;
            let references = &validator.schema.references;
            let target = references.get(reference).ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "the validation schema holds no schema for `$ref` `{reference}`"
                ))
            })?;
            if references_in_a_row >= references.len() {
                return Err(ProtocolError::CorruptedCodeExecution(format!(
                    "`$ref` `{reference}` closes a cycle of references that consumes nothing \
                     of the value"
                )));
            }
            // The JSON Schema validator reports a target's violations as if the target sat
            // in the place of the `$ref`
            self.reference_sites.push(self.schema_path.len());
            self.node(target, instance, references_in_a_row + 1, value_depth)?;
            self.reference_sites.pop();
            if self.done() {
                return Ok(());
            }
        }
        if let Some(types) = &node.types {
            if !types_admit(types, instance) {
                self.fail("type", "", || {
                    let names = match types {
                        JsonTypes::One(json_type) => json!(json_type.name()),
                        // A list of one type reads as that type
                        JsonTypes::AnyOf(json_types) => match json_types.as_slice() {
                            [json_type] => json!(json_type.name()),
                            // Each type once, in alphabetical order, as the JSON Schema
                            // validator lists them: `["string", "string"]` reads as
                            // `["string"]`
                            json_types => {
                                let mut names: Vec<&str> = json_types
                                    .iter()
                                    .map(|json_type| json_type.name())
                                    .collect();
                                names.sort_unstable();
                                names.dedup();
                                json!(names)
                            }
                        },
                    };
                    let message = format!("{instance} is not of type {names}");
                    (json!({ "type": names }), message)
                });
            }
        }
        if self.done() {
            return Ok(());
        }
        if let Some(values) = &node.enum_values {
            if !self.enum_admits(values, instance) {
                let listing = self.enum_listing;
                self.fail("enum", "", || {
                    let (options, unlisted) = listed_values(values, listing);
                    let message = match unlisted {
                        0 => format!("{instance} is not one of {options}"),
                        unlisted => {
                            format!("{instance} is not one of {options} or {unlisted} more")
                        }
                    };
                    (json!({ "enum": options }), message)
                });
            }
        }
        if self.done() {
            return Ok(());
        }
        if let Some(constant) = &node.constant {
            if !const_admits(constant, instance) {
                self.fail("const", "", || {
                    let expected = json_of_value(constant);
                    let message = format!("{expected} was expected");
                    (json!({ "allowedValue": expected }), message)
                });
            }
        }
        if self.done() {
            return Ok(());
        }
        match instance {
            JsonValue::Object(map) => {
                if let Some(object) = node.object.as_deref() {
                    self.object(object, map, value_depth)?;
                }
            }
            JsonValue::Array(items) => {
                if let Some(array) = node.array.as_deref() {
                    self.array(array, items, value_depth)?;
                }
            }
            JsonValue::String(string) => {
                if let Some(constraints) = node.string.as_deref() {
                    self.string(constraints, string)?;
                }
                if self.done() {
                    return Ok(());
                }
                if let Some(format) = node.format.as_deref().and_then(|f| f.format) {
                    if !format_admits(format, string) {
                        self.fail("format", "", || {
                            let name = format.name();
                            (
                                json!({ "format": name }),
                                format!("{instance} is not a \"{name}\""),
                            )
                        });
                    }
                }
            }
            JsonValue::Number(number) => {
                if let Some(constraints) = node.number.as_deref() {
                    self.number(constraints, number)?;
                }
            }
            JsonValue::Null | JsonValue::Bool(_) => {}
        }
        if !self.matching_only
            && !self.done()
            && node.array.as_deref().is_some_and(|array| array.byte_array)
        {
            self.byte_array(instance);
        }
        Ok(())
    }

    /// Whether `instance` equals one of `values`, an `enum`'s allowed values, as
    /// [`equal_value`] compares them: by a scan of a short list, and by a lookup of the
    /// value's [`MemberKey`] among a longer list's, whose keys are built once per walk.
    fn enum_admits(&self, values: &'v [Value], instance: &JsonValue) -> bool {
        if values.len() <= ENUM_SCAN_LIMIT {
            return values.iter().any(|value| equal_value(instance, value));
        }
        let mut members = self.enum_members.borrow_mut();
        let (keys, depth) = members.entry(values.as_ptr() as usize).or_insert_with(|| {
            let keys: HashSet<MemberKey> = values.iter().filter_map(MemberKey::of_value).collect();
            let depth = keys.iter().map(MemberKey::depth).max().unwrap_or(0);
            (keys, depth)
        });
        // A value nested deeper than every allowed value equals none, and is not read further
        MemberKey::of_json(instance, *depth).is_some_and(|key| keys.contains(&key))
    }

    fn object(
        &mut self,
        object: &'v ObjectConstraints,
        map: &'i JsonMap<String, JsonValue>,
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        // The declared properties the value holds: each name is declared once, so when they
        // are all its keys, it holds no other
        let mut declared_keys = 0;
        for (name, property) in object.properties.iter().flatten() {
            let Some(value) = map.get(name) else {
                continue;
            };
            declared_keys += 1;
            self.schema_path.push(Segment::Name("properties"));
            self.schema_path.push(Segment::Name(name));
            self.instance_path.push(Segment::Name(name));
            self.node(property, value, 0, value_depth + 1)?;
            self.instance_path.pop();
            self.schema_path.pop();
            self.schema_path.pop();
            if self.done() {
                return Ok(());
            }
        }
        // Fewer declared keys than keys: the value holds a key it does not declare, which
        // the violation lists only when it is reported. Without `properties` the JSON Schema
        // validator compiles `additionalProperties: false` as a false schema, whose one
        // violation carries no parameters.
        if object.additional_properties == Some(false) && declared_keys < map.len() {
            match &object.properties {
                None => self.fail_under("additionalProperties", "falseSchema", "", || {
                    let message = format!("False schema does not allow {}", json!(map));
                    (json!({}), message)
                }),
                Some(properties) => self.fail("additionalProperties", "", || {
                    let declared: BTreeSet<&str> =
                        properties.iter().map(|(name, _)| name.as_str()).collect();
                    let unexpected: Vec<&String> = map
                        .keys()
                        .filter(|key| !declared.contains(key.as_str()))
                        .collect();
                    let message = format!(
                        "additional properties are not allowed ({unexpected:?} were unexpected)"
                    );
                    (json!({ "additionalProperties": unexpected }), message)
                }),
            }
        }
        if self.done() {
            return Ok(());
        }
        for name in object.required.iter().flatten() {
            if !map.contains_key(name) {
                self.fail("required", &reported_property_name(name), || {
                    (
                        json!({ "missingProperty": name }),
                        format!("\"{name}\" is a required property"),
                    )
                });
                return Ok(());
            }
        }
        let count = map.len() as u64;
        if let Some(minimum) = object.min_properties {
            if count < minimum {
                self.fail("minProperties", "", || {
                    (
                        json!({ "minProperties": minimum }),
                        format!("an object with fewer than {minimum} properties is not allowed"),
                    )
                });
            }
        }
        if let Some(maximum) = object.max_properties {
            if count > maximum {
                self.fail("maxProperties", "", || {
                    (
                        json!({ "maxProperties": maximum }),
                        format!("an object with more than {maximum} properties is not allowed"),
                    )
                });
            }
        }
        if self.done() {
            return Ok(());
        }
        for (name, dependents) in object.dependent_required.iter().flatten() {
            if !map.contains_key(name) {
                continue;
            }
            for dependent in dependents {
                if !map.contains_key(dependent) {
                    let reported = reported_property_name(dependent);
                    self.fail_under("dependentRequired", "required", &reported, || {
                        (
                            json!({ "missingProperty": dependent }),
                            format!("\"{dependent}\" is a required property"),
                        )
                    });
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn array(
        &mut self,
        array: &'v ArrayConstraints,
        items: &'i [JsonValue],
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        if let Some(element) = array.items.as_deref() {
            self.schema_path.push(Segment::Name("items"));
            for (index, item) in items.iter().enumerate() {
                self.instance_path.push(Segment::Index(index));
                self.node(element, item, 0, value_depth + 1)?;
                self.instance_path.pop();
                if self.done() {
                    break;
                }
            }
            self.schema_path.pop();
            if self.done() {
                return Ok(());
            }
        }
        if let Some(contains) = array.contains.as_deref() {
            let mut matched = false;
            for item in items {
                let mut walk = self.contains_walk();
                walk.node(contains, item, 0, value_depth + 1)?;
                if !walk.failed {
                    matched = true;
                    break;
                }
            }
            if !matched {
                self.fail("contains", "", || {
                    (
                        json!({}),
                        "none of the items are valid under the given schema".to_string(),
                    )
                });
                return Ok(());
            }
        }
        let count = items.len() as u64;
        if let Some(minimum) = array.min_items {
            if count < minimum {
                self.fail("minItems", "", || {
                    (
                        json!({ "minItems": minimum }),
                        format!("an array with fewer than {minimum} items is not allowed"),
                    )
                });
            }
        }
        if let Some(maximum) = array.max_items {
            if count > maximum {
                self.fail("maxItems", "", || {
                    (
                        json!({ "maxItems": maximum }),
                        format!("an array with more than {maximum} items is not allowed"),
                    )
                });
            }
        }
        if !self.done() && array.unique_items == Some(true) && !is_unique(items) {
            self.fail("uniqueItems", "", || {
                (json!({}), "the array has non-unique elements".to_string())
            });
        }
        Ok(())
    }

    /// `byteArray`, as Platform's keyword checks a value where errors are reported: an
    /// array whose elements each read as an unsigned integer up to 255, stopping at the
    /// first that does not. The keyword reports no schema path of its own: a violation
    /// carries only the path of the `$ref`s the walk followed to it, which the JSON Schema
    /// validator adds as it returns through each.
    fn byte_array(&mut self, instance: &JsonValue) {
        let failure = match instance {
            JsonValue::Array(items) => {
                items
                    .iter()
                    .enumerate()
                    .find_map(|(index, item)| match item.as_u64() {
                        Some(byte) if byte > u64::from(u8::MAX) => Some((
                            Some(index),
                            "maximum",
                            json!({ "maximum": u8::MAX }),
                            format!("{item} is greater than the maximum of {}", u8::MAX),
                        )),
                        Some(_) => None,
                        None => Some((
                            Some(index),
                            "type",
                            json!({ "type": "integer" }),
                            format!("{item} is not of type \"integer\""),
                        )),
                    })
            }
            _ => Some((
                None,
                "type",
                json!({ "type": "array" }),
                format!("{instance} is not of type \"array\""),
            )),
        };
        let Some((index, keyword, params, message)) = failure else {
            return;
        };
        let schema_path = self
            .reference_sites
            .last()
            .and_then(|&site| self.schema_path.get(..site))
            .map(pointer)
            .unwrap_or_default();
        if let Some(index) = index {
            self.instance_path.push(Segment::Index(index));
        }
        self.report(keyword, schema_path, params, "", message);
        if index.is_some() {
            self.instance_path.pop();
        }
    }

    fn string(&mut self, string: &StringConstraints, value: &str) -> Result<(), ProtocolError> {
        let length = if string.min_length.is_some() || string.max_length.is_some() {
            value.chars().count() as u64
        } else {
            0
        };
        if let Some(minimum) = string.min_length {
            if length < minimum {
                self.fail("minLength", "", || {
                    (
                        json!({ "minLength": minimum }),
                        format!("\"{value}\" is shorter than {minimum} characters"),
                    )
                });
            }
        }
        if let Some(maximum) = string.max_length {
            if length > maximum {
                self.fail("maxLength", "", || {
                    (
                        json!({ "maxLength": maximum }),
                        format!("\"{value}\" is longer than {maximum} characters"),
                    )
                });
            }
        }
        if self.done() {
            return Ok(());
        }
        if let Some(pattern) = &string.pattern {
            let held = self.validator.patterns.get(pattern).ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "the validator holds no `pattern` `{pattern}`"
                ))
            })?;
            match held.regex() {
                Some(regex) => {
                    if !regex.is_match(value) {
                        self.fail("pattern", "", || {
                            (
                                json!({ "pattern": pattern }),
                                format!("\"{value}\" does not match \"{pattern}\""),
                            )
                        });
                    }
                }
                // A pattern that parses but that the `regex` crate does not compile. The JSON
                // Schema validator compiled the schema a `$ref` reaches only when a value
                // reached it, and refused that value with a `format` violation naming the
                // pattern as a `regex` it does not compile; matching a `contains` element,
                // it found no match, as the walk does when it only matches
                None => self.fail_under("pattern", "format", "", || {
                    (
                        json!({ "format": "regex" }),
                        format!("{} is not a \"regex\"", json!(pattern)),
                    )
                }),
            }
        }
        Ok(())
    }

    fn number(
        &mut self,
        number: &NumberConstraints,
        value: &JsonNumber,
    ) -> Result<(), ProtocolError> {
        let item = Num::of_json(value);
        let bounds: [Bound; 4] = [
            (
                &number.minimum,
                "minimum",
                |item, limit| !num_lt(item, limit),
                "less than the minimum of",
            ),
            (
                &number.maximum,
                "maximum",
                |item, limit| !num_gt(item, limit),
                "greater than the maximum of",
            ),
            (
                &number.exclusive_minimum,
                "exclusiveMinimum",
                num_gt,
                "less than or equal to the minimum of",
            ),
            (
                &number.exclusive_maximum,
                "exclusiveMaximum",
                num_lt,
                "greater than or equal to the maximum of",
            ),
        ];
        for (bound, keyword, admits, relation) in bounds {
            let Some(bound) = bound else {
                continue;
            };
            let limit = Num::of_value(bound).ok_or_else(|| not_a_number(keyword))?;
            if !admits(item, limit) {
                self.fail(keyword, "", || {
                    let limit = json_of_value(bound);
                    let message = format!("{value} is {relation} {limit}");
                    (json!({ keyword: limit }), message)
                });
                return Ok(());
            }
        }
        if let Some(divisor) = &number.multiple_of {
            let divisor = Num::of_value(divisor)
                .ok_or_else(|| not_a_number("multipleOf"))?
                .as_f64();
            if !is_multiple_of(value_as_f64(value), divisor) {
                self.fail("multipleOf", "", || {
                    (
                        json!({ "multipleOf": divisor }),
                        format!("{value} is not a multiple of {divisor}"),
                    )
                });
            }
        }
        Ok(())
    }
}

/// A bound of a number: the value the schema holds, its keyword, whether an item within
/// it passes, and how an item outside it relates to it.
type Bound<'n> = (
    &'n Option<Value>,
    &'static str,
    fn(Num, Num) -> bool,
    &'static str,
);

fn not_a_number(keyword: &str) -> ProtocolError {
    ProtocolError::CorruptedCodeExecution(format!(
        "the validation schema holds a `{keyword}` that is not a number"
    ))
}

/// A property name as the JSON Schema validator's error names it: written as a JSON string,
/// without its quotes.
fn reported_property_name(name: &str) -> String {
    JsonValue::String(name.to_string())
        .to_string()
        .trim_matches('"')
        .to_string()
}

/// A JSON pointer of `segments`.
fn pointer(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|segment| match segment {
            Segment::Name(name) => format!("/{}", name.replace('~', "~0").replace('/', "~1")),
            Segment::Index(index) => format!("/{index}"),
        })
        .collect()
}

/// Whether `instance` is of one of `types`: a number is an integer when it reads as one or
/// as a float with no fractional part. It is of a named integer type when it is an integer,
/// written as one, inside the type's range: a float is not, whatever its fraction, since a
/// value is stored as the integer it is given as.
fn types_admit(types: &JsonTypes, instance: &JsonValue) -> bool {
    let admits = |json_type: &JsonType| match (json_type, instance) {
        (JsonType::Null, JsonValue::Null)
        | (JsonType::Boolean, JsonValue::Bool(_))
        | (JsonType::Object, JsonValue::Object(_))
        | (JsonType::Array, JsonValue::Array(_))
        | (JsonType::String, JsonValue::String(_))
        | (JsonType::Number, JsonValue::Number(_)) => true,
        (JsonType::Integer, JsonValue::Number(number)) => {
            number.is_u64() || number.is_i64() || value_as_f64(number).fract() == 0.
        }
        // Only a type that names an integer type has a range. No validation schema built
        // through protocol version 15 holds one: its builder refuses the name. For the seven
        // types of those versions this arm gives `false`, as the arm below gave before it
        (json_type, JsonValue::Number(number)) => {
            json_type.integer_range().is_some_and(|(least, most)| {
                let integer = number
                    .as_u64()
                    .map(i128::from)
                    .or_else(|| number.as_i64().map(i128::from));
                integer.is_some_and(|integer| (least..=most).contains(&integer))
            })
        }
        _ => false,
    };
    match types {
        JsonTypes::One(json_type) => admits(json_type),
        JsonTypes::AnyOf(json_types) => json_types.iter().any(admits),
    }
}

/// A JSON number, read as the JSON Schema validator reads one: unsigned when it can, else
/// signed, else a float.
#[derive(Clone, Copy)]
pub(crate) enum Num {
    U(u64),
    I(i64),
    F(f64),
}

impl Num {
    pub(crate) fn of_json(number: &JsonNumber) -> Self {
        if let Some(number) = number.as_u64() {
            Num::U(number)
        } else if let Some(number) = number.as_i64() {
            Num::I(number)
        } else {
            Num::F(value_as_f64(number))
        }
    }

    /// A number the validation schema holds, as the validator reads it from the JSON the
    /// schema converts to; `None` for any other value.
    fn of_value(value: &Value) -> Option<Self> {
        match value {
            Value::U64(number) => Some(Num::U(*number)),
            Value::U32(number) => Some(Num::U(u64::from(*number))),
            Value::U16(number) => Some(Num::U(u64::from(*number))),
            Value::U8(number) => Some(Num::U(u64::from(*number))),
            Value::I64(number) => Some(Num::signed(*number)),
            Value::I32(number) => Some(Num::signed(i64::from(*number))),
            Value::I16(number) => Some(Num::signed(i64::from(*number))),
            Value::I8(number) => Some(Num::signed(i64::from(*number))),
            Value::Float(number) => Some(Num::F(*number)),
            _ => None,
        }
    }

    fn signed(number: i64) -> Self {
        match u64::try_from(number) {
            Ok(number) => Num::U(number),
            Err(_) => Num::I(number),
        }
    }

    fn as_f64(self) -> f64 {
        match self {
            Num::U(number) => number as f64,
            Num::I(number) => number as f64,
            Num::F(number) => number,
        }
    }
}

/// A JSON number as an f64; every number of the JSON the validator reads has one.
fn value_as_f64(number: &JsonNumber) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

macro_rules! num_relation {
    ($name:ident, $method:ident) => {
        pub(crate) fn $name(left: Num, right: Num) -> bool {
            match (left, right) {
                (Num::U(left), Num::U(right)) => NumCmp::$method(left, right),
                (Num::U(left), Num::I(right)) => NumCmp::$method(left, right),
                (Num::U(left), Num::F(right)) => NumCmp::$method(left, right),
                (Num::I(left), Num::U(right)) => NumCmp::$method(left, right),
                (Num::I(left), Num::I(right)) => NumCmp::$method(left, right),
                (Num::I(left), Num::F(right)) => NumCmp::$method(left, right),
                (Num::F(left), Num::U(right)) => NumCmp::$method(left, right),
                (Num::F(left), Num::I(right)) => NumCmp::$method(left, right),
                (Num::F(left), Num::F(right)) => NumCmp::$method(left, right),
            }
        }
    };
}

num_relation!(num_eq, num_eq);
num_relation!(num_lt, num_lt);
num_relation!(num_gt, num_gt);

/// Whether `item` is a multiple of `divisor`, as the JSON Schema validator decides it in
/// f64: under an integral divisor, an item with no fractional part and no remainder; under
/// a fractional one, an item whose quotient's remainder modulo 1 is below `f64::EPSILON`,
/// or, when that quotient overflows, whose quotient `fraction` reads as a whole number.
pub(crate) fn is_multiple_of(item: f64, divisor: f64) -> bool {
    if divisor.fract() == 0. {
        return item.fract() == 0. && (item % divisor) == 0.;
    }
    let remainder = (item / divisor) % 1.;
    if remainder.is_nan() {
        let quotient = BigFraction::from(item) / BigFraction::from(divisor);
        match quotient.denom() {
            Some(denominator) => denominator == &BigUint::from(1_u8),
            None => true,
        }
    } else {
        remainder < f64::EPSILON
    }
}

/// Whether `instance` satisfies `const: constant`: a number within `f64::EPSILON` of a
/// number `const`, any other value equal to it ([`equal_value`]).
fn const_admits(constant: &Value, instance: &JsonValue) -> bool {
    match Num::of_value(constant) {
        Some(constant) => match instance {
            JsonValue::Number(item) => {
                (constant.as_f64() - value_as_f64(item)).abs() < f64::EPSILON
            }
            _ => false,
        },
        None => equal_value(instance, constant),
    }
}

/// Whether `instance` equals `expected`, a value the validation schema holds, as the JSON
/// Schema validator compares an `enum` member: numbers by value whatever their reading,
/// arrays element by element, objects entry by entry in written order.
fn equal_value(instance: &JsonValue, expected: &Value) -> bool {
    match (instance, expected) {
        (JsonValue::String(instance), Value::Text(expected)) => instance == expected,
        (JsonValue::Bool(instance), Value::Bool(expected)) => instance == expected,
        (JsonValue::Null, Value::Null) => true,
        (JsonValue::Number(instance), expected) => {
            Num::of_value(expected).is_some_and(|expected| num_eq(Num::of_json(instance), expected))
        }
        (JsonValue::Array(instance), Value::Array(expected)) => {
            instance.len() == expected.len()
                && instance
                    .iter()
                    .zip(expected)
                    .all(|(instance, expected)| equal_value(instance, expected))
        }
        (JsonValue::Object(instance), Value::Map(expected)) => {
            instance.len() == expected.len()
                && instance
                    .iter()
                    .zip(expected)
                    .all(|((key, instance), (name, expected))| {
                        name.as_text() == Some(key.as_str()) && equal_value(instance, expected)
                    })
        }
        _ => false,
    }
}

/// Whether two values of the document are equal as [`equal_value`] compares: numbers
/// exactly across their unsigned, signed and float readings.
pub(crate) fn equal_json(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (JsonValue::String(left), JsonValue::String(right)) => left == right,
        (JsonValue::Bool(left), JsonValue::Bool(right)) => left == right,
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Number(left), JsonValue::Number(right)) => {
            num_eq(Num::of_json(left), Num::of_json(right))
        }
        (JsonValue::Array(left), JsonValue::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| equal_json(left, right))
        }
        (JsonValue::Object(left), JsonValue::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|((left_key, left), (right_key, right))| {
                        left_key == right_key && equal_json(left, right)
                    })
        }
        _ => false,
    }
}

/// Whether no two elements of `items` are equal: up to
/// [`UNIQUE_ITEMS_PAIRWISE_LIMIT`] elements as [`equal_json`] compares, more by their
/// JSON value, where numbers of one reading compare by value, `1` and `1.0` differ, and
/// objects with the same entries are equal whatever their order. `0.0` and `-0.0` are one
/// value at every length, a rule of protocol version 15.
pub(crate) fn is_unique(items: &[JsonValue]) -> bool {
    if items.len() <= UNIQUE_ITEMS_PAIRWISE_LIMIT {
        return items.iter().enumerate().all(|(index, item)| {
            items
                .iter()
                .skip(index + 1)
                .all(|other| !equal_json(item, other))
        });
    }
    // The first repeat ends the check; equality, not the hash, decides what repeats
    let mut seen = HashSet::with_capacity(items.len());
    items.iter().all(|item| seen.insert(UniqueElement(item)))
}

/// An element of a list `uniqueItems` checks beyond [`UNIQUE_ITEMS_PAIRWISE_LIMIT`]: equal to
/// another as JSON values are, hashed as [`hash_json`] hashes it.
struct UniqueElement<'a>(&'a JsonValue);

impl Hash for UniqueElement<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_json(self.0, state);
    }
}

impl PartialEq for UniqueElement<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for UniqueElement<'_> {}

/// Hashes `value` so that two values equal as JSON values hash alike.
fn hash_json<H: Hasher>(value: &JsonValue, state: &mut H) {
    match value {
        JsonValue::Null => state.write_u8(0),
        JsonValue::Bool(value) => {
            state.write_u8(1);
            value.hash(state);
        }
        JsonValue::Number(number) => {
            state.write_u8(2);
            if let Some(number) = number.as_u64() {
                state.write_u8(0);
                number.hash(state);
            } else if let Some(number) = number.as_i64() {
                state.write_u8(1);
                number.hash(state);
            } else {
                let number = value_as_f64(number);
                state.write_u8(2);
                // `-0.0` equals `0.0`
                (if number == 0. { 0_f64 } else { number })
                    .to_bits()
                    .hash(state);
            }
        }
        JsonValue::String(value) => {
            state.write_u8(3);
            value.hash(state);
        }
        JsonValue::Array(items) => {
            state.write_u8(4);
            items.len().hash(state);
            for item in items {
                hash_json(item, state);
            }
        }
        JsonValue::Object(map) => {
            state.write_u8(5);
            map.len().hash(state);
            // Entries in any order: a sum of their own hashes
            let entries = map.iter().fold(0_u64, |sum, (key, value)| {
                let mut entry = DefaultHasher::new();
                key.hash(&mut entry);
                hash_json(value, &mut entry);
                sum.wrapping_add(entry.finish())
            });
            entries.hash(state);
        }
    }
}

/// Whether `value` follows `format` as the JSON Schema validator reads it.
pub(crate) fn format_admits(format: ValidatorFormat, value: &str) -> bool {
    match format {
        ValidatorFormat::Date => {
            time::Date::parse(
                value,
                &time::macros::format_description!("[year]-[month]-[day]"),
            )
            .is_ok()
                && DATE.is_match(value)
        }
        ValidatorFormat::DateTime => time::OffsetDateTime::parse(value, &Rfc3339).is_ok(),
        ValidatorFormat::Email | ValidatorFormat::IdnEmail => is_email(value),
        ValidatorFormat::Hostname => is_hostname(value),
        ValidatorFormat::Ipv4 => {
            !value.starts_with('0')
                && IpAddr::from_str(value).is_ok_and(|address| address.is_ipv4())
        }
        ValidatorFormat::Ipv6 => IpAddr::from_str(value).is_ok_and(|address| address.is_ipv6()),
        // `format: regex` checks the value's syntax only: whether it parses as a regular
        // expression, not whether it compiles. No consensus path compiles a document's
        // `format: regex` value or matches anything against it, so parsing its syntax is all
        // that is needed. A future path that used such a value as a pattern would have to
        // check that it compiles within a limit, which parsing the syntax alone does not.
        ValidatorFormat::Regex => validator_regex_parses(value),
        ValidatorFormat::Time => TIME.is_match(value),
        ValidatorFormat::Uri => Url::from_str(value).is_ok(),
    }
}

/// An email address as the JSON Schema validator checks one: a local part that neither
/// starts nor ends with a dot nor holds two in a row, before an `@`; the domain is not
/// read.
fn is_email(value: &str) -> bool {
    if value.starts_with('.') {
        return false;
    }
    for (current, next) in value.chars().zip(value.chars().skip(1)) {
        match (current, next) {
            ('.', '.') | ('.', '@') => return false,
            (_, '@') => return true,
            _ => continue,
        }
    }
    false
}

/// A host name as the JSON Schema validator checks one.
fn is_hostname(value: &str) -> bool {
    !(value.ends_with('-')
        || value.starts_with('-')
        || value.is_empty()
        || value.chars().count() > 255
        || value
            .chars()
            .any(|c| !(c.is_alphanumeric() || c == '-' || c == '.'))
        || value.split('.').any(|part| part.chars().count() > 63))
}

/// `value`, a value the validation schema holds, as JSON, for an error's parameters.
fn json_of_value(value: &Value) -> JsonValue {
    value.try_to_validating_json().unwrap_or(JsonValue::Null)
}

fn json_of_values(values: &[Value]) -> JsonValue {
    JsonValue::Array(values.iter().map(json_of_value).collect())
}

/// `values`, an `enum`'s allowed values, as JSON for a violation to list: those `listing`
/// admits, the longest run from the first that holds no array or object and fits its count
/// and its bytes, or all of them when there is no listing, and how many are left out.
fn listed_values(values: &[Value], listing: Option<EnumViolationListing>) -> (JsonValue, usize) {
    let Some(listing) = listing else {
        return (json_of_values(values), 0);
    };
    let mut listed = Vec::new();
    let mut bytes = 0;
    for value in values.iter().take(listing.max_values) {
        let json = json_of_value(value);
        if json.is_array() || json.is_object() {
            break;
        }
        bytes += json.to_string().len();
        if bytes > listing.max_bytes {
            break;
        }
        listed.push(json);
    }
    let unlisted = values.len() - listed.len();
    (JsonValue::Array(listed), unlisted)
}

/// The keys of an `enum`'s allowed values, with the deepest nesting any of them has.
type EnumMembers = (HashSet<MemberKey>, usize);

/// A value as [`equal_value`] compares it with an `enum`'s allowed value: two values are
/// equal exactly when their keys are. A number is keyed by its value whatever its reading
/// (an integral float as the integer it is), an array element by element, and an object
/// entry by entry in the order it holds them, as [`equal_value`] pairs them.
#[derive(PartialEq, Eq, Hash)]
enum MemberKey {
    Null,
    Bool(bool),
    /// A number with an integral value within `i128`, whatever its reading.
    Integer(i128),
    /// Any other number, by its f64 bits.
    Float(u64),
    Text(String),
    Array(Vec<MemberKey>),
    Object(Vec<(String, MemberKey)>),
}

impl MemberKey {
    /// The key of a number: `None` for NaN, which equals no number.
    fn of_num(number: Num) -> Option<Self> {
        Some(match number {
            Num::U(number) => MemberKey::Integer(i128::from(number)),
            Num::I(number) => MemberKey::Integer(i128::from(number)),
            Num::F(number) if number.is_nan() => return None,
            // Exact: an integral f64 below 2^127 in magnitude is an `i128`
            Num::F(number) if number.fract() == 0. && number.abs() < i128::MAX as f64 => {
                MemberKey::Integer(number as i128)
            }
            // -0.0 is integral, so a float keyed by its bits is never zero
            Num::F(number) => MemberKey::Float(number.to_bits()),
        })
    }

    /// The key of a value of the document, read at most `depth` arrays or objects deep:
    /// `None` for one nested deeper, or holding a number that equals no number, which equals
    /// no allowed value nested at most `depth` deep.
    fn of_json(value: &JsonValue, depth: usize) -> Option<Self> {
        Some(match value {
            JsonValue::Null => MemberKey::Null,
            JsonValue::Bool(value) => MemberKey::Bool(*value),
            JsonValue::Number(number) => return MemberKey::of_num(Num::of_json(number)),
            JsonValue::String(value) => MemberKey::Text(value.clone()),
            JsonValue::Array(values) => MemberKey::Array(
                values
                    .iter()
                    .map(|value| MemberKey::of_json(value, depth.checked_sub(1)?))
                    .collect::<Option<_>>()?,
            ),
            JsonValue::Object(map) => MemberKey::Object(
                map.iter()
                    .map(|(name, value)| {
                        Some((
                            name.clone(),
                            MemberKey::of_json(value, depth.checked_sub(1)?)?,
                        ))
                    })
                    .collect::<Option<_>>()?,
            ),
        })
    }

    /// How many arrays or objects deep the key nests: 0 for a key of neither.
    fn depth(&self) -> usize {
        match self {
            MemberKey::Array(keys) => 1 + keys.iter().map(MemberKey::depth).max().unwrap_or(0),
            MemberKey::Object(entries) => {
                1 + entries
                    .iter()
                    .map(|(_, key)| key.depth())
                    .max()
                    .unwrap_or(0)
            }
            _ => 0,
        }
    }

    /// The key of an `enum`'s allowed value: `None` for one no value of the document
    /// equals, such as bytes or a map with a key that is not text.
    fn of_value(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => MemberKey::Null,
            Value::Bool(value) => MemberKey::Bool(*value),
            Value::Text(value) => MemberKey::Text(value.clone()),
            Value::Array(values) => MemberKey::Array(
                values
                    .iter()
                    .map(MemberKey::of_value)
                    .collect::<Option<_>>()?,
            ),
            Value::Map(entries) => MemberKey::Object(
                entries
                    .iter()
                    .map(|(name, value)| {
                        Some((name.as_text()?.to_string(), MemberKey::of_value(value)?))
                    })
                    .collect::<Option<_>>()?,
            ),
            value => return MemberKey::of_num(Num::of_value(value)?),
        })
    }
}
