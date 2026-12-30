/// The schema depth check `check_tx` runs before parsing a contract.
pub(in crate::execution) mod check_tx_schema_depth;

/// The pattern bound `check_tx` holds a contract to before estimating its fee or parsing it.
pub(in crate::execution) mod check_tx_schema_patterns;

/// What `check_tx` reserves for the reads a block bills to judge a contract's fee shares.
pub(in crate::execution::validation::state_transition) mod fee_shares_reservation;

/// Validation of the reference declarations a contract's document types carry.
pub mod data_contract_reference_validation;

/// The contract as the authority over its own tokens.
pub(in crate::execution) mod is_contract_itself;

/// The refusal of a document type's token cost in another contract's non-transferable token.
pub(in crate::execution) mod non_transferable_token_cost;

/// Runs a contract breaking a structural rule of the document type parser through `check_tx`
/// and block processing, for the create and update suites.
#[cfg(test)]
pub(in crate::execution) mod contract_structure_test_harness;

/// The length a contract's description may have at create and at update, on both sides of
/// protocol version 16, through `check_tx` and block processing.
#[cfg(test)]
mod description_measure_tests;

/// A contract's fee shares declaration at contract create and update, through `check_tx` and
/// block processing.
#[cfg(test)]
mod fee_shares_tests;

/// Contract transitions carrying typed definitions (protocol version 16) through `check_tx` and
/// block processing.
#[cfg(test)]
pub(super) mod typed_definition_tests;
