#[cfg(feature = "validation")]
mod cost_to_build;
#[cfg(feature = "validation")]
pub mod document_pattern_match_fee;
mod equal_ignoring_time_based_fields;
mod held_definitions;
mod naming_integer_types;
mod registration_cost;
mod replace_document_schemas;
pub mod schema;
mod set_config_and_rebuild_document_types;
#[cfg(feature = "validation")]
mod units_to_check_document;
#[cfg(feature = "validation")]
pub mod validate_added_tokens;
#[cfg(feature = "validation")]
pub mod validate_compiled_size;
#[cfg(feature = "validation")]
pub mod validate_description;
#[cfg(feature = "validation")]
pub mod validate_distinct_index_properties;
#[cfg(feature = "validation")]
pub mod validate_document;
#[cfg(feature = "validation")]
pub mod validate_gained_requirements;
#[cfg(feature = "validation")]
pub mod validate_groups;
#[cfg(feature = "validation")]
pub mod validate_keywords;
#[cfg(feature = "validation")]
pub mod validate_no_transient_summed_property;
#[cfg(feature = "validation")]
pub mod validate_other_contracts_named;
#[cfg(feature = "validation")]
pub mod validate_schema_patterns;
#[cfg(feature = "validation")]
pub mod validate_update;
mod whole_at;
