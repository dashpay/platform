//! The fee share items of a batch (`BatchedTransition::Share`): each is transformed into its
//! action, and judged against the state while the action is built, since the action carries
//! what the item writes.

mod purchase_v0;
mod set_price_v0;
mod transfer_v0;

#[cfg(test)]
mod tests;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::{RetrieveIdentityInfo, ValidationOperation};
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::DataContractNotPresentError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::{ConsensusValidationResult, Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::share_transition::{
    ShareTransition, ShareTransitionV0Methods,
};
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::SharePurchaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::ShareSetPriceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use purchase_v0::transform_share_purchase_transition_v0;
use set_price_v0::transform_share_set_price_transition_v0;
use transfer_v0::transform_share_transfer_transition_v0;

/// The refusal of a fee share item that is paid for: the error, and the bump of the signer's
/// nonce for the item's contract in place of the item's action.
pub(super) fn refuse_share_transition(
    transition: &ShareTransition,
    owner_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    error: ConsensusError,
) -> ConsensusValidationResult<BatchedTransitionAction> {
    ConsensusValidationResult::new_with_data_and_errors(
        BatchedTransitionAction::BumpIdentityDataContractNonce(
            BumpIdentityDataContractNonceAction::from_borrowed_share_base_transition(
                transition.base(),
                owner_id,
                user_fee_increase,
            ),
        ),
        vec![error],
    )
}

/// Transforms the fee share items a batch signed by `owner_id` carries for one contract into
/// their actions, in the batch's order.
///
/// The contract is read first, billed. Every refusal from there on is paid for by bumping the
/// signer's nonce for the contract, a contract that does not exist included: the signer is
/// authenticated and the lookup happened.
///
/// With `validate_against_state` (a block), each item is judged against the state and its
/// action carries what it writes. Without (the mempool), no state beyond the contract is read,
/// but for the offer a purchase buys from, and the action only says what the item costs;
/// `share_transition_reservation` reserves what the block's other reads are billed.
///
/// One Drive batch may write a holding or an offer only once, and an action writes them as it
/// read and settled them, so the items of one contract judged against one state cannot share a
/// Drive batch: a second one would not see what the first leaves. A batch of several items is
/// executed item by item, each against the state the ones before it left (`process_batch`),
/// and every other batch holds one item, so no batch a version's tables admit brings two here
/// to be applied together; one that does is an error of the build, not of the batch.
///
/// # Parameters
/// * `platform`: The drive and the state.
/// * `data_contract_id`: The contract the items name.
/// * `block_info`: The block the batch executes in, whose time the lock and release rules read.
/// * `validate_against_state`: Whether the items are judged against the state.
/// * `owner_id`: The identity that signs the batch.
/// * `share_transitions`: The items, in the batch's order.
/// * `user_fee_increase`: The batch's fee increase, which a nonce bump carries.
/// * `execution_context`: Takes the reads, billed.
/// * `transaction`: The block's transaction.
/// * `platform_version`: Selects the generations.
///
/// # Returns
/// * `Ok(ConsensusValidationResult)`: an action for each item, the item's own or a nonce bump
///   with the error it was refused with.
/// * `Err(Error)` for an unknown generation, corrupted state, or two items of one contract to
///   be applied in one Drive batch.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition::state_transitions::batch) fn transform_share_transitions_within_contract(
    platform: &PlatformStateRef,
    data_contract_id: &Identifier,
    block_info: &BlockInfo,
    validate_against_state: bool,
    owner_id: Identifier,
    share_transitions: &[&ShareTransition],
    user_fee_increase: UserFeeIncrease,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error> {
    if validate_against_state && share_transitions.len() > 1 {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "the fee share items of one contract cannot be judged against one state to be \
             applied as one Drive batch",
        )));
    }

    let (contract_fetch_fee, contract_fetch_info) =
        platform.drive.get_contract_with_fetch_info_and_fee(
            data_contract_id.to_buffer(),
            Some(&block_info.epoch),
            false,
            transaction,
            platform_version,
        )?;
    // Billed from the fee this call returns, whether the contract was read from disk, was in
    // the cache or does not exist: the fee a cached entry carries differs from node to node.
    let contract_fetch_fee =
        contract_fetch_fee.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "fee must exist for the contract fetch of a fee share transition",
        )))?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
        contract_fetch_fee,
    ));

    let results = share_transitions
        .iter()
        .map(|transition| match &contract_fetch_info {
            None => Ok(refuse_share_transition(
                transition,
                owner_id,
                user_fee_increase,
                DataContractNotPresentError::new(*data_contract_id).into(),
            )),
            Some(contract_fetch_info) => transform_share_transition(
                platform.drive,
                block_info,
                validate_against_state,
                &contract_fetch_info.contract,
                transition,
                owner_id,
                user_fee_increase,
                execution_context,
                transaction,
                platform_version,
            ),
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(ConsensusValidationResult::merge_many(
        results,
        platform_version,
    )?)
}

/// Transforms one fee share item into its action, by its kind and the generation the platform
/// version selects for it.
#[allow(clippy::too_many_arguments)]
fn transform_share_transition(
    drive: &Drive,
    block_info: &BlockInfo,
    validate_against_state: bool,
    contract: &DataContract,
    transition: &ShareTransition,
    owner_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
    match transition {
        ShareTransition::Transfer(transfer) => match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .share_transfer_transition_state_validation
        {
            Some(0) => transform_share_transfer_transition_v0(
                drive,
                block_info,
                validate_against_state,
                contract,
                transition,
                transfer,
                owner_id,
                user_fee_increase,
                execution_context,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "transform_share_transition (transfer)".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "transform_share_transition (transfer)".to_string(),
                known_versions: vec![0],
            })),
        },
        ShareTransition::SetPrice(set_price) => match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .share_set_price_transition_state_validation
        {
            Some(0) => transform_share_set_price_transition_v0(
                drive,
                block_info,
                validate_against_state,
                contract,
                transition,
                set_price,
                owner_id,
                user_fee_increase,
                execution_context,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "transform_share_transition (set price)".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "transform_share_transition (set price)".to_string(),
                known_versions: vec![0],
            })),
        },
        ShareTransition::Purchase(purchase) => match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .share_purchase_transition_state_validation
        {
            Some(0) => transform_share_purchase_transition_v0(
                drive,
                block_info,
                validate_against_state,
                contract,
                transition,
                purchase,
                owner_id,
                user_fee_increase,
                execution_context,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "transform_share_transition (purchase)".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "transform_share_transition (purchase)".to_string(),
                known_versions: vec![0],
            })),
        },
    }
}

/// The generation of the state rules of a fee share item, which makes its reads: where none is
/// selected the kind does not exist, and one this build does not know is an error rather than a
/// reservation of other reads.
fn state_rules_generation(generation: Option<u16>, method: &'static str) -> Result<(), Error> {
    match generation {
        Some(0) => Ok(()),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: method.to_string(),
            known_versions: vec![0],
            received: version,
        })),
        None => Err(Error::Execution(ExecutionError::VersionNotActive {
            method: method.to_string(),
            known_versions: vec![0],
        })),
    }
}

/// What check tx reserves, on top of the estimated fee of a batch whose state it does not
/// validate, for the fee share items in it: what a block bills for the reads their state rules
/// make while the action is built.
///
/// For each transfer the action of which was built without reading the state:
/// * billed, the read of whether the recipient is an identity, which every accepted transfer
///   pays (`validate_identity_exists`);
/// * as bounds, one `lookup_query_credits_reserved` for each of the five reads of the fee
///   shares, whose cost follows from the state: the signer's holding, the credits of the owner
///   pot, what the shareholders were paid out, the recipient's holding and the signer's offer.
///
/// For each `setPrice` that was not judged against the state, as a bound, one allowance for
/// its one read: the signer's holding for an offer, its offer for a withdrawal.
///
/// For each purchase built without reading the holdings, as bounds, one allowance for each of
/// the four reads beyond the seller's offer, which check tx has read and billed itself: the
/// seller's holding, the credits of the owner pot, what the shareholders were paid out and the
/// buyer's holding.
///
/// Every other action reserves nothing, and so does an item whose state was read: its reads
/// are billed already. Each kind follows the generation of its state rules.
///
/// # Parameters
/// * `action`: The action check tx built.
/// * `platform_version`: Selects the generation of the state rules and the allowance.
///
/// # Returns
/// * `Ok(CheckTxReservation)`: the operations to reserve.
/// * `Err(Error)` when a generation is unknown.
pub(in crate::execution::validation::state_transition) fn share_transition_reservation(
    action: &StateTransitionAction,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reserved = CheckTxReservation::default();
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(reserved);
    };
    let generations = &platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition;
    let allowance = platform_version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let reserve_reads = |reserved: &mut CheckTxReservation, reads: usize| {
        reserved.bounds.extend((0..reads).map(|_| {
            ValidationOperation::PrecalculatedOperation(FeeResult::new_from_processing_fee(
                allowance,
            ))
        }));
    };
    for transition in batch.transitions() {
        let BatchedTransitionAction::ShareAction(share) = transition else {
            continue;
        };
        match share {
            ShareTransitionAction::TransferAction(transfer) => {
                // Built with the state read, it carries the holdings it leaves and its reads
                // are billed already
                if transfer.settlement().is_some() {
                    continue;
                }
                state_rules_generation(
                    generations.share_transfer_transition_state_validation,
                    "share_transition_reservation (transfer)",
                )?;
                reserved.billed.push(ValidationOperation::RetrieveIdentity(
                    RetrieveIdentityInfo::only_revision(),
                ));
                reserve_reads(&mut reserved, transfer_v0::FEE_SHARES_READS);
            }
            ShareTransitionAction::SetPriceAction(set_price) => {
                if set_price.judged_against_state() {
                    continue;
                }
                state_rules_generation(
                    generations.share_set_price_transition_state_validation,
                    "share_transition_reservation (set price)",
                )?;
                reserve_reads(&mut reserved, set_price_v0::FEE_SHARES_READS);
            }
            ShareTransitionAction::PurchaseAction(purchase) => {
                if purchase.settlement().is_some() {
                    continue;
                }
                state_rules_generation(
                    generations.share_purchase_transition_state_validation,
                    "share_transition_reservation (purchase)",
                )?;
                reserve_reads(&mut reserved, purchase_v0::FEE_SHARES_READS_AFTER_THE_OFFER);
            }
        }
    }
    Ok(reserved)
}
