//! The `withdrawals_data_triggers` module contains data triggers related to withdrawals.
use crate::error::execution::ExecutionError;
use crate::error::Error;

use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Value;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use dpp::system_data_contracts::withdrawals_contract;
use dpp::version::PlatformVersion;
use drive::query::{DriveDocumentQuery, InternalClauses, WhereClause, WhereOperator};
use std::collections::BTreeMap;
use dpp::consensus::state::data_trigger::data_trigger_condition_error::DataTriggerConditionError;
use dpp::{document, ProtocolError};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::DocumentV0Getters;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::DocumentDeleteTransitionActionAccessorsV0;
use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use crate::execution::validation::state_transition::batch::data_triggers::{DataTriggerExecutionContext, DataTriggerExecutionResult};

/// Creates a data trigger for handling deletion of withdrawal documents.
///
/// The trigger is executed whenever a withdrawal document is deleted from the blockchain.
/// It performs various actions depending on the state of the document and the context in which it was deleted.
///
/// # Arguments
///
/// * `document_transition` - A reference to the document transition that triggered the data trigger.
/// * `context` - A reference to the data trigger execution context.
/// * `platform_version` - A reference to the platform version.
///
/// # Returns
///
/// A `DataTriggerExecutionResult` indicating the success or failure of the trigger execution.
// PROTOCOL_VERSION_11 consensus-safety: body byte-identical to
// v3.1-dev. Only the `context` param type changed from `&` to `&mut`
// (compile-time only — the body never mutates the context).
#[inline(always)]
pub(super) fn delete_withdrawal_data_trigger_v0(
    document_transition: &DocumentTransitionAction,
    context: &mut DataTriggerExecutionContext<'_>,
    platform_version: &PlatformVersion,
) -> Result<DataTriggerExecutionResult, Error> {
    let data_contract_fetch_info = document_transition.base().data_contract_fetch_info();
    let data_contract = &data_contract_fetch_info.contract;
    let mut result = DataTriggerExecutionResult::default();

    let DocumentTransitionAction::DeleteAction(dt_delete) = document_transition else {
        return Err(Error::Execution(ExecutionError::DataTriggerExecutionError(
            format!(
                "the Document Transition {} isn't 'DELETE",
                document_transition.base().id()
            ),
        )));
    };

    let document_type = data_contract.document_type_for_name(withdrawal::NAME)?;

    let drive_query = DriveDocumentQuery {
        contract: data_contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: Some(WhereClause {
                field: document::property_names::ID.to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(dt_delete.base().id().to_buffer()),
            }),
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: BTreeMap::default(),
        },
        offset: None,
        limit: Some(100),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    // todo: deal with cost of this operation
    let withdrawals = context
        .platform
        .drive
        .query_documents(
            drive_query,
            None,
            false,
            context.transaction,
            Some(platform_version.protocol_version),
        )?
        .documents_owned();

    let Some(withdrawal) = withdrawals.first() else {
        let err = DataTriggerConditionError::new(
            data_contract.id(),
            dt_delete.base().id(),
            "Withdrawal document was not found".to_string(),
        );

        result.add_error(err);

        return Ok(result);
    };

    let status: u8 = withdrawal
        .properties()
        .get_integer("status")
        .map_err(ProtocolError::ValueError)?;

    if status != withdrawals_contract::WithdrawalStatus::COMPLETE as u8 {
        let err = DataTriggerConditionError::new(
            data_contract.id(),
            dt_delete.base().id(),
            "withdrawal deletion is allowed only for COMPLETE statuses".to_string(),
        );

        result.add_error(err);

        return Ok(result);
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use super::*;
    use crate::platform_types::platform::PlatformStateRef;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
    use dpp::document::{Document, DocumentV0Getters};
    use dpp::platform_value::platform_value;
    use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::{DocumentBaseTransitionAction, DocumentBaseTransitionActionV0};
    use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::DocumentDeleteTransitionAction;
    use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::DocumentDeleteTransitionActionV0;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::tests::fixtures::{get_data_contract_fixture, get_withdrawal_document_fixture};
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::version::PlatformVersion;
    use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
    use drive::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use dpp::withdrawal::Pooling;
    use drive::drive::contract::DataContractFetchInfo;
    use crate::execution::types::state_transition_execution_context::v0::StateTransitionExecutionContextV0;
    use crate::platform_types::platform_state::PlatformStateV0Methods;

    #[test]
    fn should_throw_error_if_withdrawal_not_found() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let state_read_guard = platform.state.load();
        let platform_ref = PlatformStateRef {
            drive: &platform.drive,
            state: &state_read_guard,
            config: &platform.config,
        };
        let platform_version = state_read_guard.current_platform_version().unwrap();

        let mut transition_execution_context = StateTransitionExecutionContextV0::default();
        let data_contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let owner_id = data_contract.owner_id();

        let base_transition: DocumentBaseTransitionAction = DocumentBaseTransitionActionV0 {
            id: Default::default(),
            identity_contract_nonce: 1,
            document_type_name: "".to_string(),
            data_contract: Arc::new(DataContractFetchInfo::dpns_contract_fixture(1)),
            token_cost: None,
            gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
            contract_gas_fees_paid_by: GasFeesPaidBy::default(),
            declared_action_fee: None,
            shielded_token_payment: None,
            external_token_payment: None,
        }
        .into();

        let delete_transition: DocumentDeleteTransitionAction = DocumentDeleteTransitionActionV0 {
            base: base_transition,
            bar: None,
        }
        .into();

        let document_transition = DocumentTransitionAction::DeleteAction(delete_transition);
        let mut state_transition_execution_context_outer =
            StateTransitionExecutionContext::V0(transition_execution_context);
        let trigger_block_info = BlockInfo::default();
        let mut data_trigger_context = DataTriggerExecutionContext {
            platform: &platform_ref,
            block_info: &trigger_block_info,
            owner_id: &owner_id,
            state_transition_execution_context: &mut state_transition_execution_context_outer,
            transaction: None,
        };

        let result = delete_withdrawal_data_trigger_v0(
            &document_transition,
            &mut data_trigger_context,
            platform_version,
        )
        .expect_err("the execution result should be returned");

        assert_eq!(
            result.to_string(),
            "protocol: document type not found: can not get document type from contract"
        );
    }

    #[test]
    fn can_serialize_and_deserialize_withdrawal() {
        let platform_version = PlatformVersion::first();

        let data_contract =
            load_system_data_contract(SystemDataContract::Withdrawals, platform_version)
                .expect("to load system data contract");
        let owner_id = data_contract.owner_id();

        let document_type = data_contract
            .document_type_for_name(withdrawal::NAME)
            .expect("expected to get withdrawal document type");
        let document = get_withdrawal_document_fixture(
            &data_contract,
            owner_id,
            platform_value!({
                "amount": 1000u64,
                "coreFeePerByte": 1u32,
                "pooling": Pooling::Never as u8,
                "outputScript": (0..23).collect::<Vec<u8>>(),
                "status": withdrawals_contract::WithdrawalStatus::BROADCASTED as u8,
                "transactionIndex": 1u64,
                "transactionSignHeight": 93u64,
            }),
            None,
            platform_version.protocol_version,
        )
        .expect("expected withdrawal document");

        let serialized = document
            .serialize(document_type, &data_contract, platform_version)
            .expect("expected to serialize document");
        Document::from_bytes(&serialized, document_type, platform_version)
            .expect("expected to deserialize document");
    }

    #[test]
    fn should_throw_error_if_withdrawal_has_wrong_status() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let state_read_guard = platform.state.load();

        let platform_ref = PlatformStateRef {
            drive: &platform.drive,
            state: &state_read_guard,
            config: &platform.config,
        };

        let mut transition_execution_context =
            StateTransitionExecutionContext::V0(StateTransitionExecutionContextV0::default());

        let platform_version = state_read_guard
            .current_platform_version()
            .expect("should return a platform version");

        let data_contract =
            load_system_data_contract(SystemDataContract::Withdrawals, platform_version)
                .expect("to load system data contract");
        let owner_id = data_contract.owner_id();

        let document_type = data_contract
            .document_type_for_name(withdrawal::NAME)
            .expect("expected to get withdrawal document type");

        let document = get_withdrawal_document_fixture(
            &data_contract,
            owner_id,
            platform_value!({
                "amount": 1000u64,
                "coreFeePerByte": 1u32,
                "pooling": Pooling::Never as u8,
                "outputScript": (0..23).collect::<Vec<u8>>(),
                "status": withdrawals_contract::WithdrawalStatus::BROADCASTED as u8,
                "transactionIndex": 1u64,
                "transactionSignHeight": 93u64,
            }),
            None,
            platform_version.protocol_version,
        )
        .expect("expected withdrawal document");

        platform
            .drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((&document, None)),
                        owner_id: Some(owner_id.to_buffer()),
                    },
                    contract: &data_contract,
                    document_type,
                },
                false,
                BlockInfo::genesis(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert a document successfully");

        let document_transition = DocumentTransitionAction::DeleteAction(
            DocumentDeleteTransitionAction::V0(DocumentDeleteTransitionActionV0 {
                base: DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
                    id: document.id(),
                    identity_contract_nonce: 1,
                    document_type_name: "withdrawal".to_string(),
                    data_contract: Arc::new(DataContractFetchInfo::withdrawals_contract_fixture(
                        platform_version.protocol_version,
                    )),
                    token_cost: None,
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                    contract_gas_fees_paid_by: GasFeesPaidBy::default(),
                    declared_action_fee: None,
                    shielded_token_payment: None,
                    external_token_payment: None,
                }),
                bar: None,
            }),
        );

        let trigger_block_info = BlockInfo::default();
        let mut data_trigger_context = DataTriggerExecutionContext {
            platform: &platform_ref,
            block_info: &trigger_block_info,
            owner_id: &owner_id,
            state_transition_execution_context: &mut transition_execution_context,
            transaction: None,
        };
        let result = delete_withdrawal_data_trigger_v0(
            &document_transition,
            &mut data_trigger_context,
            platform_version,
        )
        .expect("the execution result should be returned");

        assert!(!result.is_valid());

        let error = result.get_error(0).unwrap();

        assert_eq!(
            error.to_string(),
            "withdrawal deletion is allowed only for COMPLETE statuses"
        );

        // PROTOCOL_VERSION_11 byte-identity assertion: _v0 must NOT add
        // any operations to the execution_context. Catches any regression
        // that accidentally re-introduces billing in _v0.
        assert!(
            data_trigger_context
                .state_transition_execution_context
                .operations_slice()
                .is_empty(),
            "delete_withdrawal_data_trigger_v0 must not add operations (PV11 byte-identity)"
        );

        // T4 PROTOCOL_VERSION_12+ billing assertion: run the same
        // scenario through `_v1` directly and verify it DID add an
        // operation. Same fixture, different code path — catches the
        // regression where `_v1` drops the `add_operation` call.
        let mut transition_execution_context_v1 =
            StateTransitionExecutionContext::V0(StateTransitionExecutionContextV0::default());
        let trigger_block_info_v1 = BlockInfo::default();
        let mut data_trigger_context_v1 = DataTriggerExecutionContext {
            platform: &platform_ref,
            block_info: &trigger_block_info_v1,
            owner_id: &owner_id,
            state_transition_execution_context: &mut transition_execution_context_v1,
            transaction: None,
        };
        use super::super::v1::delete_withdrawal_data_trigger_v1;
        let result_v1 = delete_withdrawal_data_trigger_v1(
            &document_transition,
            &mut data_trigger_context_v1,
            platform_version,
        )
        .expect("the execution result should be returned (v1)");
        assert!(!result_v1.is_valid());
        assert!(
            !data_trigger_context_v1
                .state_transition_execution_context
                .operations_slice()
                .is_empty(),
            "T4: delete_withdrawal_data_trigger_v1 must add operations to execution_context"
        );
    }
}
