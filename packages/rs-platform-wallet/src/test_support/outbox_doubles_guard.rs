//! Keeps hand-written proved reads out of the crate's tests.
//!
//! A test that scripts what the proved reads of a pending operation answer
//! takes [`ScriptedReads`]. A copy written beside the test has to be changed
//! with every change to [`OutcomeSource`], and each one names the same
//! answers its own way.
//!
//! The test below counts the implementations of the trait in each source file
//! outside `test_support`, as the persister guard does, and compares the
//! counts with [`ALLOWED`].
//!
//! [`ScriptedReads`]: crate::test_support::outbox::ScriptedReads
//! [`OutcomeSource`]: crate::outbox::resolve::OutcomeSource

use super::persister_doubles_guard::problems_with;

/// The trait whose implementations are counted.
const TRAIT_NAME: &str = "OutcomeSource";

/// The files that may implement the trait, how many times, and why
/// `ScriptedReads` does not serve there. Paths are relative to the crate.
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "src/outbox/resolve.rs",
        1,
        "the SDK itself, which production reads through",
    ),
    (
        "src/outbox/tests/resolve.rs",
        2,
        "one answers through closures, counts the reads and checks they ask for the stored \
         transition; one answers for each attempt of an operation by its hash and keeps the order \
         they were asked in",
    ),
    (
        "src/outbox/tests/resume.rs",
        1,
        "counts how many times the resume pass asked the network",
    ),
];

#[test]
fn should_script_proved_reads_only_in_the_allowed_files() {
    let problems = problems_with(TRAIT_NAME, ALLOWED);

    assert!(
        problems.is_empty(),
        "Proved reads were scripted by hand, or the list of allowed ones is out of date:\n  \
         {}\n\
         Use `ScriptedReads` in `src/test_support/outbox.rs`, adding a general answer there if \
         one is missing. Only when a test needs reads it cannot express, add the file and its \
         count to `ALLOWED` in `src/test_support/outbox_doubles_guard.rs`, with the reason.",
        problems.join("\n  ")
    );
}
