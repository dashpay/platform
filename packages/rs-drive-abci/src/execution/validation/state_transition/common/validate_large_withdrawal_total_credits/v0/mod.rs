use crate::error::Error;
use dpp::consensus::state::withdrawal::large_withdrawal_total_credits_too_low_error::LargeWithdrawalTotalCreditsTooLowError;
use dpp::document::DocumentV0Getters;
use dpp::fee::Credits;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::prelude::ConsensusValidationResult;
use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
use dpp::version::PlatformVersion;
use dpp::withdrawal::large_withdrawal_requirement;
use drive::drive::balances::TOTAL_SYSTEM_CREDITS_STORAGE_KEY;
use drive::drive::system::misc_path;
use drive::drive::Drive;
use drive::error::drive::DriveError;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;
use drive::util::grove_operations::DirectQueryType;

pub(super) fn validate_large_withdrawal_total_credits_v0(
    action_result: ConsensusValidationResult<StateTransitionAction>,
    drive: &Drive,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    if !action_result.is_valid() {
        return Ok(action_result);
    }

    let withdrawal_document = match action_result.data.as_ref() {
        Some(StateTransitionAction::IdentityCreditWithdrawalAction(action)) => {
            action.prepared_withdrawal_document()
        }
        Some(StateTransitionAction::AddressCreditWithdrawal(action)) => {
            action.prepared_withdrawal_document()
        }
        Some(StateTransitionAction::ShieldedWithdrawalAction(action)) => {
            action.prepared_withdrawal_document()
        }
        _ => return Ok(action_result),
    };

    // What the withdrawal reserves for Core, its Core fee included: the amount the
    // Core-anchored limit counts when the withdrawal is pooled.
    let amount: Credits = withdrawal_document
        .properties()
        .get_integer(withdrawal::properties::AMOUNT)?;

    let Some(requirement) = large_withdrawal_requirement(amount, platform_version)? else {
        return Ok(action_result);
    };

    // Platform's total credits before this withdrawal. They drop when a withdrawal is
    // accepted, so the withdrawals accepted before this one are already out of them, the
    // ones earlier in the same block included.
    let total_credits = drive
        .grove_get_raw_value_u64_from_encoded_var_vec(
            (&misc_path()).into(),
            TOTAL_SYSTEM_CREDITS_STORAGE_KEY,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .ok_or(Error::Drive(drive::error::Error::Drive(
            DriveError::CriticalCorruptedState("Credits not found in Platform"),
        )))?;

    if total_credits >= requirement.min_total_credits {
        return Ok(action_result);
    }

    Ok(ConsensusValidationResult::new_with_error(
        LargeWithdrawalTotalCreditsTooLowError::new(
            amount,
            requirement.largest_unconditional_amount,
            total_credits,
            requirement.min_total_credits,
        )
        .into(),
    ))
}
