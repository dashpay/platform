// The aggregator helpers `ConsensusValidationResult::flatten` /
// `merge_many` are versioned via `dpp.validation.validation_result` on
// `PlatformVersion`. v0 (PROTOCOL_VERSION_11 and below) preserves the
// legacy `Some(empty_vec)`-on-no-data behavior for chain reproducibility;
// v1 (PROTOCOL_VERSION_12+) returns `data: None` in that case so an
// all-failed batch flows down the unpaid path. See issue #2867.
//
// Note on the `_v0` suffix retained on the transformer functions in this
// file (`try_into_action_v0`, `transform_document_transition_v0`, etc.):
// these are version-1 in their behavior but keep the `_v0` suffix on
// purpose. Bumping the suffix would force duplicating the entire ~1100
// line transformer body into a `v1/mod.rs` archive (the v0 file would
// have to stay verbatim to keep v11 chain replay reproducible) — the
// kind of copy-paste this PR was specifically refactored to avoid.
// Instead, protocol-version-dependent behavior is gated at a finer
// granularity by the version fields it consumes:
//   * `dpp.validation.validation_result.flatten`
//   * `dpp.validation.validation_result.merge_many`
//   * `drive_abci...batch_state_transition.failed_per_transition_action`
//   * `drive_abci...batch_state_transition.contract_moderation_gate`
// A future protocol bump that needs different aggregator or
// failure-action semantics should add another value to one of those
// fields rather than rename this file.

pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) mod contract_moderation_gate;
pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) mod moderator_fields;
pub(crate) mod property_constraint_aggregates;
pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) mod retraction;

use contract_moderation_gate::{BatchTransitionContractModerationGate, ContractModerationRefusal};
use moderator_fields::judge_moderator_field_write;
use property_constraint_aggregates::attach_property_constraint_reads;
use retraction::judge_barred_replace;
use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::platform_types::platform::PlatformStateRef;
use dpp::consensus::basic::document::{
    DataContractNotPresentError, DocumentTypePrivateError, InvalidDocumentTypeError,
};
use dpp::consensus::basic::value_error::ValueError;
use dpp::consensus::basic::BasicError;
use dpp::ProtocolError;

use dpp::consensus::state::contract_moderation::ContractModerationCounterpartyRole;
use dpp::consensus::state::document::document_not_found_error::DocumentNotFoundError;
use dpp::consensus::state::document::document_owner_id_mismatch_error::DocumentOwnerIdMismatchError;

use dpp::consensus::state::document::invalid_document_revision_error::InvalidDocumentRevisionError;
use dpp::consensus::state::state_error::StateError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;

use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::document::document_incorrect_purchase_price_error::DocumentIncorrectPurchasePriceError;
use dpp::consensus::state::document::document_not_for_sale_error::DocumentNotForSaleError;
use dpp::document::property_names::PRICE;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::shielded::compute_shielded_verification_fee;
use dpp::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::prelude::{Revision, UserFeeIncrease};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::{consensus::ConsensusError, prelude::Identifier, validation::ConsensusValidationResult};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::v0::v0_methods::DocumentPurchaseTransitionV0Methods;
use dpp::state_transition::{StateTransitionHasUserFeeIncrease, StateTransitionOwned};
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::DocumentDeleteTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::DocumentEraseTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_index_only_delete_transition_action::DocumentIndexOnlyDeleteTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::batch::v0::BatchTransitionActionV0;

use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::{
    fetch_document_with_id_and_storage_flags,
    fetch_documents_for_transitions_knowing_contract_and_document_type,
};
use crate::execution::validation::state_transition::state_transitions::batch::transformer::share_transition::transform_share_transitions_within_contract;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v1::BatchTransitionDocumentTransformerV1;
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::v0_methods::DocumentTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{DocumentTransition, DocumentTransitionV0Methods};
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::v0::v0_methods::DocumentUpdatePriceTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::share_transition::{ShareTransition, ShareTransitionV0Methods};
use dpp::state_transition::batch_transition::batched_transition::token_transition::{TokenTransition, TokenTransitionV0Methods};
use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::DocumentPurchaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::DocumentTransferTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::DocumentUpdatePriceTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_burn_transition_action::TokenBurnTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::TokenConfigUpdateTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_destroy_frozen_funds_transition_action::TokenDestroyFrozenFundsTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_emergency_action_transition_action::TokenEmergencyActionTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_freeze_transition_action::TokenFreezeTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_mint_transition_action::TokenMintTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_claim_transition_action::TokenClaimTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_direct_purchase_transition_action::TokenDirectPurchaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_shield_transition_action::TokenShieldTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_shielded_transfer_transition_action::TokenShieldedTransferTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_unshield_transition_action::TokenUnshieldTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_mint_to_pool_transition_action::TokenMintToPoolTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_burn_from_pool_transition_action::TokenBurnFromPoolTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_claim_to_pool_transition_action::TokenClaimToPoolTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_direct_purchase_to_pool_transition_action::TokenDirectPurchaseToPoolTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_set_price_for_direct_purchase_transition_action::TokenSetPriceForDirectPurchaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_transfer_transition_action::TokenTransferTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_unfreeze_transition_action::TokenUnfreezeTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::TokenTransitionAction;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0};
use crate::platform_types::platform_state::PlatformStateV0Methods;

fn charge_bundle(
    action_count: usize,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
        processing_fee: compute_shielded_verification_fee(action_count, platform_version)?,
        ..Default::default()
    }));
    Ok(())
}

// Only TokenPaymentInfo::V1 carries a shielded payment. Versions that do not
// allow it reject it at the batch admission gate before reaching the transformer.
fn charge_document_payment(
    transition: &DocumentTransition,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    if let Some(payment) = transition
        .base()
        .token_payment_info_ref()
        .as_ref()
        .and_then(|info| info.shielded_payment())
    {
        charge_bundle(payment.actions.len(), execution_context, platform_version)?;
    }
    Ok(())
}

pub(in crate::execution::validation::state_transition::state_transitions::batch) trait BatchTransitionTransformerV0
{
    fn try_into_action_v0(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        form: TransitionForm,
        full_validation: bool,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> Result<ConsensusValidationResult<BatchTransitionAction>, Error>;
}

pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) trait BatchTransitionInternalTransformerV0
{
    #[allow(clippy::too_many_arguments)]
    fn transform_document_transitions_within_contract_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        block_info: &BlockInfo,
        full_validation: bool,
        data_contract_id: &Identifier,
        owner_id: Identifier,
        document_transitions: &BTreeMap<&String, Vec<&DocumentTransition>>,
        user_fee_increase: UserFeeIncrease,
        lapsed_suspensions: &mut BTreeSet<Identifier>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error>;
    #[allow(clippy::too_many_arguments)]
    fn transform_document_transitions_within_document_type_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        block_info: &BlockInfo,
        full_validation: bool,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        document_type_name: &str,
        owner_id: Identifier,
        document_transitions: &[&DocumentTransition],
        user_fee_increase: UserFeeIncrease,
        retraction_bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error>;
    #[allow(clippy::too_many_arguments)]
    fn transform_token_transitions_within_contract_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        data_contract_id: &Identifier,
        block_info: &BlockInfo,
        validate_against_state: bool,
        owner_id: Identifier,
        token_transitions: &[&TokenTransition],
        user_fee_increase: UserFeeIncrease,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error>;
    #[allow(clippy::too_many_arguments)]
    /// Transfer token transition
    fn transform_token_transition_v0(
        drive: &Drive,
        transaction: TransactionArg,
        block_info: &BlockInfo,
        validate_against_state: bool,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &TokenTransition,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
    /// The data contract can be of multiple difference versions
    #[allow(clippy::too_many_arguments)]
    fn transform_document_transition_v0(
        drive: &Drive,
        transaction: TransactionArg,
        full_validation: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        retraction_bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
    /// Refuse a value nested deeper than the system allows before building the action.
    fn document_transition_preamble_v0(
        transition: &DocumentTransition,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusValidationResult<BatchedTransitionAction>>, Error>;
    fn find_replaced_document_v0<'a>(
        document_transition: &'a DocumentTransition,
        fetched_documents: &'a [Document],
    ) -> ConsensusValidationResult<&'a Document>;
    fn check_ownership_of_old_replaced_document_v0(
        document_id: Identifier,
        fetched_document: &Document,
        owner_id: &Identifier,
    ) -> SimpleConsensusValidationResult;
    fn check_revision_is_bumped_by_one_during_replace_v0(
        transition_revision: Revision,
        document_id: Identifier,
        original_document: &Document,
    ) -> SimpleConsensusValidationResult;
    fn failed_per_transition_action(
        base_transition: &dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition,
        owner_id: Identifier,
        errors: Vec<ConsensusError>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
}

impl BatchTransitionTransformerV0 for BatchTransition {
    fn try_into_action_v0(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        form: TransitionForm,
        validate_against_state: bool,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> Result<ConsensusValidationResult<BatchTransitionAction>, Error> {
        let owner_id = self.owner_id();
        let user_fee_increase = self.user_fee_increase();
        let platform_version = platform.state.current_platform_version()?;
        let mut document_transitions_by_contracts_and_types: BTreeMap<
            &Identifier,
            BTreeMap<&String, Vec<&DocumentTransition>>,
        > = BTreeMap::new();

        let mut token_transitions_by_contracts: BTreeMap<&Identifier, Vec<&TokenTransition>> =
            BTreeMap::new();

        // The fee share items (`BatchedTransition::Share`). Edited in place: this body is every
        // generation's, and decoding refuses a batch carrying one as not active on protocol
        // versions up to 15 (`StateTransition::check_active_version`), so no batch a network
        // takes there holds any, and a batch without one is transformed exactly as before.
        let mut share_transitions_by_contracts: BTreeMap<Identifier, Vec<&ShareTransition>> =
            BTreeMap::new();

        // We want to validate by contract, and then for each document type within a contract
        for transition in self.transitions_iter() {
            match transition {
                BatchedTransitionRef::Document(document_transition) => {
                    // Authorization verified every payment. Charged before contract lookup so a
                    // paid refusal decided before the action is built (the moderation gate)
                    // pays for it; a refusal without an action discards it.
                    if form == TransitionForm::Split {
                        charge_document_payment(
                            document_transition,
                            execution_context,
                            platform_version,
                        )?;
                    }
                    let document_type = document_transition.base().document_type_name();
                    let data_contract_id = document_transition.base().data_contract_id_ref();

                    match document_transitions_by_contracts_and_types.entry(data_contract_id) {
                        Entry::Vacant(v) => {
                            v.insert(BTreeMap::from([(document_type, vec![document_transition])]));
                        }
                        Entry::Occupied(mut transitions_by_types_in_contract) => {
                            match transitions_by_types_in_contract
                                .get_mut()
                                .entry(document_type)
                            {
                                Entry::Vacant(v) => {
                                    v.insert(vec![document_transition]);
                                }
                                Entry::Occupied(mut o) => o.get_mut().push(document_transition),
                            }
                        }
                    }
                }
                BatchedTransitionRef::Token(token_transition) => {
                    let data_contract_id = token_transition.base().data_contract_id_ref();

                    match token_transitions_by_contracts.entry(data_contract_id) {
                        Entry::Vacant(v) => {
                            v.insert(vec![token_transition]);
                        }
                        Entry::Occupied(mut transitions_by_tokens_in_contract) => {
                            transitions_by_tokens_in_contract
                                .get_mut()
                                .push(token_transition)
                        }
                    }
                }
                BatchedTransitionRef::Share(share_transition) => share_transitions_by_contracts
                    .entry(share_transition.data_contract_id())
                    .or_default()
                    .push(share_transition),
            }
        }

        let mut lapsed_suspensions: BTreeSet<Identifier> = BTreeSet::new();

        let validation_result_documents = document_transitions_by_contracts_and_types
            .iter()
            .map(
                |(data_contract_id, document_transitions_by_document_type)| {
                    Self::transform_document_transitions_within_contract_v0(
                        platform,
                        form,
                        block_info,
                        validate_against_state,
                        data_contract_id,
                        owner_id,
                        document_transitions_by_document_type,
                        user_fee_increase,
                        &mut lapsed_suspensions,
                        execution_context,
                        transaction,
                        platform_version,
                    )
                },
            )
            .collect::<Result<Vec<ConsensusValidationResult<Vec<BatchedTransitionAction>>>, Error>>(
            )?;

        let mut validation_result_tokens = token_transitions_by_contracts
            .iter()
            .map(|(data_contract_id, token_transitions)| {
                Self::transform_token_transitions_within_contract_v0(
                    platform,
                    form,
                    data_contract_id,
                    block_info,
                    validate_against_state,
                    owner_id,
                    token_transitions,
                    user_fee_increase,
                    transaction,
                    execution_context,
                    platform_version,
                )
            })
            .collect::<Result<Vec<ConsensusValidationResult<Vec<BatchedTransitionAction>>>, Error>>(
            )?;

        // After the documents and the tokens, by contract, as `prepare_batch_action` orders
        // the members
        let mut validation_result_shares = share_transitions_by_contracts
            .iter()
            .map(|(data_contract_id, share_transitions)| {
                transform_share_transitions_within_contract(
                    platform,
                    data_contract_id,
                    block_info,
                    validate_against_state,
                    owner_id,
                    share_transitions,
                    user_fee_increase,
                    execution_context,
                    transaction,
                    platform_version,
                )
            })
            .collect::<Result<Vec<ConsensusValidationResult<Vec<BatchedTransitionAction>>>, Error>>(
            )?;

        let mut validation_results = validation_result_documents;

        validation_results.append(&mut validation_result_tokens);
        validation_results.append(&mut validation_result_shares);

        let validation_result =
            ConsensusValidationResult::flatten(validation_results, platform_version)?;

        if validation_result.has_data() {
            let (transitions, errors) = validation_result.into_data_and_errors()?;
            let batch_transition_action = BatchTransitionActionV0 {
                owner_id,
                transitions,
                user_fee_increase,
                lapsed_suspensions,
                ..Default::default()
            }
            .into();
            Ok(ConsensusValidationResult::new_with_data_and_errors(
                batch_transition_action,
                errors,
            ))
        } else {
            Ok(ConsensusValidationResult::new_with_errors(
                validation_result.errors,
            ))
        }
    }
}

impl BatchTransitionInternalTransformerV0 for BatchTransition {
    /// Roll up the per-token-transition results via the versioned
    /// [`ConsensusValidationResult::merge_many`] facade.
    ///
    /// The aggregator's v0→v1 change at PROTOCOL_VERSION_12 (see issue
    /// #2867) also affects this token path. **Tokens-always-pay
    /// invariant**: every per-token sub-transformer
    /// (`try_from_borrowed_token_*_transition_with_contract_lookup`)
    /// emits a `BumpIdentityDataContractNonce` action on its
    /// base-validation failure path, so each per-token result carries
    /// `data: Some(...)` even when validation fails. The v1 aggregator
    /// therefore never collapses an all-failed token batch to
    /// `data: None`, and token failures continue to land as
    /// `PaidConsensusError` (tx stays in the block, user pays for the
    /// validation work) under both v11 and v12.
    ///
    /// A future change to a token sub-transformer that drops the bump
    /// emission on a failure path would silently route that failure to
    /// `UnpaidConsensusError` (tx removed from the block by
    /// `prepare_proposal`). See
    /// `tests/token/burn/mod.rs::test_token_burn_trying_to_burn_more_than_we_have`
    /// and its `_protocol_version_11` sibling for the regression pin.
    fn transform_token_transitions_within_contract_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        data_contract_id: &Identifier,
        block_info: &BlockInfo,
        validate_against_state: bool,
        owner_id: Identifier,
        token_transitions: &[&TokenTransition],
        user_fee_increase: UserFeeIncrease,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error> {
        let drive = platform.drive;
        // Data Contract must exist
        let Some(data_contract_fetch_info) = drive
            .get_contract_with_fetch_info_and_fee(
                data_contract_id.to_buffer(),
                None,
                false,
                transaction,
                platform_version,
            )?
            .1
        else {
            // With a contract, each token transformer includes verification even on
            // failure. Only this exit skips the transformer. No fee settles without an action.
            if form == TransitionForm::Split {
                for token in token_transitions {
                    if let Some(actions) = token.shielded_pool_actions() {
                        charge_bundle(actions.len(), execution_context, platform_version)?;
                    }
                }
            }
            return Ok(ConsensusValidationResult::new_with_error(
                BasicError::DataContractNotPresentError(DataContractNotPresentError::new(
                    *data_contract_id,
                ))
                .into(),
            ));
        };

        let validation_result = token_transitions
            .iter()
            .map(|token_transition| {
                Self::transform_token_transition_v0(
                    platform.drive,
                    transaction,
                    block_info,
                    validate_against_state,
                    data_contract_fetch_info.clone(),
                    token_transition,
                    owner_id,
                    user_fee_increase,
                    execution_context,
                    platform_version,
                )
            })
            .collect::<Result<Vec<ConsensusValidationResult<BatchedTransitionAction>>, Error>>()?;
        let validation_result =
            ConsensusValidationResult::merge_many(validation_result, platform_version)?;
        Ok(validation_result)
    }
    fn transform_document_transitions_within_contract_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        block_info: &BlockInfo,
        validate_against_state: bool,
        data_contract_id: &Identifier,
        owner_id: Identifier,
        document_transitions: &BTreeMap<&String, Vec<&DocumentTransition>>,
        user_fee_increase: UserFeeIncrease,
        lapsed_suspensions: &mut BTreeSet<Identifier>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error> {
        let drive = platform.drive;
        // Data Contract must exist
        let Some(data_contract_fetch_info) = drive
            .get_contract_with_fetch_info_and_fee(
                data_contract_id.0 .0,
                None,
                false,
                transaction,
                platform_version,
            )?
            .1
        else {
            return Ok(ConsensusValidationResult::new_with_error(
                BasicError::DataContractNotPresentError(DataContractNotPresentError::new(
                    *data_contract_id,
                ))
                .into(),
            ));
        };

        // A private document type (protocol version 15) is written only by the shielded
        // transition appending its entries: a Batch naming one is refused here, before the
        // contract moderation gate reads state and before any document is read or written,
        // whoever signs it. In place: no type is private before protocol version 15, the first
        // to parse one (`parse_private_document`), so this never fires there
        if let Some(document_type_name) = document_transitions.keys().find(|document_type_name| {
            data_contract_fetch_info
                .contract
                .document_type_optional_for_name(document_type_name)
                .is_some_and(|document_type| document_type.is_private())
        }) {
            return Ok(ConsensusValidationResult::new_with_error(
                DocumentTypePrivateError::new(
                    data_contract_fetch_info.contract.id(),
                    document_type_name.to_string(),
                )
                .into(),
            ));
        }

        // Contract moderation (protocol version 14): a moderated contract refuses the document
        // transitions of a banned or suspended signer, its deletions and retractions excepted.
        // The gate is its own versioned helper, selected by
        // `batch_state_transition.contract_moderation_gate`, so that this shared transformer
        // does for earlier protocol versions exactly what it did before.
        let refusal = Self::contract_moderation_gate(
            drive,
            block_info,
            &data_contract_fetch_info.contract,
            owner_id,
            document_transitions,
            lapsed_suspensions,
            execution_context,
            transaction,
            platform_version,
        )?;
        // What the gate lets through carries on next to the refusal: a barred signer's
        // deletions and its replaces on the types declaring `retractedWhen`, judged with the bar
        // once their stored documents are fetched, and everything on the types an elected
        // contract's interim does not block.
        let (refused, document_transitions, retraction_bar) = match refusal {
            Some(ContractModerationRefusal {
                refused,
                passed,
                bar: retraction_bar,
            }) => {
                if passed.is_empty() {
                    // Everything was refused (the batch is never empty)
                    return Ok(refused.unwrap_or_default());
                }
                (refused, Cow::Owned(passed), retraction_bar)
            }
            None => (None, Cow::Borrowed(document_transitions), None),
        };

        let mut validation_result = document_transitions
            .iter()
            .map(|(document_type_name, document_transitions)| {
                Self::transform_document_transitions_within_document_type_v0(
                    platform,
                    form,
                    block_info,
                    validate_against_state,
                    data_contract_fetch_info.clone(),
                    document_type_name,
                    owner_id,
                    document_transitions,
                    user_fee_increase,
                    retraction_bar.as_ref(),
                    execution_context,
                    transaction,
                    platform_version,
                )
            })
            .collect::<Result<Vec<ConsensusValidationResult<Vec<BatchedTransitionAction>>>, Error>>(
            )?;
        validation_result.extend(refused);
        Ok(ConsensusValidationResult::flatten(
            validation_result,
            platform_version,
        )?)
    }

    fn transform_document_transitions_within_document_type_v0(
        platform: &PlatformStateRef,
        form: TransitionForm,
        block_info: &BlockInfo,
        validate_against_state: bool,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        document_type_name: &str,
        owner_id: Identifier,
        document_transitions: &[&DocumentTransition],
        user_fee_increase: UserFeeIncrease,
        retraction_bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Vec<BatchedTransitionAction>>, Error> {
        // We use temporary execution context without dry run,
        // because despite the dryRun, we need to get the
        // data contract to proceed with following logic
        // let tmp_execution_context = StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
        //
        // execution_context.add_operations(tmp_execution_context.operations_slice());

        let dry_run = false; //maybe reenable

        let data_contract = &data_contract_fetch_info.contract;

        let Some(document_type) = data_contract.document_type_optional_for_name(document_type_name)
        else {
            return Ok(ConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(document_type_name.to_owned(), data_contract.id())
                    .into(),
            ));
        };

        let replace_and_transfer_transitions = document_transitions
            .iter()
            .filter(|transition| {
                matches!(
                    transition,
                    DocumentTransition::Replace(_)
                        | DocumentTransition::Transfer(_)
                        | DocumentTransition::Purchase(_)
                        | DocumentTransition::UpdatePrice(_)
                )
            })
            .copied()
            .collect::<Vec<_>>();

        // We fetch documents only for replace and transfer transitions
        // since we need them to create transition actions. Below we also
        // perform state validation for replace and transfer transitions
        // only; other transitions are validated in their validate_state
        // functions.
        // TODO: Think more about this architecture
        //
        // PROTOCOL_VERSION_11 consensus-safety: the fetch fn now takes
        // `&mut execution_context` and bills the query cost internally
        // — but only when `transform_into_action: 1`. On v0 it forces
        // `epoch=None` (zero cost) and skips `add_operation`, matching
        // pre-PR exactly.
        //
        // The per-document generation 1 (`transform_into_action` 3, protocol version 16)
        // writes a replace on a type with `permissions` in the stored owner's name, and one not
        // signed by the owner leaves the storage with whoever holds it: on such a type each
        // document is fetched by id with its storage flags, which name the holder, instead.
        // It reads no document of an indexOnly type at all. Every earlier version fetches as
        // before.
        let per_document_generation = platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .transform_into_action;
        // Chosen with the per-document generation itself, so a new generation names both
        let (fetches_stored_documents, reads_storage_holders) = match per_document_generation {
            // The constants every version selecting these generations always had
            0..=2 => (true, false),
            // An indexOnly type keeps no rows, and Drive fails a read of one by id. The
            // per-document generation 1 refuses every transition that needs such a row, so
            // none is read.
            3 => (
                !document_type.index_only(),
                document_type.permissions().is_some(),
            ),
            version => {
                return Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                    method: "documents batch transition: transform_document_transition".to_string(),
                    known_versions: vec![0, 1, 2, 3],
                    received: version,
                }))
            }
        };
        let (replaced_documents, storage_holders) = if !fetches_stored_documents {
            (Vec::new(), BTreeMap::new())
        } else if reads_storage_holders {
            let mut replaced_documents = Vec::with_capacity(replace_and_transfer_transitions.len());
            let mut storage_holders = BTreeMap::new();
            for transition in &replace_and_transfer_transitions {
                let Some((document, storage_flags)) = fetch_document_with_id_and_storage_flags(
                    platform.drive,
                    data_contract,
                    document_type,
                    transition.base().id(),
                    &block_info.epoch,
                    execution_context,
                    transaction,
                    platform_version,
                )?
                else {
                    continue;
                };
                storage_holders.insert(
                    document.id(),
                    storage_flags
                        .and_then(|flags| flags.owner_id().copied())
                        .map(Identifier::from),
                );
                replaced_documents.push(document);
            }
            (replaced_documents, storage_holders)
        } else {
            let fetched_documents_validation_result =
                fetch_documents_for_transitions_knowing_contract_and_document_type(
                    platform.drive,
                    data_contract,
                    document_type,
                    replace_and_transfer_transitions.as_slice(),
                    &block_info.epoch,
                    execution_context,
                    transaction,
                    platform_version,
                )?;

            if !fetched_documents_validation_result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(
                    fetched_documents_validation_result.errors,
                ));
            }

            (
                fetched_documents_validation_result.into_data()?,
                BTreeMap::new(),
            )
        };

        Ok(if !dry_run {
            let document_transition_actions_validation_result = document_transitions
                .iter()
                .map(|transition| {
                    // The legacy form charges only on entry to per-document processing.
                    // Both generations run the same preamble before any metered work.
                    if form == TransitionForm::Legacy {
                        charge_document_payment(transition, execution_context, platform_version)?;
                    }
                    // we validate every transition in this document type, by the per-document
                    // generation `transform_into_action` selects
                    match per_document_generation {
                        0..=2 => Self::transform_document_transition_v0(
                            platform.drive,
                            transaction,
                            validate_against_state,
                            block_info,
                            data_contract_fetch_info.clone(),
                            transition,
                            &replaced_documents,
                            user_fee_increase,
                            owner_id,
                            retraction_bar,
                            execution_context,
                            platform_version,
                        ),
                        3 => Self::transform_document_transition_v1(
                            platform.drive,
                            transaction,
                            validate_against_state,
                            block_info,
                            data_contract_fetch_info.clone(),
                            transition,
                            &replaced_documents,
                            &storage_holders,
                            user_fee_increase,
                            owner_id,
                            retraction_bar,
                            execution_context,
                            platform_version,
                        ),
                        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "documents batch transition: transform_document_transition"
                                .to_string(),
                            known_versions: vec![0, 1, 2, 3],
                            received: version,
                        })),
                    }
                })
                .collect::<Result<Vec<ConsensusValidationResult<BatchedTransitionAction>>, Error>>(
                )?;

            let result = ConsensusValidationResult::merge_many(
                document_transition_actions_validation_result,
                platform_version,
            )?;

            if !result.is_valid() {
                return Ok(result);
            }
            result
        } else {
            ConsensusValidationResult::default()
        })
    }

    /// The data contract can be of multiple difference versions
    fn transform_token_transition_v0(
        drive: &Drive,
        transaction: TransactionArg,
        block_info: &BlockInfo,
        validate_against_state: bool,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &TokenTransition,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        let approximate_for_costs = !validate_against_state;
        match transition {
            TokenTransition::Burn(token_burn_transition) => {
                let (batched_action, fee_result) = TokenBurnTransitionAction::try_from_borrowed_token_burn_transition_with_contract_lookup(drive, owner_id, token_burn_transition, approximate_for_costs, transaction, block_info,user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::Mint(token_mint_transition) => {
                let (batched_action, fee_result) = TokenMintTransitionAction::try_from_borrowed_token_mint_transition_with_contract_lookup(drive, owner_id, token_mint_transition, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::Transfer(token_transfer_transition) => {
                let (token_transfer_action, fee_result) = TokenTransferTransitionAction::try_from_borrowed_token_transfer_transition_with_contract_lookup(drive, owner_id, token_transfer_transition, approximate_for_costs, transaction, block_info, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                let batched_action = BatchedTransitionAction::TokenAction(
                    TokenTransitionAction::TransferAction(token_transfer_action),
                );
                Ok(batched_action.into())
            }
            TokenTransition::Freeze(token_freeze_transition) => {
                let (batched_action, fee_result) = TokenFreezeTransitionAction::try_from_borrowed_token_freeze_transition_with_contract_lookup(drive, owner_id, token_freeze_transition, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::Unfreeze(token_unfreeze_transition) => {
                let (batched_action, fee_result) = TokenUnfreezeTransitionAction::try_from_borrowed_token_unfreeze_transition_with_contract_lookup(drive, owner_id, token_unfreeze_transition, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::DestroyFrozenFunds(destroy_frozen_funds) => {
                let (batched_action, fee_result) = TokenDestroyFrozenFundsTransitionAction::try_from_borrowed_token_destroy_frozen_funds_transition_with_contract_lookup(drive, owner_id, destroy_frozen_funds, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::EmergencyAction(emergency_action) => {
                let (batched_action, fee_result) = TokenEmergencyActionTransitionAction::try_from_borrowed_token_emergency_action_transition_with_contract_lookup(drive, owner_id, emergency_action, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::ConfigUpdate(token_config_update) => {
                let (batched_action, fee_result) = TokenConfigUpdateTransitionAction::try_from_borrowed_token_config_update_transition_with_contract_lookup(drive, owner_id, token_config_update, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::Claim(claim) => {
                let (batched_action, fee_result) = TokenClaimTransitionAction::try_from_borrowed_token_claim_transition_with_contract_lookup(drive, owner_id, claim, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::DirectPurchase(direct_purchase) => {
                let (batched_action, fee_result) = TokenDirectPurchaseTransitionAction::try_from_borrowed_token_direct_purchase_transition_with_contract_lookup(drive, owner_id, direct_purchase, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::SetPriceForDirectPurchase(set_price_for_direct_purchase) => {
                let (batched_action, fee_result) = TokenSetPriceForDirectPurchaseTransitionAction::try_from_borrowed_token_set_price_for_direct_purchase_transition_with_contract_lookup(drive, owner_id, set_price_for_direct_purchase, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            // Every token shielded pool arm below is refused before it is reached on protocol
            // versions 1 through 13: the batch's `is_allowed` gate rejects each pool transition
            // kind unpaid until the version that admits them. From that version on these arms
            // are the live path, because `try_into_action_v0` is the shared transformer body of
            // `transform_into_action` 0, 1 and 2 -- they are not exhaustiveness filler.
            TokenTransition::Shield(token_shield) => {
                let (batched_action, fee_result) = TokenShieldTransitionAction::try_from_borrowed_token_shield_transition_with_contract_lookup(drive, owner_id, token_shield, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::MintToPool(token_mint_to_pool) => {
                let (batched_action, fee_result) = TokenMintToPoolTransitionAction::try_from_borrowed_token_mint_to_pool_transition_with_contract_lookup(drive, owner_id, token_mint_to_pool, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::BurnFromPool(token_burn_from_pool) => {
                let (batched_action, fee_result) = TokenBurnFromPoolTransitionAction::try_from_borrowed_token_burn_from_pool_transition_with_contract_lookup(drive, owner_id, token_burn_from_pool, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::ClaimToPool(token_claim_to_pool) => {
                let (batched_action, fee_result) = TokenClaimToPoolTransitionAction::try_from_borrowed_token_claim_to_pool_transition_with_contract_lookup(drive, owner_id, token_claim_to_pool, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::DirectPurchaseToPool(token_direct_purchase_to_pool) => {
                let (batched_action, fee_result) = TokenDirectPurchaseToPoolTransitionAction::try_from_borrowed_token_direct_purchase_to_pool_transition_with_contract_lookup(drive, owner_id, token_direct_purchase_to_pool, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::Unshield(token_unshield) => {
                let (batched_action, fee_result) = TokenUnshieldTransitionAction::try_from_borrowed_token_unshield_transition_with_contract_lookup(drive, owner_id, token_unshield, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            TokenTransition::ShieldedTransfer(token_shielded_transfer) => {
                let (batched_action, fee_result) = TokenShieldedTransferTransitionAction::try_from_borrowed_token_shielded_transfer_transition_with_contract_lookup(drive, owner_id, token_shielded_transfer, approximate_for_costs, transaction, block_info, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
        }
    }

    /// Per-transition handler for document arms.
    ///
    /// Each per-transition failure path (ownership mismatch, revision
    /// mismatch, missing target document, etc.) routes through
    /// [`Self::failed_per_transition_action`], whose behavior is gated
    /// on the `failed_per_transition_action` version field:
    ///
    /// - **v0** (`PROTOCOL_VERSION_11` and below): returns errors-only
    ///   with no action data. The legacy `flatten_v0` / `merge_many_v0`
    ///   aggregators lift this to `Some(empty_vec)`, which downstream
    ///   code records as `PaidConsensusError` with a bump-only fee but
    ///   no actual `UpdateIdentityContractNonce` drive op — the
    ///   "free advanced-structure validation" v11 footgun. Preserved
    ///   here for chain reproducibility.
    /// - **v1** (`PROTOCOL_VERSION_12`+): emits a
    ///   `BumpIdentityDataContractNonce` action so the user pays for
    ///   the validation work that already ran (fetch + ownership /
    ///   revision check) and the contract nonce advances.
    ///
    /// The one exception is Replace's missing-target-document path,
    /// which always emits a bump inline (regardless of version) — that
    /// was the one legacy v0 bump site pre-PR, kept as-is to preserve
    /// v11 chain replay bit-for-bit.
    ///
    /// The `user_fee_increase` argument passed into each
    /// `BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition`
    /// call is `0` deliberately: the value gets overridden by the outer
    /// Documents Batch's `user_fee_increase` when the per-transition
    /// action rolls up into the `BatchTransitionAction`, so any
    /// per-site value would be discarded.
    fn transform_document_transition_v0<'a>(
        drive: &Drive,
        transaction: TransactionArg,
        validate_against_state: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        retraction_bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        if let Some(refusal) =
            Self::document_transition_preamble_v0(transition, owner_id, platform_version)?
        {
            return Ok(refusal);
        }

        match transition {
            DocumentTransition::Create(document_create_transition) => {
                // A type summing a property it lists as transient, which registration refuses
                // from protocol version 15 and a contract registered earlier may hold: its
                // documents are stored without the value, so a create, contested or not, would
                // reach Drive with nothing for the type's sums to read. Refused with the error
                // registration refuses the type with, before anything is written. Edited in
                // place: the method's gate, `validate_no_transient_summed_property`, is `None`
                // before protocol version 15, so it refuses nothing there
                if let Ok(document_type) = data_contract_fetch_info
                    .contract
                    .document_type_for_name(document_create_transition.base().document_type_name())
                {
                    match document_type.validate_no_transient_summed_property(platform_version) {
                        Ok(()) => {}
                        Err(ProtocolError::ConsensusError(error)) => {
                            return Self::failed_per_transition_action(
                                document_create_transition.base(),
                                owner_id,
                                vec![*error],
                                platform_version,
                            );
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                let (mut document_create_action, fee_result) = DocumentCreateTransitionAction::try_from_document_borrowed_create_transition_with_contract_lookup(
                    drive, owner_id, transaction,
                    document_create_transition, block_info, user_fee_increase, |_identifier| {
                        Ok(data_contract_fetch_info.clone())
                    }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                // A field only the contract's moderators write, set by a writer who does not
                // moderate it, refused; set by one who does, stamped as a moderator's
                if let Some(error) = judge_moderator_field_write(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_create_action,
                    owner_id,
                    None,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )? {
                    return Self::failed_per_transition_action(
                        document_create_transition.base(),
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }

                // The `countOf` and `sumOf` totals the rules judging the write read, and the
                // stored version they read through `$old.`
                attach_property_constraint_reads(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_create_action,
                    None,
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;
                Ok(document_create_action)
            }
            DocumentTransition::Replace(document_replace_transition) => {
                let validation_result =
                    Self::find_replaced_document_v0(transition, replaced_documents);

                if !validation_result.is_valid_with_data() {
                    // Keep this bump emission inline (not via Self::failed_per_transition_action):
                    // it's the one legacy v0 bump site, and routing it through the helper would
                    // drop the bump on PROTOCOL_VERSION_11 and diverge v11 chain replay (#2867).
                    let bump_action =
                        BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition(
                            document_replace_transition.base(),
                            owner_id,
                            0,
                        );
                    return Ok(ConsensusValidationResult::new_with_data_and_errors(
                        BatchedTransitionAction::BumpIdentityDataContractNonce(bump_action),
                        validation_result.errors,
                    ));
                }

                let original_document = validation_result.into_data()?;

                let validation_result = Self::check_ownership_of_old_replaced_document_v0(
                    document_replace_transition.base().id(),
                    original_document,
                    &owner_id,
                );

                if !validation_result.is_valid() {
                    return Self::failed_per_transition_action(
                        document_replace_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                if validate_against_state {
                    //there are situations where we don't want to validate this against the state
                    // for example when we already applied the state transition action
                    // and we are just validating it happened
                    let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                        document_replace_transition.revision(),
                        document_replace_transition.base().id(),
                        original_document,
                    );

                    if !validation_result.is_valid() {
                        return Self::failed_per_transition_action(
                            document_replace_transition.base(),
                            owner_id,
                            validation_result.errors,
                            platform_version,
                        );
                    }
                }

                let (mut document_replace_action, fee_result) =
                    DocumentReplaceTransitionAction::try_from_borrowed_document_replace_transition(
                        drive,
                        transaction,
                        document_replace_transition,
                        owner_id,
                        original_document,
                        block_info,
                        user_fee_increase,
                        |_identifier| Ok(data_contract_fetch_info.clone()),
                        platform_version,
                    )?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                // A banned or suspended owner's replace, let through by the moderation gate as a
                // retraction, refused with the bar unless it writes a retracted document
                if let Some(bar) = retraction_bar {
                    if let Some(error) = judge_barred_replace(
                        &data_contract_fetch_info.contract,
                        &document_replace_action,
                        original_document,
                        owner_id,
                        bar,
                        execution_context,
                        platform_version,
                    )? {
                        return Self::failed_per_transition_action(
                            document_replace_transition.base(),
                            owner_id,
                            vec![error],
                            platform_version,
                        );
                    }
                }

                // A field only the contract's moderators write, changed, added or removed by a
                // writer who does not moderate it, refused; by one who does, stamped
                if let Some(error) = judge_moderator_field_write(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_replace_action,
                    owner_id,
                    None,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )? {
                    return Self::failed_per_transition_action(
                        document_replace_transition.base(),
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }

                // The `countOf` and `sumOf` totals the rules judging the write read, and the
                // stored version they read through `$old.`
                attach_property_constraint_reads(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_replace_action,
                    Some(original_document),
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;

                Ok(document_replace_action)
            }
            DocumentTransition::Delete(document_delete_transition) => {
                let (batched_action, fee_result) = DocumentDeleteTransitionAction::try_from_document_borrowed_delete_transition_with_contract_lookup(document_delete_transition, owner_id, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                })?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            // Protocols through 14 publish no erase bounds, so their accepted batches
            // never reach this arm.
            DocumentTransition::Erase(document_erase_transition) => {
                let (batched_action, fee_result) = DocumentEraseTransitionAction::try_from_document_borrowed_erase_transition_with_contract_lookup(document_erase_transition, owner_id, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                })?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            DocumentTransition::IndexOnlyDelete(document_index_only_delete_transition) => {
                let (batched_action, fee_result) = DocumentIndexOnlyDeleteTransitionAction::try_from_document_borrowed_index_only_delete_transition_with_contract_lookup(document_index_only_delete_transition, owner_id, user_fee_increase, |_identifier| {
                    Ok(data_contract_fetch_info.clone())
                }, platform_version)?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                Ok(batched_action)
            }
            DocumentTransition::Transfer(document_transfer_transition) => {
                let validation_result =
                    Self::find_replaced_document_v0(transition, replaced_documents);

                if !validation_result.is_valid_with_data() {
                    return Self::failed_per_transition_action(
                        document_transfer_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                let original_document = validation_result.into_data()?;

                let validation_result = Self::check_ownership_of_old_replaced_document_v0(
                    document_transfer_transition.base().id(),
                    original_document,
                    &owner_id,
                );

                if !validation_result.is_valid() {
                    return Self::failed_per_transition_action(
                        document_transfer_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                if validate_against_state {
                    //there are situations where we don't want to validate this against the state
                    // for example when we already applied the state transition action
                    // and we are just validating it happened
                    let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                        document_transfer_transition.revision(),
                        document_transfer_transition.base().id(),
                        original_document,
                    );

                    if !validation_result.is_valid() {
                        return Self::failed_per_transition_action(
                            document_transfer_transition.base(),
                            owner_id,
                            validation_result.errors,
                            platform_version,
                        );
                    }
                }

                // Contract moderation (protocol version 14): a barred identity receives nothing.
                if let Some(error) = Self::contract_moderation_counterparty_gate(
                    drive,
                    block_info,
                    &data_contract_fetch_info.contract,
                    document_transfer_transition.recipient_owner_id(),
                    ContractModerationCounterpartyRole::Recipient,
                    execution_context,
                    transaction,
                    platform_version,
                )? {
                    return Self::failed_per_transition_action(
                        document_transfer_transition.base(),
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }

                let (mut document_transfer_action, fee_result) =
                    DocumentTransferTransitionAction::try_from_borrowed_document_transfer_transition(
                        document_transfer_transition,
                        owner_id,
                        original_document.clone(), //todo: remove clone
                        block_info,
                        user_fee_increase,
                        |_identifier| Ok(data_contract_fetch_info.clone()),
                    )?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                // The `countOf` and `sumOf` totals the rules judging the write read, and the
                // stored version they read through `$old.`
                attach_property_constraint_reads(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_transfer_action,
                    Some(original_document),
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;

                Ok(document_transfer_action)
            }
            DocumentTransition::UpdatePrice(document_update_price_transition) => {
                let validation_result =
                    Self::find_replaced_document_v0(transition, replaced_documents);

                if !validation_result.is_valid_with_data() {
                    return Self::failed_per_transition_action(
                        document_update_price_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                let original_document = validation_result.into_data()?;

                let validation_result = Self::check_ownership_of_old_replaced_document_v0(
                    document_update_price_transition.base().id(),
                    original_document,
                    &owner_id,
                );

                if !validation_result.is_valid() {
                    return Self::failed_per_transition_action(
                        document_update_price_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                if validate_against_state {
                    //there are situations where we don't want to validate this against the state
                    // for example when we already applied the state transition action
                    // and we are just validating it happened
                    let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                        document_update_price_transition.revision(),
                        document_update_price_transition.base().id(),
                        original_document,
                    );

                    if !validation_result.is_valid() {
                        return Self::failed_per_transition_action(
                            document_update_price_transition.base(),
                            owner_id,
                            validation_result.errors,
                            platform_version,
                        );
                    }
                }

                let (mut document_update_price_action, fee_result) =
                    DocumentUpdatePriceTransitionAction::try_from_borrowed_document_update_price_transition(
                        document_update_price_transition,
                        owner_id,
                        original_document.clone(), //todo: find a way to not have to use cloning
                        block_info,
                        user_fee_increase,
                        |_identifier| Ok(data_contract_fetch_info.clone()),
                    )?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                // The `countOf` and `sumOf` totals the rules judging the write read, and the
                // stored version they read through `$old.`
                attach_property_constraint_reads(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_update_price_action,
                    Some(original_document),
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;

                Ok(document_update_price_action)
            }
            DocumentTransition::Purchase(document_purchase_transition) => {
                let validation_result =
                    Self::find_replaced_document_v0(transition, replaced_documents);

                if !validation_result.is_valid_with_data() {
                    return Self::failed_per_transition_action(
                        document_purchase_transition.base(),
                        owner_id,
                        validation_result.errors,
                        platform_version,
                    );
                }

                let original_document = validation_result.into_data()?;

                let Some(listed_price) = original_document
                    .properties()
                    .get_optional_integer::<Credits>(PRICE)?
                else {
                    return Self::failed_per_transition_action(
                        document_purchase_transition.base(),
                        owner_id,
                        vec![
                            StateError::DocumentNotForSaleError(DocumentNotForSaleError::new(
                                original_document.id(),
                            ))
                            .into(),
                        ],
                        platform_version,
                    );
                };

                if listed_price != document_purchase_transition.price() {
                    return Self::failed_per_transition_action(
                        document_purchase_transition.base(),
                        owner_id,
                        vec![StateError::DocumentIncorrectPurchasePriceError(
                            DocumentIncorrectPurchasePriceError::new(
                                original_document.id(),
                                document_purchase_transition.price(),
                                listed_price,
                            ),
                        )
                        .into()],
                        platform_version,
                    );
                }

                if validate_against_state {
                    //there are situations where we don't want to validate this against the state
                    // for example when we already applied the state transition action
                    // and we are just validating it happened
                    let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                        document_purchase_transition.revision(),
                        document_purchase_transition.base().id(),
                        original_document,
                    );

                    if !validation_result.is_valid() {
                        return Self::failed_per_transition_action(
                            document_purchase_transition.base(),
                            owner_id,
                            validation_result.errors,
                            platform_version,
                        );
                    }
                }

                // Contract moderation (protocol version 14): a barred identity sells nothing.
                if let Some(error) = Self::contract_moderation_counterparty_gate(
                    drive,
                    block_info,
                    &data_contract_fetch_info.contract,
                    original_document.owner_id(),
                    ContractModerationCounterpartyRole::Seller,
                    execution_context,
                    transaction,
                    platform_version,
                )? {
                    return Self::failed_per_transition_action(
                        document_purchase_transition.base(),
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }

                let (mut document_purchase_action, fee_result) =
                    DocumentPurchaseTransitionAction::try_from_borrowed_document_purchase_transition(
                        document_purchase_transition,
                        owner_id,
                        original_document.clone(), //todo: find a way to not have to use cloning
                        owner_id,
                        block_info,
                        user_fee_increase,
                        |_identifier| Ok(data_contract_fetch_info.clone()),
                    )?;

                execution_context
                    .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

                // The `countOf` and `sumOf` totals the rules judging the write read, and the
                // stored version they read through `$old.`
                attach_property_constraint_reads(
                    drive,
                    &data_contract_fetch_info.contract,
                    &mut document_purchase_action,
                    Some(original_document),
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;

                Ok(document_purchase_action)
            }
        }
    }

    fn document_transition_preamble_v0(
        transition: &DocumentTransition,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusValidationResult<BatchedTransitionAction>>, Error> {
        if let Some(max_depth) = platform_version.system_limits.max_document_value_depth {
            if let Some(actual_depth) = transition.first_data_depth_exceeding(max_depth as usize) {
                return Self::failed_per_transition_action(
                    transition.base(),
                    owner_id,
                    vec![ConsensusError::BasicError(BasicError::ValueError(
                        ValueError::new_from_string(format!(
                            "document value depth {actual_depth} exceeds system maximum {max_depth}"
                        )),
                    ))],
                    platform_version,
                )
                .map(Some);
            }
        }
        Ok(None)
    }

    fn find_replaced_document_v0<'a>(
        document_transition: &'a DocumentTransition,
        fetched_documents: &'a [Document],
    ) -> ConsensusValidationResult<&'a Document> {
        let maybe_fetched_document = fetched_documents
            .iter()
            .find(|d| d.id() == document_transition.base().id());

        if let Some(document) = maybe_fetched_document {
            ConsensusValidationResult::new_with_data(document)
        } else {
            ConsensusValidationResult::new_with_error(ConsensusError::StateError(
                StateError::DocumentNotFoundError(DocumentNotFoundError::new(
                    document_transition.base().id(),
                )),
            ))
        }
    }

    fn check_ownership_of_old_replaced_document_v0(
        document_id: Identifier,
        fetched_document: &Document,
        owner_id: &Identifier,
    ) -> SimpleConsensusValidationResult {
        let mut result = SimpleConsensusValidationResult::default();
        if fetched_document.owner_id() != owner_id {
            result.add_error(ConsensusError::StateError(
                StateError::DocumentOwnerIdMismatchError(DocumentOwnerIdMismatchError::new(
                    document_id,
                    owner_id.to_owned(),
                    fetched_document.owner_id(),
                )),
            ));
        }
        result
    }
    fn check_revision_is_bumped_by_one_during_replace_v0(
        transition_revision: Revision,
        document_id: Identifier,
        original_document: &Document,
    ) -> SimpleConsensusValidationResult {
        let mut result = SimpleConsensusValidationResult::default();

        // If there was no previous revision this means that the document_type is not update-able
        // However this should have been caught earlier
        let Some(previous_revision) = original_document.revision() else {
            result.add_error(ConsensusError::StateError(
                StateError::InvalidDocumentRevisionError(InvalidDocumentRevisionError::new(
                    document_id,
                    None,
                    transition_revision,
                )),
            ));
            return result;
        };
        // no need to check bounds here, because it would be impossible to hit the end on a u64
        let expected_revision = previous_revision + 1;
        if transition_revision != expected_revision {
            result.add_error(ConsensusError::StateError(
                StateError::InvalidDocumentRevisionError(InvalidDocumentRevisionError::new(
                    document_id,
                    Some(previous_revision),
                    transition_revision,
                )),
            ))
        }
        result
    }

    fn failed_per_transition_action(
        base_transition: &dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition,
        owner_id: Identifier,
        errors: Vec<ConsensusError>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .failed_per_transition_action
        {
            // PROTOCOL_VERSION_11 and below: errors-only, no action data.
            0 => Ok(ConsensusValidationResult::new_with_errors(errors)),
            // PROTOCOL_VERSION_12+: emit a `BumpIdentityDataContractNonce` action
            // so the user pays for the validation work that already ran.
            1 => {
                // The `0` user_fee_increase here is a placeholder. It will be
                // overridden (reapplied) with the outer Documents Batch's
                // `user_fee_increase` when this per-transition action rolls up
                // into the `BatchTransitionAction`, so the per-site value is
                // discarded — passing `0` is harmless.
                let bump_action =
                    BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition(
                        base_transition,
                        owner_id,
                        0,
                    );
                Ok(ConsensusValidationResult::new_with_data_and_errors(
                    BatchedTransitionAction::BumpIdentityDataContractNonce(bump_action),
                    errors,
                ))
            }
            version => Err(Error::Execution(
                crate::error::execution::ExecutionError::UnknownVersionMismatch {
                    method: "documents batch transition: failed_per_transition_action".to_string(),
                    known_versions: vec![0, 1],
                    received: version,
                },
            )),
        }
    }
}
