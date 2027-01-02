//! What it takes to check a value against the schema, counted without checking it.

use super::super::{ArrayConstraints, ObjectConstraints, SchemaNode, ValidatorFormat};
use super::v0::{ENUM_SCAN_LIMIT, UNIQUE_ITEMS_PAIRWISE_LIMIT};
use super::DocumentSchemaValidator;
use platform_value::Value;
use platform_version::version::fee::smart_contract::FeeSmartContractSchemaUnits;
use std::collections::{BTreeSet, HashMap};

impl DocumentSchemaValidator {
    /// The computation units checking `value` costs, or some number above `most` if that is more.
    /// It counts everything a check may look at, and a check ends where something does not hold.
    pub(crate) fn units_to_check(
        &self,
        value: &Value,
        units: &FeeSmartContractSchemaUnits,
        most: u64,
    ) -> u64 {
        let mut count = UnitCount {
            validator: self,
            units,
            most,
            for_values: 0,
            once: 0,
            counted: HashMap::new(),
            compiled: BTreeSet::new(),
            allowed: HashMap::new(),
            extents: HashMap::new(),
        };
        count.node(&self.schema.root, value);
        count.total()
    }
}

struct UnitCount<'v> {
    validator: &'v DocumentSchemaValidator,
    units: &'v FeeSmartContractSchemaUnits,
    /// Counting ends above this, so that it takes no longer than what is paid for.
    most: u64,
    /// What the values come to so far.
    for_values: u64,
    /// What a check does once however many values need it.
    once: u64,
    /// What each array and object costs against each schema, by where the two are held, for the
    /// next way that leads to both.
    counted: HashMap<(usize, usize), u64>,
    /// The patterns some text reaches.
    compiled: BTreeSet<&'v str>,
    /// How much each list of allowed values holds that some value reaches, by where it is held.
    allowed: HashMap<usize, Extent>,
    /// The same of each list and object that is looked for among them.
    extents: HashMap<usize, Extent>,
}

impl<'v> UnitCount<'v> {
    fn total(&self) -> u64 {
        self.for_values.saturating_add(self.once)
    }

    fn add(&mut self, units: u64) {
        self.for_values = self.for_values.saturating_add(units);
    }

    fn add_once(&mut self, units: u64) {
        self.once = self.once.saturating_add(units);
    }

    fn node(&mut self, node: &'v SchemaNode, value: &Value) {
        if self.total() > self.most {
            return;
        }
        let pair = (
            std::ptr::from_ref(node).addr(),
            std::ptr::from_ref(value).addr(),
        );
        if let Some(units) = self.counted.get(&pair) {
            self.add(*units);
            return;
        }
        let before = self.for_values;
        self.add(self.units.value.into());
        if let Some(allowed) = &node.enum_values {
            self.one_of(allowed, value);
        }
        if let Some(constant) = &node.constant {
            self.one_of(std::slice::from_ref(constant), value);
        }
        match value {
            Value::Text(text) => self.text(node, text),
            Value::Map(entries) => {
                if let Some(constraints) = &node.object {
                    self.object(constraints, entries);
                }
            }
            _ => {
                let elements = Elements::of(value);
                if let Some((constraints, elements)) = node.array.as_deref().zip(elements) {
                    self.array(constraints, elements);
                }
            }
        }
        // A chain of references ends: the validator is not built for a schema where one does not.
        let referenced = node
            .reference
            .as_ref()
            .and_then(|reference| self.validator.schema.references.get(reference));
        if let Some(target) = referenced {
            self.node(target, value);
        }
        if matches!(value, Value::Array(_) | Value::Map(_)) {
            let units = self.for_values.saturating_sub(before);
            self.counted.insert(pair, units);
        }
    }

    /// Looking for a value among the ones a schema allows. A short list is compared with it one by
    /// one, and a long one is put into a set for each document. Everything allowed is gone through
    /// once in any case: to count this, for the set, or to say what was expected.
    fn one_of(&mut self, allowed: &'v [Value], value: &Value) {
        let place = allowed.as_ptr().addr();
        let extent = match self.allowed.get(&place) {
            Some(extent) => *extent,
            None => {
                let extent = Extent::of_all(allowed);
                self.add_once(extent.units_to_collect(self.units));
                self.allowed.insert(place, extent);
                extent
            }
        };
        let own = self.extent(value);
        self.add(if allowed.len() <= ENUM_SCAN_LIMIT {
            let compared = extent.min(own.times(allowed.len()));
            compared.units_to_read(self.units)
        } else {
            own.units_to_collect(self.units)
        });
    }

    /// How much there is to read of a value. All of it is read once, however many schemas have it
    /// or what holds it compared.
    fn extent(&mut self, value: &Value) -> Extent {
        if !matches!(value, Value::Array(_) | Value::Map(_)) {
            return Extent::of(value);
        }
        let place = std::ptr::from_ref(value).addr();
        if let Some(extent) = self.extents.get(&place) {
            return *extent;
        }
        let extent = Extent::of_parts(value, |part| self.extent(part));
        self.extents.insert(place, extent);
        extent
    }

    fn text(&mut self, node: &'v SchemaNode, text: &str) {
        self.add(bytes_read(text.len(), self.units));
        let format = node.format.as_ref().and_then(|own| own.format);
        if format.is_some() {
            self.add(times(text.len(), self.units.format_byte));
        }
        // Reading a pattern keeps the names of its groups in order, and each new one moves others.
        if format == Some(ValidatorFormat::Regex) {
            let pairs = (text.len() as u64).saturating_mul(text.len() as u64);
            let for_pairs = pairs.checked_div(self.units.regex_pairs.into());
            self.add(for_pairs.unwrap_or_default());
        }
        let pattern = node.string.as_ref().and_then(|own| own.pattern.as_ref());
        if let Some(pattern) = pattern {
            let size = self
                .validator
                .patterns
                .get(pattern)
                .map(|pattern| pattern.size())
                .unwrap_or_default();
            if self.compiled.insert(pattern) {
                self.add_once(size.units_to_compile(self.units));
            }
            self.add(size.units_to_match(text, self.units));
        }
    }

    fn array(&mut self, constraints: &'v ArrayConstraints, elements: Elements) {
        self.add(times(elements.len(), self.units.compared));
        for schema in [&constraints.items, &constraints.contains]
            .into_iter()
            .flatten()
        {
            match elements {
                Elements::Values(values) => {
                    for value in values {
                        self.node(schema, value);
                    }
                }
                // Each of the 256 there are is looked at once.
                Elements::Bytes(bytes) => {
                    for (byte, _) in (0..=u8::MAX).zip(bytes) {
                        self.node(schema, &Value::U8(byte));
                    }
                }
            }
        }
        // A few elements are compared with each other to find one that is there twice, and more
        // are put into a set.
        if let (Elements::Values(values), Some(true)) = (elements, constraints.unique_items) {
            let extent = Extent::of_all(values);
            self.add(if values.len() <= UNIQUE_ITEMS_PAIRWISE_LIMIT {
                extent.times(values.len()).units_to_read(self.units)
            } else {
                extent.units_to_collect(self.units)
            });
        }
    }

    fn object(&mut self, constraints: &'v ObjectConstraints, entries: &[(Value, Value)]) {
        let properties = constraints.properties.as_deref().unwrap_or_default();
        let required = constraints.required.as_ref().map_or(0, Vec::len);
        let beside_another = constraints.dependent_required.iter().flatten();
        let names = beside_another
            .map(|(_, names)| names.len().saturating_add(1))
            .fold(required, usize::saturating_add);
        self.add(times(names, self.units.compared));
        self.add(times(properties.len(), self.units.property));
        self.add(times(entries.len(), self.units.entry));
        let entries: HashMap<_, _> = entries
            .iter()
            .filter_map(|(name, value)| Some((name.as_text()?, value)))
            .collect();
        for (name, schema) in properties {
            if let Some(value) = entries.get(name.as_str()) {
                self.node(schema, value);
            }
        }
    }
}

/// The elements a schema for arrays applies to.
#[derive(Clone, Copy)]
enum Elements<'i> {
    Values(&'i [Value]),
    Bytes(&'i [u8]),
}

impl<'i> Elements<'i> {
    fn of(value: &'i Value) -> Option<Self> {
        match value {
            Value::Array(values) => Some(Elements::Values(values)),
            value => bytes_of(value).map(Elements::Bytes),
        }
    }

    fn len(self) -> usize {
        match self {
            Elements::Values(values) => values.len(),
            Elements::Bytes(bytes) => bytes.len(),
        }
    }
}

/// How much there is to read of a value.
#[derive(Clone, Copy, Default)]
pub(crate) struct Extent {
    /// The value and all it holds. A byte of an array of bytes is one.
    values: usize,
    /// The bytes of its texts and names.
    bytes: usize,
}

impl Extent {
    pub(crate) fn of(value: &Value) -> Self {
        Self::of_parts(value, Self::of)
    }

    /// The extent of a value, given those of what it holds.
    fn of_parts(value: &Value, of: impl FnMut(&Value) -> Self) -> Self {
        let inside = match value {
            Value::Text(text) => Extent {
                values: 0,
                bytes: text.len(),
            },
            Value::Array(values) => values.iter().map(of).fold(Extent::default(), Extent::and),
            Value::Map(entries) => entries
                .iter()
                .flat_map(|(name, value)| [name, value])
                .map(of)
                .fold(Extent::default(), Extent::and),
            value => Extent {
                values: bytes_of(value).map_or(0, <[u8]>::len),
                bytes: 0,
            },
        };
        inside.and(Extent {
            values: 1,
            bytes: 0,
        })
    }

    fn of_all(values: &[Value]) -> Self {
        let extents = values.iter().map(Extent::of);
        extents.fold(Extent::default(), Extent::and)
    }

    /// Reading so much of a value, to compare it or to count its characters.
    pub(crate) fn units_to_read(self, units: &FeeSmartContractSchemaUnits) -> u64 {
        times(self.values, units.compared).saturating_add(bytes_read(self.bytes, units))
    }

    /// Reading so much and putting it into a set.
    fn units_to_collect(self, units: &FeeSmartContractSchemaUnits) -> u64 {
        times(self.values, units.collected).saturating_add(bytes_read(self.bytes, units))
    }

    fn and(self, other: Self) -> Self {
        Self {
            values: self.values.saturating_add(other.values),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }

    fn times(self, times: usize) -> Self {
        Self {
            values: self.values.saturating_mul(times),
            bytes: self.bytes.saturating_mul(times),
        }
    }

    fn min(self, other: Self) -> Self {
        Self {
            values: self.values.min(other.values),
            bytes: self.bytes.min(other.bytes),
        }
    }
}

fn bytes_of(value: &Value) -> Option<&[u8]> {
    match value {
        Value::Bytes(bytes) => Some(bytes),
        Value::Bytes20(bytes) => Some(bytes),
        Value::Bytes32(bytes) | Value::Identifier(bytes) => Some(bytes),
        Value::Bytes36(bytes) => Some(bytes),
        _ => None,
    }
}

fn bytes_read(bytes: usize, units: &FeeSmartContractSchemaUnits) -> u64 {
    (bytes as u64)
        .checked_div(units.read_bytes.into())
        .unwrap_or_default()
}

pub(crate) fn times(count: usize, price: u32) -> u64 {
    (count as u64).saturating_mul(price.into())
}
