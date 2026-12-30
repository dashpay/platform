use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::state_transitions::batch::transformer::share_transition::refuse_share_transition;
use dpp::balances::credits::MAX_CREDITS;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::contract_moderation::{
    InvalidFeeShareAmountError, InvalidFeeSharePriceError,
};
use dpp::consensus::state::contract_moderation::{
    ContractFeeSharesLockedError, ContractFeeSharesNotDeclaredError,
    FeeShareHoldingInsufficientError, FeeShareOfferNotFoundError, FeeSharesNotReleasedError,
};
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::DataContract;
use dpp::prelude::{ConsensusValidationResult, Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
use dpp::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::ShareSetPriceTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// The reads of the fee shares generation 0 makes for an accepted `setPrice`, each billed:
/// the signer's holding for an offer, the signer's offer for a withdrawal. One either way.
/// Check tx reserves an allowance for it.
pub(super) const FEE_SHARES_READS: usize = 1;

/// Generation 0 of the `setPrice` of fee shares: the signer of the batch offers some of its
/// shares of the fee shares of `contract` for sale at a price in credits a share, in place of
/// the offer it has, or withdraws its offer.
///
/// Read from the contract and the transition alone, in the mempool and in a block:
/// * the contract declares fee shares (`ContractFeeSharesNotDeclaredError`, 41126);
/// * the offer is one that may be stored: at least one share, at least 1 credit a share, and
///   costing as a whole no more credits than there are. The batch's pure-data rules refuse
///   anything else without a fee before any action is built; it is refused here too, so that
///   no offer is ever stored that a purchase cannot price.
///
/// Then, only with `validate_against_state`, each read billed.
///
/// For an offer, in this order:
/// * the block time has reached the contract's `lockedUntil`
///   (`ContractFeeSharesLockedError`, 41128), before anything is read: a share that cannot
///   move cannot be offered;
/// * the signer holds at least the shares it offers (`FeeShareHoldingInsufficientError`,
///   41127): its holding is read, and an identity without one holds none;
/// * the offer is of no more than its free shares (`FeeSharesNotReleasedError`, 41129): what
///   it holds less what the release rule of its original allocation still locks at the block
///   time, as for a transfer.
///
/// The offer the signer has is not read: the new one replaces it, whatever it was.
///
/// For a withdrawal:
/// * the signer has an offer (`FeeShareOfferNotFoundError`, 41130): it is read. A withdrawal
///   is allowed at any time, also before `lockedUntil`: it moves nothing.
///
/// Every refusal is paid for by bumping the signer's nonce for the contract and changes
/// nothing else. No shares and no credits move, and no action fee or token cost applies. The
/// offered shares stay in the signer's holding and keep earning.
///
/// Without `validate_against_state` the action is not judged: it says what the transition
/// costs and is never applied.
#[allow(clippy::too_many_arguments)]
pub(super) fn transform_share_set_price_transition_v0(
    drive: &Drive,
    block_info: &BlockInfo,
    validate_against_state: bool,
    contract: &DataContract,
    transition: &ShareTransition,
    set_price: &ShareSetPriceTransition,
    owner_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
    let contract_id = contract.id();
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
    let offer = set_price.offer();
    if let Some(offer) = offer {
        if offer.shares == 0 {
            return refuse(
                InvalidFeeShareAmountError::new(
                    contract_id,
                    offer.shares,
                    platform_version.system_limits.max_contract_fee_shares,
                )
                .into(),
            );
        }
        if offer.price_per_share == 0 || offer.total_price().is_none() {
            return refuse(
                InvalidFeeSharePriceError::new(
                    contract_id,
                    offer.shares,
                    offer.price_per_share,
                    MAX_CREDITS,
                )
                .into(),
            );
        }
    }

    if !validate_against_state {
        return Ok(ConsensusValidationResult::new_with_data(
            BatchedTransitionAction::ShareAction(ShareTransitionAction::SetPriceAction(
                ShareSetPriceTransitionAction::from_borrowed_transition_for_estimation(set_price),
            )),
        ));
    }

    match offer {
        None => {
            let (fee, stored_offer) = drive.fetch_contract_fee_share_offer_with_fee(
                contract_id,
                owner_id,
                epoch,
                transaction,
                platform_version,
            )?;
            execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
            if stored_offer.is_none() {
                return refuse(FeeShareOfferNotFoundError::new(contract_id, owner_id).into());
            }
        }
        Some(offer) => {
            if let Some(locked_until) = fee_shares
                .locked_until()
                .filter(|_| fee_shares.is_locked_at(block_info.time_ms))
            {
                return refuse(
                    ContractFeeSharesLockedError::new(
                        contract_id,
                        locked_until,
                        block_info.time_ms,
                    )
                    .into(),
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
            if held < offer.shares {
                return refuse(
                    FeeShareHoldingInsufficientError::new(
                        contract_id,
                        owner_id,
                        held,
                        offer.shares,
                    )
                    .into(),
                );
            }

            let locked = fee_shares.locked_shares_of(&owner_id, block_info.time_ms);
            if offer.shares > held.saturating_sub(locked) {
                return refuse(
                    FeeSharesNotReleasedError::new(
                        contract_id,
                        owner_id,
                        held,
                        locked,
                        offer.shares,
                    )
                    .into(),
                );
            }
        }
    }

    Ok(ConsensusValidationResult::new_with_data(
        BatchedTransitionAction::ShareAction(ShareTransitionAction::SetPriceAction(
            ShareSetPriceTransitionAction::from_borrowed_transition_judged_against_state(set_price),
        )),
    ))
}
