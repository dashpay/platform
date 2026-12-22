use super::v0::{action_of, subject_of, Subject};
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::validate_contract_not_wiped::fetch_execution_state_of_contract;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use dpp::document::DocumentV0Getters;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::DocumentTransferTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::StateTransitionAction;

/// What check tx reserves, on top of the estimated fee of a batch, for the predicates a block
/// asks about its writes, as check tx runs no code: the reads that find each predicate, the
/// document it is shown and every computation unit it may use. It follows what the gate reads.
/// Nothing for a contract without code, and nothing before protocol version 17.
///
/// A gas sponsor pays for no refusal, and the code of a contract may be a reason for one. So for a
/// sponsored batch about a contract with code this also has the signer judged by whether they
/// could pay for it (`validate_state_unless_signer_covers_a_refusal`).
///
/// Mempool admission only: a block asks the predicates and bills what they used.
pub(in crate::execution) fn predicate_reservation(
    action: &StateTransitionAction,
    drive: &Drive,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reservation = CheckTxReservation::default();
    let batch_versions = &platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition;
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(reservation);
    };
    if batch_versions.contract_code_gate.is_none() {
        return Ok(reservation);
    }
    let price = platform_version.fee_version.smart_contract.unit_price;
    let mut state_reads =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
    for item in batch.transitions() {
        let Some(Subject {
            contract_id,
            document_action,
            token_issuer_id,
        }) = subject_of(item)?
        else {
            continue;
        };
        let mut state_of = |contract_id| {
            fetch_execution_state_of_contract(
                drive,
                contract_id,
                block_info,
                &mut state_reads,
                None,
                platform_version,
            )
        };
        let issuer_has_code = match token_issuer_id {
            Some(issuer_id) => state_of(issuer_id)?.is_some(),
            None => false,
        };
        let state = state_of(contract_id)?;
        if batch.gas_sponsor().is_some() && (issuer_has_code || state.is_some()) {
            reservation.unreserved_reads = Some(0);
        }
        let (Some(state), Some(document_action)) = (state, document_action) else {
            continue;
        };
        let (Some(active), Some(kind), false) = (
            state.v0().active_version,
            action_of(document_action),
            state.v0().wiped,
        ) else {
            continue;
        };
        if let DocumentTransitionAction::TransferAction(transfer) = document_action {
            if transfer.document().owner_id() == contract_id {
                // Read again, to find out that the contract can be the recipient.
                state_of(contract_id)?;
            }
        }
        let mut reads = vec![];
        let version = drive.fetch_executable_version(
            contract_id,
            active,
            None,
            &mut reads,
            platform_version,
        )?;
        reservation
            .bounds
            .push(ValidationOperation::PrecalculatedOperation(
                drive.calculate_fee(None, Some(reads), &block_info.epoch, platform_version)?,
            ));
        let Some(predicate) = version.as_ref().and_then(|version| {
            version
                .manifest()
                .predicate(document_action.base().document_type_name(), kind)
        }) else {
            continue;
        };
        let shown = match document_action {
            DocumentTransitionAction::CreateAction(_) => 0,
            _ => {
                platform_version
                    .fee_version
                    .document_reference
                    .lookup_query_credits_reserved
            }
        };
        reservation
            .bounds
            .push(ValidationOperation::PrecalculatedOperation(
                FeeResult::new_from_processing_fee(
                    predicate
                        .max_units
                        .saturating_mul(price)
                        .saturating_add(shown),
                ),
            ));
    }
    reservation.bounds.extend(state_reads.operations_consume());
    Ok(reservation)
}
