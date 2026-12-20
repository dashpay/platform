use super::document::sized_document_skipping;
use super::{
    document_create_cost, document_type_create_cost, ContractCharge, CostAssumptions,
    DocumentCreateCost, FieldChoice, Scenarios,
};
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::action_fees::agreement::{
    AgreedFeeMultiplier, DocumentActionFeeAgreement,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::archive_fee::archive_fee;
use dpp::fee::Credits;
use dpp::platform_value::Value;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentCreateTransition,
};
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::util::witness_signature::identity_entry_len;
use dpp::version::PlatformVersion;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// A document create estimate with its signed legacy batch's archive fee.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentCreateCostWithArchive {
    /// Storage, processing and contract charges for the document.
    pub cost: DocumentCreateCost,
    /// The estimated archive fee. Zero when disabled and absent when enabled
    /// for a key type with no supported identity signature.
    pub archive_credits: Option<Credits>,
}

impl DocumentCreateCostWithArchive {
    /// Storage, processing, action fees and any estimated archive fee.
    pub fn total_credits(&self) -> Scenarios {
        self.cost.total_credits_with_archive(self.archive_credits)
    }

    /// The estimate as a plain value, including the archive fee and both totals.
    pub fn to_value(&self) -> Value {
        self.cost.to_value_with_archive(self.archive_credits)
    }
}

/// Price one document create from field sizes, including the archive fee
/// for a signed legacy batch when enabled. Transient values occupy wire bytes.
pub fn document_type_create_cost_with_archive(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    choices: &BTreeMap<String, FieldChoice>,
    assumptions: &CostAssumptions,
    platform_version: &PlatformVersion,
) -> Result<DocumentCreateCostWithArchive, Error> {
    if platform_version.dpp.methods.archive_fee.is_none() {
        let cost = document_type_create_cost(
            contract,
            document_type,
            choices,
            assumptions,
            platform_version,
        )?;
        return Ok(DocumentCreateCostWithArchive {
            cost,
            archive_credits: Some(0),
        });
    }

    let (document, fields) = sized_document_skipping(
        contract,
        document_type,
        choices,
        &BTreeSet::new(),
        platform_version,
    )?;
    let transient_fields = document_type.transient_fields();
    let stored = if transient_fields.is_empty() {
        Cow::Borrowed(&document)
    } else {
        let mut stored = document.clone();
        stored
            .properties_mut()
            .retain(|name, _| !transient_fields.contains(name));
        Cow::Owned(stored)
    };
    let mut cost = document_create_cost(
        contract,
        document_type,
        &stored,
        assumptions,
        platform_version,
    )?;
    cost.fields = fields;
    let archive_credits = document_create_archive_credits(
        document_type,
        &document,
        assumptions,
        &cost.contract_charges,
        platform_version,
    )?;
    Ok(DocumentCreateCostWithArchive {
        cost,
        archive_credits,
    })
}

fn document_create_archive_credits(
    document_type: DocumentTypeRef,
    document: &Document,
    assumptions: &CostAssumptions,
    contract_charges: &[ContractCharge],
    platform_version: &PlatformVersion,
) -> Result<Option<Credits>, Error> {
    // Keep the other cost estimates available for key types with no identity signature.
    if identity_entry_len(assumptions.signature_key_type).is_none() {
        return Ok(None);
    }
    let batch_version = platform_version
        .dpp
        .state_transition_serialization_versions
        .batch_state_transition
        .default_current_version;
    if batch_version != 1 {
        return Err(Error::Drive(DriveError::UnknownVersionMismatch {
            method: "document_create_archive_credits (batch)".to_string(),
            known_versions: vec![1],
            received: batch_version,
        }));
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
