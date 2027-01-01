//! Generation 0's check of a document's properties read as the platform values they are
//! (`DocumentSchemaValidator::validate_value`), where [`super`]'s walk reads the JSON the
//! document validator converts them to.
//!
//! The two reach the same result for every value: the same verdict and, for a value refused,
//! the same error, down to its message. This walk reads each value as the conversion
//! (`Value::try_into_validating_json`) would write it, and converts none:
//!
//! * an integer of any size is the JSON integer of its value, and a float the JSON float,
//!   whole or not: `5.0` is no integer of a named type, and is one of `integer`;
//! * text, a boolean and null are themselves, and an array is the array of its elements;
//! * a map is an object holding its entries in the order the map holds them;
//! * bytes of any kind (`Bytes`, `Bytes20`, `Bytes32`, `Bytes36`, `Identifier`) are the array
//!   of their bytes, each an integer from 0 to 255, read where they are.
//!
//! A value with no JSON form (a 128-bit integer outside 64 bits, a float that is not finite,
//! a map key that is not text, an enum value) is refused before the walk with the error the
//! conversion gives it (`Value::validating_json_error`). A map that repeats a key is the
//! caller's to refuse, as document validation refuses one before either walk: the conversion
//! keeps the last entry of a repeated key, and this walk reads the first.
//!
//! What a violation says of the value it refuses is the JSON of that value alone, written
//! when the violation is reported.
//!
//! Two things are bounded here that the conversion bounded by building what it built. An
//! entry of a map is found by its name in a map of any size without reading the map again
//! for each name ([`NamedEntries`]). And the bytes of a byte array are checked against a
//! schema once for each distinct byte, at most 256 times however long the array.

use super::super::super::{
    ArrayConstraints, JsonType, JsonTypes, NumberConstraints, ObjectConstraints, SchemaNode,
    StringConstraints,
};
use super::super::{DocumentSchemaValidator, EnumViolationListing};
use super::{
    document_value_depth_error, format_admits, is_multiple_of, json_of_value, listed_values,
    not_a_number, num_eq, num_gt, num_lt, pointer, reported_property_name, Bound, EnumMembers,
    MemberKey, Num, Segment, ENUM_SCAN_LIMIT, UNIQUE_ITEMS_PAIRWISE_LIMIT,
};
use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::ProtocolError;
use platform_value::Value;
use serde_json::{json, Value as JsonValue};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::rc::Rc;

#[cfg(all(test, feature = "validation"))]
mod tests;

/// The number of entries up to which an entry of a map is found by reading the map; a larger
/// map is indexed by name once, the first time one of its entries is asked for.
const MAP_SCAN_LIMIT: usize = 8;

impl DocumentSchemaValidator {
    /// Generation 0's check of `instance` read as platform values: [`Self::validate_v0`] of
    /// the JSON `instance` converts to, without the conversion. A value with no JSON form is
    /// refused first, with the error of the conversion.
    pub(in super::super) fn validate_value_v0(
        &self,
        instance: &Value,
        max_value_depth: Option<usize>,
        enum_listing: Option<EnumViolationListing>,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        if let Some(error) = instance.validating_json_error() {
            return Ok(Some(ConsensusError::BasicError(BasicError::ValueError(
                error.into(),
            ))));
        }
        let mut walk = ValueWalk::new(self, false, max_value_depth);
        walk.enum_listing = enum_listing;
        walk.node(&self.schema.root, Instance::Value(instance), 0, 0)?;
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

/// A value of the document the walk checks: a value it holds, or one byte of a byte array,
/// read where it is as the integer it converts to.
#[derive(Clone, Copy)]
enum Instance<'i> {
    Value(&'i Value),
    Byte(u8),
}

/// A value of the document as the JSON it converts to: what the walk reads of it.
#[derive(Clone, Copy)]
enum Read<'i> {
    Null,
    Bool(bool),
    /// An integer of any size, as [`Num::U`] from zero up and [`Num::I`] below it, or a
    /// float, as [`Num::F`]: the readings [`Num::of_json`] gives the JSON number.
    Number(Num),
    Text(&'i str),
    Array(Elements<'i>),
    Object(&'i [(Value, Value)]),
    /// A value with no JSON form, which [`DocumentSchemaValidator::validate_value_v0`]
    /// refuses before the walk: it is of no type and equals no value.
    NoJsonForm,
}

/// The elements of an array: values, or the bytes of a byte array.
#[derive(Clone, Copy)]
enum Elements<'i> {
    Values(&'i [Value]),
    Bytes(&'i [u8]),
}

impl<'i> Elements<'i> {
    fn len(self) -> usize {
        match self {
            Elements::Values(values) => values.len(),
            Elements::Bytes(bytes) => bytes.len(),
        }
    }

    fn get(self, index: usize) -> Option<Instance<'i>> {
        match self {
            Elements::Values(values) => values.get(index).map(Instance::Value),
            Elements::Bytes(bytes) => bytes.get(index).copied().map(Instance::Byte),
        }
    }

    fn iter(self) -> impl Iterator<Item = Instance<'i>> {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

impl<'i> Instance<'i> {
    /// The value as the JSON it converts to.
    fn read(self) -> Read<'i> {
        let value = match self {
            Instance::Byte(byte) => return Read::Number(Num::U(u64::from(byte))),
            Instance::Value(value) => value,
        };
        match value {
            Value::Null => Read::Null,
            Value::Bool(value) => Read::Bool(*value),
            Value::Text(text) => Read::Text(text),
            Value::U128(integer) => match u64::try_from(*integer) {
                Ok(integer) => Read::Number(Num::U(integer)),
                Err(_) => Read::NoJsonForm,
            },
            Value::I128(integer) => match i64::try_from(*integer) {
                Ok(integer) => Read::Number(Num::signed(integer)),
                Err(_) => Read::NoJsonForm,
            },
            Value::U64(integer) => Read::Number(Num::U(*integer)),
            Value::U32(integer) => Read::Number(Num::U(u64::from(*integer))),
            Value::U16(integer) => Read::Number(Num::U(u64::from(*integer))),
            Value::U8(integer) => Read::Number(Num::U(u64::from(*integer))),
            Value::I64(integer) => Read::Number(Num::signed(*integer)),
            Value::I32(integer) => Read::Number(Num::signed(i64::from(*integer))),
            Value::I16(integer) => Read::Number(Num::signed(i64::from(*integer))),
            Value::I8(integer) => Read::Number(Num::signed(i64::from(*integer))),
            Value::Float(float) if float.is_finite() => Read::Number(Num::F(*float)),
            Value::Float(_) => Read::NoJsonForm,
            Value::Array(values) => Read::Array(Elements::Values(values)),
            Value::Map(entries) => Read::Object(entries),
            Value::Bytes(bytes) => Read::Array(Elements::Bytes(bytes)),
            Value::Bytes20(bytes) => Read::Array(Elements::Bytes(bytes)),
            Value::Bytes32(bytes) => Read::Array(Elements::Bytes(bytes)),
            Value::Bytes36(bytes) => Read::Array(Elements::Bytes(bytes)),
            Value::Identifier(bytes) => Read::Array(Elements::Bytes(bytes)),
            Value::EnumU8(_) | Value::EnumString(_) => Read::NoJsonForm,
            // `Value` may gain a kind: one this walk does not know has no JSON form here
            _ => Read::NoJsonForm,
        }
    }

    /// The JSON the value converts to, for a violation to write. A value with no JSON form,
    /// which the walk is never given, is written as `null`.
    fn json(self) -> JsonValue {
        match self {
            Instance::Value(value) => value.try_to_validating_json().unwrap_or(JsonValue::Null),
            Instance::Byte(byte) => JsonValue::from(byte),
        }
    }

    /// Where the value is held, which identifies it for as long as the walk borrows the
    /// document. A byte of a byte array is held nowhere of its own.
    fn address(self) -> Option<usize> {
        match self {
            Instance::Value(value) => Some(value as *const Value as usize),
            Instance::Byte(_) => None,
        }
    }
}

/// The entries of a map by their names.
type NameIndex<'i> = HashMap<&'i str, &'i Value>;

/// The index of each large map a check has asked an entry of, by where the map is held: a
/// map is indexed once however many schemas read it (a `$ref` and the schema holding it,
/// `items` and `contains`), as the JSON object it converts to is built once.
type NameIndexes<'i> = Rc<RefCell<HashMap<usize, Rc<NameIndex<'i>>>>>;

#[cfg(test)]
thread_local! {
    /// How many maps this thread has indexed by name.
    static MAPS_INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The entries of a map, found by name: by reading a map of up to [`MAP_SCAN_LIMIT`]
/// entries, and through an index of a larger one, built the first time an entry is asked
/// for and kept in `indexes` where the check has some. The JSON object a map converts to
/// finds an entry by a hash of its name; reading a large map once for each name the schema
/// declares would take the product of the two.
pub(super) struct NamedEntries<'i, 'c> {
    entries: &'i [(Value, Value)],
    index: Option<Rc<NameIndex<'i>>>,
    indexes: Option<&'c NameIndexes<'i>>,
}

impl<'i, 'c> NamedEntries<'i, 'c> {
    pub(super) fn of(entries: &'i [(Value, Value)], indexes: Option<&'c NameIndexes<'i>>) -> Self {
        Self {
            entries,
            index: None,
            indexes,
        }
    }

    pub(super) fn get(&mut self, name: &str) -> Option<&'i Value> {
        let entries = self.entries;
        if entries.len() <= MAP_SCAN_LIMIT {
            return entries
                .iter()
                .find(|(key, _)| key.as_text() == Some(name))
                .map(|(_, value)| value);
        }
        let indexes = self.indexes;
        self.index
            .get_or_insert_with(|| {
                let build = || {
                    #[cfg(test)]
                    MAPS_INDEXED.set(MAPS_INDEXED.get() + 1);
                    let mut index = HashMap::with_capacity(entries.len());
                    for (key, value) in entries {
                        if let Some(key) = key.as_text() {
                            // The first entry of a name, as the scan of a small map finds it
                            index.entry(key).or_insert(value);
                        }
                    }
                    Rc::new(index)
                };
                match indexes {
                    Some(indexes) => Rc::clone(
                        indexes
                            .borrow_mut()
                            .entry(entries.as_ptr() as usize)
                            .or_insert_with(build),
                    ),
                    None => build(),
                }
            })
            .get(name)
            .copied()
    }

    fn contains(&mut self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// [`super::Walk`] over platform values: one check of a value against the schema, stopping
/// at the first failure it meets. The lifetime `'i` is the checked value's: every value the
/// walk descends into, and so every address `held` records, is a borrow of the one value
/// passed to [`DocumentSchemaValidator::validate_value_v0`], which outlives the walk.
struct ValueWalk<'v, 'i> {
    validator: &'v DocumentSchemaValidator,
    /// Whether the walk only asks whether the value matches, as each element is asked
    /// against a `contains` schema: it builds no violation, and skips `byteArray`.
    matching_only: bool,
    /// Whether the walk met a failure: it has its answer and checks nothing more.
    failed: bool,
    instance_path: Vec<Segment<'v>>,
    schema_path: Vec<Segment<'v>>,
    /// The length of `schema_path` at each `$ref` the walk is inside, innermost last.
    reference_sites: Vec<usize>,
    violation: Option<JsonSchemaError>,
    /// The (value, schema node) pairs the walk has shown to hold, by address, shared with
    /// the walks a `contains` spawns, so a pair `contains` and `items` both lead to is
    /// checked once.
    held: Rc<RefCell<HashSet<(usize, usize)>>>,
    /// The value-nesting depth past which the walk refuses the value, or `None` for no
    /// limit.
    max_value_depth: Option<usize>,
    /// The value-nesting depth at which the walk first went past `max_value_depth`, shared
    /// with the walks a `contains` spawns.
    too_deep: Rc<RefCell<Option<usize>>>,
    /// The allowed values of each `enum` longer than [`ENUM_SCAN_LIMIT`] the walk has met,
    /// by the address of the schema's list, as the keys a value is looked up by.
    enum_members: Rc<RefCell<HashMap<usize, EnumMembers>>>,
    /// How much of an `enum`'s allowed values a violation lists, or `None` for all of them.
    enum_listing: Option<EnumViolationListing>,
    /// The index of each large map the walk has asked an entry of, shared with the walks a
    /// `contains` spawns.
    name_indexes: NameIndexes<'i>,
    /// Ties the walk to the checked value's lifetime `'i`, so a value that does not outlive
    /// the walk is refused by the borrow checker and every address in `held` stays valid.
    instance: PhantomData<&'i Value>,
}

impl<'v, 'i> ValueWalk<'v, 'i> {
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
            name_indexes: Rc::new(RefCell::new(HashMap::new())),
            instance: PhantomData,
        }
    }

    /// A walk to match an element against a `contains` schema, sharing with this walk the
    /// pairs already shown to hold, the value-depth limit, and where the value first went
    /// too deep.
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
            name_indexes: Rc::clone(&self.name_indexes),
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

    /// [`Self::fail`] for a violation of `keyword` the schema holds under `schema_keyword`.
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
        instance: Instance<'i>,
        references_in_a_row: usize,
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        let read = instance.read();
        // An array or an object nested past the depth the document validator allows, a byte
        // array among them, which converts to an array
        if matches!(read, Read::Array(_) | Read::Object(_))
            && self.max_value_depth.is_some_and(|max| value_depth > max)
        {
            let mut too_deep = self.too_deep.borrow_mut();
            if too_deep.is_none() {
                *too_deep = Some(value_depth);
            }
            self.failed = true;
            return Ok(());
        }
        // A pair already shown to hold holds again
        let pair = instance
            .address()
            .map(|address| (address, node as *const SchemaNode as usize));
        if pair.is_some_and(|pair| self.held.borrow().contains(&pair)) {
            return Ok(());
        }
        self.node_inner(node, instance, read, references_in_a_row, value_depth)?;
        if !self.failed {
            if let Some(pair) = pair {
                self.held.borrow_mut().insert(pair);
            }
        }
        Ok(())
    }

    fn node_inner(
        &mut self,
        node: &'v SchemaNode,
        instance: Instance<'i>,
        read: Read<'i>,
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
            // A target's violations are reported as if the target sat in the place of the
            // `$ref`
            self.reference_sites.push(self.schema_path.len());
            self.node(target, instance, references_in_a_row + 1, value_depth)?;
            self.reference_sites.pop();
            if self.done() {
                return Ok(());
            }
        }
        if let Some(types) = &node.types {
            if !types_admit(types, read) {
                self.fail("type", "", || {
                    let names = match types {
                        JsonTypes::One(json_type) => json!(json_type.name()),
                        // A list of one type reads as that type
                        JsonTypes::AnyOf(json_types) => match json_types.as_slice() {
                            [json_type] => json!(json_type.name()),
                            // Each type once, in alphabetical order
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
                    let message = format!("{} is not of type {names}", instance.json());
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
                    let instance = instance.json();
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
        match read {
            Read::Object(entries) => {
                if let Some(object) = node.object.as_deref() {
                    self.object(object, instance, entries, value_depth)?;
                }
            }
            Read::Array(elements) => {
                if let Some(array) = node.array.as_deref() {
                    self.array(array, elements, value_depth)?;
                }
            }
            Read::Text(text) => {
                if let Some(constraints) = node.string.as_deref() {
                    self.string(constraints, text)?;
                }
                if self.done() {
                    return Ok(());
                }
                if let Some(format) = node.format.as_deref().and_then(|f| f.format) {
                    if !format_admits(format, text) {
                        self.fail("format", "", || {
                            let name = format.name();
                            (
                                json!({ "format": name }),
                                format!("{} is not a \"{name}\"", instance.json()),
                            )
                        });
                    }
                }
            }
            Read::Number(number) => {
                if let Some(constraints) = node.number.as_deref() {
                    self.number(constraints, instance, number)?;
                }
            }
            Read::Null | Read::Bool(_) | Read::NoJsonForm => {}
        }
        if !self.matching_only
            && !self.done()
            && node.array.as_deref().is_some_and(|array| array.byte_array)
        {
            self.byte_array(instance, read);
        }
        Ok(())
    }

    /// Whether `instance` equals one of `values`, an `enum`'s allowed values: by a scan of
    /// a short list, and by a lookup of the value's [`MemberKey`] among a longer list's.
    fn enum_admits(&self, values: &'v [Value], instance: Instance<'i>) -> bool {
        if values.len() <= ENUM_SCAN_LIMIT {
            return values.iter().any(|value| equal_to_value(instance, value));
        }
        let mut members = self.enum_members.borrow_mut();
        let (keys, depth) = members.entry(values.as_ptr() as usize).or_insert_with(|| {
            let keys: HashSet<MemberKey> = values.iter().filter_map(MemberKey::of_value).collect();
            let depth = keys.iter().map(MemberKey::depth).max().unwrap_or(0);
            (keys, depth)
        });
        // A value nested deeper than every allowed value equals none, and is not read further
        member_key(instance, *depth).is_some_and(|key| keys.contains(&key))
    }

    fn object(
        &mut self,
        object: &'v ObjectConstraints,
        instance: Instance<'i>,
        entries: &'i [(Value, Value)],
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        let name_indexes = Rc::clone(&self.name_indexes);
        let mut named = NamedEntries::of(entries, Some(&name_indexes));
        // The declared properties the value holds: each name is declared once, so when they
        // are all its keys, it holds no other
        let mut declared_keys = 0;
        for (name, property) in object.properties.iter().flatten() {
            let Some(value) = named.get(name) else {
                continue;
            };
            declared_keys += 1;
            self.schema_path.push(Segment::Name("properties"));
            self.schema_path.push(Segment::Name(name));
            self.instance_path.push(Segment::Name(name));
            self.node(property, Instance::Value(value), 0, value_depth + 1)?;
            self.instance_path.pop();
            self.schema_path.pop();
            self.schema_path.pop();
            if self.done() {
                return Ok(());
            }
        }
        if object.additional_properties == Some(false) && declared_keys < entries.len() {
            match &object.properties {
                None => self.fail_under("additionalProperties", "falseSchema", "", || {
                    let message = format!("False schema does not allow {}", instance.json());
                    (json!({}), message)
                }),
                Some(properties) => self.fail("additionalProperties", "", || {
                    let declared: BTreeSet<&str> =
                        properties.iter().map(|(name, _)| name.as_str()).collect();
                    let unexpected: Vec<&str> = entries
                        .iter()
                        .filter_map(|(key, _)| key.as_text())
                        .filter(|key| !declared.contains(key))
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
            if !named.contains(name) {
                self.fail("required", &reported_property_name(name), || {
                    (
                        json!({ "missingProperty": name }),
                        format!("\"{name}\" is a required property"),
                    )
                });
                return Ok(());
            }
        }
        let count = entries.len() as u64;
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
            if !named.contains(name) {
                continue;
            }
            for dependent in dependents {
                if !named.contains(dependent) {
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
        elements: Elements<'i>,
        value_depth: usize,
    ) -> Result<(), ProtocolError> {
        if let Some(element) = array.items.as_deref() {
            self.schema_path.push(Segment::Name("items"));
            // Whether a byte holds under a schema depends on the byte alone: each distinct
            // byte is checked where it first stands, which is where the first byte that
            // fails stands
            let mut checked_bytes = [false; 256];
            for (index, item) in elements.iter().enumerate() {
                if let Instance::Byte(byte) = item {
                    if std::mem::replace(&mut checked_bytes[usize::from(byte)], true) {
                        continue;
                    }
                }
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
            let mut checked_bytes = [false; 256];
            for item in elements.iter() {
                if let Instance::Byte(byte) = item {
                    if std::mem::replace(&mut checked_bytes[usize::from(byte)], true) {
                        continue;
                    }
                }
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
        let count = elements.len() as u64;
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
        if !self.done() && array.unique_items == Some(true) && !is_unique(elements) {
            self.fail("uniqueItems", "", || {
                (json!({}), "the array has non-unique elements".to_string())
            });
        }
        Ok(())
    }

    /// `byteArray`: an array whose elements each read as an unsigned integer up to 255,
    /// stopping at the first that does not. The bytes of a byte array all do.
    fn byte_array(&mut self, instance: Instance<'i>, read: Read<'i>) {
        let failure = match read {
            Read::Array(Elements::Bytes(_)) => None,
            Read::Array(Elements::Values(values)) => {
                values.iter().enumerate().find_map(|(index, item)| {
                    let item = Instance::Value(item);
                    match item.read() {
                        Read::Number(Num::U(byte)) if byte > u64::from(u8::MAX) => Some((
                            Some(index),
                            "maximum",
                            json!({ "maximum": u8::MAX }),
                            format!("{} is greater than the maximum of {}", item.json(), u8::MAX),
                        )),
                        Read::Number(Num::U(_)) => None,
                        _ => Some((
                            Some(index),
                            "type",
                            json!({ "type": "integer" }),
                            format!("{} is not of type \"integer\"", item.json()),
                        )),
                    }
                })
            }
            _ => Some((
                None,
                "type",
                json!({ "type": "array" }),
                format!("{} is not of type \"array\"", instance.json()),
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
                // A pattern that parses and that the `regex` crate does not compile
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
        instance: Instance<'i>,
        item: Num,
    ) -> Result<(), ProtocolError> {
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
                    let message = format!("{} is {relation} {limit}", instance.json());
                    (json!({ keyword: limit }), message)
                });
                return Ok(());
            }
        }
        if let Some(divisor) = &number.multiple_of {
            let divisor = Num::of_value(divisor)
                .ok_or_else(|| not_a_number("multipleOf"))?
                .as_f64();
            if !is_multiple_of(item.as_f64(), divisor) {
                self.fail("multipleOf", "", || {
                    (
                        json!({ "multipleOf": divisor }),
                        format!("{} is not a multiple of {divisor}", instance.json()),
                    )
                });
            }
        }
        Ok(())
    }
}

/// Whether a value read as `read` is of one of `types`: [`super::types_admit`] of the JSON
/// the value converts to. An integer of any size is an integer, and a float is one when it
/// has no fractional part. A named integer type takes an integer inside its range, and no
/// float.
fn types_admit(types: &JsonTypes, read: Read) -> bool {
    let admits = |json_type: &JsonType| match (json_type, read) {
        (JsonType::Null, Read::Null)
        | (JsonType::Boolean, Read::Bool(_))
        | (JsonType::Object, Read::Object(_))
        | (JsonType::Array, Read::Array(_))
        | (JsonType::String, Read::Text(_))
        | (JsonType::Number, Read::Number(_)) => true,
        (JsonType::Integer, Read::Number(number)) => match number {
            Num::U(_) | Num::I(_) => true,
            Num::F(float) => float.fract() == 0.,
        },
        (json_type, Read::Number(number)) => {
            json_type.integer_range().is_some_and(|(least, most)| {
                let integer = match number {
                    Num::U(integer) => Some(i128::from(integer)),
                    Num::I(integer) => Some(i128::from(integer)),
                    Num::F(_) => None,
                };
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

/// Whether `instance` satisfies `const: constant`: [`super::const_admits`] of its JSON.
fn const_admits(constant: &Value, instance: Instance) -> bool {
    match Num::of_value(constant) {
        Some(constant) => match instance.read() {
            Read::Number(item) => (constant.as_f64() - item.as_f64()).abs() < f64::EPSILON,
            _ => false,
        },
        None => equal_to_value(instance, constant),
    }
}

/// Whether two keys of two maps are the same name.
fn same_name(left: &Value, right: &Value) -> bool {
    matches!((left.as_text(), right.as_text()), (Some(left), Some(right)) if left == right)
}

/// Whether `instance` equals `expected`, a value the validation schema holds:
/// [`super::equal_value`] of its JSON. Numbers are compared by value whatever their reading,
/// arrays element by element, objects entry by entry in the order each holds them.
fn equal_to_value(instance: Instance, expected: &Value) -> bool {
    match (instance.read(), expected) {
        (Read::Text(instance), Value::Text(expected)) => instance == expected,
        (Read::Bool(instance), Value::Bool(expected)) => instance == *expected,
        (Read::Null, Value::Null) => true,
        (Read::Number(instance), expected) => {
            Num::of_value(expected).is_some_and(|expected| num_eq(instance, expected))
        }
        (Read::Array(instance), Value::Array(expected)) => {
            instance.len() == expected.len()
                && instance
                    .iter()
                    .zip(expected)
                    .all(|(instance, expected)| equal_to_value(instance, expected))
        }
        (Read::Object(instance), Value::Map(expected)) => {
            instance.len() == expected.len()
                && instance
                    .iter()
                    .zip(expected)
                    .all(|((key, instance), (name, expected))| {
                        same_name(key, name) && equal_to_value(Instance::Value(instance), expected)
                    })
        }
        _ => false,
    }
}

/// Whether two values of the document are equal as [`super::equal_json`] compares their
/// JSON: numbers exactly across their unsigned, signed and float readings, objects entry by
/// entry in the order each holds them.
fn equal_instances(left: Instance, right: Instance) -> bool {
    match (left.read(), right.read()) {
        (Read::Text(left), Read::Text(right)) => left == right,
        (Read::Bool(left), Read::Bool(right)) => left == right,
        (Read::Null, Read::Null) => true,
        (Read::Number(left), Read::Number(right)) => num_eq(left, right),
        (Read::Array(left), Read::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| equal_instances(left, right))
        }
        (Read::Object(left), Read::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|((left_key, left), (right_key, right))| {
                        same_name(left_key, right_key)
                            && equal_instances(Instance::Value(left), Instance::Value(right))
                    })
        }
        _ => false,
    }
}

/// Whether two values of the document convert to equal JSON values, as a list longer than
/// [`UNIQUE_ITEMS_PAIRWISE_LIMIT`] compares its elements: numbers of one reading by value
/// (`1` and `1.0` differ, `0.0` and `-0.0` do not), and objects with the same entries
/// whatever their order.
fn same_json(left: Instance, right: Instance) -> bool {
    match (left.read(), right.read()) {
        (Read::Text(left), Read::Text(right)) => left == right,
        (Read::Bool(left), Read::Bool(right)) => left == right,
        (Read::Null, Read::Null) => true,
        (Read::Number(left), Read::Number(right)) => match (left, right) {
            (Num::U(left), Num::U(right)) => left == right,
            (Num::I(left), Num::I(right)) => left == right,
            (Num::F(left), Num::F(right)) => left == right,
            _ => false,
        },
        (Read::Array(left), Read::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| same_json(left, right))
        }
        (Read::Object(left), Read::Object(right)) => {
            let mut right_named = NamedEntries::of(right, None);
            left.len() == right.len()
                && left.iter().all(|(key, left)| {
                    key.as_text()
                        .and_then(|name| right_named.get(name))
                        .is_some_and(|right| {
                            same_json(Instance::Value(left), Instance::Value(right))
                        })
                })
        }
        _ => false,
    }
}

/// Whether no two elements are equal: [`super::is_unique`] of the JSON they convert to. Up
/// to [`UNIQUE_ITEMS_PAIRWISE_LIMIT`] elements are compared pairwise ([`equal_instances`]),
/// more by their JSON value ([`same_json`]). The bytes of a byte array are integers of one
/// reading, equal either way exactly when the bytes are.
fn is_unique(elements: Elements) -> bool {
    if let Elements::Bytes(bytes) = elements {
        let mut seen = [false; 256];
        return bytes
            .iter()
            .all(|byte| !std::mem::replace(&mut seen[usize::from(*byte)], true));
    }
    if elements.len() <= UNIQUE_ITEMS_PAIRWISE_LIMIT {
        return elements.iter().enumerate().all(|(index, item)| {
            elements
                .iter()
                .skip(index + 1)
                .all(|other| !equal_instances(item, other))
        });
    }
    // The first repeat ends the check; equality, not the hash, decides what repeats
    let mut seen = HashSet::with_capacity(elements.len());
    elements.iter().all(|item| seen.insert(UniqueElement(item)))
}

/// An element of a list `uniqueItems` checks beyond [`UNIQUE_ITEMS_PAIRWISE_LIMIT`]: equal
/// to another as their JSON values are ([`same_json`]), hashed so that equal elements hash
/// alike.
struct UniqueElement<'i>(Instance<'i>);

impl Hash for UniqueElement<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_instance(self.0, state);
    }
}

impl PartialEq for UniqueElement<'_> {
    fn eq(&self, other: &Self) -> bool {
        same_json(self.0, other.0)
    }
}

impl Eq for UniqueElement<'_> {}

/// Hashes `instance` so that two values [`same_json`] holds equal hash alike.
fn hash_instance<H: Hasher>(instance: Instance, state: &mut H) {
    match instance.read() {
        Read::Null | Read::NoJsonForm => state.write_u8(0),
        Read::Bool(value) => {
            state.write_u8(1);
            value.hash(state);
        }
        Read::Number(number) => {
            state.write_u8(2);
            match number {
                Num::U(number) => {
                    state.write_u8(0);
                    number.hash(state);
                }
                Num::I(number) => {
                    state.write_u8(1);
                    number.hash(state);
                }
                Num::F(number) => {
                    state.write_u8(2);
                    // `-0.0` equals `0.0`
                    (if number == 0. { 0_f64 } else { number })
                        .to_bits()
                        .hash(state);
                }
            }
        }
        Read::Text(value) => {
            state.write_u8(3);
            value.hash(state);
        }
        Read::Array(elements) => {
            state.write_u8(4);
            elements.len().hash(state);
            for element in elements.iter() {
                hash_instance(element, state);
            }
        }
        Read::Object(entries) => {
            state.write_u8(5);
            entries.len().hash(state);
            // Entries in any order: a sum of their own hashes
            let sum = entries.iter().fold(0_u64, |sum, (key, value)| {
                let mut entry = DefaultHasher::new();
                key.as_text().hash(&mut entry);
                hash_instance(Instance::Value(value), &mut entry);
                sum.wrapping_add(entry.finish())
            });
            sum.hash(state);
        }
    }
}

/// The key of a value of the document, read at most `depth` arrays or objects deep:
/// [`MemberKey::of_json`] of its JSON. `None` for one nested deeper, or holding a number
/// that equals no number.
fn member_key(instance: Instance, depth: usize) -> Option<MemberKey> {
    Some(match instance.read() {
        Read::Null => MemberKey::Null,
        Read::Bool(value) => MemberKey::Bool(value),
        Read::Number(number) => return MemberKey::of_num(number),
        Read::Text(value) => MemberKey::Text(value.to_string()),
        Read::Array(elements) => MemberKey::Array(
            elements
                .iter()
                .map(|element| member_key(element, depth.checked_sub(1)?))
                .collect::<Option<_>>()?,
        ),
        Read::Object(entries) => MemberKey::Object(
            entries
                .iter()
                .map(|(name, value)| {
                    Some((
                        name.as_text()?.to_string(),
                        member_key(Instance::Value(value), depth.checked_sub(1)?)?,
                    ))
                })
                .collect::<Option<_>>()?,
        ),
        Read::NoJsonForm => return None,
    })
}
