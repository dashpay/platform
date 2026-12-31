//! How large a pattern is, counted from its syntax tree: what matching a text against it is
//! charged by.

use super::regex_syntax_parser;
use platform_version::version::fee::document_validation::FeeDocumentValidationVersion;
use regex_syntax::ast::{
    self, AssertionKind, Ast, ClassSetItem, Flag, Flags, GroupKind, RepetitionKind, RepetitionRange,
};
use std::convert::Infallible;

#[cfg(feature = "validation")]
mod units;

/// What a pattern is made of. A part under a repetition counts once for each time it may occur,
/// because the `regex` crate compiles that many copies and may have to go on from each of them at
/// every byte of a text. So matching a text takes no more time than in proportion to this,
/// whichever of its engines the crate picks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PatternSize {
    /// Characters, groups, repetitions, what is empty and conditions such as `^`.
    steps: u64,
    /// Classes, `.` and word boundaries, and every character where case is ignored.
    classes: u64,
    /// The properties of Unicode the pattern names. Each stands for hundreds of ranges.
    properties: u64,
    /// The characters in the ranges of classes where case is ignored. Each is looked up when
    /// the pattern is compiled, and none when a text is matched, so a match is not charged
    /// for them.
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

    /// The credits one byte of a text matched against the pattern is charged. A class that
    /// names a property of Unicode counts as another one: read from the end of a text, it can
    /// have to follow very many ways.
    fn credits_for_a_byte(&self, fees: &FeeDocumentValidationVersion) -> u64 {
        let classes = self.classes.saturating_add(self.properties);
        fees.pattern_match_credits_per_text_byte
            .saturating_add(
                self.steps
                    .saturating_mul(fees.pattern_match_credits_per_step_byte),
            )
            .saturating_add(classes.saturating_mul(fees.pattern_match_credits_per_class_byte))
    }

    /// The credits matching a text of `text_bytes` bytes against the pattern is charged: its
    /// bytes and the end of the text, each at the price of a byte.
    pub(crate) fn credits_to_match(
        &self,
        text_bytes: usize,
        fees: &FeeDocumentValidationVersion,
    ) -> u64 {
        (text_bytes as u64)
            .saturating_add(1)
            .saturating_mul(self.credits_for_a_byte(fees))
    }
}

#[derive(Default)]
struct Count {
    size: PatternSize,
    ignores_case: bool,
    /// Whether case was ignored where each group being read began, the innermost last: a
    /// flag set in a group holds to the end of it.
    outside: Vec<bool>,
    /// The size of what precedes each repetition being read, the innermost last.
    before: Vec<PatternSize>,
}

impl Count {
    fn read_flags(&mut self, flags: &Flags) {
        if let Some(ignores_case) = flags.flag_state(Flag::CaseInsensitive) {
            self.ignores_case = ignores_case;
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
                self.outside.push(self.ignores_case);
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
            Ast::Group(_) => {
                self.ignores_case = self.outside.pop().unwrap_or_default();
                self.step();
            }
            Ast::Literal(_) | Ast::Empty(_) | Ast::Flags(_) | Ast::Assertion(_) => self.step(),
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

    fn fees() -> FeeDocumentValidationVersion {
        FeeDocumentValidationVersion {
            pattern_match_credits_per_text_byte: 100,
            pattern_match_credits_per_step_byte: 4,
            pattern_match_credits_per_class_byte: 8,
            // Not a price of matching: nothing here reads it
            rule_list_credits_per_element: 0,
        }
    }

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
            // A flag holds to the end of its group, or until it is cleared
            ("(?i:a)b", (2, 1, 0, 0)),
            ("(?i)ab(?-i)cd", (4, 2, 0, 0)),
            ("(?i:a(?-i:b)c)d", (4, 2, 0, 0)),
            ("((?i)a)b", (3, 1, 0, 0)),
            ("(?i:a|b)[a-z]", (1, 3, 0, 0)),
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
    fn should_charge_a_text_by_its_bytes_and_the_parts_of_the_pattern() {
        // The two anchors and 61 repetitions are 63 steps, and there are 63 classes:
        // 100 + 63 * 4 + 63 * 8 credits a byte
        let size = PatternSize::of_index_pattern("^[a-zA-Z0-9][a-zA-Z0-9-]{0,61}[a-zA-Z0-9]$")
            .expect("expected the pattern to parse");
        assert_eq!(size.credits_to_match(0, &fees()), 856);
        assert_eq!(size.credits_to_match(63, &fees()), 64 * 856);

        // A property of Unicode counts as a class beside the class that names it
        let size = PatternSize::of_index_pattern(r"\p{L}").expect("expected the pattern to parse");
        assert_eq!(size.credits_to_match(0, &fees()), 100 + 2 * 8);
    }

    #[test]
    fn should_charge_no_less_than_the_most_for_a_pattern_too_large_to_count() {
        let size = PatternSize::of_index_pattern("(?:(?:a{4000000000}){4000000000}){4000000000}")
            .expect("expected the pattern to parse");
        assert_eq!(size.credits_to_match(0, &fees()), u64::MAX);
    }
}
