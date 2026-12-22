//! How large a pattern is, counted from its syntax tree.

use super::regex_syntax_parser;
use platform_version::version::fee::smart_contract::FeeSmartContractSchemaUnits;
use regex_syntax::ast::{
    self, AssertionKind, Ast, ClassSetItem, Flag, Flags, GroupKind, RepetitionKind, RepetitionRange,
};
use std::convert::Infallible;

/// What a pattern is made of. A part under a repetition counts once for each time it may occur,
/// because the `regex` crate compiles that many copies and may have to go on from each of them at
/// every byte of a text. So neither compiling the pattern nor matching a text takes more time than
/// in proportion to this, whichever of its engines the crate picks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PatternSize {
    /// Characters, groups, repetitions, what is empty and conditions such as `^`.
    steps: u64,
    /// Classes, `.` and word boundaries, and every character where case is ignored.
    classes: u64,
    /// The properties of Unicode the pattern names. Each stands for hundreds of ranges.
    properties: u64,
    /// The characters in the ranges of classes where case is ignored. Each is looked up.
    folded: u64,
}

impl PatternSize {
    pub(crate) fn of(ast: &Ast) -> Self {
        match ast::visit(ast, Count::default()) {
            Ok(size) => size,
            Err(never) => match never {},
        }
    }

    /// The size of a pattern as a contested index reads it, or `None` if it does not parse and so
    /// matches nothing.
    pub(crate) fn of_index_pattern(pattern: &str) -> Option<Self> {
        let syntax = regex_syntax_parser().parse(pattern).ok()?;
        Some(Self::of(&syntax))
    }

    /// The size of `before`, followed by as many copies of this.
    fn copied_after(self, before: Self, copies: u32) -> Self {
        let sum = |before: u64, own: u64| before.saturating_add(own.saturating_mul(copies.into()));
        Self {
            steps: sum(before.steps, self.steps),
            classes: sum(before.classes, self.classes),
            properties: sum(before.properties, self.properties),
            folded: sum(before.folded, self.folded),
        }
    }

    /// The units one byte of a text costs. A class that names a property of Unicode counts as
    /// another one: read from the end of a text, it can have to follow very many ways.
    fn units_for_a_byte(&self, units: &FeeSmartContractSchemaUnits) -> u64 {
        sum_of_products([
            (1, units.text_byte),
            (self.steps, units.step_byte),
            (
                self.classes.saturating_add(self.properties),
                units.class_byte,
            ),
        ])
    }

    /// The units matching a text costs.
    pub(crate) fn units_to_match(&self, text: &str, units: &FeeSmartContractSchemaUnits) -> u64 {
        (text.len() as u64)
            .saturating_add(1)
            .saturating_mul(self.units_for_a_byte(units))
    }

    /// The units compiling the pattern costs.
    pub(crate) fn units_to_compile(&self, units: &FeeSmartContractSchemaUnits) -> u64 {
        sum_of_products([
            (1, units.pattern),
            (self.units_for_a_byte(units), units.compiled_as_bytes),
            (self.properties, units.pattern_property),
            (self.folded, units.folded_character),
        ])
    }
}

fn sum_of_products<const N: usize>(products: [(u64, u32); N]) -> u64 {
    products.into_iter().fold(0, |sum, (count, price)| {
        sum.saturating_add(count.saturating_mul(price.into()))
    })
}

#[derive(Default)]
struct Count {
    size: PatternSize,
    ignores_case: bool,
    /// The size of what precedes each repetition being read, the innermost last.
    before: Vec<PatternSize>,
}

impl Count {
    fn read_flags(&mut self, flags: &Flags) {
        if flags.flag_state(Flag::CaseInsensitive) == Some(true) {
            self.ignores_case = true;
        }
    }

    fn step(&mut self) {
        self.size.steps = self.size.steps.saturating_add(1);
    }

    fn class(&mut self) {
        self.size.classes = self.size.classes.saturating_add(1);
    }

    fn property(&mut self) {
        self.size.properties = self.size.properties.saturating_add(1);
    }
}

impl ast::Visitor for Count {
    type Output = PatternSize;
    type Err = Infallible;

    fn finish(self) -> Result<PatternSize, Infallible> {
        Ok(self.size)
    }

    fn visit_pre(&mut self, ast: &Ast) -> Result<(), Infallible> {
        match ast {
            Ast::Flags(set_flags) => self.read_flags(&set_flags.flags),
            Ast::Group(group) => {
                if let GroupKind::NonCapturing(flags) = &group.kind {
                    self.read_flags(flags);
                }
            }
            Ast::Repetition(_) => self.before.push(std::mem::take(&mut self.size)),
            _ => {}
        }
        Ok(())
    }

    fn visit_post(&mut self, ast: &Ast) -> Result<(), Infallible> {
        match ast {
            Ast::ClassUnicode(_) | Ast::ClassPerl(_) => {
                self.property();
                self.class();
            }
            Ast::Dot(_) | Ast::ClassBracketed(_) => self.class(),
            Ast::Literal(_) if self.ignores_case => self.class(),
            // A word boundary looks at the characters on both of its sides.
            Ast::Assertion(assertion) if !is_line_or_text_boundary(&assertion.kind) => self.class(),
            Ast::Literal(_) | Ast::Empty(_) | Ast::Flags(_) | Ast::Assertion(_) | Ast::Group(_) => {
                self.step()
            }
            Ast::Repetition(repetition) => {
                self.step();
                let before = self.before.pop().unwrap_or_default();
                let copies = most_copies(&repetition.op.kind);
                self.size = self.size.copied_after(before, copies);
            }
            Ast::Alternation(_) | Ast::Concat(_) => {}
        }
        Ok(())
    }

    fn visit_class_set_item_pre(&mut self, item: &ClassSetItem) -> Result<(), Infallible> {
        match item {
            ClassSetItem::Unicode(_) | ClassSetItem::Perl(_) => self.property(),
            ClassSetItem::Range(range) if self.ignores_case => {
                let characters = u64::from(range.end.c)
                    .saturating_sub(range.start.c.into())
                    .saturating_add(1);
                self.size.folded = self.size.folded.saturating_add(characters);
            }
            _ => {}
        }
        Ok(())
    }
}

fn is_line_or_text_boundary(kind: &AssertionKind) -> bool {
    matches!(
        kind,
        AssertionKind::StartLine
            | AssertionKind::EndLine
            | AssertionKind::StartText
            | AssertionKind::EndText
    )
}

/// How many copies of what it repeats a repetition is compiled to.
fn most_copies(kind: &RepetitionKind) -> u32 {
    match kind {
        RepetitionKind::ZeroOrOne | RepetitionKind::ZeroOrMore | RepetitionKind::OneOrMore => 1,
        RepetitionKind::Range(
            RepetitionRange::Exactly(times) | RepetitionRange::Bounded(_, times),
        ) => (*times).max(1),
        RepetitionKind::Range(RepetitionRange::AtLeast(times)) => times.saturating_add(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_count_each_part_as_often_as_it_may_occur() {
        // The pattern, and its steps, classes, properties and folded characters
        let cases = [
            ("", (1, 0, 0, 0)),
            ("^abc$", (5, 0, 0, 0)),
            ("^[a-z0-9-]{3,63}$", (65, 63, 0, 0)),
            ("(?:a|b){4}", (16, 0, 0, 0)),
            ("(?:a{5}b){10}", (130, 0, 0, 0)),
            ("a*b+c?", (6, 0, 0, 0)),
            ("a{2,}", (6, 0, 0, 0)),
            ("(?:a{0}){0}", (4, 0, 0, 0)),
            (r".\p{L}[\p{L}\d]", (0, 3, 3, 0)),
            (r"\bé\B", (1, 2, 0, 0)),
            ("(?i)ab", (1, 2, 0, 0)),
            ("(?i:[a-z]{3})", (4, 3, 0, 78)),
            ("[a-z]", (0, 1, 0, 0)),
        ];
        for (pattern, (steps, classes, properties, folded)) in cases {
            let expected = PatternSize {
                steps,
                classes,
                properties,
                folded,
            };
            let size = PatternSize::of_index_pattern(pattern);
            assert_eq!(size, Some(expected), "{pattern}");
        }
        assert_eq!(PatternSize::of_index_pattern("("), None);
    }

    #[test]
    fn should_count_no_less_than_the_most_for_a_pattern_too_large_to_count() {
        let size = PatternSize::of_index_pattern("(?:(?:a{4000000000}){4000000000}){4000000000}");
        let units = FeeSmartContractSchemaUnits {
            step_byte: 1,
            compiled_as_bytes: 1,
            ..Default::default()
        };
        let size = size.expect("the pattern should parse");
        assert_eq!(size.units_to_match("", &units), u64::MAX);
        assert_eq!(size.units_to_compile(&units), u64::MAX);
    }
}
