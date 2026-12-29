//! In-memory transport fixtures for the real public combined put methods.
use super::{SdkBuilder, SdkInstance};
use crate::platform::transition::batch::VerifiedTransactionReceipt;
use crate::platform::transition::broadcast::{
    default_wait_request, StateBeforeBlock, StateBeforeBlockVerification, TypedWaitResult,
};
use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitResult, TransactionReceipt,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateBeforeBlock as StateBeforeBlockInResponse, WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, WaitForStateTransitionResultRequest,
    WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::Status;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contract::document_type::DocumentType;
use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::state_transition::proof_result::{
    BatchItemResult, EntryState, StateEntry, StateKey, StateTransitionProofOutcome,
    StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::block_proof::fixtures::{
    owner_answer, state_proofs_around, TestQuorum, CHAIN_ID,
};
use drive_proof_verifier::types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{DapiClientError, ExecutionError, ExecutionResponse, RequestSettings};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
pub(crate) struct CountingSigner(pub AtomicUsize);
#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for CountingSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![7; 65].into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("identity-key operation never requests an address witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

pub(crate) struct PutFixture {
    pub sdk: Sdk,
    pub document: Document,
    pub document_type: DocumentType,
    pub contract: DataContract,
    pub key: IdentityPublicKey,
    pub signer: CountingSigner,
}

impl PutFixture {
    pub async fn new() -> Self {
        let version = PlatformVersion::latest();
        let mut sdk = SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .unwrap();
        let contract = load_system_data_contract(SystemDataContract::DPNS, version).unwrap();
        let document_type = contract.document_type_cloned_for_name("preorder").unwrap();
        let mut document = document_type.random_document(Some(1), version).unwrap();
        document.set_revision(Some(2));
        let key =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
                .unwrap()
                .0;
        for owner in [
            document.owner_id(),
            contract.owner_id(),
            Identifier::new([9; 32]),
        ] {
            sdk.mock()
                .expect_fetch(owner, Some(IdentityNonceFetcher(0)))
                .await
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    (owner, contract.id()),
                    Some(IdentityContractNonceFetcher(0)),
                )
                .await
                .unwrap();
        }
        Self {
            sdk,
            document,
            document_type,
            contract,
            key,
            signer: CountingSigner::default(),
        }
    }

    /// The id of the contract a new fixture holds.
    pub fn new_contract_id() -> Identifier {
        SystemDataContract::DPNS.id()
    }

    pub fn settings() -> Option<PutSettings> {
        Some(PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    /// Preparation is local; use a fresh nonce cache before invoking the public method so
    /// the independently repeated preparation must produce exactly the same bytes.
    pub async fn expect_submission(
        &mut self,
        transition: &StateTransition,
        status: Status,
    ) -> (
        BroadcastStateTransitionRequest,
        WaitForStateTransitionResultRequest,
    ) {
        self.sdk = Self::new().await.sdk;
        self.signer.0.store(0, Ordering::SeqCst);
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        let wait = default_wait_request(transition.transaction_id().unwrap(), self.sdk.version());
        let SdkInstance::Mock { dapi, .. } = &self.sdk.inner else {
            unreachable!()
        };
        let mut dapi = dapi.lock().await;
        dapi.expect(
            &broadcast,
            &Err(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Transport(TransportError::Grpc(status)),
                address: None,
                retries: 0,
            }),
        )
        .unwrap();
        // An empty response is never valid proof. Reaching it must fail closed,
        // while its request hash proves we waited for the original signed bytes.
        dapi.expect(
            &wait,
            &Ok(ExecutionResponse {
                inner: WaitForStateTransitionResultResponse::default(),
                retries: 0,
                address: "http://127.0.0.1".parse().unwrap(),
            }),
        )
        .unwrap();
        (broadcast, wait)
    }

    pub async fn assert_calls(
        &self,
        requests: &(
            BroadcastStateTransitionRequest,
            WaitForStateTransitionResultRequest,
        ),
        expected_waits: usize,
        result: Result<(), Error>,
    ) {
        assert!(
            result.is_err(),
            "an acknowledgement or invalid proof cannot become success"
        );
        let SdkInstance::Mock { dapi, .. } = &self.sdk.inner else {
            unreachable!()
        };
        let dapi = dapi.lock().await;
        assert_eq!(
            dapi.request_count(&requests.0),
            1,
            "submit the originally signed bytes exactly once: {result:?}"
        );
        assert_eq!(
            dapi.request_count(&requests.1),
            expected_waits,
            "poll the original transition hash only when appropriate"
        );
        assert_eq!(
            self.signer.0.load(Ordering::SeqCst),
            1,
            "the public operation must sign once"
        );
        if expected_waits == 1 {
            assert!(
                !matches!(result, Err(Error::AlreadyExists(_))),
                "return the failed proof, not the ambiguous relay acknowledgement"
            );
        }
    }
}

/// Makes the mock DAPI refuse `request` with a plain (not possibly accepted)
/// "mempool is full" error, the one answer that ends a submission without a
/// result wait. Any other broadcast finds no expectation.
pub(crate) async fn expect_refused_broadcast(sdk: &Sdk, request: &BroadcastStateTransitionRequest) {
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            request,
            &Err(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Transport(TransportError::Grpc(
                    Status::resource_exhausted("mempool is full"),
                )),
                address: None,
                retries: 0,
            }),
        )
        .unwrap();
}

/// How many times the mock DAPI received `request`.
pub(crate) async fn broadcast_count(sdk: &Sdk, request: &BroadcastStateTransitionRequest) -> usize {
    sdk.mock_dapi().lock().await.request_count(request)
}

/// Witnesses every input address with fixed bytes, a P2PKH signature, so that a test can build
/// the exact transition the SDK sends.
#[derive(Debug)]
pub(crate) struct FixedAddressWitnesses;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for FixedAddressWitnesses {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(BinaryData::new(vec![7; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: BinaryData::new(vec![7; 65]),
        })
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

/// What the proof of the state before an identity create's block holds of the identity's
/// balance and revision, the keys the reader names for them: absent, as no identity was there
/// yet. No owner's balance is read beside them.
pub(crate) fn no_identity_before(identity_id: Identifier) -> StateBefore {
    StateBefore::of(StateTransitionProofResult::VerifiedStateEntries(vec![
        StateEntry {
            key: StateKey::IdentityCreditBalance { identity_id },
            state: EntryState::Absent,
        },
        StateEntry {
            key: StateKey::IdentityRevision { identity_id },
            state: EntryState::Absent,
        },
    ]))
}

/// Checks, through the typed result, that the state before an identity create's block shows the
/// identity's balance and revision absent, with no owner's balance beside them.
pub(crate) fn assert_no_identity_before<T>(waited: &TypedWaitResult<T>, identity_id: Identifier) {
    assert!(
        matches!(
            entries_before(waited),
            [
                StateEntry {
                    key: StateKey::IdentityCreditBalance { identity_id: balance_of },
                    state: EntryState::Absent,
                },
                StateEntry {
                    key: StateKey::IdentityRevision { identity_id: revision_of },
                    state: EntryState::Absent,
                },
            ] if *balance_of == identity_id && *revision_of == identity_id
        ),
        "{:?}",
        entries_before(waited)
    );
    assert_eq!(
        waited
            .verified_state_before_block()
            .map(|before| before.owner_balance),
        Some(None)
    );
}

/// The entries of the state before the block `waited` carries, when it is read as entries.
pub(crate) fn entries_before<T>(waited: &TypedWaitResult<T>) -> &[StateEntry] {
    match waited
        .verified_state_before_block()
        .map(|before| &before.state)
    {
        Some(StateTransitionProofResult::VerifiedStateEntries(entries)) => entries,
        other => panic!("expected the state before the block as entries, got {other:?}"),
    }
}

/// The entries of the one item of the batch whose state before the block `waited` carries.
pub(crate) fn batch_item_before<T>(waited: &TypedWaitResult<T>) -> &BatchItemResult {
    match waited
        .verified_state_before_block()
        .map(|before| &before.state)
    {
        Some(StateTransitionProofResult::VerifiedBatchFinalState(batch)) => {
            match batch.items.as_slice() {
                [item] => item,
                items => panic!("expected one batch item, got {}", items.len()),
            }
        }
        other => panic!("expected the state before the block as a batch's, got {other:?}"),
    }
}

/// The block a wait [`expect_executed`] answers reports executed its transition.
pub(crate) const EXECUTED_AT: u64 = 42;

/// The owner's balance the stubbed state before the block of [`expect_executed`] holds, for
/// the kinds whose proof of that state carries one ([`StateBefore::with_owner_balance`]).
pub(crate) const OWNER_BALANCE_BEFORE: Credits = 5_000_000;

/// What the proof of the state before a transition's block holds, as the proof verifier reads
/// it (`Drive::verify_state_transition_prior_state_with_proof`): a batch's as
/// `VerifiedBatchFinalState`, a credit transfer's as `VerifiedBalanceTransfer`, and the kinds
/// read as entries (contracts, votes, address funds, identity creates) as
/// `VerifiedStateEntries`.
pub(crate) struct StateBefore {
    pub state: StateTransitionProofResult,
    pub owner_balance: Option<Credits>,
}

impl StateBefore {
    /// `state`, for a kind whose proof of the state before its block carries no owner's
    /// balance beside it: credit moves, address funds, votes and identity creates.
    pub(crate) fn of(state: StateTransitionProofResult) -> Self {
        Self {
            state,
            owner_balance: None,
        }
    }

    /// `state` with the owner's balance [`OWNER_BALANCE_BEFORE`], for a kind whose proof of
    /// the state before its block carries one: a batch, a contract create or update, an
    /// identity update, a key limits update and a contract moderation.
    pub(crate) fn with_owner_balance(state: StateTransitionProofResult) -> Self {
        Self {
            state,
            owner_balance: Some(OWNER_BALANCE_BEFORE),
        }
    }
}

/// The metadata of a response about block `height` of the test chain.
fn metadata_at(height: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        chain_id: CHAIN_ID.into(),
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    }
}

/// Makes `sdk` verify receipts with the test quorum that signs the blocks
/// [`expect_executed`] answers with.
pub(crate) fn verify_receipts_of_test_quorum(sdk: &Sdk) {
    sdk.set_context_provider(TestQuorum::new())
        .expect("the test quorum is set as the context provider");
}

/// The state before the block [`expect_executed`] answers with, when given `before`: as the
/// proof verifier reads it from block [`EXECUTED_AT`] - 1.
pub(crate) fn verified_state_before(before: StateBefore) -> StateBeforeBlock {
    StateBeforeBlock {
        state: before.state,
        owner_balance: before.owner_balance,
        metadata: metadata_at(EXECUTED_AT - 1),
        proof: Proof::default(),
    }
}

/// Answers the broadcast of `transition` and its wait as a node that executed it in block
/// [`EXECUTED_AT`] does: the answer carries the receipt of its inclusion with code 0, the
/// proof of the state that block left and, when `state_before` is given, the proof of the
/// state the block before it left. The receipt is verified against the bytes sent, so `sdk`
/// must verify with the test quorum ([`verify_receipts_of_test_quorum`]). Only the reading of
/// the two state proofs is stubbed: `outcome` is what the proof of the state after the block
/// holds, and `state_before` what the proof of the state before it holds
/// ([`verified_state_before`]); without it the answer carries no state before the block.
pub(crate) async fn expect_executed(
    sdk: &mut Sdk,
    transition: &StateTransition,
    outcome: StateTransitionProofOutcome,
    state_before: Option<StateBefore>,
) {
    let transaction = transition
        .broadcast_request_for_state_transition()
        .expect("the transition is sent in the legacy form")
        .state_transition;
    let mut block = owner_answer(EXECUTED_AT, &[(transaction, 0, vec![], 123)], &[0]);
    let included = block
        .transactions
        .pop()
        .expect("the block holds the transition");
    let block_proof = block.proof.expect("the block is proved");
    let (before_proof, after_proof) = state_proofs_around(&block_proof);
    let (in_response, read) = match state_before {
        Some(state) => (
            Some(StateBeforeBlockInResponse {
                proof: Some(before_proof),
                metadata: Some(metadata_at(EXECUTED_AT - 1)),
            }),
            StateBeforeBlockVerification::Verified(Box::new(verified_state_before(state))),
        ),
        None => (None, StateBeforeBlockVerification::NotInResponse),
    };
    let answer = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(after_proof)),
        metadata: Some(metadata_at(EXECUTED_AT)),
        state_before_block: in_response,
        transaction_receipt: Some(TransactionReceipt {
            code: 0,
            result_data: included.result_data,
            gas_used: included.gas_used,
            block_proof: Some(block_proof),
            transaction_proof: included.proof,
        }),
        state_after_block: None,
    };
    sdk.mock()
        .expect_wait_with_state_before_block(transition, answer.into(), outcome, read)
        .await
        .expect("the wait is expected");
}

/// The fee in credits the result of the block [`expect_refused`] answers with records for the
/// refused transition.
pub(crate) const REFUSAL_FEE: i64 = 4_321;

/// The consensus error [`expect_refused`] answers with.
pub(crate) fn refusal_cause() -> ConsensusError {
    IdentityNotFoundError::new(Identifier::new([1; 32])).into()
}

/// The receipt [`expect_refused`]'s answer proves: the transition refused in block
/// [`EXECUTED_AT`] with [`refusal_cause`]'s code, for [`REFUSAL_FEE`] credits.
pub(crate) fn refusal_receipt() -> VerifiedTransactionReceipt {
    VerifiedTransactionReceipt {
        block_height: EXECUTED_AT,
        code: refusal_cause().code(),
        gas_used: REFUSAL_FEE,
    }
}

/// Answers the broadcast of `transition` and its wait as a node that saw Platform refuse it in
/// block [`EXECUTED_AT`] answers: the refusal with [`refusal_cause`]'s code and serialized
/// detail, beside the receipt of its inclusion with that code and [`REFUSAL_FEE`]
/// ([`refusal_receipt`]). The receipt is verified against the bytes sent, so `sdk` must verify
/// with the test quorum ([`verify_receipts_of_test_quorum`]).
pub(crate) async fn expect_refused(sdk: &mut Sdk, transition: &StateTransition) {
    let cause = refusal_cause();
    let transaction = transition
        .broadcast_request_for_state_transition()
        .expect("the transition is sent in the legacy form")
        .state_transition;
    let mut block = owner_answer(
        EXECUTED_AT,
        &[(transaction, cause.code(), vec![], REFUSAL_FEE)],
        &[0],
    );
    let included = block
        .transactions
        .pop()
        .expect("the block holds the transition");
    let answer = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: cause.code(),
            message: "identity not found".into(),
            data: cause
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .expect("the cause serializes"),
            item_index: None,
        })),
        transaction_receipt: Some(TransactionReceipt {
            code: cause.code(),
            result_data: included.result_data,
            gas_used: included.gas_used,
            block_proof: block.proof,
            transaction_proof: included.proof,
        }),
        ..Default::default()
    };
    sdk.mock()
        .expect_batch_wait(transition, answer.into(), None)
        .await
        .expect("the wait is expected");
}

/// Checks that `error` is what [`expect_refused`]'s answer ends a write with, keeping
/// [`refusal_receipt`]: Platform's settled refusal when `settles`, and otherwise an unconfirmed
/// error that carries the same receipt inside it and no consensus verdict.
pub(crate) fn assert_refused_with_receipt(error: &Error, settles: bool) {
    assert_eq!(
        error.refusal_receipt(),
        Some(&refusal_receipt()),
        "{error:?}"
    );
    if settles {
        assert!(
            matches!(error, Error::StateTransitionBroadcastError(refusal) if refusal.code == refusal_cause().code()),
            "{error:?}"
        );
        assert_eq!(error.consensus_error(), Some(&refusal_cause()));
        assert!(!error.is_state_transition_result_unconfirmed());
    } else {
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert!(error.consensus_error().is_none(), "{error:?}");
    }
}

/// Checks that `waited` carries what [`expect_executed`] answered: the receipt of the
/// transition's inclusion in block [`EXECUTED_AT`] with code 0, that block's metadata, and
/// the state before it read as `state_before`, or `NotInResponse` without one.
pub(crate) fn assert_answered_wait<T>(
    waited: &TypedWaitResult<T>,
    state_before: Option<StateBefore>,
) {
    assert_eq!(waited.metadata.height, EXECUTED_AT);
    let receipt = waited.receipt.expect("the answer carried a receipt");
    assert_eq!((receipt.block_height, receipt.code), (EXECUTED_AT, 0));
    assert!(waited.is_execution_proved());
    match state_before {
        Some(state) => {
            assert_eq!(
                waited.verified_state_before_block(),
                Some(&verified_state_before(state))
            );
        }
        None => assert_eq!(
            waited.state_before_block,
            StateBeforeBlockVerification::NotInResponse
        ),
    }
}
