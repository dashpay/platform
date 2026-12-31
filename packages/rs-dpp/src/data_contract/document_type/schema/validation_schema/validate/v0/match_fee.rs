//! What matching the texts of a document against the patterns of its schema is charged,
//! counted without matching anything.

use super::super::super::SchemaNode;
use super::super::DocumentSchemaValidator;
use platform_value::Value;
use platform_version::version::fee::document_validation::FeeDocumentValidationVersion;
use std::collections::{BTreeMap, HashMap, HashSet};

impl DocumentSchemaValidator {
    /// Generation 0's count: the texts generation 0's check matches against a `pattern`,
    /// each for every schema that applies to it. Every such text is counted, whether or not
    /// the check would get to it: a check ends at the first value that does not hold, and
    /// which one that is cannot be told without checking. A value is counted against a
    /// schema once, whichever ways of the schema lead to the two, as the check shows a
    /// value to hold under a schema once.
    ///
    /// Only the values a `pattern` can apply to are read, so a document type without a
    /// pattern costs nothing to count, and the count takes no longer than the check does.
    /// A value nested deeper than `max_value_depth` is not read: document validation
    /// refuses such a document before it checks the schema.
    pub(in super::super) fn pattern_match_fee_v0(
        &self,
        properties: &BTreeMap<String, Value>,
        fees: &FeeDocumentValidationVersion,
        most: u64,
        max_value_depth: Option<usize>,
    ) -> u64 {
        let leading_to_a_pattern = self.nodes_leading_to_a_pattern();
        if leading_to_a_pattern.is_empty() {
            return 0;
        }
        let mut count = MatchFee {
            validator: self,
            leading_to_a_pattern,
            fees,
            most,
            max_value_depth,
            credits: 0,
            counted: HashSet::new(),
        };
        count.schemas_at(&self.schema.root, |count, node| {
            for (name, schema) in declared_properties(node) {
                if let Some(value) = properties.get(name) {
                    count.value(schema, value, 1);
                }
            }
        });
        count.credits
    }

    /// The schemas a text can reach a `pattern` through, by where they are held: one that
    /// holds a pattern, and one whose properties, `items`, `contains` or `$ref` lead to
    /// such a schema. Worked out once for a validator, the first time it is asked.
    fn nodes_leading_to_a_pattern(&self) -> &HashSet<usize> {
        self.nodes_leading_to_a_pattern.get_or_init(|| {
            let references = &self.schema.references;
            // Each schema is held once: under the root, or under what a `$ref` names
            let mut nodes: Vec<&SchemaNode> = vec![&self.schema.root];
            nodes.extend(references.values().map(|node| node.as_ref()));
            let mut led_to_by: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut found: Vec<usize> = Vec::new();
            while let Some(node) = nodes.pop() {
                let address = address_of(node);
                if pattern_of(node).is_some() {
                    found.push(address);
                }
                let mut leads_to: Vec<&SchemaNode> = declared_properties(node)
                    .iter()
                    .map(|(_, own)| own)
                    .collect();
                leads_to.extend(element_schemas(node));
                nodes.extend(leads_to.iter().copied());
                // What a `$ref` names is in the list already
                let named = node.reference.as_ref();
                leads_to.extend(
                    named
                        .and_then(|name| references.get(name))
                        .map(AsRef::as_ref),
                );
                for next in leads_to {
                    led_to_by.entry(address_of(next)).or_default().push(address);
                }
            }
            let mut leading = HashSet::new();
            while let Some(address) = found.pop() {
                if leading.insert(address) {
                    found.extend(led_to_by.get(&address).into_iter().flatten());
                }
            }
            leading
        })
    }
}

fn address_of(node: &SchemaNode) -> usize {
    node as *const SchemaNode as usize
}

fn pattern_of(node: &SchemaNode) -> Option<&String> {
    node.string.as_deref().and_then(|own| own.pattern.as_ref())
}

fn declared_properties(node: &SchemaNode) -> &[(String, SchemaNode)] {
    let properties = node
        .object
        .as_deref()
        .and_then(|own| own.properties.as_deref());
    properties.unwrap_or_default()
}

/// The schemas each element of an array is checked against: `items`, and `contains` until
/// an element holds.
fn element_schemas(node: &SchemaNode) -> impl Iterator<Item = &SchemaNode> {
    let array = node.array.as_deref();
    array
        .into_iter()
        .flat_map(|own| [own.items.as_deref(), own.contains.as_deref()])
        .flatten()
}

struct MatchFee<'v> {
    validator: &'v DocumentSchemaValidator,
    leading_to_a_pattern: &'v HashSet<usize>,
    fees: &'v FeeDocumentValidationVersion,
    /// Counting ends above this.
    most: u64,
    max_value_depth: Option<usize>,
    credits: u64,
    /// The values counted against a schema, each with that schema, by where the two are
    /// held. Schemas that name each other can lead to one pair in very many ways, and each
    /// pair is read once, so the count takes no longer than there are pairs.
    counted: HashSet<(usize, usize)>,
}

impl<'v> MatchFee<'v> {
    fn leads_to_a_pattern(&self, node: &SchemaNode) -> bool {
        self.leading_to_a_pattern.contains(&address_of(node))
    }

    /// Gives `read` each schema that applies where `node` does and leads to a pattern:
    /// `node`, what its `$ref` names, and what that one's names. Once one leads to none,
    /// neither does any after it. A chain of references ends: the validator is not built
    /// for a schema where one does not, and no chain is followed past as many references
    /// as the schema holds.
    fn schemas_at(
        &mut self,
        node: &'v SchemaNode,
        mut read: impl FnMut(&mut Self, &'v SchemaNode),
    ) {
        let references = &self.validator.schema.references;
        let mut next = Some(node);
        let mut followed = 0;
        while let Some(node) = next {
            if self.credits > self.most || !self.leads_to_a_pattern(node) {
                return;
            }
            read(self, node);
            next = node
                .reference
                .as_ref()
                .filter(|_| followed < references.len())
                .and_then(|name| references.get(name))
                .map(AsRef::as_ref);
            followed += 1;
        }
    }

    fn value(&mut self, node: &'v SchemaNode, value: &Value, value_depth: usize) {
        self.schemas_at(node, |count, node| {
            count.value_under(node, value, value_depth)
        });
    }

    /// What `node` itself asks of `value`, apart from what its `$ref` names.
    fn value_under(&mut self, node: &'v SchemaNode, value: &Value, value_depth: usize) {
        let pair = (address_of(node), value as *const Value as usize);
        if !self.counted.insert(pair) {
            return;
        }
        match value {
            Value::Text(text) => {
                if let Some(pattern) = pattern_of(node) {
                    // The validator holds every pattern of its schema
                    let held = self.validator.patterns.get(pattern);
                    let size = held.map(|held| held.size()).unwrap_or_default();
                    let credits = size.credits_to_match(text.len(), self.fees);
                    self.credits = self.credits.saturating_add(credits);
                }
            }
            Value::Map(entries) if self.reads(value_depth) => {
                let leading: Vec<&'v (String, SchemaNode)> = declared_properties(node)
                    .iter()
                    .filter(|(_, schema)| self.leads_to_a_pattern(schema))
                    .collect();
                if leading.is_empty() {
                    return;
                }
                // The first entry of a name, as the check reads it
                let mut named: HashMap<&str, &Value> = HashMap::with_capacity(entries.len());
                for (name, value) in entries {
                    if let Some(name) = name.as_text() {
                        named.entry(name).or_insert(value);
                    }
                }
                for (name, schema) in leading {
                    if let Some(value) = named.get(name.as_str()) {
                        self.value(schema, value, value_depth + 1);
                    }
                }
            }
            Value::Array(elements) if self.reads(value_depth) => {
                for schema in element_schemas(node) {
                    if !self.leads_to_a_pattern(schema) {
                        continue;
                    }
                    for element in elements {
                        if self.credits > self.most {
                            return;
                        }
                        self.value(schema, element, value_depth + 1);
                    }
                }
            }
            // No other value is a text, or holds one
            _ => {}
        }
    }

    /// Whether what a value nested `value_depth` deep holds is read.
    fn reads(&self, value_depth: usize) -> bool {
        self.max_value_depth.is_none_or(|max| value_depth <= max)
    }
}
