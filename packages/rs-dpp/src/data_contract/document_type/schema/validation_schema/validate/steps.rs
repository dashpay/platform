//! How much there is to do to hold the strings of a document to the patterns of its type.

use super::super::{validator_regex_syntax, SchemaNode};
use super::DocumentSchemaValidator;
use regex_syntax::hir::translate::Translator;
use regex_syntax::hir::{Class, Hir, HirKind};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

/// What a match does at each character beside its walk through the states.
const STEPS_OF_ANY_PATTERN: u64 = 130;

/// How many ranges of a class take as long to try as a state.
const RANGES_OF_A_STEP: u64 = 8;

/// A pattern takes about as long to compile as to check a string of so many bytes.
const BYTES_TO_COMPILE: u64 = 100;

/// Compiling one takes no more than so many steps, as its compiled size is bounded.
const MOST_STEPS_TO_COMPILE: u64 = 60_000;

/// What the patterns of a document type take, in steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PatternSteps {
    /// For each byte of a string: all patterns that it may be held to, for the string that has most.
    pub of_a_byte: u64,
    /// To compile all patterns of the type.
    pub to_compile: u64,
}

/// What a match of `pattern` takes for each byte: up to one step for each state of its automaton.
fn steps_of_pattern(pattern: &str) -> u64 {
    let syntax = validator_regex_syntax(pattern);
    // The translator looks at the text only to say where an error is.
    let hir = syntax.and_then(|syntax| Translator::new().translate(pattern, &syntax).ok());
    steps(hir)
}

/// The same for a pattern that decides whether a document is contested. There a class such as `\w`
/// holds the letters of all languages.
pub fn steps_of_contest_pattern(pattern: &str) -> u64 {
    steps(regex_syntax::parse(pattern).ok())
}

/// To compile such a one, which is done whenever its contract is loaded.
pub fn steps_to_compile_contest_pattern(pattern: &str) -> u64 {
    to_compile(steps_of_contest_pattern(pattern))
}

fn to_compile(steps: u64) -> u64 {
    let steps = steps.saturating_mul(BYTES_TO_COMPILE);
    steps.min(MOST_STEPS_TO_COMPILE)
}

/// The most there is for what does not parse, which no contract's pattern does.
fn steps(hir: Option<Hir>) -> u64 {
    hir.map_or(u64::MAX, |hir| {
        states(&hir).saturating_add(STEPS_OF_ANY_PATTERN)
    })
}

/// The parser bounds how deep these are nested.
fn states(hir: &Hir) -> u64 {
    let sum = |all: &[Hir]| all.iter().map(states).fold(0, u64::saturating_add);
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => 1,
        HirKind::Literal(literal) => literal.0.len() as u64,
        HirKind::Class(class) => {
            let ranges = match class {
                Class::Unicode(class) => class.ranges().len(),
                Class::Bytes(class) => class.ranges().len(),
            };
            1 + ranges as u64 / RANGES_OF_A_STEP
        }
        HirKind::Repetition(repetition) => {
            let min = u64::from(repetition.min);
            // Each copy that may be left out is a branch, and so is the way back of an open one.
            let (copies, branches) = match repetition.max.map(u64::from) {
                Some(max) => (max, max.saturating_sub(min)),
                None => (min.max(1), 1),
            };
            states(&repetition.sub)
                .saturating_mul(copies)
                .saturating_add(branches)
        }
        // Where it starts and where it ends.
        HirKind::Capture(capture) => states(&capture.sub).saturating_add(2),
        HirKind::Concat(parts) => sum(parts),
        HirKind::Alternation(branches) => sum(branches).saturating_add(branches.len() as u64),
    }
}

impl DocumentSchemaValidator {
    /// What the patterns it holds take, worked out by the first call and kept.
    pub(crate) fn pattern_steps(&self) -> PatternSteps {
        *self.steps.0.get_or_init(|| {
            let of_each = self.patterns.keys();
            let of_each = of_each.map(|pattern| (pattern.as_str(), steps_of_pattern(pattern)));
            let steps: BTreeMap<_, _> = of_each.collect();
            if steps.is_empty() {
                return PatternSteps::default();
            }
            let mut walk = StepsWalk {
                validator: self,
                steps: &steps,
                reached: BTreeMap::new(),
                has_cycle: false,
            };
            let mut of_a_byte = walk.most(&self.schema.root);
            if walk.has_cycle {
                // All of them for each part of the value. Nothing with a cycle can be registered.
                let of_all = steps.values().copied().fold(0, u64::saturating_add);
                of_a_byte = of_all.saturating_mul(1 + self.schema.references.len() as u64);
            }
            let to_compile = steps.values().copied().map(to_compile);
            PatternSteps {
                of_a_byte,
                to_compile: to_compile.fold(0, u64::saturating_add),
            }
        })
    }
}

struct StepsWalk<'v> {
    validator: &'v DocumentSchemaValidator,
    steps: &'v BTreeMap<&'v str, u64>,
    /// What each reference comes to, or nothing while that is being worked out.
    reached: BTreeMap<&'v str, Option<u64>>,
    has_cycle: bool,
}

impl<'v> StepsWalk<'v> {
    /// The most that one string takes in a value held to this node. A `$ref` replaces nothing that
    /// stands beside it, and an element of a list is held to `items` and to `contains`.
    fn most(&mut self, node: &'v SchemaNode) -> u64 {
        let pattern = node.string.as_deref().and_then(|one| one.pattern.as_ref());
        let own = pattern.and_then(|pattern| self.steps.get(pattern.as_str()));
        let referred = node.reference.as_deref();
        let referred = referred.map_or(0, |reference| self.most_of_reference(reference));
        let properties = node.object.as_deref();
        let properties = properties.into_iter().flat_map(|one| &one.properties);
        let property = properties.flatten().map(|(_, one)| self.most(one)).max();
        let element = node.array.as_deref().map_or(0, |array| {
            let of = [&array.items, &array.contains].into_iter().flatten();
            of.map(|node| self.most(node)).fold(0, u64::saturating_add)
        });
        own.copied()
            .unwrap_or_default()
            .saturating_add(referred)
            .saturating_add(property.unwrap_or_default().max(element))
    }

    fn most_of_reference(&mut self, reference: &'v str) -> u64 {
        if let Some(known) = self.reached.get(reference) {
            self.has_cycle |= known.is_none();
            return known.unwrap_or_default();
        }
        let Some(node) = self.validator.schema.references.get(reference) else {
            return 0;
        };
        self.reached.insert(reference, None);
        let most = self.most(node);
        self.reached.insert(reference, Some(most));
        most
    }
}

/// Whether anybody has asked yet is no part of what the validator checks.
#[derive(Clone, Default)]
pub(super) struct StepsCell(OnceLock<PatternSteps>);

impl fmt::Debug for StepsCell {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("StepsCell")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_value::platform_value;
    use platform_value::Value;
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_count_the_states_of_a_pattern() {
        let cases = [
            ("", 1),
            // Both ends too.
            ("^abc$", 5),
            (r"^[a-z]\d.$", 5),
            ("^a*b+c?$", 8),
            ("^[a-z][a-z-]{0,61}[a-z]$", 126),
            ("^(ab|[cd]e){10}$", 2 + 10 * 8),
            ("^(?:ab|[cd]e){10}$", 2 + 10 * 6),
            ("(?:[ab]|^){5}", 5 * 4),
            ("^((a{3}){4}[bc]){5,}$", 2 + 5 * (4 * (3 + 2) + 1 + 2) + 1),
            ("[acegikmoqsuwy]", 1 + 13 / 8),
            ("ä", 2),
        ];
        for (pattern, states) in cases {
            assert_eq!(
                steps_of_pattern(pattern),
                states + STEPS_OF_ANY_PATTERN,
                "{pattern}"
            );
        }
        assert_eq!(steps_of_pattern("("), u64::MAX);
        assert_eq!(steps_of_contest_pattern("^a$"), steps_of_pattern("^a$"));
        assert!(steps_of_contest_pattern(r"\w") > 50 + steps_of_pattern(r"\w"));
    }

    fn steps_of_type(schema: Value) -> PatternSteps {
        let version = PlatformVersion::latest();
        let validator = DocumentSchemaValidator::try_from_root(&schema, version).unwrap();
        assert_eq!(validator.pattern_steps(), validator.pattern_steps());
        validator.pattern_steps()
    }

    /// The steps of patterns with so many states each.
    fn of(states: &[u64]) -> u64 {
        let each = states.iter().map(|states| states + STEPS_OF_ANY_PATTERN);
        each.sum()
    }

    fn object(properties: Value) -> Value {
        platform_value!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        })
    }

    fn text(pattern: &str) -> Value {
        platform_value!({ "type": "string", "pattern": pattern, "position": 0 })
    }

    #[test]
    fn should_find_the_string_that_is_held_to_most() {
        let none = object(platform_value!({ "one": { "type": "string", "position": 0 } }));
        assert_eq!(steps_of_type(none), PatternSteps::default());
        let two = steps_of_type(object(
            platform_value!({ "one": text("^a$"), "two": text("^a{9}$") }),
        ));
        let expected = PatternSteps {
            of_a_byte: of(&[11]),
            to_compile: 100 * of(&[3, 11]),
        };
        assert_eq!(two, expected);
        let long = steps_of_type(object(platform_value!({ "one": text("^a{4000}$") })));
        assert_eq!(long.to_compile, 60_000);
    }

    #[test]
    fn should_add_what_the_same_string_is_held_to() {
        let mut schema = object(platform_value!({
            "chain": { "$ref": "#/$defs/first", "pattern": "^a$", "position": 0 },
            "words": {
                "type": "array", "position": 1,
                "items": { "type": "string", "pattern": "^a{9}$" },
                "contains": { "$ref": "#/$defs/last" },
            },
        }));
        let definitions = platform_value!({
            "first": { "$ref": "#/$defs/last", "type": "string", "pattern": "^a{3}$" },
            "last": { "type": "string", "pattern": "^a{4}$" },
        });
        schema.insert("$defs".to_string(), definitions).unwrap();
        // The word is held to 11 and 6, the end of the chain to 3, 5 and 6.
        let expected = PatternSteps {
            of_a_byte: of(&[3, 5, 6]),
            to_compile: 100 * of(&[3, 5, 6, 11]),
        };
        assert_eq!(steps_of_type(schema), expected);
    }
}
