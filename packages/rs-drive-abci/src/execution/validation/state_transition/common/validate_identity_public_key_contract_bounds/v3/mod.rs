use super::v1::validate_identity_public_keys_contract_bounds_v1;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::block::epoch::Epoch;
use dpp::consensus::basic::document::{DataContractNotPresentError, InvalidDocumentTypeError};
use dpp::consensus::state::contract_group::ContractGroupNotFoundError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identifier::Identifier;
use dpp::identity::Purpose;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

/// The v2 state checks and billing, with static verdicts owned by DPP.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_identity_public_keys_contract_bounds_v3(
    identity_id: Identifier,
    keys: &[IdentityPublicKeyInCreation],
    drive: &Drive,
    epoch: &Epoch,
    transaction: TransactionArg,
    context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let mut result = SimpleConsensusValidationResult::default();
    for key in keys {
        let Some(bounds) = key.contract_bounds() else {
            continue;
        };
        let purpose = key.purpose();
        let static_result = key.validate_contract_bounds(platform_version)?;
        // AUTH and group-bound keys are checked before any reads in v2. Other purposes
        // must first resolve the contract and document type, even if statically invalid.
        if (purpose == Purpose::AUTHENTICATION || bounds.contract_group_id().is_some())
            && !static_result.is_valid()
        {
            result.add_errors(static_result.errors);
            continue;
        }
        if let Some(group_id) = bounds.contract_group_id() {
            let (fee, info) = drive.fetch_contract_group_info_with_fee(
                *group_id,
                epoch,
                transaction,
                platform_version,
            )?;
            context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
            if info.is_none() {
                result.add_error(ContractGroupNotFoundError::new(*group_id));
            }
            continue;
        }
        if purpose != Purpose::AUTHENTICATION && static_result.is_valid() {
            result.add_errors(
                validate_identity_public_keys_contract_bounds_v1(
                    identity_id,
                    std::slice::from_ref(key),
                    drive,
                    epoch,
                    transaction,
                    context,
                    platform_version,
                )?
                .errors,
            );
            continue;
        }
        let Some(contract_id) = bounds.contract_id().copied() else {
            continue;
        };
        let outcome = drive.get_system_or_user_contract_with_fee(
            contract_id.to_buffer(),
            epoch,
            transaction,
            platform_version,
        )?;
        if let Some(fee) = outcome.fee() {
            context.add_operation(ValidationOperation::PrecalculatedOperation(fee.clone()));
        }
        let Some(contract) = outcome.contract() else {
            result.add_error(DataContractNotPresentError::new(contract_id));
            continue;
        };
        if let Some(name) = bounds.document_type() {
            if contract.document_type_optional_for_name(name).is_none() {
                result.add_error(InvalidDocumentTypeError::new(name.clone(), contract_id));
                continue;
            }
        }
        result.add_errors(static_result.errors);
    }
    Ok(result)
}
