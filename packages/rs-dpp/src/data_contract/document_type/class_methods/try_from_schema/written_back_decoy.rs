//! A decoy for the schema a definition writes back to, for tests: what the stages that read the
//! definition are handed in place of the schema and `$defs` they do not read.
//!
//! What a test with a decoy shows is this much and no more: for the cases it runs, what a build
//! gives and the operations it records do not change when what `schema_not_read` hands over
//! changes. It observes results, not reads, so it cannot tell a read that leaves them as they
//! were, and it does not show that the build reads no schema at all. A
//! document type built from a definition is given the schema its definition writes back to
//! once its parse is done (`try_from_definition_through_generation_4`), and the checks across a
//! contract's types run on types that hold it: a check reading it there gives the same result
//! with any decoy. Those checks are held to the definitions by cases of their own
//! (`definition_reader_tests`).

use platform_value::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// A schema and `$defs` handed over in place of nothing.
pub(crate) type Decoy = (Value, Option<BTreeMap<String, Value>>);

std::thread_local! {
    static DECOY: RefCell<Option<Decoy>> = const { RefCell::new(None) };
}

/// Runs `build` with `decoy` handed to every stage of a build from a definition that is handed
/// no schema, in place of nothing.
pub(crate) fn with_decoy<R>(decoy: Decoy, build: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DECOY.with(|current| current.borrow_mut().take());
        }
    }
    DECOY.with(|current| *current.borrow_mut() = Some(decoy));
    let _reset = Reset;
    build()
}

/// The decoy a test set, if any.
pub(crate) fn current() -> Option<Decoy> {
    DECOY.with(|current| current.borrow().clone())
}
