pub mod fixtures;
pub mod json_document;
pub mod utils;

#[cfg(all(
    test,
    feature = "legacy-schema-validation",
    feature = "state-transitions",
    feature = "system_contracts",
    feature = "json-conversion"
))]
mod legacy_schema_history;
