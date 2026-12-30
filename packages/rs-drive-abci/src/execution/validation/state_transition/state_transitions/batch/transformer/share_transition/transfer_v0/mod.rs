use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::share_transition::refuse_share_transition;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::contract_moderation::FeeShareTransferToOurselfError;
use dpp::consensus::state::contract_moderation::{
    ContractFeeSharesLockedError, ContractFeeSharesNotDeclaredError,
    FeeShareHoldingInsufficientError, FeeSharesNotReleasedError,
};
use dpp::consensus::state::identity::RecipientIdentityDoesNotExistError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::prelude::{ConsensusValidationResult, Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::share_transfer_transition::ShareTransferTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// The reads of the fee shares generation 0 makes for an accepted transfer, each billed: the
/// signer's holding, the credits of the owner pot, what the shareholders were paid out, the
/// recipient's holding and the signer's offer of shares for sale. Check tx reserves an
/// allowance for each.
pub(super) const FEE_SHARES_READS: usize = 5;

/// Generation 0 of the transfer of fee shares: the signer of the batch hands `shares` of the
/// fee shares of `contract` to the recipient.
///
/// Read from the contract alone, in the mempool and in a block:
/// * the contract declares fee shares (`ContractFeeSharesNotDeclaredError`, 41126);
/// * the recipient is not the signer. The batch's pure-data rules refuse that without a fee
///   before any action is built; it is refused here too, so that no action ever writes one
///   holding twice.
///
/// Then, only with `validate_against_state`, in this order, each read billed:
/// * the block time has reached the contract's `lockedUntil`
///   (`ContractFeeSharesLockedError`, 41128), before anything is read;
/// * the signer holds at least `shares` shares (`FeeShareHoldingInsufficientError`, 41127):
///   its holding is read, and an identity without one holds none;
/// * no more than its free shares move (`FeeSharesNotReleasedError`, 41129): what it holds
///   less what the release rule of its original allocation still locks at the block time, which
///   is nothing for an identity the declaration allocates nothing to. Shares that changed hands
///   are free, and an original holder may move the shares it received on top of what its rule
///   has released;
/// * the recipient is an identity (`RecipientIdentityDoesNotExistError`), so a later claim of
///   its holding has a balance to pay.
///
/// Every refusal is paid for by bumping the signer's nonce for the contract and changes
/// nothing else.
///
/// An accepted transfer then reads the credits of the owner pot, what the shareholders were
/// paid out and the recipient's holding, and settles both holdings at the index before the
/// shares move (`ContractFeeShareHolding::transferred_at`): what the shares earned so far
/// stays with the signer as unclaimed credits. A recipient without a holding gets one settled
/// at the index. A signer left with no shares and nothing unclaimed is removed. No credits
/// move, and no action fee or token cost applies.
///
/// It also reads the signer's offer of shares for sale. An offer never covers more shares
/// than its seller holds, so one above the shares the transfer leaves the signer with is
/// lowered to them, and removed when none is left (`ContractFeeShareOffer::limited_to`).
/// Shares the signer receives later are then never for sale under an offer it made before.
///
/// The action carries the two holdings and the offer as they are left, which Drive writes as
/// given. So the state read here must be the one the action is applied to: a batch of several
/// items is executed item by item for that reason.
///
/// Without `validate_against_state` the action carries no holdings: it says what the transfer
/// costs and is never applied.
#[allow(clippy::too_many_arguments)]
pub(super) fn transform_share_transfer_transition_v0(
    drive: &Drive,
    block_info: &BlockInfo,
    validate_against_state: bool,
    contract: &DataContract,
    transition: &ShareTransition,
    transfer: &ShareTransferTransition,
    owner_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
    let contract_id = contract.id();
    let recipient_id = transfer.recipient_id();
    let shares = transfer.shares();
    let epoch = &block_info.epoch;
    let refuse = |error: ConsensusError| {
        Ok(refuse_share_transition(
            transition,
            owner_id,
            user_fee_increase,
            error,
        ))
    };

    let Some(fee_shares) = contract.config().fee_shares() else {
        return refuse(ContractFeeSharesNotDeclaredError::new(contract_id).into());
    };
    if recipient_id == owner_id {
        return refuse(FeeShareTransferToOurselfError::new(contract_id, owner_id).into());
    }

    if !validate_against_state {
        return Ok(ConsensusValidationResult::new_with_data(
            BatchedTransitionAction::ShareAction(ShareTransitionAction::TransferAction(
                ShareTransferTransitionAction::from_borrowed_transition_for_estimation(transfer),
            )),
        ));
    }

    if let Some(locked_until) = fee_shares
        .locked_until()
        .filter(|_| fee_shares.is_locked_at(block_info.time_ms))
    {
        return refuse(
            ContractFeeSharesLockedError::new(contract_id, locked_until, block_info.time_ms).into(),
        );
    }

    let (fee, holding) = drive.fetch_contract_fee_share_holding_with_fee(
        contract_id,
        owner_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    let held = holding.map(|holding| holding.shares).unwrap_or_default();
    let Some(holding) = holding.filter(|holding| holding.shares >= shares) else {
        return refuse(
            FeeShareHoldingInsufficientError::new(contract_id, owner_id, held, shares).into(),
        );
    };

    let locked = fee_shares.locked_shares_of(&owner_id, block_info.time_ms);
    if shares > held.saturating_sub(locked) {
        return refuse(
            FeeSharesNotReleasedError::new(contract_id, owner_id, held, locked, shares).into(),
        );
    }

    if !validate_identity_exists(
        drive,
        &recipient_id,
        execution_context,
        transaction,
        platform_version,
    )? {
        return refuse(RecipientIdentityDoesNotExistError::new(recipient_id).into());
    }

    let (fee, pot_credits) = drive.fetch_contract_fee_pot_credits_with_fee(
        contract_id,
        ContractFeePot::Owner,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

    let (fee, paid_out) = drive.fetch_contract_fee_shares_paid_out_with_fee(
        contract_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    // Written with the holdings, so a contract with a holding has it.
    let paid_out =
        paid_out.ok_or(Error::Execution(ExecutionError::CorruptedDriveResponse(
            format!(
                "contract {} has a fee share holding and no record of what its shareholders were paid out",
                contract_id
            ),
        )))?;

    let (fee, recipient_holding) = drive.fetch_contract_fee_share_holding_with_fee(
        contract_id,
        recipient_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

    // The checks above leave nothing the accounting can refuse: the signer holds the shares,
    // the holdings of a contract add up to its shares, and what a holding is owed is never
    // more than the pot holds. An error here is state that nothing writes, an internal error,
    // never a refusal of the transfer.
    let corrupted = |description: String| {
        Error::Execution(ExecutionError::CorruptedDriveResponse(format!(
            "the transfer of {} fee shares of contract {} from {} to {} cannot be accounted: {}",
            shares, contract_id, owner_id, recipient_id, description
        )))
    };
    let index = fee_shares_index(pot_credits, paid_out, fee_shares.total())
        .map_err(|error| corrupted(error.to_string()))?;
    let settlement = holding
        .transferred_at(shares, recipient_holding.as_ref(), index)
        .map_err(|error| corrupted(error.to_string()))?;

    let (fee, offer) = drive.fetch_contract_fee_share_offer_with_fee(
        contract_id,
        owner_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    // The signer holds at least `shares`: checked above.
    let shares_left = holding.shares.saturating_sub(shares);
    let sender_offer_change = offer.and_then(|offer| offer.limited_to(shares_left));

    Ok(ConsensusValidationResult::new_with_data(
        BatchedTransitionAction::ShareAction(ShareTransitionAction::TransferAction(
            ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
                transfer,
                settlement,
                sender_offer_change,
            ),
        )),
    ))
}
