//! The schema depth check `check_tx` runs before the non-validating parse of a contract.

use crate::execution::validation::state_transition::ValidationMode;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// In `check_tx` and `recheck_tx`, runs the schema depth check over every document type of
/// `contract`, returning its first consensus error as the parse would. The non-validating parse
/// skips the check, and a `$defs` graph reaching one definition along many paths expands
/// exponentially there.
///
/// Mempool only: block execution runs the same check first under full validation, so this
/// refuses nothing a block accepts. Generation 0 of the check is itself exponential on such a
/// graph, so it runs from generation 1 only.
///
/// What is checked, for a contract of schemas and for one carried as typed definitions (format
/// version 3, protocol version 16), is DPP's to say
/// ([`DataContractInSerializationFormat::first_schema_depth_error_for_mempool`]): this decides
/// only when the check runs.
pub(in crate::execution) fn validate_document_schemas_depth_for_check_tx(
    contract: &DataContractInSerializationFormat,
    validation_mode: ValidationMode,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if !matches!(
        validation_mode,
        ValidationMode::CheckTx | ValidationMode::RecheckTx
    ) {
        return Ok(());
    }
    let depth_check_version = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_max_depth;
    if depth_check_version < 1 {
        return Ok(());
    }

    match contract.first_schema_depth_error_for_mempool(platform_version)? {
        Some(error) => Err(ProtocolError::ConsensusError(Box::new(error))),
        None => Ok(()),
    }
}
