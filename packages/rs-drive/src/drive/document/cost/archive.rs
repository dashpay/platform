use super::{ContractCharge, CostAssumptions};
use crate::error::Error;
use dpp::data_contract::document_type::action_fees::agreement::{
    AgreedFeeMultiplier, DocumentActionFeeAgreement,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::archive_fee::archive_fee;
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentCreateTransition,
};
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::util::witness_signature::identity_entry_len;
use dpp::version::PlatformVersion;

pub(super) fn document_create_archive_credits(
    document_type: DocumentTypeRef,
    document: &Document,
    assumptions: &CostAssumptions,
    contract_charges: &[ContractCharge],
    platform_version: &PlatformVersion,
) -> Result<Option<Credits>, Error> {
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(Some(0));
    }
    // Keep the other cost estimates available for key types with no identity signature.
    if identity_entry_len(assumptions.signature_key_type).is_none() {
        return Ok(None);
    }

    let mut options = StateTransitionCreationOptions::default();
    let mut token_payment_info = None;
    for charge in contract_charges {
        match charge {
            ContractCharge::ActionFee {
                pricing, declared, ..
            } => {
                options.action_fee_agreement = Some(DocumentActionFeeAgreement::for_declared_fee(
                    *pricing,
                    *declared,
                    AgreedFeeMultiplier {
                        known_permille: assumptions.fee_multiplier_permille,
                        increase_tolerance_percent: 0,
                    },
                ));
            }
            ContractCharge::TokenCost(cost) if !cost.optional => {
                token_payment_info = Some(
                    TokenPaymentInfoV0 {
                        payment_token_contract_id: cost.contract_id,
                        token_contract_position: cost.token_contract_position,
                        minimum_token_cost: None,
                        maximum_token_cost: None,
                        gas_fees_paid_by: cost.gas_fees_paid_by,
                    }
                    .into(),
                );
            }
            ContractCharge::ContestFund { credits, .. } => options.contest_fund = Some(*credits),
            ContractCharge::TokenCost(_) => {}
        }
    }

    // The estimate has no live identity state. Use the first contract nonce and signing key ID.
    let create = DocumentCreateTransition::from_document(
        document.clone(),
        document_type,
        [0; 32],
        token_payment_info,
        1,
        platform_version,
        None,
        None,
    )?;
    let create = options.apply_contest_fund(options.apply_action_fee_agreement(create)?);
    let batch = BatchTransition::V1(BatchTransitionV1 {
        owner_id: document.owner_id(),
        transitions: vec![BatchedTransition::Document(create)],
        user_fee_increase: assumptions.user_fee_increase,
        signature_public_key_id: 0,
        signature: Default::default(),
    });
    let bytes = batch.legacy_archive_bytes(assumptions.signature_key_type)?;
    Ok(Some(archive_fee(bytes, platform_version)?))
}
