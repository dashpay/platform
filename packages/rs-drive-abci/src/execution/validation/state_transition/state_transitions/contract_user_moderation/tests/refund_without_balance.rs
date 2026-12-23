use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::check_tx_verification::state_transition_to_execution_event_for_check_tx;
use crate::execution::validation::state_transition::state_transitions::tests::process_state_transitions_with_results;
use crate::platform_types::platform_state::PlatformState;
use dpp::fee::fee_result::FeeResult;
use drive::drive::credit_pools::operations::update_storage_fee_distribution_pool_operation;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;
use std::borrow::Cow;

pub(super) const UNREGISTERED: Identifier = Identifier::new([42; 32]);

fn change_note(document_id: Identifier, note: String) -> ContractUserModerationAction {
    ContractUserModerationAction::ChangeDocumentFields {
        document_type_name: POST.into(),
        document_id,
        fields: BTreeMap::from([("note".into(), Value::Text(note))]),
        reason: ContractModerationReason::from_text("reviewed"),
    }
}

async fn post_with_holder(registered: bool, indices: Value) -> (Setup, Identifier) {
    let previous = PlatformVersion::get(15).unwrap();
    let mut setup = Setup::new_at_with(Some(moderators_without_lists()), previous, |contract| {
        let mut schema = post_schema_with(platform_value!({
            "transferable": 1,
            "documentsMutable": true,
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
                "note": { "type": "string", "maxLength": 63, "position": 1 }
            },
            "moderatorAbilities": {
                "delete": true,
                "deleteRefundsOwner": true,
                "changeFields": ["note"]
            }
        }));
        if indices != platform_value!([]) {
            schema.insert("indices".to_string(), indices).unwrap();
        }
        add_document_type(contract, POST, schema)
    })
    .await;
    setup.platform = setup.platform.with_no_core_masternodes();
    let drive = &setup.platform.drive;
    let transaction = drive.grove.start_transaction();
    let holder = if registered {
        setup.stranger.id()
    } else {
        UNREGISTERED
    };
    let (post, create) =
        create_with(&setup, &setup.user, POST, vec![("text", "post".into())]).await;
    let note = setup
        .moderate(&setup.moderator, change_note(post.id(), "a".repeat(60)))
        .await;
    assert_success(&setup.process(&create, &transaction));
    assert_success(&setup.process(&note, &transaction));
    let mut post = setup
        .stored_document(POST, post.id(), Some(&transaction))
        .unwrap();
    post.increment_revision().unwrap();
    let transfer = BatchTransition::new_document_transfer_transition_from_document(
        post.clone(),
        setup.contract.document_type_for_name(POST).unwrap(),
        holder,
        &setup.user.key,
        setup.user.contract_nonce(),
        0,
        None,
        &setup.user.signer,
        previous,
        None,
    )
    .await
    .unwrap();
    assert_success(&setup.process(&transfer, &transaction));
    setup.commit(transaction);
    assert_eq!(
        setup
            .stored_document(POST, post.id(), None)
            .unwrap()
            .owner_id(),
        holder
    );

    (setup, post.id())
}

fn upgrade(setup: &Setup) -> PlatformState {
    let platform = &setup.platform;
    let drive = &platform.drive;
    let previous = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    let state = platform.state.load();
    let block = BlockInfo {
        time_ms: BLOCK_TIME_MS,
        ..Default::default()
    };
    let mut upgraded = PlatformState::clone(&state);
    upgraded.set_current_protocol_version_in_consensus(latest.protocol_version);
    let transaction = drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &state,
            &mut upgraded,
            &block,
            &transaction,
            previous.protocol_version,
            latest,
        )
        .unwrap();
    drive
        .commit_transaction(transaction, &latest.drive)
        .unwrap();

    upgraded
}

fn apply_block(setup: &Setup, write: StateTransition, state: &PlatformState) -> FeeResult {
    apply_block_at(setup, write, state, BLOCK_TIME_MS)
}

pub(super) fn apply_block_at(
    setup: &Setup,
    write: StateTransition,
    state: &PlatformState,
    time_ms: TimestampMillis,
) -> FeeResult {
    let version = state.current_platform_version().unwrap();
    let platform = &setup.platform;
    let drive = &platform.drive;
    let block = BlockInfo {
        time_ms,
        ..Default::default()
    };
    let storage_pool = 100_000_000;
    let pool = update_storage_fee_distribution_pool_operation(storage_pool).unwrap();
    drive
        .grove_apply_batch(
            GroveDbOpBatch::from_operations(vec![pool]),
            false,
            None,
            &version.drive,
        )
        .unwrap();
    // Include all fixture identities and any pool credits from the team election.
    let opening = drive
        .calculate_total_credits_balance(None, &version.drive)
        .unwrap();
    let credits = u64::try_from(opening.total_identity_balances + opening.total_in_pools).unwrap();
    drive.add_to_system_credits(credits, None, version).unwrap();
    let (mut results, _) = process_state_transitions_with_results(platform, &[write], block, state);
    assert_eq!(results.len(), 1);
    assert!(drive
        .calculate_total_credits_balance(None, &version.drive)
        .unwrap()
        .ok()
        .unwrap());
    match results.pop().unwrap() {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
        other => panic!("expected a successful write, got {other:?}"),
    }
}

async fn apply_write(setup: &Setup, action: ContractUserModerationAction) -> FeeResult {
    let write = setup.moderate(&setup.moderator, action).await;
    let moderator_before = setup.balance(setup.moderator.id(), None);
    let fee_result = apply_block(setup, write, &upgrade(setup));
    assert!(fee_result.processing_fee > 0);
    assert_eq!(
        moderator_before - setup.balance(setup.moderator.id(), None),
        fee_result.total_base_fee()
    );
    fee_result
}

/// Drive's refund before fee settlement, in a transaction dropped without committing.
pub(super) fn preview_delete(
    setup: &Setup,
    document_type: &str,
    id: Identifier,
    platform_version: &PlatformVersion,
) -> FeeResult {
    let drive = &setup.platform.drive;
    let preview = drive.grove.start_transaction();
    drive
        .delete_document_for_contract(
            id,
            &setup.contract,
            document_type,
            BlockInfo::default(),
            true,
            Some(&preview),
            platform_version,
        )
        .unwrap()
}

fn assert_forfeited(setup: &Setup, fee: &FeeResult) {
    assert_eq!(fee.fee_refunds, Default::default());
    assert_eq!(
        setup
            .platform
            .drive
            .fetch_identity_balance(UNREGISTERED.to_buffer(), None, PlatformVersion::latest())
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn should_forfeit_an_unregistered_holders_refund_on_deletion() {
    let (setup, id) = post_with_holder(false, platform_value!([])).await;
    let fee = apply_write(&setup, delete_action(POST, id)).await;
    assert_forfeited(&setup, &fee);
    assert_eq!(setup.stored_document(POST, id, None), None);
}

#[tokio::test]
async fn should_forfeit_an_unregistered_holders_refund_on_a_smaller_field() {
    let (setup, id) = post_with_holder(false, platform_value!([])).await;
    let fee = apply_write(&setup, change_note(id, "b".into())).await;
    assert_forfeited(&setup, &fee);
    let stored = setup.stored_document(POST, id, None).unwrap();
    assert_eq!(
        stored.properties().get("note"),
        Some(&Value::Text("b".into()))
    );
    assert_eq!(stored.owner_id(), UNREGISTERED);
}

#[tokio::test]
async fn should_refund_a_registered_holder_on_deletion() {
    let (setup, id) = post_with_holder(true, platform_value!([])).await;
    let holder = setup.stranger.id();
    let before = setup.balance(holder, None);
    let fee = apply_write(&setup, delete_action(POST, id)).await;
    let refund = fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(holder)
        .unwrap();
    assert!(refund > 0);
    assert_eq!(setup.balance(holder, None) - before, refund);
    assert_eq!(setup.stored_document(POST, id, None), None);
}

#[tokio::test]
async fn should_refund_a_registered_holder_on_a_smaller_field() {
    let (setup, id) = post_with_holder(true, platform_value!([])).await;
    let holder = setup.stranger.id();
    let before = setup.balance(holder, None);
    let fee = apply_write(&setup, change_note(id, "b".into())).await;
    let refund = fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(holder)
        .unwrap();
    assert!(refund > 0);
    assert_eq!(setup.balance(holder, None) - before, refund);
}

#[tokio::test]
async fn should_pay_only_the_registered_index_recipient_on_moderator_deletion() {
    let (setup, id) = post_with_holder(
        false,
        platform_value!([
            { "name": "byOwner", "properties": [{ "$ownerId": "asc" }] },
            { "name": "byText", "properties": [{ "text": "asc" }] }
        ]),
    )
    .await;
    let holder = setup.user.id();
    let before = setup.balance(holder, None);
    let fee = apply_write(&setup, delete_action(POST, id)).await;
    assert_eq!(fee.fee_refunds.0.len(), 1);
    let refund = fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(holder)
        .unwrap();
    assert!(refund > 0);
    assert_eq!(setup.balance(holder, None) - before, refund);
    assert_eq!(setup.stored_document(POST, id, None), None);
}

#[tokio::test]
async fn should_check_the_index_subtree_recipient_when_an_owner_deletes_the_last_post() {
    let (setup, first) = post_with_holder(
        false,
        platform_value!([{ "name": "byText", "properties": [{ "text": "asc" }] }]),
    )
    .await;
    let previous = PlatformVersion::get(15).unwrap();
    let drive = &setup.platform.drive;
    let mut original = setup.stored_document(POST, first, None).unwrap();
    original.set("text", Value::Text("shared".into()));
    original.increment_revision().unwrap();
    // Two documents share the subtree created under the first document's storage flags.
    drive
        .update_document_for_contract(
            &original,
            &setup.contract,
            setup.contract.document_type_for_name(POST).unwrap(),
            Some(UNREGISTERED.to_buffer()),
            BlockInfo::default(),
            true,
            Some(Cow::Owned(StorageFlags::new_single_epoch(
                0,
                Some(UNREGISTERED.to_buffer()),
            ))),
            None,
            previous,
        )
        .unwrap();
    let (second, create) =
        create_with(&setup, &setup.user, POST, vec![("text", "shared".into())]).await;
    let transaction = drive.grove.start_transaction();
    assert_success(&setup.process(&create, &transaction));
    drive
        .delete_document_for_contract(
            first,
            &setup.contract,
            POST,
            BlockInfo::default(),
            true,
            Some(&transaction),
            previous,
        )
        .unwrap();
    setup.commit(transaction);
    let state = upgrade(&setup);
    let raw = preview_delete(&setup, POST, second.id(), PlatformVersion::latest());
    assert!(
        raw.fee_refunds
            .calculate_refunds_amount_for_identity(UNREGISTERED)
            .unwrap()
            > 0
    );
    let before = setup.balance(setup.user.id(), None);
    let delete = own_post_deletion(&setup, &setup.user, second.clone()).await;
    let fee = apply_block(&setup, delete, &state);
    assert_eq!(fee.fee_refunds.0.len(), 1);
    let refund = fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(setup.user.id())
        .unwrap();
    assert!(refund > 0);
    assert_eq!(
        refund,
        raw.fee_refunds
            .calculate_refunds_amount_for_identity(setup.user.id())
            .unwrap()
    );
    assert_eq!(
        setup.balance(setup.user.id(), None) + fee.total_base_fee(),
        before + refund
    );
    assert_eq!(setup.stored_document(POST, second.id(), None), None);
}

#[tokio::test]
async fn should_preserve_the_registered_refund_at_protocol_version_15() {
    let (setup, id) = post_with_holder(true, platform_value!([])).await;
    let delete = setup
        .moderate(&setup.moderator, delete_action(POST, id))
        .await;
    let holder = setup.stranger.id();
    let before = setup.balance(holder, None);
    let raw = preview_delete(&setup, POST, id, PlatformVersion::get(15).unwrap());
    let fee = apply_block(&setup, delete, &setup.platform.state.load());
    assert_eq!(fee.fee_refunds, raw.fee_refunds);
    let refund = fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(holder)
        .unwrap();
    assert!(refund > 0);
    assert_eq!(setup.balance(holder, None) - before, refund);
}

#[tokio::test]
async fn should_reserve_the_document_and_index_recipient_reads_in_check_tx() {
    let (setup, id) = post_with_holder(
        false,
        platform_value!([
            { "name": "byOwner", "properties": [{ "$ownerId": "asc" }] },
            { "name": "byText", "properties": [{ "text": "asc" }] }
        ]),
    )
    .await;
    let state = upgrade(&setup);
    let delete = setup
        .moderate(&setup.moderator, delete_action(POST, id))
        .await;
    // One primary entry and at most four elements per indexed property.
    assert_check_tx_refund_reads(&setup, &state, &delete, 9);
}

pub(super) fn assert_check_tx_refund_reads(
    setup: &Setup,
    state: &PlatformState,
    transition: &StateTransition,
    expected_reads: u64,
) {
    let version = state.current_platform_version().unwrap();
    let platform = &setup.platform;
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    for level in [FirstTimeCheck, CheckTxLevel::Recheck] {
        let event = state_transition_to_execution_event_for_check_tx(
            &platform_ref,
            transition,
            Default::default(),
            level,
            &platform.check_tx_proof_verifier,
            version,
        )
        .unwrap()
        .into_data()
        .unwrap()
        .unwrap()
        .event;
        let block = state.last_block_info();
        let estimate = platform
            .validate_fees_of_event(&event, block, None, version)
            .unwrap()
            .into_data()
            .unwrap();
        let ExecutionEvent::Paid {
            operations,
            execution_operations,
            ..
        } = event
        else {
            panic!("expected a paid deletion");
        };
        let mut base = platform
            .drive
            .apply_drive_operations(operations, false, block, None, version)
            .unwrap();
        ValidationOperation::add_many_to_fee_result(&execution_operations, &mut base, version)
            .unwrap();
        let cost = version
            .fee_version
            .processing
            .fetch_identity_balance_processing_cost;
        assert_eq!(
            estimate.processing_fee - base.processing_fee,
            expected_reads * cost,
            "{level:?}"
        );
    }
}
