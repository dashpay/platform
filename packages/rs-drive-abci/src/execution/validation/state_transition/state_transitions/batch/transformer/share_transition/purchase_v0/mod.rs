use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::state_transitions::batch::transformer::share_transition::refuse_share_transition;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::contract_moderation::FeeSharePurchaseFromOurselfError;
use dpp::consensus::state::contract_moderation::{
    ContractFeeSharesLockedError, ContractFeeSharesNotDeclaredError,
    FeeShareHoldingInsufficientError, FeeShareOfferInsufficientError, FeeShareOfferNotFoundError,
    FeeSharePurchasePriceTooLowError, FeeSharesNotReleasedError,
};
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::prelude::{ConsensusValidationResult, Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::SharePurchaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// The reads of the fee shares generation 0 makes for an accepted purchase beyond the
/// seller's offer, each billed: the seller's holding, the credits of the owner pot, what the
/// shareholders were paid out and the buyer's holding. Check tx reads the offer itself and
/// reserves an allowance for each of these.
pub(super) const FEE_SHARES_READS_AFTER_THE_OFFER: usize = 4;

/// Generation 0 of the purchase of fee shares: the signer of the batch buys `shares` of the
/// fee shares of `contract` from the offer of the seller, for no more than the total it
/// agreed to.
///
/// Read from the contract alone, in the mempool and in a block:
/// * the contract declares fee shares (`ContractFeeSharesNotDeclaredError`, 41126);
/// * the seller is not the signer. The batch's pure-data rules refuse that without a fee
///   before any action is built; it is refused here too, so that no action ever writes one
///   holding twice.
///
/// Then the seller's offer is read, billed, in the mempool and in a block, as a token direct
/// purchase reads the token's price in both: an offer that was withdrawn, changed or bought up
/// while the purchase waited refuses it with the same code wherever it is judged.
/// * the seller has an offer (`FeeShareOfferNotFoundError`, 41130);
/// * it covers the shares (`FeeShareOfferInsufficientError`, 41131). Any part of an offer may
///   be bought;
/// * the shares cost no more at the seller's price than the signer agreed to
///   (`FeeSharePurchasePriceTooLowError`, 41132). The product is taken in 128 bits, and a
///   price that fits no amount of credits is above any amount agreed to.
///
/// Then, only with `validate_against_state`, in this order, each read billed:
/// * the block time has reached the contract's `lockedUntil`
///   (`ContractFeeSharesLockedError`, 41128): a sale is bound by it as a transfer is;
/// * the seller holds at least `shares` shares (`FeeShareHoldingInsufficientError`, 41127,
///   naming the seller): its holding is read. An offer never covers more shares than its
///   seller holds, so this refuses nothing the rules above let through; it is the rule the
///   write depends on, so it is checked where the write is decided;
/// * no more than the seller's free shares move (`FeeSharesNotReleasedError`, 41129, naming
///   the seller): what it holds less what the release rule of its original allocation still
///   locks at the block time. A transfer can leave a seller holding the shares it offers with
///   some of them locked.
///
/// Every refusal is paid for by bumping the signer's nonce for the contract and changes
/// nothing else. Whether the signer holds the price is judged where the price of a token
/// direct purchase is: fee validation refuses a signer whose balance does not cover what the
/// batch removes from it.
///
/// An accepted purchase then reads the credits of the owner pot, what the shareholders were
/// paid out and the buyer's holding, and settles both holdings at the index before the shares
/// move (`ContractFeeShareOffer::purchased_at`): what the shares earned so far stays with the
/// seller as unclaimed credits, and a buyer without a holding gets one settled at the index.
/// The price, the shares at the seller's price, goes from the buyer's balance to the seller's.
/// The offer shrinks by what was bought and is removed when nothing is left. No action fee
/// and no token cost applies.
///
/// The action carries the two holdings and the offer as they are left, which Drive writes as
/// given. So the state read here must be the one the action is applied to: a batch of several
/// items is executed item by item for that reason.
///
/// Without `validate_against_state` the action carries nothing to write and holds the signer
/// to the shares at the price of the offer just read, as a token direct purchase is held to
/// the token's price in the mempool: it says what the purchase costs and is never applied.
#[allow(clippy::too_many_arguments)]
pub(super) fn transform_share_purchase_transition_v0(
    drive: &Drive,
    block_info: &BlockInfo,
    validate_against_state: bool,
    contract: &DataContract,
    transition: &ShareTransition,
    purchase: &SharePurchaseTransition,
    owner_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
    let contract_id = contract.id();
    let seller_id = purchase.seller_id();
    let shares = purchase.shares();
    let total_agreed_price = purchase.total_agreed_price();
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
    if seller_id == owner_id {
        return refuse(FeeSharePurchaseFromOurselfError::new(contract_id, owner_id).into());
    }

    let (fee, offer) = drive.fetch_contract_fee_share_offer_with_fee(
        contract_id,
        seller_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    let Some(offer) = offer else {
        return refuse(FeeShareOfferNotFoundError::new(contract_id, seller_id).into());
    };
    if offer.shares < shares {
        return refuse(
            FeeShareOfferInsufficientError::new(contract_id, seller_id, offer.shares, shares)
                .into(),
        );
    }
    let Some(price) = offer
        .price_of(shares)
        .filter(|price| *price <= total_agreed_price)
    else {
        // What the shares cost, in 128 bits, named in credits as far as credits go.
        let required_price =
            Credits::try_from(u128::from(shares).saturating_mul(u128::from(offer.price_per_share)))
                .unwrap_or(Credits::MAX);
        return refuse(
            FeeSharePurchasePriceTooLowError::new(
                contract_id,
                seller_id,
                total_agreed_price,
                required_price,
            )
            .into(),
        );
    };

    if !validate_against_state {
        return Ok(ConsensusValidationResult::new_with_data(
            BatchedTransitionAction::ShareAction(ShareTransitionAction::PurchaseAction(
                SharePurchaseTransitionAction::from_borrowed_transition_for_estimation(
                    purchase, price,
                ),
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

    let (fee, seller_holding) = drive.fetch_contract_fee_share_holding_with_fee(
        contract_id,
        seller_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    let held = seller_holding
        .map(|holding| holding.shares)
        .unwrap_or_default();
    let Some(seller_holding) = seller_holding.filter(|holding| holding.shares >= shares) else {
        return refuse(
            FeeShareHoldingInsufficientError::new(contract_id, seller_id, held, shares).into(),
        );
    };

    let locked = fee_shares.locked_shares_of(&seller_id, block_info.time_ms);
    if shares > held.saturating_sub(locked) {
        return refuse(
            FeeSharesNotReleasedError::new(contract_id, seller_id, held, locked, shares).into(),
        );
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

    let (fee, buyer_holding) = drive.fetch_contract_fee_share_holding_with_fee(
        contract_id,
        owner_id,
        epoch,
        transaction,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

    // The checks above leave nothing the arithmetic can refuse: the offer covers the shares
    // and prices them, the seller holds them, the holdings of a contract add up to its shares,
    // and what a holding is owed is never more than the pot holds. An error here is state
    // that nothing writes, an internal error, never a refusal of the purchase.
    let corrupted = |description: String| {
        Error::Execution(ExecutionError::CorruptedDriveResponse(format!(
            "the purchase of {} fee shares of contract {} by {} from {} cannot be accounted: {}",
            shares, contract_id, owner_id, seller_id, description
        )))
    };
    let index = fee_shares_index(pot_credits, paid_out, fee_shares.total())
        .map_err(|error| corrupted(error.to_string()))?;
    let settlement = offer
        .purchased_at(shares, &seller_holding, buyer_holding.as_ref(), index)
        .map_err(|error| corrupted(error.to_string()))?;

    Ok(ConsensusValidationResult::new_with_data(
        BatchedTransitionAction::ShareAction(ShareTransitionAction::PurchaseAction(
            SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
                purchase, settlement,
            ),
        )),
    ))
}
