//! A refusal that a verified receipt proves Platform charged for settles a submission only for
//! the kinds whose flows can account for its charge, whichever way the receipt arrived: in the
//! wait's answer or from the block that holds the transition.

use super::state_before_block_tests::{
    answer, one_attempt, receipt, sdk, transfer, HEIGHT, RECEIPT_FEE,
};
use super::tests::document_create;
use super::{BroadcastStateTransition, TransitionSubmission};
use crate::platform::transition::batch::VerifiedTransactionReceipt;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_blocks_request::{self, GetBlocksRequestV0};
use dapi_grpc::platform::v0::get_blocks_response::{self, GetBlocksResponseV0};
use dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
    GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{
    Committed, Pending, Status as NodeStatus,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::{
    GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitResult,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionResponse, GetBlocksRequest, GetBlocksResponse,
    GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::consensus::ConsensusError;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::smart_contract::action::{ContractMethodCall, SmartContractAction};
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    self, AffectedState, ExecutionProved,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
use drive_proof_verifier::block_proof::fixtures::block_answer;
use rs_dapi_client::ExecutionResponse;

/// Where the receipt that proves the refusal comes from.
#[derive(Clone, Copy, Debug)]
enum ReceiptFrom {
    /// The wait's answer carries it.
    Answer,
    /// The answer carries none; the block the node reports holds the transition with the code.
    Block,
}

/// Every way a proved refusal reaches a wait: where its receipt comes from, and what the wait
/// asks of the result.
const WAITS: [(ReceiptFrom, StateTransitionProofGuarantee); 4] = [
    (ReceiptFrom::Answer, ExecutionProved),
    (ReceiptFrom::Block, ExecutionProved),
    (ReceiptFrom::Answer, AffectedState),
    (ReceiptFrom::Block, AffectedState),
];

fn cause() -> ConsensusError {
    IdentityNotFoundError::new(Identifier::from([1; 32])).into()
}

/// The fee the result of the block [`expect_block_holding`] reads records for the transition.
const BLOCK_FEE: i64 = 5;

/// The receipt that proves the refusal, as it comes `from` where it says: the block at
/// [`HEIGHT`] holds the transition with [`cause`]'s code, and its result records the fee of the
/// block the answer or the lookup carries.
fn proved_receipt(from: ReceiptFrom) -> VerifiedTransactionReceipt {
    VerifiedTransactionReceipt {
        block_height: HEIGHT,
        code: cause().code(),
        gas_used: match from {
            ReceiptFrom::Answer => RECEIPT_FEE,
            ReceiptFrom::Block => BLOCK_FEE,
        },
    }
}

fn asset_lock_create() -> StateTransition {
    StateTransition::IdentityCreate(IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
        signature: vec![7; 65].into(),
        ..Default::default()
    }))
}

fn asset_lock_top_up() -> StateTransition {
    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
        signature: vec![7; 65].into(),
        ..Default::default()
    }))
}

fn address_funded_create() -> StateTransition {
    StateTransition::IdentityCreateFromAddresses(IdentityCreateFromAddressesTransition::V0(
        IdentityCreateFromAddressesTransitionV0::default(),
    ))
}

fn contract_update() -> StateTransition {
    let version = PlatformVersion::latest();
    let contract = load_system_data_contract(SystemDataContract::DPNS, version).unwrap();
    DataContractUpdateTransition::try_from_platform_versioned((contract, 1), version)
        .unwrap()
        .into()
}

fn contract_call() -> StateTransition {
    StateTransition::SmartContract(SmartContractTransition::V0(SmartContractTransitionV0 {
        owner_id: Identifier::from([1; 32]),
        data_contract_id: Identifier::from([2; 32]),
        identity_contract_nonce: 1,
        action: SmartContractAction::Call(ContractMethodCall {
            method: "count.add".to_string(),
            version: None,
            arguments: vec![0].into(),
            deposits: vec![],
            rights: vec![],
            max_units: 1,
            max_fee: 1,
        }),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: vec![7; 65].into(),
    }))
}

fn batch() -> StateTransition {
    document_create(Identifier::from([5; 32]), "note")
}

fn identity_update() -> StateTransition {
    StateTransition::IdentityUpdate(
        IdentityUpdateTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            revision: 2,
            nonce: 1,
            disable_public_keys: vec![3],
            signature: vec![7; 65].into(),
            ..Default::default()
        }
        .into(),
    )
}

fn key_limits_update() -> StateTransition {
    StateTransition::IdentityKeyLimitsUpdate(
        IdentityKeyLimitsUpdateTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            nonce: 1,
            key_id: 3,
            total_budget: Some(1_000),
            signature: vec![7; 65].into(),
            ..Default::default()
        }
        .into(),
    )
}

fn moderation() -> StateTransition {
    StateTransition::ContractUserModeration(
        ContractUserModerationTransitionV0 {
            owner_id: Identifier::from([1; 32]),
            identity_contract_nonce: 1,
            signature: vec![7; 65].into(),
            ..Default::default()
        }
        .into(),
    )
}

fn fee_claim() -> StateTransition {
    StateTransition::ContractFeeClaim(
        ContractFeeClaimTransitionV0 {
            owner_id: Identifier::from([1; 32]),
            identity_contract_nonce: 1,
            signature: vec![7; 65].into(),
            ..Default::default()
        }
        .into(),
    )
}

/// The node's answer: `transition` refused in its block with [`cause`]'s code, with the receipt
/// that proves it when `from` is [`ReceiptFrom::Answer`].
fn refused(
    transition: &StateTransition,
    from: ReceiptFrom,
) -> WaitForStateTransitionResultResponseV1 {
    let cause = cause();
    WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: cause.code(),
            message: "identity not found".into(),
            data: cause
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap(),
            item_index: None,
        })),
        transaction_receipt: matches!(from, ReceiptFrom::Answer)
            .then(|| receipt(transition, cause.code())),
        ..Default::default()
    }
}

fn response<T>(inner: T) -> ExecutionResponse<T> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1:9000".parse().unwrap(),
    }
}

/// The node reports `transition` with `status` when the SDK asks where it is.
async fn expect_status(sdk: &Sdk, transition: &StateTransition, status: NodeStatus) {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    let request = GetRecentStateTransitionStatusRequest {
        version: Some(StatusRequestVersion::V0(
            GetRecentStateTransitionStatusRequestV0 {
                state_transition_hash: submission.id().to_vec(),
            },
        )),
    };
    let answer = GetRecentStateTransitionStatusResponse {
        version: Some(StatusResponseVersion::V0(
            GetRecentStateTransitionStatusResponseV0 {
                status: Some(status),
                metadata: None,
            },
        )),
    };
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &Ok(response(answer)))
        .unwrap();
}

/// The node reports `transition` committed at [`HEIGHT`], and the proved block holds it with
/// `code` and the fee [`BLOCK_FEE`]: what a lookup of its receipt reads.
async fn expect_block_holding(sdk: &Sdk, transition: &StateTransition, code: u32) {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    let transaction = submission.request().state_transition.clone();
    expect_status(
        sdk,
        transition,
        NodeStatus::Committed(Committed {
            height: HEIGHT,
            error: None,
        }),
    )
    .await;
    let blocks = GetBlocksRequest {
        version: Some(get_blocks_request::Version::V0(GetBlocksRequestV0 {
            start_height: HEIGHT,
            count: 1,
            prove: true,
        })),
    };
    let block = block_answer(HEIGHT, &[(transaction, code, vec![], BLOCK_FEE)]);
    let mut dapi = sdk.mock_dapi().lock().await;
    dapi.expect(
        &blocks,
        &Ok(response(GetBlocksResponse {
            version: Some(get_blocks_response::Version::V0(GetBlocksResponseV0 {
                blocks: vec![block],
            })),
        })),
    )
    .unwrap();
}

/// An SDK whose send of `transition` is answered with its refusal in its block with
/// [`cause`]'s code, the answer carrying the receipt when `from` is [`ReceiptFrom::Answer`]; and
/// the settings to send it with. Nothing answers a lookup of the receipt yet.
async fn refusing_sdk(transition: &StateTransition, from: ReceiptFrom) -> (Sdk, PutSettings) {
    let sdk = sdk();
    let settings = one_attempt(None);
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            submission.request(),
            &Ok(response(BroadcastStateTransitionResponse {})),
        )
        .unwrap();
    answer(&sdk, transition, Some(&settings), refused(transition, from)).await;
    (sdk, settings)
}

/// Send `transition` and wait for what `require` asks of its result, the node refusing it in its
/// block with [`cause`]'s code and the receipt coming `from` where it says.
async fn send_and_wait(
    transition: &StateTransition,
    from: ReceiptFrom,
    require: StateTransitionProofGuarantee,
) -> Error {
    let (sdk, settings) = refusing_sdk(transition, from).await;
    if matches!(from, ReceiptFrom::Block) {
        expect_block_holding(&sdk, transition, cause().code()).await;
    }
    transition
        .broadcast_and_wait_for_outcome(&sdk, require, Some(settings))
        .await
        .expect_err("refused in its block")
}

/// Send `transition` on its own, then wait for what `require` asks of its result in a separate
/// call, the node refusing it in its block with [`cause`]'s code and the receipt coming `from`
/// where it says: what a caller that broadcasts first and waits later gets.
async fn send_then_wait(
    transition: &StateTransition,
    from: ReceiptFrom,
    require: StateTransitionProofGuarantee,
) -> Error {
    let (sdk, settings) = refusing_sdk(transition, from).await;
    if matches!(from, ReceiptFrom::Block) {
        expect_block_holding(&sdk, transition, cause().code()).await;
    }
    transition
        .broadcast(&sdk, Some(settings))
        .await
        .expect("the node takes the transition");
    transition
        .wait_for_outcome(&sdk, require, Some(settings))
        .await
        .expect_err("refused in its block")
}

/// Asset-lock and address-funded flows read a returned refusal as one that charged nothing, and
/// a payment of an identity's credits is not among the kinds that settle a paid refusal: a wait
/// for any of them, strict or for the affected state, stays unconfirmed when a receipt proves the
/// refusal paid, whether its answer or its block carried the receipt. The receipt the answer
/// carried is kept inside the unconfirmed error; no block is read for these kinds, so a refusal
/// whose answer carried none has none.
#[tokio::test]
async fn should_keep_a_proved_paid_refusal_unconfirmed_for_kinds_that_cannot_account_for_it() {
    let kinds = [
        ("asset-lock identity create", asset_lock_create()),
        ("asset-lock identity top-up", asset_lock_top_up()),
        ("address-funded identity create", address_funded_create()),
        ("credit transfer", transfer()),
    ];
    for (kind, transition) in kinds {
        for (from, require) in WAITS {
            let error = send_and_wait(&transition, from, require).await;

            assert!(
                error.is_state_transition_result_unconfirmed(),
                "{kind}, {require:?}, receipt from the {from:?}: {error:?}"
            );
            assert!(error.consensus_error().is_none(), "{kind}: {error:?}");
            let kept = matches!(from, ReceiptFrom::Answer).then(|| proved_receipt(from));
            assert_eq!(
                error.refusal_receipt(),
                kept.as_ref(),
                "{kind}, {require:?}, receipt from the {from:?}"
            );
        }
    }
}

/// The paid refusal of a change an identity signs and pays for itself moves nothing but its
/// balance and the nonce the SDK already moved past: a receipt that proves it settles a wait as
/// Platform's verdict, whether the wait's answer or the block carried the receipt. A strict wait
/// and one for the affected state, which the typed writes of most of these kinds use, settle it
/// alike. The settled refusal carries the receipt that proves it, from wherever it came.
#[tokio::test]
async fn should_settle_a_proved_paid_refusal_of_a_change_its_identity_pays_for() {
    let kinds = [
        ("document batch", batch()),
        ("data contract update", contract_update()),
        ("identity update", identity_update()),
        ("key limits update", key_limits_update()),
        ("contract moderation", moderation()),
        ("contract fee claim", fee_claim()),
        ("contract call", contract_call()),
    ];
    for (kind, transition) in kinds {
        for (from, require) in WAITS {
            let error = send_and_wait(&transition, from, require).await;

            assert!(
                matches!(&error, Error::StateTransitionBroadcastError(refusal) if refusal.code == cause().code()),
                "{kind}, {require:?}, receipt from the {from:?}: {error:?}"
            );
            assert_eq!(error.consensus_error(), Some(&cause()), "{kind}");
            assert_eq!(
                error.refusal_receipt(),
                Some(&proved_receipt(from)),
                "{kind}, {require:?}, receipt from the {from:?}"
            );
        }
    }
}

/// An identity update has no typed write of its own in this SDK: it is sent through
/// [`BroadcastStateTransition`]. Each of its typed forms, the plain ones and their
/// `_with_wait_result` twins, strict and for the affected state, ends a proved paid refusal as
/// Platform's settled refusal, with the receipt of it.
#[tokio::test]
async fn should_return_the_receipt_of_a_refused_identity_update_through_each_typed_form() {
    let transition = identity_update();
    for form in 0..4 {
        let (sdk, settings) = refusing_sdk(&transition, ReceiptFrom::Answer).await;
        let settings = Some(settings);
        let error = match form {
            0 => transition
                .broadcast_and_wait::<StateTransitionProofResult>(&sdk, settings)
                .await
                .map(|_| ()),
            1 => transition
                .broadcast_and_wait_with_wait_result::<StateTransitionProofResult>(&sdk, settings)
                .await
                .map(|_| ()),
            2 => transition
                .broadcast_and_wait_for_affected_state::<StateTransitionProofResult>(
                    &sdk, settings,
                )
                .await
                .map(|_| ()),
            _ => transition
                .broadcast_and_wait_for_affected_state_with_wait_result::<
                    StateTransitionProofResult,
                >(&sdk, settings)
                .await
                .map(|_| ()),
        }
        .expect_err("refused in its block");

        assert!(
            matches!(&error, Error::StateTransitionBroadcastError(refusal) if refusal.code == cause().code()),
            "form {form}: {error:?}"
        );
        assert_eq!(
            error.refusal_receipt(),
            Some(&proved_receipt(ReceiptFrom::Answer)),
            "form {form}"
        );
    }
}

/// A refusal of a kind that settles, whose answer carries no receipt and whose block the node
/// cannot name (it reports the transition still pending), carries no receipt: it stays
/// unconfirmed, strict wait or not.
#[tokio::test]
async fn should_return_no_receipt_when_nothing_proves_the_refusal() {
    let transition = contract_update();
    for require in [ExecutionProved, AffectedState] {
        let (sdk, settings) = refusing_sdk(&transition, ReceiptFrom::Block).await;
        expect_status(&sdk, &transition, NodeStatus::Pending(Pending {})).await;

        let error = transition
            .broadcast_and_wait_for_outcome(&sdk, require, Some(settings))
            .await
            .expect_err("refused in its block");

        assert!(
            error.is_state_transition_result_unconfirmed(),
            "{require:?}: {error:?}"
        );
        assert!(error.consensus_error().is_none(), "{require:?}");
        assert_eq!(error.refusal_receipt(), None, "{require:?}");
    }
}

/// A block that holds the transition with another code than the node reported (another
/// refusal, or an execution with code 0) does not prove the refusal the error describes: no
/// receipt is attached to it, and it stays unconfirmed, strict wait or not.
#[tokio::test]
async fn should_attach_no_receipt_whose_code_differs_from_the_reported_refusal() {
    let transition = contract_update();
    for code in [cause().code() + 1, 0] {
        for require in [ExecutionProved, AffectedState] {
            let (sdk, settings) = refusing_sdk(&transition, ReceiptFrom::Block).await;
            expect_block_holding(&sdk, &transition, code).await;

            let error = transition
                .broadcast_and_wait_for_outcome(&sdk, require, Some(settings))
                .await
                .expect_err("refused in its block");

            assert!(
                error.is_state_transition_result_unconfirmed(),
                "code {code}, {require:?}: {error:?}"
            );
            assert_eq!(error.refusal_receipt(), None, "code {code}, {require:?}");
        }
    }
}

/// A wait after a separate broadcast settles a proved paid refusal exactly as a combined
/// broadcast and wait does: as Platform's refusal, with its receipt, only for the kinds whose
/// flows account for its charge, and unconfirmed with the same receipt inside for the others,
/// whether the answer or the block carried the receipt and whatever the wait asks.
///
/// One difference stays, as for every other failure of a wait on its own: a strict wait whose
/// refusal nothing proved returns `ExecutionNotProved` itself, where the combined call, which
/// sent the transition in the same call, returns it inside `StateTransitionResultUnconfirmed`.
/// Neither carries a receipt or a consensus verdict.
#[tokio::test]
async fn should_settle_a_paid_refusal_after_a_separate_broadcast_as_the_combined_call_does() {
    let kinds = [
        ("asset-lock identity create", asset_lock_create(), false),
        ("asset-lock identity top-up", asset_lock_top_up(), false),
        (
            "address-funded identity create",
            address_funded_create(),
            false,
        ),
        ("credit transfer", transfer(), false),
        ("document batch", batch(), true),
        ("data contract update", contract_update(), true),
        ("identity update", identity_update(), true),
        ("key limits update", key_limits_update(), true),
        ("contract moderation", moderation(), true),
        ("contract fee claim", fee_claim(), true),
    ];
    for (kind, transition, settles) in kinds {
        for (from, require) in WAITS {
            let combined = send_and_wait(&transition, from, require).await;
            let alone = send_then_wait(&transition, from, require).await;
            let at = format!("{kind}, {require:?}, receipt from the {from:?}");

            let settled = |error: &Error| matches!(error, Error::StateTransitionBroadcastError(_));
            assert_eq!(settled(&alone), settled(&combined), "{at}: {alone:?}");
            assert_eq!(settled(&alone), settles, "{at}: {alone:?}");
            assert_eq!(alone.refusal_receipt(), combined.refusal_receipt(), "{at}");
            assert_eq!(alone.consensus_error(), combined.consensus_error(), "{at}");
            if settles {
                assert_eq!(alone.refusal_receipt(), Some(&proved_receipt(from)), "{at}");
            } else if matches!(from, ReceiptFrom::Answer) {
                assert!(
                    alone.is_state_transition_result_unconfirmed(),
                    "{at}: {alone:?}"
                );
                assert_eq!(alone.refusal_receipt(), Some(&proved_receipt(from)), "{at}");
            } else if require == AffectedState {
                assert!(
                    alone.is_state_transition_result_unconfirmed(),
                    "{at}: {alone:?}"
                );
            } else {
                assert!(
                    matches!(alone, Error::ExecutionNotProved(_)),
                    "{at}: {alone:?}"
                );
            }
        }
    }
}
