//! Successful checks of the same contract's definitions, local to a single build.

use super::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::definition::SchemaDefinitions;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::schema::DefinitionDepth;

/// The definition map stays fixed for the entire build. Its size is cached only once
/// it writes back successfully. The depth and grammar checks run later in the parse.
pub(in crate::data_contract) struct SharedValidation<'a> {
    pub(in crate::data_contract) identifiers_checked: bool,
    pub(in crate::data_contract) definitions: &'a SchemaDefinitions,
    pub(super) written_size: Option<u64>,
    #[cfg(feature = "validation")]
    pub(super) depth: DefinitionDepth<'a>,
    #[cfg(feature = "validation")]
    pub(super) grammar_checked: bool,
}

impl<'a> SharedValidation<'a> {
    pub(in crate::data_contract) fn new(definitions: &'a SchemaDefinitions) -> Self {
        Self {
            definitions,
            written_size: None,
            identifiers_checked: false,
            #[cfg(feature = "validation")]
            depth: DefinitionDepth::default(),
            #[cfg(feature = "validation")]
            grammar_checked: false,
        }
    }
}

/// The parse borrows the checks mutably only through validation. Readers of properties
/// and permissions keep the original, copyable source with all definitions available.
pub(super) struct TypedBuild<'a, 'b> {
    pub(super) source: TypedSource<'a>,
    pub(super) shared: Option<(&'b mut SharedValidation<'a>, u64)>,
}

#[cfg(test)]
pub(in crate::data_contract) mod testing {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static UNCACHED: Cell<bool> = const { Cell::new(false) };
        pub(crate) static WRITE_BACK: Cell<usize> = const { Cell::new(0) };
        pub(crate) static SIZES: Cell<usize> = const { Cell::new(0) };
        pub(crate) static READS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static GRAMMAR: Cell<usize> = const { Cell::new(0) };
        pub(crate) static IDENTIFIERS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static PATTERNS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn without_reuse<R>(build: impl FnOnce() -> R) -> R {
        let previous = UNCACHED.replace(true);
        let result = build();
        UNCACHED.set(previous);
        result
    }
}
