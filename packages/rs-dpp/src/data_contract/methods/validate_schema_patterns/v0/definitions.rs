//! What the pattern rule finds in a typed definition: exactly what [`Found::within`] finds in
//! the schema the definition writes back to, found by walking the definition's typed fields.
//!
//! [`Found::within`] reads keys, not the grammar: every text under a `pattern` or a
//! `regexPattern` key is a pattern, every text under `$ref` a reference, and so on, whatever
//! holds the key, in the order of a walk that reads the entries of a map and then goes into its
//! values in turn. A definition writes back the keys of its grammar, in the order the grammar
//! declares them, and the names its author gave: those of an object's members, of a rule, of a
//! `findBy`, a `where`, a filter, an index property, a `chooseFirst` and a requirement's
//! properties, and the keys of a literal map. So the walk below goes where the schema walk would
//! meet one of those keys: the keywords of a property (`pattern`, `format`, `$ref`, `$id`) and
//! of a contested index's field match (`regexPattern`), every map of names an author writes,
//! and every literal, in the order the schema written back holds them. A keyword of any other
//! group is none of those keys, and holds none of them below it unless walked here.

use super::{
    is_plain_name, referenced_definition, Compiler, Found, FORMAT, IDENTIFIER, PATTERN,
    PATTERN_PROPERTIES, REFERENCE, REGEX_FORMAT, REGEX_PATTERN,
};
use crate::data_contract::document_type::definition::v0::abilities::Immutable;
use crate::data_contract::document_type::definition::v0::index::Index;
use crate::data_contract::document_type::definition::v0::property::{Literal, Property};
use crate::data_contract::document_type::definition::v0::reference::{
    ChooseFirstOrder, LookupSource, Reference, WhereCondition,
};
use crate::data_contract::document_type::definition::v0::rule::{
    AggregateBinding, AggregateFilter, CountOf, Expression, Operation, Rule, RulePath, SumOf,
};
use crate::data_contract::document_type::definition::v0::support::OrderedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinition;

/// The value of a map's entry, as the schema walk tells values apart.
enum Entry<'a> {
    /// A text.
    Text(&'a str),
    /// A map, empty or not.
    Map { empty: bool },
    /// Anything else.
    Other,
}

impl<'a> Found<'a> {
    /// What the schema of `definition` holds.
    pub(super) fn within_document_type(definition: &'a DocumentTypeDefinition) -> Self {
        let mut found = Found::default();
        let DocumentTypeDefinition::V0(definition) = definition;
        // The keywords of a document type are none of the keys the walk reads; below them, in
        // the order they are written
        found.members(definition.properties.iter());
        for index in definition.indices.iter().flatten() {
            found.index(index);
        }
        for immutable in definition.immutable.iter().flatten() {
            if let Immutable::When(when) = immutable {
                found.rule(&when.when);
            }
        }
        for constraints in [
            &definition.property_constraints,
            &definition.delete_constraints,
        ]
        .into_iter()
        .flatten()
        {
            found.rules(constraints);
        }
        if let Some(rule) = &definition.retracted_when {
            found.rule(rule);
        }
        for reference in [&definition.owner_refers_to, &definition.creator_refers_to]
            .into_iter()
            .flatten()
        {
            found.reference(reference);
        }
        found
    }

    /// What the schema of `definition`, a definition of `$defs`, holds.
    pub(super) fn within_definition(definition: &'a Property) -> Self {
        let mut found = Found::default();
        found.property(definition);
        found
    }

    /// An entry `key` of a map, read as [`Found::within`] reads one.
    fn entry(&mut self, key: &str, value: Entry<'a>) {
        if key == PATTERN_PROPERTIES && matches!(value, Entry::Map { empty: false }) {
            self.holds_pattern_properties = true;
        }
        if let Entry::Text(text) = value {
            match key {
                PATTERN => self.patterns.push((Compiler::DocumentValidator, text)),
                REGEX_PATTERN => self.patterns.push((Compiler::IndexParser, text)),
                REFERENCE => match referenced_definition(text) {
                    Some(definition) => self.references.push(definition),
                    None => self.moves_a_reference = true,
                },
                IDENTIFIER if !is_plain_name(text) => self.moves_a_reference = true,
                FORMAT if text == REGEX_FORMAT => self.declares_regex_format = true,
                _ => {}
            }
        }
    }

    /// The members of an object, a map of names: their names, then each member.
    fn members(&mut self, members: impl Iterator<Item = (&'a str, &'a Property)>) {
        let members: Vec<(&'a str, &'a Property)> = members.collect();
        for &(name, member) in &members {
            self.entry(
                name,
                Entry::Map {
                    empty: member.declared_keywords().is_empty(),
                },
            );
        }
        for (_, member) in members {
            self.property(member);
        }
    }

    fn property(&mut self, property: &'a Property) {
        // Its entries: of its keywords, those the walk reads
        if let Some(pattern) = &property.pattern {
            self.entry(PATTERN, Entry::Text(pattern));
        }
        if let Some(format) = property.format {
            self.entry(FORMAT, Entry::Text(format.name()));
        }
        if let Some(reference) = &property.reference {
            self.entry(REFERENCE, Entry::Text(reference));
        }
        if let Some(id) = &property.id {
            self.entry(IDENTIFIER, Entry::Text(id));
        }
        // Then what they hold, in the order they are written
        if let Some(members) = &property.properties {
            self.members(members.iter().map(|(name, member)| (name, &member.0)));
        }
        for literal in property.allowed_values.iter().flatten() {
            self.literal(literal);
        }
        if let Some(items) = &property.items {
            self.property(&items.0);
        }
        if let Some(reference) = &property.refers_to {
            self.reference(&reference.0);
        }
        if let Some(contains) = &property.contains {
            self.property(&contains.0);
        }
        if let Some(constant) = &property.constant {
            self.literal(constant);
        }
        for literal in property.examples.iter().flatten() {
            self.literal(literal);
        }
    }

    fn literal(&mut self, literal: &'a Literal) {
        match literal {
            Literal::Map(entries) => {
                for (key, value) in entries.iter() {
                    self.entry(key, literal_entry(&value.0));
                }
                for (_, value) in entries.iter() {
                    self.literal(&value.0);
                }
            }
            Literal::List(members) => {
                for member in members {
                    self.literal(&member.0);
                }
            }
            _ => {}
        }
    }

    fn index(&mut self, index: &'a Index) {
        // An index property is a map of one entry: its name, then its order
        for property in index.properties.iter().flatten() {
            self.entry(&property.name, Entry::Text(property.value.name()));
        }
        if let Some(contested) = &index.contested {
            for field_match in contested.field_matches.iter().flatten() {
                self.entry(REGEX_PATTERN, Entry::Text(&field_match.regex_pattern));
            }
        }
    }

    fn rules(&mut self, rules: &'a OrderedMap<Rule>) {
        // Each rule is written as an object of one key
        for (name, _) in rules.iter() {
            self.entry(name, Entry::Map { empty: false });
        }
        for (_, rule) in rules.iter() {
            self.rule(rule);
        }
    }

    fn rule(&mut self, rule: &'a Rule) {
        match rule {
            Rule::Equal(a, b)
            | Rule::NotEqual(a, b)
            | Rule::LessThan(a, b)
            | Rule::LessThanOrEqual(a, b)
            | Rule::GreaterThan(a, b)
            | Rule::GreaterThanOrEqual(a, b)
            | Rule::StartsWith(a, b)
            | Rule::EndsWith(a, b) => {
                self.expression(a);
                self.expression(b);
            }
            Rule::In(a, _) | Rule::NotIn(a, _) => self.expression(a),
            Rule::Contains(path, a) => {
                self.rule_path(path);
                self.expression(a);
            }
            Rule::Present(path) | Rule::Absent(path) => self.rule_path(path),
            Rule::AnyOf(rules) | Rule::AllOf(rules) => {
                for rule in rules {
                    self.rule(&rule.0);
                }
            }
            Rule::Not(rule) => self.rule(&rule.0),
            Rule::IfThen(condition, consequence) => {
                self.rule(&condition.0);
                self.rule(&consequence.0);
            }
            Rule::IfThenElse(condition, consequence, alternative) => {
                self.rule(&condition.0);
                self.rule(&consequence.0);
                self.rule(&alternative.0);
            }
        }
    }

    fn expression(&mut self, expression: &'a Expression) {
        if let Expression::Operation(operation) = expression {
            self.operation(operation);
        }
    }

    fn rule_path(&mut self, _path: &'a RulePath) {
        // A path, or `{ "referenced": [reference, property] }`: no key the walk reads
    }

    fn operation(&mut self, operation: &'a Operation) {
        match operation {
            Operation::Referenced(..) | Operation::Const(_) => {}
            Operation::IfAbsent(path, _)
            | Operation::Length(path)
            | Operation::ByteLength(path)
            | Operation::Count(path)
            | Operation::ByteAt(path, _) => self.rule_path(path),
            Operation::Add(operands)
            | Operation::Multiply(operands)
            | Operation::Min(operands)
            | Operation::Max(operands) => {
                for operand in operands {
                    self.expression(&operand.0);
                }
            }
            Operation::Subtract(a, b)
            | Operation::Divide(a, b)
            | Operation::Modulo(a, b)
            | Operation::Power(a, b) => {
                self.expression(&a.0);
                self.expression(&b.0);
            }
            Operation::Abs(a) => self.expression(&a.0),
            Operation::CountPresent(paths) => {
                for path in paths {
                    self.rule_path(path);
                }
            }
            Operation::CountOf(CountOf::Filtered(_, filter))
            | Operation::SumOf(SumOf::Filtered(_, _, filter)) => self.filter(filter),
            Operation::CountOf(CountOf::Every(_)) | Operation::SumOf(SumOf::Every(..)) => {}
        }
    }

    fn filter(&mut self, filter: &'a AggregateFilter) {
        // A map of names; `{ "in": property }` and `{ "const": text }` hold no key the walk
        // reads
        for (name, binding) in filter.iter() {
            let value = match binding {
                AggregateBinding::Property(property) => Entry::Text(property),
                AggregateBinding::Elements(_) | AggregateBinding::Constant(_) => {
                    Entry::Map { empty: false }
                }
                AggregateBinding::Integer(_) => Entry::Other,
            };
            self.entry(name, value);
        }
    }

    fn reference(&mut self, reference: &'a Reference) {
        if let Some(find_by) = &reference.find_by {
            for (name, source) in find_by.iter() {
                let value = match source {
                    LookupSource::Property(property) => Entry::Text(property),
                    LookupSource::Function(_) => Entry::Map { empty: false },
                };
                self.entry(name, value);
            }
        }
        if let Some(conditions) = &reference.conditions {
            for (name, condition) in conditions.iter() {
                let value = match condition {
                    WhereCondition::Property(property) => Entry::Text(property),
                    WhereCondition::Comparison(_) => Entry::Map { empty: false },
                };
                self.entry(name, value);
            }
        }
        if let Some(choose_first) = reference
            .constraints
            .as_ref()
            .and_then(|constraints| constraints.choose_first.as_ref())
        {
            self.entry(&choose_first.valid_when.name, Entry::Map { empty: false });
            for order in &choose_first.by {
                if let ChooseFirstOrder::Directed(directed) = order {
                    self.entry(&directed.name, Entry::Text(directed.value.name()));
                }
            }
        }
        if let Some(requirements) = &reference.document_type_requirements {
            for (name, _) in requirements.properties.iter() {
                self.entry(name, Entry::Map { empty: false });
            }
        }
        for references in [&reference.any_of, &reference.all_of] {
            for reference in references.iter().flatten() {
                self.reference(&reference.0);
            }
        }
    }
}

/// A literal as the value of a map's entry.
fn literal_entry(literal: &Literal) -> Entry<'_> {
    match literal {
        Literal::Text(text) => Entry::Text(text),
        Literal::Map(entries) => Entry::Map {
            empty: entries.is_empty(),
        },
        _ => Entry::Other,
    }
}
