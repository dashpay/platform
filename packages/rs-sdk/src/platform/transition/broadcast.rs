use super::batch::VerifiedTransactionReceipt;
use super::broadcast_request::BroadcastRequestForStateTransition;
use super::broadcast_request::{
    checked_broadcast_request, checked_raw_broadcast_request, decode_submission, wait_request,
    wait_request_v1, TransitionSubmission,
};
use super::contract_fee_claim::{
    owner_pot_claim_contract, verify_owner_pot_claim_wait, wait_proof_shows_fee_shares,
};
use super::fee_shares::{fee_shares_requirement, needs_fee_shares};
use super::put_settings::PutSettings;
use crate::error::{StateTransitionBroadcastError, WaitRefusal};
#[cfg(feature = "mocks")]
use crate::mock::MockDashPlatformSdk;
use crate::platform::system_data_contract::UnreadAnswer;
use crate::platform::ProtocolRequirement;
use crate::sdk::quorum_key::{verify_fetching_quorum_keys, KeyFetchFailure};
use crate::sdk::{verifier_version, MetadataArrival};
use crate::sync::retry;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0, wait_for_state_transition_result_response_v1,
};
use dapi_grpc::platform::v0::{
    wait_for_state_transition_result_response, BroadcastStateTransitionRequest,
    BroadcastStateTransitionResponse, ResponseMetadata,
    StateTransitionBroadcastError as StateTransitionBroadcastErrorProto,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::Code;
use dpp::consensus::codes::ErrorWithCode;
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    AffectedState, ExecutionProved,
};
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm, ENVELOPE_MARKER};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::SystemDataContract;
use dpp::version::feature_initial_protocol_versions::{
    IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION, TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
};
use dpp::version::PlatformVersion;
use drive_proof_verifier::{
    verify_state_transition_refusal_around_verified_inclusion, verify_wait_inclusion,
    RefusalStateVerification,
};
pub use drive_proof_verifier::{
    RefusalStateAroundBlock, StateBeforeBlock, StateBeforeBlockVerification,
    StateTransitionResultAroundBlock,
};
#[cfg(target_arch = "wasm32")]
use futures::{
    future::{select, Either},
    pin_mut,
};
#[cfg(target_arch = "wasm32")]
use rs_dapi_client::transport::sleep;
use rs_dapi_client::transport::{TransportError, TransportRequest};
use rs_dapi_client::AddressList;
use rs_dapi_client::CanRetry;
use rs_dapi_client::ExecutionError;
use rs_dapi_client::WrapToExecutionResult;
use rs_dapi_client::{DapiClientError, TenderdashErrorCode};
use rs_dapi_client::{DapiRequest, DapiRequestExecutor, InnerInto, RequestSettings};
use rs_dapi_client::{ExecutionResponse, ExecutionResult};
use std::future::Future;
use std::mem;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use tracing::{debug, trace, warn};

/// Pin the wire version once so a concurrent protocol upgrade cannot change
/// how a response is interpreted after submission.
#[derive(Clone, Copy)]
pub(super) struct WaitPolicy {
    require: StateTransitionProofGuarantee,
    v1: bool,
    /// Whether the network proves the state before a transition's block.
    state_before_block: bool,
}

impl WaitPolicy {
    /// From protocol version 16 every wait uses version 1, which a node serves for every
    /// kind of state transition with the receipt of its inclusion, and can ask for the state
    /// before the transition's block. Below it every wait uses version 0 and asks for
    /// neither, as no node serves them there.
    pub(super) fn new(
        require: StateTransitionProofGuarantee,
        platform_version: &PlatformVersion,
    ) -> Self {
        let v1 = platform_version
            .drive
            .methods
            .prove
            .prove_batch_state_transition
            .is_some();
        let state_before_block = v1
            && platform_version
                .drive
                .methods
                .verify
                .state_transition
                .verify_state_transition_prior_state_with_proof
                .is_some();
        Self {
            require,
            v1,
            state_before_block,
        }
    }

    /// Batch intents track inclusion even for a single item.
    pub(super) fn for_intent(platform_version: &PlatformVersion) -> Self {
        Self::new(AffectedState, platform_version)
    }

    /// The wait request for `submission` with `settings`.
    fn wait_request(
        &self,
        submission: &TransitionSubmission<'_>,
        settings: Option<&PutSettings>,
    ) -> WaitForStateTransitionResultRequest {
        self.wait_request_for(submission.id(), settings)
    }

    /// The wait request for the transaction `id` names, with `settings`.
    fn wait_request_for(
        &self,
        id: [u8; 32],
        settings: Option<&PutSettings>,
    ) -> WaitForStateTransitionResultRequest {
        if self.v1 {
            wait_request_v1(
                id,
                self.state_before_block && PutSettings::asks_state_before_block(settings),
            )
        } else {
            wait_request(id)
        }
    }
}

/// The wait request the SDK sends at `platform_version` with default settings for the
/// transaction `id` names (the hash of its transaction bytes): what a mock answering the SDK's
/// wait expects. From protocol version 16 it is a version 1 wait asking for the state before
/// the transition's block; below it, a version 0 wait.
#[cfg(any(test, feature = "mocks"))]
pub fn default_wait_request(
    id: [u8; 32],
    platform_version: &PlatformVersion,
) -> WaitForStateTransitionResultRequest {
    WaitPolicy::new(AffectedState, platform_version).wait_request_for(id, None)
}

/// Everything one verified wait established about a state transition.
#[derive(Debug, PartialEq)]
pub struct StateTransitionWaitResult {
    /// The verified result, guarantee and owner balance.
    pub outcome: StateTransitionProofOutcome,
    /// The block whose state the proof authenticates. When `state_before_block` is
    /// [`StateBeforeBlockVerification::Verified`], it is the block `receipt` proves holds the
    /// transition.
    pub metadata: ResponseMetadata,
    /// Verified inclusion and ABCI code at the transaction's own block. A proof of that
    /// block's height is signed under its block id. Always present when `state_before_block`
    /// is not [`StateBeforeBlockVerification::NotInResponse`].
    pub receipt: Option<VerifiedTransactionReceipt>,
    /// The state of the transition's keys at the block before `metadata`'s, verified against
    /// that block's quorum signature, when the answer carries it. A wait asks for it from
    /// protocol version 16 unless [`PutSettings::prove_state_before_block`] is `Some(false)`.
    /// A node proves it only when the wait reached it before the transition's block was
    /// finalized, and sends it only beside the receipt of the transition in that block, so
    /// [`StateBeforeBlockVerification::NotInResponse`] is an ordinary answer: the wait came too
    /// late, or the node could not build the receipt. An answer that carries it without the
    /// receipt, or beside the receipt of another block, is refused. The two blocks show what
    /// the block changed; `receipt` shows that this transition is in it.
    pub state_before_block: StateBeforeBlockVerification,
}

impl StateTransitionWaitResult {
    /// The verified state before the transition's block, when the answer carried one this
    /// build reads.
    pub fn verified_state_before_block(&self) -> Option<&StateBeforeBlock> {
        match &self.state_before_block {
            StateBeforeBlockVerification::Verified(state) => Some(state),
            StateBeforeBlockVerification::NotInResponse
            | StateBeforeBlockVerification::NotReadable => None,
        }
    }

    /// Execution can be established independently of the state proof's guarantee.
    pub fn is_execution_proved(&self) -> bool {
        proves_execution(self.outcome.guarantee(), self.receipt)
    }

    pub fn require_execution_proved(self) -> Result<Self, Error> {
        if self.is_execution_proved() {
            Ok(self)
        } else {
            Err(Error::ExecutionNotProved(format!(
                "received a verified {} snapshot without execution evidence. Use wait_for_affected_state in Rust or waitForAffectedState in JavaScript for a height-pinned snapshot",
                self.outcome.result()
            )))
        }
    }

    /// Extract the typed payload, discarding the other evidence.
    pub fn into_result<T: TryFrom<StateTransitionProofResult>>(self) -> Result<T, Error> {
        self.into_typed().map(|waited| waited.value)
    }

    /// The typed payload with the rest of what this wait established. The proved result is
    /// moved into [`TypedWaitResult::value`] and the state before the block is moved across,
    /// so no proof is copied. Fails as [`Self::into_result`] fails, when the result is not a
    /// `T`.
    pub fn into_typed<T: TryFrom<StateTransitionProofResult>>(
        self,
    ) -> Result<TypedWaitResult<T>, Error> {
        let (guarantee, result, owner_balance) = self.outcome.into_parts();
        Ok(TypedWaitResult {
            value: convert_proof_result(result)?,
            guarantee,
            owner_balance,
            metadata: self.metadata,
            receipt: self.receipt,
            state_before_block: self.state_before_block,
        })
    }

    /// The value `read` makes of this wait, beside this wait's evidence: for a value that is
    /// not just the typed result, as the identity a create's proved keys stand for. `read` gets
    /// the wait without its state before the block, which no such reading looks at, so that
    /// proof is moved into the result, not copied; everything else `read` gets as it is.
    pub(crate) async fn into_typed_with<T, F, Fut>(
        mut self,
        read: F,
    ) -> Result<TypedWaitResult<T>, Error>
    where
        F: FnOnce(StateTransitionWaitResult) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        let state_before_block = mem::replace(
            &mut self.state_before_block,
            StateBeforeBlockVerification::NotInResponse,
        );
        let guarantee = self.outcome.guarantee();
        let owner_balance = self.outcome.owner_balance();
        let metadata = self.metadata.clone();
        let receipt = self.receipt;
        Ok(TypedWaitResult {
            value: read(self).await?,
            guarantee,
            owner_balance,
            metadata,
            receipt,
            state_before_block,
        })
    }
}

/// Whether a wait proved its transition executed: its proof binds the execution, or a verified
/// receipt shows the transition included with code 0.
fn proves_execution(
    guarantee: StateTransitionProofGuarantee,
    receipt: Option<VerifiedTransactionReceipt>,
) -> bool {
    guarantee == ExecutionProved || receipt.is_some_and(|receipt| receipt.code == 0)
}

/// What a typed write returns when it is asked for its wait's evidence too: the value the
/// write's plain method returns, beside everything the verified wait established about the
/// state transition, the state before its block included.
///
/// Each typed write `foo` that waits has a twin `foo_with_wait_result` that returns this. The
/// twin holds the write's body and `foo` keeps only `value`, so the two send the same
/// transition, wait the same way and fail with the same errors. The `_with_metadata` and
/// `_with_owner_balance` forms of `foo` share its twin, as `metadata` and `owner_balance` are
/// here; `value` is what the plain form returns without them.
///
/// `guarantee`, `owner_balance` and `metadata` describe the wait's own proof, the proof of the
/// transition this write sent. Most writes make `value` from that proof alone. Some do not, and
/// their `value` is then not necessarily authenticated at `metadata.height`:
/// - an identity create whose proved keys are not the whole identity reads the identity whole
///   after the wait ([`identity_from_created_keys`](super::put_identity::identity_from_created_keys)),
///   and `value` is that read, of whatever block answered it;
/// - a value read instead of waited for (a resource vote the broadcast says is already known,
///   an identity the wait says already exists, an invitation claim that landed earlier)
///   carries the read's metadata, with no receipt and no state before a block;
/// - a write made of several transitions, as a DPNS registration (a preorder, then the
///   domain), carries the evidence of its last one.
#[derive(Debug, PartialEq)]
pub struct TypedWaitResult<T> {
    /// What the write's plain method returns.
    pub value: T,
    /// The guarantee the wait's proof gives:
    /// [`ExecutionProved`](StateTransitionProofGuarantee::ExecutionProved) when it binds the
    /// execution of this transition,
    /// [`AffectedState`](StateTransitionProofGuarantee::AffectedState) when it shows only the
    /// state the transition affects at `metadata`'s block. [`Self::is_execution_proved`] also
    /// counts a verified receipt.
    pub guarantee: StateTransitionProofGuarantee,
    /// The credit balance of the transition's owner at `metadata`'s block, when the wait's
    /// proof carries it (owned, fee-paying kinds from protocol version 14).
    pub owner_balance: Option<Credits>,
    /// The block whose state the wait's proof authenticates
    /// ([`StateTransitionWaitResult::metadata`]). See the type's documentation for the values
    /// that are not read from that proof.
    pub metadata: ResponseMetadata,
    /// Verified inclusion and ABCI code at the transaction's own block
    /// ([`StateTransitionWaitResult::receipt`]).
    pub receipt: Option<VerifiedTransactionReceipt>,
    /// The state of the transition's keys at the block before `metadata`'s, when the answer
    /// carried it ([`StateTransitionWaitResult::state_before_block`]).
    pub state_before_block: StateBeforeBlockVerification,
}

impl<T> TypedWaitResult<T> {
    /// The verified state before the transition's block, when the answer carried one this
    /// build reads.
    pub fn verified_state_before_block(&self) -> Option<&StateBeforeBlock> {
        match &self.state_before_block {
            StateBeforeBlockVerification::Verified(state) => Some(state),
            StateBeforeBlockVerification::NotInResponse
            | StateBeforeBlockVerification::NotReadable => None,
        }
    }

    /// Whether the proof binds this transition's execution, or a verified receipt shows it
    /// included with code 0 ([`StateTransitionWaitResult::is_execution_proved`]).
    pub fn is_execution_proved(&self) -> bool {
        proves_execution(self.guarantee, self.receipt)
    }

    /// `value`, read instead of waited for, beside the metadata of the read: the proof of a
    /// read shows the state at its block, a snapshot, and a read has no receipt and no state
    /// before a block.
    pub(crate) fn from_read(value: T, metadata: ResponseMetadata) -> Self {
        TypedWaitResult {
            value,
            guarantee: AffectedState,
            owner_balance: None,
            metadata,
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// `value`, and the rest of what the wait established without it. Nothing is copied.
    pub fn split(self) -> (T, TypedWaitResult<()>) {
        let TypedWaitResult {
            value,
            guarantee,
            owner_balance,
            metadata,
            receipt,
            state_before_block,
        } = self;
        (
            value,
            TypedWaitResult {
                value: (),
                guarantee,
                owner_balance,
                metadata,
                receipt,
                state_before_block,
            },
        )
    }

    /// The same evidence beside `f(value)`.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> TypedWaitResult<U> {
        TypedWaitResult {
            value: f(self.value),
            guarantee: self.guarantee,
            owner_balance: self.owner_balance,
            metadata: self.metadata,
            receipt: self.receipt,
            state_before_block: self.state_before_block,
        }
    }

    /// The same evidence beside what `f` makes of `value`, or `f`'s error.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<TypedWaitResult<U>, E> {
        Ok(TypedWaitResult {
            value: f(self.value)?,
            guarantee: self.guarantee,
            owner_balance: self.owner_balance,
            metadata: self.metadata,
            receipt: self.receipt,
            state_before_block: self.state_before_block,
        })
    }
}

const DPNS_REGISTRATION_BROADCAST_RETRIES: usize = 2;

#[cfg(test)]
pub(super) mod retry_tests;

/// The gRPC method a state transition is sent with.
pub(crate) const BROADCAST_STATE_TRANSITION_METHOD: &str = "broadcast_state_transition";

/// What a private document create from the shielded pool (type 29) needs: every node serves
/// it from protocol version 15.
pub(crate) fn private_document_create_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("private document create from shielded pool transitions"),
    }
}

/// What a shield from an identity's balance (type 21) needs: every node serves it from
/// protocol version 14. Wallets check it before they prove or save the transition
/// ([`Sdk::ensure_protocol_requirement`]); the broadcast checks it again.
pub fn shield_from_identity_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("shield from identity transitions"),
    }
}

/// What a top-up of an identity from the shielded pool (type 22) needs: every node serves
/// it from protocol version 14. Wallets check it before they reserve notes or prove the
/// transition ([`Sdk::ensure_protocol_requirement`]); the broadcast checks it again.
pub fn identity_top_up_from_shielded_pool_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("identity top up from shielded pool transitions"),
    }
}

/// What a token purchase paid from the shielded credit pool (type 28) needs: every node serves
/// it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_purchase_from_shielded_pool_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token purchase from shielded pool transitions"),
    }
}

/// What a token shielded transfer paid from the shielded credit pool (type 26) needs: every node
/// serves it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_shielded_transfer_with_shielded_fee_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token shielded transfer transitions"),
    }
}

/// What a token unshield paid from the shielded credit pool (type 27) needs: every node serves
/// it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_unshield_with_shielded_fee_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token unshield transitions"),
    }
}

/// The protocol version `transition`'s kind needs before every node serves it, for a kind
/// newer than every node may run: nodes of an older release reject it, which the client would
/// take for the transition's own rejection. The broadcast gate applies it; a caller that keeps
/// saved transitions to send again checks it first with [`Sdk::ensure_protocol_requirement`],
/// so a local refusal does not count as a send.
///
/// This lists only the kinds the SDK's broadcast gate checks. `None` means no broadcast
/// preflight is registered for the kind, not that every node accepts it: Drive-ABCI keeps its
/// own activation checks (for example `IdentityKeyLimitsUpdate` below protocol version 14).
pub fn transition_protocol_requirement(
    transition: &StateTransition,
) -> Option<ProtocolRequirement> {
    match transition {
        // Version 1, which names its targets, from protocol version 16, and version 0 from 15:
        // from the transition's own range, as consensus applies it
        StateTransition::PrivateDocumentCreateFromShieldedPool(_) => Some(ProtocolRequirement {
            protocol_version: *transition.active_version_range().start(),
            ..private_document_create_requirement()
        }),
        StateTransition::ShieldFromIdentity(_) => Some(shield_from_identity_requirement()),
        StateTransition::IdentityTopUpFromShieldedPool(_) => {
            Some(identity_top_up_from_shielded_pool_requirement())
        }
        StateTransition::TokenPurchaseFromShieldedPool(_) => {
            Some(token_purchase_from_shielded_pool_requirement())
        }
        StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
            Some(token_shielded_transfer_with_shielded_fee_requirement())
        }
        StateTransition::TokenUnshieldWithShieldedFee(_) => {
            Some(token_unshield_with_shielded_fee_requirement())
        }
        // A batch carrying a fee share item, and a contract create or update that declares
        // fee shares: a node before protocol version 16 cannot decode either
        StateTransition::Batch(_)
        | StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
            if needs_fee_shares(transition) =>
        {
            Some(fee_shares_requirement())
        }
        _ => None,
    }
}

#[async_trait::async_trait]
pub trait BroadcastStateTransition {
    async fn broadcast(&self, sdk: &Sdk, settings: Option<PutSettings>) -> Result<(), Error>;

    /// Wait for a submission with the weakest acceptable guarantee.
    ///
    /// A refusal the wait reports is settled as
    /// [`broadcast_and_wait_for_outcome`](Self::broadcast_and_wait_for_outcome) settles it:
    /// Platform's refusal ([`Error::StateTransitionBroadcastError`], with its receipt) only
    /// for a batch, a data contract create or update, an identity update, a key limits update,
    /// a contract moderation or a contract fee claim that a verified receipt proves refused,
    /// read from the proved block when the answer carried none; any other refusal is
    /// [`Error::StateTransitionResultUnconfirmed`], with the receipt the answer carried inside
    /// ([`Error::refusal_receipt`]). Either way the refusal carries the state around the
    /// receipt's block ([`Error::refusal_state_around_block`]) when the answer carried it beside
    /// its receipt; a receipt read from the proved block comes alone, with no such state. Any other failure is returned as the wait ended with it.
    /// Every wait of this trait for an earlier send (`wait_for_response`,
    /// `wait_for_affected_state` and their forms) goes through this.
    async fn wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error>;

    /// Submit once and verify the result against the exact bytes sent.
    async fn broadcast_and_wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error>;

    /// Waits for the result of a submitted transition and verifies its proof STRICTLY:
    /// succeeds when the state proof or a verified success receipt establishes
    /// that this specific transition executed. The transition families whose proofs can
    /// only authenticate the affected state (balance top-ups, credit
    /// transfers and withdrawals, address funds movements, shields,
    /// no-history token operations, key limits updates, contract updates,
    /// contract moderation and fee claims, creates and deletes of
    /// indexOnly documents, batches of several items, and from protocol version 16
    /// identity creates and deletes of any document) depend on the receipt: from protocol
    /// version 16 every wait asks for one, and a node includes it when it can. Without a
    /// verified success receipt this returns [`Error::ExecutionNotProved`]. Use
    /// [`wait_for_affected_state`](Self::wait_for_affected_state) when the affected state is
    /// the intended result, and treat it as a height-pinned snapshot.
    async fn wait_for_response<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.wait_for_response_with_wait_result(sdk, settings)
            .await
            .map(|waited| waited.value)
    }

    /// Like [`wait_for_response`](Self::wait_for_response), but also
    /// returns the quorum-authenticated response metadata.
    /// `metadata.height` is the committed block the proof attests —
    /// callers that persist proof-attested absolute balances need it as
    /// the balance's height pin
    /// (`dash_sdk::platform::address_sync::AddressFunds::as_of_height`).
    async fn wait_for_response_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        self.wait_for_response_with_wait_result(sdk, settings)
            .await
            .map(|waited| (waited.value, waited.metadata))
    }

    /// [`wait_for_response`](Self::wait_for_response) that returns the value with what the wait
    /// established: the guarantee, the owner's balance, the metadata, the receipt and the state
    /// before the transition's block.
    async fn wait_for_response_with_wait_result<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.wait_for_outcome(sdk, ExecutionProved, settings)
            .await?
            .into_typed()
    }

    /// Waits for the result of a submitted transition, accepting proofs that only
    /// authenticate the state the transition affects (keys derived from the
    /// transition, values as of the proof's block). The result is a
    /// verified, height-pinned snapshot — NOT evidence that this specific
    /// transition executed. Execution-proved outcomes are accepted too,
    /// since they carry the strictly stronger guarantee.
    async fn wait_for_affected_state<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.wait_for_affected_state_with_wait_result(sdk, settings)
            .await
            .map(|waited| waited.value)
    }

    /// Like [`wait_for_affected_state`](Self::wait_for_affected_state), but
    /// also returns the quorum-authenticated response metadata (see
    /// [`wait_for_response_with_metadata`](Self::wait_for_response_with_metadata)
    /// for why callers persisting balances need `metadata.height`).
    async fn wait_for_affected_state_with_metadata<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        self.wait_for_affected_state_with_wait_result(sdk, settings)
            .await
            .map(|waited| (waited.value, waited.metadata))
    }

    /// [`wait_for_affected_state`](Self::wait_for_affected_state) that returns the value with
    /// what the wait established (see
    /// [`wait_for_response_with_wait_result`](Self::wait_for_response_with_wait_result)).
    async fn wait_for_affected_state_with_wait_result<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.wait_for_outcome(sdk, AffectedState, settings)
            .await?
            .into_typed()
    }

    /// Broadcasts and then waits STRICTLY (see
    /// [`wait_for_response`](Self::wait_for_response)).
    async fn broadcast_and_wait<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.broadcast_and_wait_with_wait_result(sdk, settings)
            .await
            .map(|waited| waited.value)
    }

    /// Like [`broadcast_and_wait`](Self::broadcast_and_wait), but also
    /// returns the quorum-authenticated response metadata (see
    /// [`wait_for_response_with_metadata`](Self::wait_for_response_with_metadata)).
    async fn broadcast_and_wait_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        self.broadcast_and_wait_with_wait_result(sdk, settings)
            .await
            .map(|waited| (waited.value, waited.metadata))
    }

    /// [`broadcast_and_wait`](Self::broadcast_and_wait) that returns the value with what the
    /// wait established (see
    /// [`wait_for_response_with_wait_result`](Self::wait_for_response_with_wait_result)).
    async fn broadcast_and_wait_with_wait_result<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.broadcast_and_wait_for_outcome(sdk, ExecutionProved, settings)
            .await?
            .into_typed()
            .map_err(Error::into_unconfirmed)
    }

    /// Broadcasts and then waits, accepting affected-state snapshots (see
    /// [`wait_for_affected_state`](Self::wait_for_affected_state)).
    async fn broadcast_and_wait_for_affected_state<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await
            .map(|waited| waited.value)
    }

    /// Like [`broadcast_and_wait_for_affected_state`](Self::broadcast_and_wait_for_affected_state),
    /// but also returns the quorum-authenticated response metadata.
    async fn broadcast_and_wait_for_affected_state_with_metadata<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        self.broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await
            .map(|waited| (waited.value, waited.metadata))
    }

    /// [`broadcast_and_wait_for_affected_state`](Self::broadcast_and_wait_for_affected_state)
    /// that returns the value with what the wait established (see
    /// [`wait_for_response_with_wait_result`](Self::wait_for_response_with_wait_result)).
    async fn broadcast_and_wait_for_affected_state_with_wait_result<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.broadcast_and_wait_for_outcome(sdk, AffectedState, settings)
            .await?
            .into_typed()
            .map_err(Error::into_unconfirmed)
    }
}

#[async_trait::async_trait]
impl BroadcastStateTransition for StateTransition {
    async fn broadcast(&self, sdk: &Sdk, settings: Option<PutSettings>) -> Result<(), Error> {
        let (_, result) = TransitionSubmission::submit(self, sdk, settings).await?;
        result
    }

    async fn wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error> {
        TransitionSubmission::for_legacy_wait(self)?
            .wait_for_outcome(sdk, require, settings)
            .await
    }

    async fn broadcast_and_wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error> {
        let (submission, broadcast) = TransitionSubmission::submit(self, sdk, settings).await?;
        check_broadcast_for_wait(broadcast)?;
        submission
            .wait_after_send(sdk, require, settings, sdk.version())
            .await
    }
}

impl Sdk {
    /// Discover a missing split codec through proven epoch metadata before
    /// decoding saved bytes. Explicit version pins and legacy records never
    /// require a refresh. An unknown codec still fails closed in DPP.
    pub async fn retained_submission_version(
        &self,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
    ) -> Result<&'static PlatformVersion, Error> {
        let version = self.version();
        if raw.form() == StateTransitionForm::Split
            && version
                .dpp
                .state_transition_serialization_versions
                .split_form
                .is_none()
        {
            let (_, failure) = self
                .refresh_protocol_version_or_failure(settings.map(|s| s.request_settings))
                .await;
            // The proved probe may have supplied the codec before the
            // subsequent epoch confirmation failed.
            let version = self.version();
            if version
                .dpp
                .state_transition_serialization_versions
                .split_form
                .is_some()
            {
                return Ok(version);
            }
            if let Some(error) = failure {
                return Err(error);
            }
            return Ok(version);
        }
        Ok(version)
    }

    /// Validate a retained pair under its construction rules and send its exact bytes.
    pub async fn broadcast_raw_in_version(
        &self,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let transition = decode_submission(raw, platform_version)?;
        let request = checked_raw_broadcast_request(raw, platform_version)?;
        TransitionSubmission::submit_request(transition.transition(), request, self, settings)
            .await?
            .1
    }

    /// Wait on a retained transaction ID using its construction version for
    /// decoding and request selection. The proof still authenticates its own
    /// producer version under the SDK's current verification rules. A refusal is
    /// settled as [`BroadcastStateTransition::wait_for_outcome`] settles it.
    pub async fn wait_for_raw_outcome_in_version(
        &self,
        raw: &RawStateTransition,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionWaitResult, Error> {
        let transition = decode_submission(raw, platform_version)?;
        TransitionSubmission::from_request(
            transition.transition(),
            raw.broadcast_request_for_state_transition()?,
        )
        .wait_settling_refusal(
            self,
            require,
            settings,
            platform_version,
            SentBy::EarlierCall,
        )
        .await
    }

    /// Broadcast and wait using the same retained version across dispatch and retries.
    pub async fn broadcast_and_wait_raw_in_version(
        &self,
        raw: &RawStateTransition,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionWaitResult, Error> {
        broadcast_and_wait_at(raw, self, require, settings, None, platform_version).await
    }
}

#[async_trait::async_trait]
impl BroadcastStateTransition for RawStateTransition {
    async fn broadcast(&self, sdk: &Sdk, settings: Option<PutSettings>) -> Result<(), Error> {
        let version = sdk.retained_submission_version(self, settings).await?;
        sdk.broadcast_raw_in_version(self, settings, version).await
    }

    async fn wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error> {
        let version = sdk.retained_submission_version(self, settings).await?;
        sdk.wait_for_raw_outcome_in_version(self, require, settings, version)
            .await
    }

    async fn broadcast_and_wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error> {
        let version = sdk.retained_submission_version(self, settings).await?;
        sdk.broadcast_and_wait_raw_in_version(self, require, settings, version)
            .await
    }
}

pub(super) async fn broadcast_and_wait_at(
    raw: &RawStateTransition,
    sdk: &Sdk,
    require: StateTransitionProofGuarantee,
    settings: Option<PutSettings>,
    possibly_admitted: Option<&mut bool>,
    platform_version: &PlatformVersion,
) -> Result<StateTransitionWaitResult, Error> {
    let transition = decode_submission(raw, platform_version)?;
    let request = checked_raw_broadcast_request(raw, platform_version)?;
    let sent_before = possibly_admitted.as_deref() == Some(&true);
    let dispatch = async {
        let (submission, mut broadcast) =
            TransitionSubmission::submit_request(transition.transition(), request, sdk, settings)
                .await?;
        // An earlier send may have delivered the bytes, whatever this one was answered.
        if sent_before {
            broadcast = broadcast.map_err(Error::with_result_to_wait_for);
        }
        check_broadcast_for_wait(broadcast)?;
        Ok(submission)
    };
    // A verified paid refusal settles the transaction even after an earlier
    // timeout. Keep dispatch ambiguity separate from the proof result.
    let submission = match possibly_admitted {
        Some(history) => track_admission(history, dispatch).await?,
        None => dispatch.await?,
    };
    submission
        .wait_after_send(sdk, require, settings, platform_version)
        .await
}

/// Who sent the transition a wait reads the result of, which decides how the wait's failures
/// other than a refusal read. A refusal reads the same either way: it is settled by
/// [`TransitionSubmission::settle_refusal`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum SentBy {
    /// The call that waits sent the transition itself, so every failure of the wait leaves the
    /// submission unconfirmed: the send may have reached a node.
    ThisCall,
    /// The caller sent it before, in another call. A failure that is not a refusal is returned
    /// as the wait ended with it, as such a wait always returned it.
    EarlierCall,
}

impl TransitionSubmission<'_> {
    async fn wait_after_send(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionWaitResult, Error> {
        self.wait_settling_refusal(sdk, require, settings, platform_version, SentBy::ThisCall)
            .await
    }

    /// Wait for the result of this submission, sent by `sent_by`, with what `require` asks of
    /// it. A refusal the wait reports is settled as [`Self::settle_refusal`] settles it, with
    /// its receipt, whoever sent the transition, so a wait after a separate broadcast and a
    /// combined broadcast and wait return the same refusal alike.
    ///
    /// A strict V1 wait whose refusal nothing proved returns [`unproved_refusal`]: unconfirmed
    /// when this call sent the transition, as it is on its own otherwise, like every other
    /// failure of a wait for an earlier send.
    async fn wait_settling_refusal(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        platform_version: &PlatformVersion,
        sent_by: SentBy,
    ) -> Result<StateTransitionWaitResult, Error> {
        let policy = WaitPolicy::new(require, platform_version);
        // The wait hands back a refusal as the node reported it, with its receipt when the
        // answer carried one, and the guarantee is applied here: a strict wait's refusal that
        // came without a receipt can still be settled from its block.
        let reported = WaitPolicy {
            require: AffectedState,
            ..policy
        };
        // The caller is given a result only below, once the guarantee it asked for holds.
        let waiting = sdk.own_submissions.running(self.id());
        let refusal = match self
            .wait_verified_unrecorded::<SendWaitError>(sdk, settings, reported)
            .await
        {
            Ok(wait) => {
                return match require {
                    ExecutionProved => match wait.require_execution_proved() {
                        Ok(wait) => {
                            waiting.executed();
                            Ok(wait)
                        }
                        // Missing execution evidence leaves the submission unconfirmed.
                        Err(error) => Err(self.failure_of(sdk, settings, error, sent_by).await),
                    },
                    AffectedState => {
                        if wait.is_execution_proved() {
                            waiting.executed();
                        }
                        Ok(wait)
                    }
                };
            }
            Err(SendWaitError::Failed(error)) => {
                return Err(self.failure_of(sdk, settings, error, sent_by).await)
            }
            Err(SendWaitError::Refused(refusal)) => refusal,
        };
        // Whether the refusal settles is decided in one place, from the receipt the answer
        // carried or else from its block ([`Self::settle_refusal`]), so it cannot depend on
        // how the refusal was reported. The refusal carries the answer's receipt from here on.
        let proved = refusal
            .receipt
            .is_some_and(|receipt| receipt.proved_included_paid());
        let unproved = unproved_refusal(&refusal);
        let settled = self.settle_refusal(sdk, settings, refusal.into()).await;
        // A strict V1 wait's refusal that nothing proved did not prove execution either. One
        // its answer proved keeps the proved refusal as the cause it stays unconfirmed with.
        Err(
            if policy.v1
                && require == ExecutionProved
                && !proved
                && settled.is_state_transition_result_unconfirmed()
            {
                match sent_by {
                    SentBy::ThisCall => unproved.into_unconfirmed(),
                    SentBy::EarlierCall => unproved,
                }
            } else {
                settled
            },
        )
    }

    /// What a failure of a wait for this submission, sent by `sent_by`, ends it with. A
    /// refusal, a version 0 wait's included, is settled ([`Self::settle_refusal`]) either way;
    /// any other failure reads as unconfirmed only when this call sent the transition.
    async fn failure_of(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        error: Error,
        sent_by: SentBy,
    ) -> Error {
        match (sent_by, &error) {
            (SentBy::ThisCall, _)
            | (SentBy::EarlierCall, Error::StateTransitionBroadcastError(_)) => {
                self.settle_refusal(sdk, settings, error).await
            }
            (SentBy::EarlierCall, _) => error,
        }
    }

    /// [`wait_after_broadcast`] for this submission: a refusal the wait reports is settled as
    /// [`Self::wait_failure`] settles it.
    pub(super) async fn wait_after_broadcast<T>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        broadcast: Result<(), Error>,
        wait: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        check_broadcast_for_wait(broadcast)?;
        match wait.await {
            Ok(result) => Ok(result),
            Err(error) => Err(self.wait_failure(sdk, settings, error).await),
        }
    }

    /// The error a failed result wait ends this submission with ([`Self::settle_refusal`]).
    async fn wait_failure(&self, sdk: &Sdk, settings: Option<PutSettings>, error: Error) -> Error {
        self.settle_refusal(sdk, settings, error).await
    }

    /// The error a failed result wait ends this submission with: the one place that decides
    /// whether a refusal settles, for a wait after a separate broadcast as for a combined one
    /// ([`Self::wait_settling_refusal`]). It reads as unconfirmed: the wait's answer is decoded
    /// before any proof, so even a typed refusal is one node's word.
    ///
    /// A refusal of a batch (documents and tokens), a data contract create or update, an
    /// identity update, a key limits update, a contract moderation, a contract fee claim or an
    /// action on the code of a contract is settled when a verified receipt shows these exact
    /// bytes included with the reported
    /// nonzero code: Platform refused it in that block, charged its fee and spent its nonce, so
    /// it can never execute, and the refusal is returned as Platform's verdict, with that
    /// receipt ([`StateTransitionBroadcastError::receipt`]). The receipt is the one the wait's
    /// answer carried, which the refusal already holds when it proves it, together with the
    /// state around its block when the answer carried that too
    /// ([`StateTransitionBroadcastError::state_around_block`]), and otherwise the one a proved
    /// block holds ([`Sdk::verified_transition_receipt`]), which comes with no such state.
    /// Without such a receipt (the node's status does not locate it, the network does not serve
    /// the lookup, or the codes differ) it stays unconfirmed, with no receipt.
    ///
    /// Only these kinds: their paid refusal moves nothing but the owner's balance and the
    /// identity or identity-contract nonce the SDK already moved past when it built them.
    /// Asset-lock and address-funded flows read a returned refusal as one that charged nothing,
    /// so their refusals stay unconfirmed, whatever receipt proves them. So do those of a
    /// payment out of an identity's credits: a refused transfer is not charged, so no block
    /// holds one, and the wallet settles a withdrawal or a shield by its own record of it. Their
    /// refusals keep the receipt the wait's answer carried, and the state around its block,
    /// inside the unconfirmed error; no block is read for them.
    async fn settle_refusal(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        error: Error,
    ) -> Error {
        let settles_paid_refusals = matches!(
            self.transition,
            StateTransition::Batch(_)
                | StateTransition::DataContractCreate(_)
                | StateTransition::DataContractUpdate(_)
                | StateTransition::IdentityUpdate(_)
                | StateTransition::IdentityKeyLimitsUpdate(_)
                | StateTransition::ContractUserModeration(_)
                | StateTransition::ContractFeeClaim(_)
                | StateTransition::SmartContract(_)
        );
        let refusal = match error {
            Error::StateTransitionBroadcastError(refusal) if settles_paid_refusals => refusal,
            error => return error.into_unconfirmed(),
        };
        if refusal.receipt.is_some() {
            return settle_proved_refusal(refusal);
        }
        let raw = RawStateTransition {
            transaction: self.request().state_transition.clone(),
            witness: None,
        };
        // Boxed: the lookup runs only after a refusal, and inlined it would grow the future of
        // every broadcast that waits.
        let lookup =
            Box::pin(sdk.verified_transition_receipt(
                &raw,
                settings.map(|settings| settings.request_settings),
            ))
            .await;
        let refusal = match lookup {
            Ok(receipt) => {
                // A block read after the wait proves the inclusion, not the state around it
                let refusal = refusal.proved_by(receipt, None);
                if refusal.receipt.is_none() {
                    debug!(
                        ?receipt,
                        code = refusal.code,
                        "no proved receipt settles the reported refusal"
                    );
                }
                refusal
            }
            Err(lookup) => {
                debug!(
                    ?lookup,
                    code = refusal.code,
                    "the receipt of the reported refusal could not be read"
                );
                refusal
            }
        };
        settle_proved_refusal(refusal)
    }
}

/// `refusal`, a refusal the result wait reported, of a kind whose paid refusal settles: Platform's
/// refusal when it carries the receipt that proves it ([`StateTransitionBroadcastError::proved_by`]),
/// unconfirmed otherwise. The node's decoded cause is outside the receipt; it is kept only when
/// its code is the proved one.
fn settle_proved_refusal(mut refusal: StateTransitionBroadcastError) -> Error {
    match refusal.receipt {
        Some(receipt) => {
            if refusal
                .cause
                .as_ref()
                .is_some_and(|cause| cause.code() != receipt.code)
            {
                refusal.cause = None;
            }
            Error::StateTransitionBroadcastError(refusal)
        }
        None => Error::StateTransitionBroadcastError(refusal).into_unconfirmed(),
    }
}

impl<'a> TransitionSubmission<'a> {
    /// Check network support before preparing the request. Keep the submission available
    /// when the relay response leaves its acceptance uncertain.
    pub(crate) async fn submit(
        transition: &'a StateTransition,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(Self, Result<(), Error>), Error> {
        sdk.ensure_network_serves(
            transition_protocol_requirement(transition),
            settings.map(|settings| settings.request_settings),
        )
        .await?;

        let request = match checked_broadcast_request(transition, sdk.version()) {
            Ok(request) => request,
            Err(error) => {
                handle_broadcast_error(Some(transition), sdk, &error).await;
                return Err(error);
            }
        };
        let submission = Self::from_request(transition, request);
        let result = submission.send(sdk, settings, broadcast_error).await;
        Ok((submission, result))
    }

    /// Send a request built elsewhere, after the same network check [`Self::submit`] runs.
    /// Keep the submission available when the relay response leaves its acceptance uncertain.
    pub(super) async fn submit_request(
        transition: &'a StateTransition,
        request: BroadcastStateTransitionRequest,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(Self, Result<(), Error>), Error> {
        sdk.ensure_network_serves(
            transition_protocol_requirement(transition),
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        let submission = Self::from_request(transition, request);
        let convert = if matches!(transition, StateTransition::Batch(_))
            || !submission.request().witness.is_empty()
        {
            batch_broadcast_error
        } else {
            broadcast_error
        };
        let result = submission.send(sdk, settings, convert).await;
        Ok((submission, result))
    }

    /// Send a checked request. Only `submit` and `submit_request` call it, after the network
    /// check.
    async fn send(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        convert: fn(DapiClientError) -> Error,
    ) -> Result<(), Error> {
        let request_settings = settings.map_or(sdk.dapi_client_settings, |settings| {
            sdk.dapi_client_settings
                .override_by(settings.request_settings)
        });
        // In flight for as long as this send runs. A wait that follows takes over; without
        // one, nothing here learns what became of the transition.
        let _sending = sdk.own_submissions.running(self.id());
        let result = broadcast_with_retries(
            self,
            sdk.address_list(),
            request_settings,
            |request, settings| async move {
                sdk.execute(request, settings)
                    .await
                    .map_err(|error| ExecutionError {
                        inner: convert(error.inner),
                        possibly_accepted: error.possibly_accepted,
                        address: error.address,
                        retries: error.retries,
                    })
            },
        )
        .await;
        if let Err(error) = &result {
            handle_broadcast_error(Some(self.transition), sdk, &error.inner).await;
        }
        finish_broadcast(result)
    }

    pub(super) async fn wait_for_execution_with_wait_result<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.wait_for_outcome(sdk, ExecutionProved, settings)
            .await?
            .into_typed()
    }

    pub(super) async fn wait_for_affected_state_with_wait_result<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<T>, Error> {
        self.wait_for_outcome(sdk, AffectedState, settings)
            .await?
            .into_typed()
    }
}

/// Preserve a committed hint until the caller can start proof verification.
/// The ordinary conversion collapses both duplicate answers to AlreadyExists.
fn broadcast_error(error: DapiClientError) -> Error {
    if let DapiClientError::Transport(transport @ TransportError::Grpc(status)) = &error {
        if transport.tenderdash_code() == Some(TenderdashErrorCode::TxAlreadyCommitted)
            && !status
                .metadata()
                .contains_key("dash-serialized-consensus-error-bin")
        {
            return Error::DapiClientError(error);
        }
    }
    Error::from(error)
}

/// Keep the item index and typed Tenderdash status until the batch reads them.
pub(super) fn batch_broadcast_error(error: DapiClientError) -> Error {
    match &error {
        DapiClientError::Transport(transport @ TransportError::Grpc(status))
            if transport.check_tx_internal_error().is_none()
                && (status.metadata().contains_key("dash-batch-item-index")
                    || transport.tenderdash_code().is_some()) =>
        {
            Error::DapiClientError(error)
        }
        _ => Error::from(error),
    }
}

/// A batch relay has only the retained bytes and does not own an identity nonce.
pub(super) async fn handle_broadcast_error(
    transition: Option<&StateTransition>,
    sdk: &Sdk,
    error: &Error,
) {
    if matches!(
        error.tenderdash_code(),
        Some(TenderdashErrorCode::TxAlreadyCommitted | TenderdashErrorCode::WitnessesForbidden)
    ) {
        return;
    }
    if let Some(owner) = transition.and_then(StateTransition::owner_id) {
        sdk.refresh_identity_nonce(&owner).await;
    }
    // An indexed refusal keeps its gRPC status for the batch. Decode a copy
    // for the switch check without losing the item index from the returned error.
    if let Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status))) = error
    {
        if status
            .metadata()
            .contains_key("dash-serialized-consensus-error-bin")
        {
            let cause = Error::from(DapiClientError::Transport(TransportError::Grpc(
                status.clone(),
            )));
            sdk.read_switches_after_refusal(&cause).await;
            return;
        }
    }
    sdk.read_switches_after_refusal(error).await;
}

/// Preserve attempt history before projecting the execution envelope.
pub(super) fn finish_broadcast(
    result: ExecutionResult<BroadcastStateTransitionResponse, Error>,
) -> Result<(), Error> {
    result.map(|_| ()).map_err(|error| {
        if error.is_possibly_accepted() {
            error.inner.with_result_to_wait_for().into_unconfirmed()
        } else {
            error.inner
        }
    })
}

/// Check the SAME signed transition after possible submission. No replacement is built here.
pub(crate) async fn wait_after_broadcast<T>(
    broadcast: Result<(), Error>,
    wait: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    check_broadcast_for_wait(broadcast)?;
    // Result-stream errors are decoded before proof/signature verification. Even a typed
    // consensus cause does not authenticate failure of the original submission.
    wait.await.map_err(Error::into_unconfirmed)
}

fn check_broadcast_for_wait(broadcast: Result<(), Error>) -> Result<(), Error> {
    if let Err(error) = broadcast {
        if !broadcast_may_have_been_accepted(&error) || error.has_no_result_to_wait_for() {
            return Err(error);
        }
        // A later node's reported refusal cannot erase an earlier possible delivery.
        // Its error metadata does not prove that the signed bytes were never accepted.
        debug!(
            ?error,
            "checking the original submission after an uncertain acknowledgement"
        );
    }
    Ok(())
}

/// A cancelled dispatch leaves the signed bytes live. A later refusal
/// describes only that node and cannot authorize a replacement signature.
pub(super) async fn track_admission<T>(
    possibly_admitted: &mut bool,
    dispatch: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let previous = std::mem::replace(possibly_admitted, true);
    dispatch.await.map_err(|error| {
        // A custom relay can return a bare status without DAPI's execution envelope.
        *possibly_admitted = previous
            || broadcast_may_have_been_accepted(&error)
            || matches!(error, Error::Cancelled(_))
            || error.transport_error().is_some_and(|cause| {
                BroadcastStateTransitionRequest::default()
                    .classify_error(cause)
                    .possibly_accepted
                    || cause.check_tx_internal_error().is_some()
            });
        if *possibly_admitted {
            error.into_unconfirmed()
        } else {
            error
        }
    })
}

/// The error of a strict wait whose refusal no verified receipt proves: the code and the
/// message are the node's word, not Platform's.
fn unproved_refusal(refusal: &WaitRefusal) -> Error {
    Error::ExecutionNotProved(format!(
        "no verified refusal receipt for code {} (unverified node hint: {})",
        refusal.error.code, refusal.error.message
    ))
}

/// How a result wait after a send ended without a result: a refusal the node reported, with
/// the receipt that proves it when the answer carried one, or any other error.
enum SendWaitError {
    Refused(WaitRefusal),
    Failed(Error),
}

impl From<WaitRefusal> for SendWaitError {
    fn from(refusal: WaitRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<Error> for SendWaitError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

/// Whether a version 1 wait's error code is a gRPC status code, by which a node reports that it
/// could not build the proof of a transition that executed (its bytes missing or undecodable,
/// or its prover failing). The code of a transition's own refusal is a consensus error's, from
/// 10000 up, and comes with a receipt when the node can prove it.
fn is_node_proof_failure_code(code: u32) -> bool {
    (Code::Cancelled as u32..=Code::Unauthenticated as u32).contains(&code)
}

fn broadcast_may_have_been_accepted(error: &Error) -> bool {
    if error.tenderdash_code() == Some(TenderdashErrorCode::TxAlreadyCommitted) {
        return true;
    }
    match error {
        Error::StateTransitionResultUnconfirmed(_)
        | Error::AlreadyExists(_)
        | Error::TimeoutReached(..) => true,
        Error::NoAvailableAddressesToRetry(inner) => broadcast_may_have_been_accepted(inner),
        _ => false,
    }
}

/// DPNS registration has two separate creates. Fail over each signed create,
/// never restart the registration (which would generate a new preorder salt).
/// Communication retries retain the same bytes; concrete Drive refusals are terminal.
async fn broadcast_with_retries<Fut, Execute>(
    submission: &TransitionSubmission<'_>,
    addresses: &AddressList,
    mut settings: RequestSettings,
    mut execute: Execute,
) -> ExecutionResult<BroadcastStateTransitionResponse, Error>
where
    Fut: Future<Output = ExecutionResult<BroadcastStateTransitionResponse, Error>> + Send,
    Execute: FnMut(BroadcastStateTransitionRequest, RequestSettings) -> Fut + Send,
{
    let dpns_stage = dpns_registration_document_type(submission.transition);
    let is_dpns_registration = dpns_stage.is_some();
    if is_dpns_registration {
        // Include any lower-level transport retries in the same three-send
        // budget. An explicitly smaller caller budget must still win.
        settings.retries = Some(
            settings
                .finalize()
                .retries
                .min(DPNS_REGISTRATION_BROADCAST_RETRIES),
        );
    }
    let dpns_transaction_id = dpns_stage.map(|_| hex::encode(submission.id()));
    let transaction_id = dpns_transaction_id.as_deref();
    let broadcast_attempts = AtomicUsize::new(0);
    let attempts = &broadcast_attempts;
    let factory = |settings| {
        let response = execute(submission.request().clone(), settings);
        async move {
            let result = response.await;
            // Successful retry results only report the lower layer's latest
            // attempt count. Accumulate every dispatch, including its transport
            // retries; running out of addresses adds no new dispatch.
            if let (Some(stage), Some(transaction_id)) = (dpns_stage, transaction_id) {
                let sent = match &result {
                    Ok(response) => response.retries.saturating_add(1),
                    Err(error) => error
                        .retries
                        .saturating_add(usize::from(!error.is_no_available_addresses())),
                };
                let attempts = attempts
                    .fetch_add(sent, Ordering::Relaxed)
                    .saturating_add(sent);
                match &result {
                    Ok(response) => debug!(
                        stage,
                        transaction_id,
                        node = %response.address,
                        attempts,
                        result = "accepted_for_processing",
                        "DPNS registration: broadcast attempt finished"
                    ),
                    Err(error) => warn!(
                        stage,
                        transaction_id,
                        node = ?error.address,
                        attempts,
                        result = "failed",
                        "DPNS registration: broadcast attempt finished"
                    ),
                }
            }
            result
        }
    };
    retry(addresses, settings, factory).await
}

fn dpns_registration_document_type(transition: &StateTransition) -> Option<&str> {
    let StateTransition::Batch(batch) = transition else {
        return None;
    };
    if batch.transitions_len() != 1 {
        return None;
    }
    let BatchedTransitionRef::Document(document @ DocumentTransition::Create(_)) =
        batch.first_transition()?
    else {
        return None;
    };
    if document.data_contract_id() != SystemDataContract::DPNS.id() {
        return None;
    }
    match document.document_type_name().as_str() {
        name @ ("preorder" | "domain") => Some(name),
        _ => None,
    }
}

#[cfg(feature = "mocks")]
impl MockDashPlatformSdk {
    /// Answer the retained broadcast and its default V1 wait without stubbing proof verification.
    pub async fn expect_raw_wait(
        &mut self,
        raw: &RawStateTransition,
        response: WaitForStateTransitionResultResponse,
    ) -> Result<(), Error> {
        let request = raw.broadcast_request_for_state_transition()?;
        self.expect_request(&request, BroadcastStateTransitionResponse {})
            .await?;
        self.expect_request(&wait_request_v1(raw.id(), true), response)
            .await?;
        Ok(())
    }

    /// Answer a legacy batch submission and its V1 wait once, a wait that asks for the state
    /// before the block as one with default settings does. A supplied snapshot stubs only the
    /// state proof. The receipt must verify against the submitted bytes.
    pub async fn expect_batch_wait(
        &mut self,
        transition: &StateTransition,
        response: WaitForStateTransitionResultResponse,
        snapshot: Option<StateTransitionProofOutcome>,
    ) -> Result<(), Error> {
        self.expect_legacy_wait(
            transition,
            response,
            snapshot.map(|state| (state, StateBeforeBlockVerification::NotInResponse)),
        )
        .await
    }

    /// [`Self::expect_batch_wait`] for a transition of any kind sent in the legacy form, whose
    /// stubbed state proof comes with `state_before_block`, as the proof verifier reads the
    /// state before the transition's block from an answer that carries it. Only the reading of
    /// the two state proofs is stubbed: the receipt the answer carries is still verified
    /// against the submitted bytes. This does not check the heights of what it is given:
    /// `snapshot`, `state_before_block` and the answer's metadata are taken as they are, so a
    /// state before the block of another height than the block before the answer's is not
    /// refused here, as the proof verifier refuses it.
    pub async fn expect_wait_with_state_before_block(
        &mut self,
        transition: &StateTransition,
        response: WaitForStateTransitionResultResponse,
        snapshot: StateTransitionProofOutcome,
        state_before_block: StateBeforeBlockVerification,
    ) -> Result<(), Error> {
        self.expect_legacy_wait(transition, response, Some((snapshot, state_before_block)))
            .await
    }

    async fn expect_legacy_wait(
        &mut self,
        transition: &StateTransition,
        response: WaitForStateTransitionResultResponse,
        snapshot: Option<(StateTransitionProofOutcome, StateBeforeBlockVerification)>,
    ) -> Result<(), Error> {
        let submission = TransitionSubmission::for_legacy_wait(transition)?;
        let Some(wait_for_state_transition_result_response::Version::V1(wait)) = &response.version
        else {
            return Err(Error::Config("expected a V1 wait response".into()));
        };
        let snapshot = match (snapshot, &wait.metadata) {
            (snapshot, Some(metadata)) => snapshot
                .map(|(state, state_before_block)| (state, metadata.clone(), state_before_block)),
            (None, None)
                if matches!(
                    wait.result,
                    Some(wait_for_state_transition_result_response_v1::Result::Error(
                        _
                    ))
                ) =>
            {
                None
            }
            _ => return Err(Error::Config("expected V1 batch snapshot metadata".into())),
        };
        self.expect_request(submission.request(), BroadcastStateTransitionResponse {})
            .await?;
        // A version 1 wait asks for the state before the block unless its settings say not to
        self.expect_request(&submission.wait_request_v1(true), response)
            .await?;
        if let Some(snapshot) = snapshot {
            self.batch_snapshots.insert(submission.id(), snapshot);
        }
        Ok(())
    }
}

/// Convert the verified inner result into the caller's expected type.
pub fn convert_proof_result<T: TryFrom<StateTransitionProofResult>>(
    result: StateTransitionProofResult,
) -> Result<T, Error> {
    let variant_name = result.to_string();
    T::try_from(result).map_err(|_| {
        Error::InvalidProvedResponse(format!(
            "invalid proved response: cannot convert from {} to {}",
            variant_name,
            std::any::type_name::<T>(),
        ))
    })
}

impl TransitionSubmission<'_> {
    /// Wait for the result of this submission, sent before in another call, with what
    /// `require` asks of it. A refusal is settled as a combined broadcast and wait settles it
    /// ([`Self::wait_settling_refusal`]); any other failure is returned as the wait ended
    /// with it.
    pub(crate) async fn wait_for_outcome(
        &self,
        sdk: &Sdk,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionWaitResult, Error> {
        self.wait_settling_refusal(sdk, require, settings, sdk.version(), SentBy::EarlierCall)
            .await
    }

    /// Verify against the exact request across retries and quorum key fetches. The transition
    /// is one of this SDK's own while the wait runs, and for good once it returns a result that
    /// proves the execution ([`Sdk::own_submission`]).
    pub(super) async fn wait_verified<E: From<Error> + From<WaitRefusal>>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        policy: WaitPolicy,
    ) -> Result<StateTransitionWaitResult, E> {
        let waiting = sdk.own_submissions.running(self.id());
        let result = self.wait_verified_unrecorded(sdk, settings, policy).await;
        if result
            .as_ref()
            .is_ok_and(StateTransitionWaitResult::is_execution_proved)
        {
            waiting.executed();
        }
        result
    }

    /// [`Self::wait_verified`] for a caller that records the wait itself, because it decides
    /// after the wait whether its own caller is given the result.
    async fn wait_verified_unrecorded<E: From<Error> + From<WaitRefusal>>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        policy: WaitPolicy,
    ) -> Result<StateTransitionWaitResult, E> {
        // Whether this wait fetched the claimed contract again: once, whatever the number of
        // answers it reads.
        let refetched_contract = &AtomicBool::new(false);
        self.wait_with_verifier(
            sdk,
            settings,
            policy,
            |request, response, inclusion, arrival| async move {
                #[cfg(feature = "mocks")]
                if let Some((outcome, metadata, state_before_block)) =
                    sdk.take_mock_batch_snapshot(&self.id()).await
                {
                    return Ok(StateTransitionResultAroundBlock {
                        outcome,
                        metadata,
                        state_before_block,
                        receipt: inclusion,
                    });
                }
                let provider = sdk.context_provider_arc();
                let provider = provider.as_ref();
                // The proof of a claim of an owner fee pot is read with the contract this
                // client holds, which may be from before the contract declared its fee
                // shares: then it is fetched again, once, and the same answer read with it.
                let Some(contract_id) = owner_pot_claim_contract(self.transition) else {
                    return sdk
                        .verify_wait_fetching_quorum_keys(
                            request, response, inclusion, provider, arrival,
                        )
                        .await;
                };
                let (request, response, inclusion) = (&request, &response, &inclusion);
                verify_owner_pot_claim_wait(
                    sdk,
                    contract_id,
                    refetched_contract,
                    || wait_proof_shows_fee_shares(sdk, request, response, provider),
                    || {
                        sdk.verify_wait_fetching_quorum_keys(
                            request.clone(),
                            response.clone(),
                            inclusion.clone(),
                            provider,
                            arrival,
                        )
                    },
                )
                .await
            },
        )
        .await
    }

    /// What `answer` proves of this transaction's inclusion in a block: its receipt, verified
    /// against the exact bytes submitted, fetching the key of a quorum the provider has not
    /// cached.
    ///
    /// The state before the block is read only beside the receipt: the two state proofs say
    /// what a block changed, and the receipt that it is the block which holds this
    /// transaction. An answer that carries the first without the second is refused, as is
    /// one whose receipt is of another block than the two proofs name
    /// ([`verify_wait_inclusion`]). `answer` is the answer as it arrived.
    ///
    /// This is the one verification of the receipt: the state proofs are read beside it
    /// ([`Sdk::verify_wait_fetching_quorum_keys`]), with the transition in the legacy form,
    /// whose bytes for a split-form transition are not the ones the receipt proves.
    async fn verified_inclusion(
        &self,
        sdk: &Sdk,
        answer: &WaitForStateTransitionResultResponse,
    ) -> Result<Option<drive_proof_verifier::VerifiedTransactionReceipt>, Error> {
        let provider = sdk.context_provider_arc();
        verify_fetching_quorum_keys(provider.as_ref(), 1, || {
            verify_wait_inclusion(&self.request().state_transition, answer, provider.as_ref())
        })
        .await
        .map_err(|failure| match failure {
            KeyFetchFailure::Refused(e) => Error::from(*e),
            KeyFetchFailure::Decided(e) => *e,
        })
    }

    /// The request the state proofs of a wait's answer are read with: the transition in the
    /// legacy form, whose bytes for a split-form transition are not the ones the receipt
    /// proves ([`Self::verified_inclusion`]).
    fn state_proof_request(&self) -> Result<BroadcastStateTransitionRequest, Error> {
        if self.request().state_transition.first() == Some(&ENVELOPE_MARKER) {
            self.transition.broadcast_request_for_state_transition()
        } else {
            Ok(self.request().clone())
        }
    }

    /// The verified state of this transaction's keys around the block that refused it, which
    /// `answer`, a version 1 answer that reports a refusal, carries as `state_before_block` and
    /// `state_after_block` beside its receipt
    /// ([`verify_state_transition_refusal_around_verified_inclusion`]). `inclusion` is the
    /// receipt [`Self::verified_inclusion`] verified over the exact bytes submitted, which has
    /// held the pair to its block already; the two sides are read here against the quorum
    /// signatures of their own blocks, fetching the key of a quorum the provider has not
    /// cached, as the pair of a success is.
    ///
    /// `None` when the answer carries no pair, and when it carries one this SDK does not read
    /// (a kind without a reader, or a pair made below protocol version 16): the refusal stands
    /// on its receipt. A pair that does not verify is an error, which fails the answer as a
    /// whole.
    async fn verified_refusal_state(
        &self,
        sdk: &Sdk,
        answer: &WaitForStateTransitionResultResponse,
        inclusion: Option<drive_proof_verifier::VerifiedTransactionReceipt>,
        arrival: MetadataArrival,
    ) -> Result<Option<Box<RefusalStateAroundBlock>>, Error> {
        let Some(wait_for_state_transition_result_response::Version::V1(wait)) = &answer.version
        else {
            return Ok(None);
        };
        if wait.state_before_block.is_none() && wait.state_after_block.is_none() {
            return Ok(None);
        }
        #[cfg(feature = "mocks")]
        let stubbed = sdk.take_mock_refusal_state(&self.id()).await;
        #[cfg(not(feature = "mocks"))]
        let stubbed: Option<RefusalStateVerification> = None;
        let state_around_block = match stubbed {
            Some(state_around_block) => state_around_block,
            None => {
                let request = self.state_proof_request()?;
                // The quorum signature binds the protocol version the later side names
                let signed = wait
                    .state_after_block
                    .as_ref()
                    .and_then(|after| after.metadata.as_ref())
                    .map_or(0, |metadata| metadata.protocol_version);
                let version = verifier_version(arrival.version, signed);
                let provider = sdk.context_provider_arc();
                // The block and the block before it can be signed by two quorums
                verify_fetching_quorum_keys(provider.as_ref(), 2, || {
                    verify_state_transition_refusal_around_verified_inclusion(
                        request.clone(),
                        answer.clone(),
                        inclusion.clone(),
                        provider.as_ref(),
                        version,
                    )
                })
                .await
                .map_err(|failure| match failure {
                    KeyFetchFailure::Refused(e) => Error::from(*e),
                    KeyFetchFailure::Decided(e) => *e,
                })?
                .state_around_block
            }
        };
        Ok(match state_around_block {
            RefusalStateVerification::Verified(pair) => Some(pair),
            RefusalStateVerification::NotInResponse => None,
            RefusalStateVerification::NotReadable => {
                debug!("wait: the state around the refusal's block is carried but not read");
                None
            }
        })
    }

    pub(super) async fn wait_with_verifier<F, Fut, E: From<Error> + From<WaitRefusal>>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        policy: WaitPolicy,
        verify: F,
    ) -> Result<StateTransitionWaitResult, E>
    where
        F: Fn(
                BroadcastStateTransitionRequest,
                WaitForStateTransitionResultResponse,
                Option<drive_proof_verifier::VerifiedTransactionReceipt>,
                MetadataArrival,
            ) -> Fut
            + Sync,
        Fut: Future<Output = Result<StateTransitionResultAroundBlock, Error>> + Send,
    {
        let verify = &verify;
        let transaction_id = hex::encode(self.id());
        trace!(%transaction_id, "wait: start");

        let retry_settings = match settings {
            Some(s) => sdk.dapi_client_settings.override_by(s.request_settings),
            None => sdk.dapi_client_settings,
        };

        let v1 = policy.v1;
        let wait_request = policy.wait_request(self, settings.as_ref());
        let wait_request = &wait_request;
        let unread = &UnreadAnswer::new();
        let factory = |request_settings: RequestSettings| async move {
            trace!("wait: executing request");
            let ask = async {
                wait_request
                    .clone()
                    .execute(sdk, request_settings)
                    .await
                    .inner_into()
            };
            // The answer is judged as fresh as it was when it arrived, not after the quorum key
            // of its receipt or a data contract was fetched, which other requests may outrun
            let (response, arrival) = unread.take_or_ask(sdk, ask).await?;
            trace!("wait: received response");

            let grpc_response: &WaitForStateTransitionResultResponse = &response.inner;
            let keep_if_unread = |error: &Error| {
                unread.keep_if_unread(
                    error,
                    &response.address,
                    response.retries,
                    grpc_response,
                    arrival,
                )
            };
            // A valid RPC reply ends transport retries. Its payload is still a
            // Result so that a refusal can only reach the caller as an error.
            let completed = |inner| {
                ExecutionResponse {
                    inner,
                    address: response.address.clone(),
                    retries: response.retries,
                }
                .into()
            };
            let mut item_index = None;
            // The receipt, verified once over the exact bytes submitted (without the sidecar)
            // and before any state proof is read. The state proofs are then read beside it from
            // the answer as it arrived.
            let mut receipt = None;
            let refusal = match &grpc_response.version {
                Some(wait_for_state_transition_result_response::Version::V0(result)) if !v1 => {
                    // A version 0 answer carries a receipt, and the state before the block,
                    // only for a wait that asked for that state. It is held to the same rule
                    // as a version 1 answer.
                    if result.transaction_receipt.is_some() || result.state_before_block.is_some() {
                        receipt = self
                            .verified_inclusion(sdk, grpc_response)
                            .await
                            .wrap_to_execution_result(&response)?
                            .inner;
                    }
                    match &result.result {
                        Some(wait_for_state_transition_result_response_v0::Result::Error(e)) => {
                            Some(e.clone())
                        }
                        _ => None,
                    }
                }
                Some(wait_for_state_transition_result_response::Version::V1(result)) if v1 => {
                    // A refusal's state after its block says something of the transition only
                    // beside a receipt too
                    if result.transaction_receipt.is_some()
                        || result.state_before_block.is_some()
                        || result.state_after_block.is_some()
                    {
                        receipt = self
                            .verified_inclusion(sdk, grpc_response)
                            .await
                            .wrap_to_execution_result(&response)?
                            .inner;
                    }
                    match &result.result {
                        // What a version 0 wait reports as a gRPC status, a version 1 wait
                        // reports in its answer: the node could not build the proof of a
                        // transition that executed. That says nothing of the transition, so
                        // the node is banned and the wait moves to another one, as it does on
                        // version 0, instead of ending as the transition's refusal.
                        Some(wait_for_state_transition_result_response_v1::Result::Error(e))
                            if receipt.is_none() && is_node_proof_failure_code(e.code) =>
                        {
                            warn!(
                                code = %Code::from(e.code as i32),
                                message = %e.message,
                                node = %response.address,
                                "wait: the node could not prove the executed transition; asking another node"
                            );
                            return Err::<Result<StateTransitionWaitResult, WaitRefusal>, _>(
                                Error::Proof(drive_proof_verifier::Error::NoProofInResult),
                            )
                            .wrap_to_execution_result(&response);
                        }
                        Some(wait_for_state_transition_result_response_v1::Result::Error(e)) => {
                            item_index = e.item_index;
                            Some(StateTransitionBroadcastErrorProto {
                                code: e.code,
                                message: e.message.clone(),
                                data: e.data.clone(),
                            })
                        }
                        _ => None,
                    }
                }
                _ => {
                    return Err::<Result<StateTransitionWaitResult, WaitRefusal>, _>(
                        Error::InvalidProvedResponse("wrong wait response version".into()),
                    )
                    .wrap_to_execution_result(&response)
                }
            };
            if let Some(e) = refusal {
                if !v1 {
                    let error: StateTransitionBroadcastError =
                        StateTransitionBroadcastError::try_from(e)
                            .wrap_to_execution_result(&response)?
                            .inner;
                    return Err::<Result<StateTransitionWaitResult, WaitRefusal>, _>(Error::from(
                        error,
                    ))
                    .wrap_to_execution_result(&response);
                }
                // The node's detail is outside the receipt. An unreadable hint
                // cannot undo a verified inclusion or change its result code.
                let error = StateTransitionBroadcastError::try_from(e.clone()).unwrap_or(
                    StateTransitionBroadcastError {
                        code: e.code,
                        message: e.message,
                        cause: None,
                        receipt: None,
                        state_around_block: None,
                    },
                );
                // A pair around the refusal's block that does not verify fails the answer as a
                // whole, as a state before the block that does not verify fails a success's
                let state_around_block = self
                    .verified_refusal_state(sdk, grpc_response, receipt.clone(), arrival)
                    .await
                    .inspect_err(keep_if_unread)
                    .wrap_to_execution_result(&response)?
                    .inner;
                return completed(Err(WaitRefusal {
                    error,
                    item_index,
                    receipt: receipt.map(Into::into),
                    state_around_block,
                }));
            }

            let state_request = self
                .state_proof_request()
                .wrap_to_execution_result(&response)?
                .inner;
            // A state before the block that does not verify fails the answer as a whole. The
            // reader hands back the receipt it read the state proofs beside.
            let StateTransitionResultAroundBlock {
                outcome,
                metadata,
                state_before_block,
                receipt,
            } = verify(state_request, grpc_response.clone(), receipt, arrival)
                .await
                .inspect_err(keep_if_unread)
                .wrap_to_execution_result(&response)?
                .inner;

            trace!("wait: proof verification successful");
            trace!(
                result_variant = %outcome.result().to_string(),
                execution_proved = outcome.is_execution_proved(),
                state_before_block = matches!(
                    state_before_block,
                    StateBeforeBlockVerification::Verified(_)
                ),
                "wait: result variant"
            );

            completed(Ok(StateTransitionWaitResult {
                outcome,
                metadata,
                receipt: receipt.map(Into::into),
                state_before_block,
            }))
        };

        // An answer verified with a data contract the context provider does not hold is verified
        // once the provider was given the contract.
        let future = sdk.retry_with_data_contracts_held(
            settings.map(|settings| settings.request_settings),
            retry_settings,
            factory,
        );
        // run the future with or without timeout, depending on the settings
        let wait_timeout = settings.and_then(|s| s.wait_timeout);

        trace!(timeout = ?wait_timeout, "wait: starting retry mechanism");

        let result = match wait_timeout {
            Some(timeout) => {
                trace!(?timeout, "wait: waiting with timeout");
                #[cfg(not(target_arch = "wasm32"))]
                let timed = tokio::time::timeout(timeout, future)
                    .await
                    .map_err(|elapsed| format!("{elapsed:?}"));
                #[cfg(target_arch = "wasm32")]
                let timed = {
                    let timer = sleep(timeout);
                    pin_mut!(future, timer);
                    match select(future, timer).await {
                        Either::Left((result, _)) => Ok(result),
                        Either::Right(_) => Err("Elapsed(())".to_owned()),
                    }
                };
                match timed {
                    Ok(result) => result,
                    Err(e) => {
                        warn!(?timeout, "wait: timeout reached");
                        Err(Error::TimeoutReached(
                            timeout,
                            format!("Timeout waiting for result of {} (tx id: {}) affecting object {}: {}",
                            self.transition.name(),
                            transaction_id,
                            self.transition.unique_identifiers().join(","),
                            e),
                        ))
                    }
                }
            }
            None => {
                trace!("wait: waiting without timeout");
                future.await
            }
        };
        let wait = match result? {
            Err(refusal) => {
                // A V1 error may describe a timeout or a failed proof after
                // execution. Only a signed nonzero code proves a paid refusal.
                if policy.require == ExecutionProved
                    && !refusal.receipt.is_some_and(|r| r.proved_included_paid())
                {
                    return Err(unproved_refusal(&refusal).into());
                }
                return Err(refusal.into());
            }
            Ok(wait) => wait,
        };
        match policy.require {
            ExecutionProved => Ok(wait.require_execution_proved()?),
            AffectedState => Ok(wait),
        }
    }
}

#[cfg(test)]
mod address_nonce_tests;

#[cfg(all(test, feature = "mocks"))]
mod document_delete_tests;

#[cfg(all(test, feature = "mocks"))]
mod state_before_block_tests;

#[cfg(all(test, feature = "mocks"))]
mod paid_refusal_tests;

#[cfg(all(test, feature = "mocks"))]
mod refusal_state_tests;

#[cfg(all(test, feature = "mocks"))]
mod inclusion_tests;

#[cfg(all(test, feature = "mocks"))]
mod own_submission_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::mock::Mockable;
    use dapi_grpc::tonic::Status;
    use dpp::consensus::signature::IdentityNotFoundError;
    #[cfg(feature = "mocks")]
    use dpp::consensus::{basic::BasicError, ConsensusError};
    use dpp::prelude::Identifier;
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::document_replace_transition::DocumentReplaceTransitionV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    #[cfg(feature = "mocks")]
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use rs_dapi_client::transport::{
        AppliedRequestSettings, BoxFuture, RequestErrorClassification, TransportClient,
        TransportError, TransportRequest,
    };
    use rs_dapi_client::{ConnectionPool, DapiClient, DapiClientError, DapiRequestExecutor, Uri};
    use std::collections::VecDeque;
    use std::future::ready;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[tokio::test]
    async fn should_wait_for_verified_result_after_ambiguous_broadcast() {
        let errors = [
            Error::AlreadyExists("tx already exists in cache".into()),
            Error::TimeoutReached(Duration::from_secs(10), "lost acknowledgement".into()),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::deadline_exceeded("relay timed out"),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::AlreadyExists("cached".into()))),
        ];
        for error in errors {
            let result =
                wait_after_broadcast(Err(error.into_unconfirmed()), async { Ok(42) }).await;
            assert_eq!(result.expect("verified wait result"), 42);
        }
    }

    #[tokio::test]
    async fn should_wait_after_dapi_confirmation_timeout_including_retry_wrappers() {
        let timeout = || {
            TransportError::Grpc(Status::resource_exhausted(
                "broadcasting state transition is timed out",
            ))
        };
        for error in [
            Error::DapiClientError(DapiClientError::Transport(timeout())),
            Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(Box::new(
                timeout(),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::Transport(timeout()),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::NoAvailableAddressesToRetry(Box::new(timeout())),
            ))),
        ] {
            assert_eq!(
                wait_after_broadcast(Err(error.into_unconfirmed()), async { Ok(42) })
                    .await
                    .unwrap(),
                42
            );
        }
    }

    #[tokio::test]
    async fn should_not_wait_after_other_resource_exhausted_refusals() {
        for message in [
            "mempool is full",
            "tenderdash is not responding: too many requests",
            "rate limited",
        ] {
            let error = Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::NoAvailableAddressesToRetry(Box::new(TransportError::Grpc(
                    Status::resource_exhausted(message),
                ))),
            )));
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a definite capacity refusal must not poll the result wait")
            })
            .await;
            assert_eq!(result.unwrap_err().to_string(), expected);
        }
    }

    #[tokio::test]
    async fn should_never_substitute_cache_hit_for_a_valid_proof() {
        for wait_error in [
            Error::InvalidProvedResponse("bad signature".into()),
            Error::ExecutionNotProved("affected-state snapshot only".into()),
            Error::TimeoutReached(Duration::from_secs(10), "no verified result".into()),
        ] {
            let expected = format!("state transition outcome is unconfirmed: a node accepted it or may have received it; reconcile the original operation before submitting a replacement; last error: {wait_error}");
            let result: Result<(), Error> = wait_after_broadcast(
                Err(Error::AlreadyExists("tx already exists in cache".into())),
                async { Err(wait_error) },
            )
            .await;
            assert_eq!(
                result.expect_err("proof is still mandatory").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_not_poll_result_wait_after_definite_broadcast_rejection() {
        for error in [
            missing_owner(owner_id()),
            Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::invalid_argument("invalid transition"),
            ))),
        ] {
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a definitive rejection must not poll the wait future")
            })
            .await;
            assert_eq!(
                result.expect_err("original rejection").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_return_failed_precondition_without_polling_result_wait() {
        for message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let error = Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::failed_precondition(message),
            )));
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a lone FailedPrecondition refusal must not poll the wait future")
            })
            .await;
            assert_eq!(
                result.expect_err("FailedPrecondition returned as is").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_wait_for_original_hash_after_uncertain_attempt_then_failed_precondition() {
        struct DummyClient;

        impl TransportClient for DummyClient {
            fn with_uri(_uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
                Ok(Self)
            }

            fn with_uri_and_settings(
                _uri: Uri,
                _settings: &AppliedRequestSettings,
                _pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Ok(Self)
            }
        }

        #[derive(Clone, Debug)]
        struct ScriptedBroadcast {
            outcomes:
                Arc<Mutex<VecDeque<Result<BroadcastStateTransitionResponse, TransportError>>>>,
        }

        impl Mockable for ScriptedBroadcast {}

        impl TransportRequest for ScriptedBroadcast {
            type Client = DummyClient;
            type Response = BroadcastStateTransitionResponse;
            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "broadcast_state_transition"
            }

            fn classify_error(&self, error: &TransportError) -> RequestErrorClassification {
                BroadcastStateTransitionRequest::default().classify_error(error)
            }

            fn execute_transport<'c>(
                self,
                _client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                let outcome = self
                    .outcomes
                    .lock()
                    .expect("outcomes lock")
                    .pop_front()
                    .expect("scripted broadcast outcome");
                Box::pin(ready(outcome))
            }
        }

        for refusal_message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let client = DapiClient::new(addresses(), RequestSettings::default());
            let scripted = ScriptedBroadcast {
                outcomes: Arc::new(Mutex::new(VecDeque::from([
                    Err(TransportError::Grpc(Status::deadline_exceeded(
                        "node A timed out",
                    ))),
                    Err(TransportError::Grpc(Status::failed_precondition(
                        refusal_message,
                    ))),
                ]))),
            };
            let execution_result = client
                .execute(
                    scripted,
                    RequestSettings {
                        retries: Some(3),
                        ..Default::default()
                    },
                )
                .await
                .inner_into();

            let exec_err = execution_result
                .as_ref()
                .expect_err("second attempt refused after first timed out");
            assert!(
                exec_err.is_possibly_accepted(),
                "earlier uncertain attempt must keep possibly_accepted set"
            );
            assert_eq!(exec_err.retries, 1);

            let broadcast_err = finish_broadcast(execution_result)
                .expect_err("finish_broadcast must preserve unconfirmed status");
            assert!(
                matches!(broadcast_err, Error::StateTransitionResultUnconfirmed(_)),
                "expected StateTransitionResultUnconfirmed, got: {broadcast_err:?}"
            );

            let mut waited_for_original = false;
            let waited = wait_after_broadcast(Err(broadcast_err), async {
                waited_for_original = true;
                Ok::<_, Error>("original-hash-result")
            })
            .await
            .expect("wait_after_broadcast must wait for the original hash");
            assert!(waited_for_original);
            assert_eq!(waited, "original-hash-result");
        }
    }

    fn owner_id() -> Identifier {
        Identifier::from([1; 32])
    }

    pub(super) fn document_create(contract_id: Identifier, document_type: &str) -> StateTransition {
        StateTransition::Batch(
            BatchTransitionV0 {
                owner_id: owner_id(),
                transitions: vec![DocumentTransition::Create(
                    DocumentCreateTransitionV0 {
                        base: DocumentBaseTransitionV0 {
                            id: Identifier::from([2; 32]),
                            identity_contract_nonce: 17,
                            document_type_name: document_type.to_string(),
                            data_contract_id: contract_id,
                        }
                        .into(),
                        entropy: [3; 32],
                        ..Default::default()
                    }
                    .into(),
                )],
                signature: vec![4; 65].into(),
                ..Default::default()
            }
            .into(),
        )
    }

    fn missing_owner(id: Identifier) -> Error {
        Error::Protocol(ProtocolError::ConsensusError(Box::new(
            IdentityNotFoundError::new(id).into(),
        )))
    }

    fn addresses() -> AddressList {
        "http://127.0.0.1:3001,http://127.0.0.1:3002,http://127.0.0.1:3003,http://127.0.0.1:3004"
            .parse()
            .expect("valid addresses")
    }

    /// A transition over `max_state_transition_size` is refused with the
    /// typed size error before any node is asked, instead of DAPI's untyped
    /// refusal.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_an_oversized_transition_before_dispatch() {
        let max_size = PlatformVersion::latest()
            .system_limits
            .max_state_transition_size as usize;
        let mut transition = document_create(Identifier::from([5; 32]), "note");
        assert!(transition.set_signature(vec![4; max_size].into()));
        let sdk = Sdk::new_mock();
        let request = TransitionSubmission::for_legacy_wait(&transition).unwrap();
        let error = transition
            .broadcast(&sdk, None)
            .await
            .expect_err("an oversized transition is refused");

        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(dapi.request_count(request.request()), 0, "nothing is sent");
        assert!(
            matches!(
                &error,
                Error::Protocol(ProtocolError::ConsensusError(e)) if matches!(
                    e.as_ref(),
                    ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(_))
                )
            ),
            "unexpected error: {:?}",
            error
        );
    }

    #[tokio::test]
    async fn should_preserve_timeouts_without_overriding_zero_retries() {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let timeouts = [
            Error::TimeoutReached(Duration::from_secs(10), "broadcast timed out".to_string()),
            Error::from(DapiClientError::Transport(TransportError::Grpc(
                Status::deadline_exceeded("broadcast timed out"),
            ))),
        ];
        for timeout in timeouts {
            let expected = timeout.to_string();
            let addresses = addresses();
            let mut timeout = Some(timeout);
            let mut attempts = 0;
            let error = broadcast_with_retries(
                &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
                &addresses,
                RequestSettings {
                    retries: Some(0),
                    ..Default::default()
                },
                |_, _| {
                    attempts += 1;
                    ready(Err(ExecutionError {
                        possibly_accepted: false,
                        inner: timeout.take().expect("zero retries permits only one send"),
                        address: addresses.get_live_addresses().into_iter().next(),
                        retries: 0,
                    }))
                },
            )
            .await
            .expect_err("ambiguous timeout is returned under the existing retry budget");
            assert_eq!(attempts, 1);
            assert_eq!(error.inner.to_string(), expected);
        }
    }

    #[test_case::test_case(None, 3)]
    #[test_case::test_case(Some(0), 1)]
    #[test_case::test_case(Some(1), 2)]
    #[test_case::test_case(Some(9), 3)]
    #[tokio::test]
    async fn should_bound_dpns_broadcast_attempts(retries: Option<usize>, expected: usize) {
        let transition = document_create(SystemDataContract::DPNS.id(), "preorder");
        let addresses = addresses();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings {
                retries,
                ..Default::default()
            },
            |_, settings| {
                attempts += 1;
                assert_eq!(settings.retries, Some(expected - attempts));
                ready(Err(ExecutionError {
                    possibly_accepted: true,
                    inner: Error::TimeoutReached(Duration::from_secs(1), "lost".into()),
                    address: addresses.get_live_addresses().into_iter().next(),
                    retries: 0,
                }))
            },
        )
        .await
        .expect_err("all attempts lose their response");
        assert_eq!(attempts, expected);
        assert_eq!(error.retries, expected);
        assert!(error.is_possibly_accepted());
        assert_eq!(addresses.get_live_addresses().len(), 4 - expected);
    }

    #[tokio::test]
    async fn should_count_lower_level_attempts_in_dpns_budget() {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let addresses = addresses();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings::default(),
            |_, settings| {
                attempts += 1;
                assert_eq!(settings.retries, Some(2));
                ready(Err(ExecutionError {
                    possibly_accepted: true,
                    inner: Error::TimeoutReached(Duration::from_secs(1), "lost response".into()),
                    address: addresses.get_live_addresses().into_iter().next(),
                    retries: 2,
                }))
            },
        )
        .await
        .expect_err("lower layer already consumed all three sends");
        assert_eq!(attempts, 1);
        assert_eq!(error.retries, 3);
    }

    #[test_case::test_case(false, true)]
    #[test_case::test_case(true, false)]
    #[test_case::test_case(true, true)]
    #[tokio::test]
    async fn should_stop_on_concrete_rejection_regardless_of_node_failover_settings(
        ban: bool,
        known_address: bool,
    ) {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let addresses: AddressList = "http://127.0.0.1:3001".parse().unwrap();
        let address = addresses.get_live_addresses()[0].clone();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings {
                ban_failed_address: Some(ban),
                ..Default::default()
            },
            |_, _| {
                attempts += 1;
                ready(Err(ExecutionError {
                    possibly_accepted: false,
                    inner: missing_owner(owner_id()),
                    address: known_address.then(|| address.clone()),
                    retries: 0,
                }))
            },
        )
        .await
        .expect_err("concrete refusal ends sending");
        assert_eq!(attempts, 1);
        assert_eq!(
            error.inner.to_string(),
            missing_owner(owner_id()).to_string()
        );
        assert_eq!(addresses.get_live_addresses().len(), 1);
    }

    #[tokio::test]
    async fn should_not_retry_unrelated_or_wait_phase_rejections() {
        let dpns = SystemDataContract::DPNS.id();
        let cases = [
            (
                document_create(Identifier::from([9; 32]), "preorder"),
                missing_owner(owner_id()),
            ),
            (document_create(dpns, "other"), missing_owner(owner_id())),
            (
                document_create(dpns, "domain"),
                missing_owner(Identifier::from([9; 32])),
            ),
            (
                document_create(dpns, "domain"),
                Error::AlreadyExists("already in mempool".into()),
            ),
            (
                document_create(dpns, "domain"),
                Error::Generic("Identity not found".into()),
            ),
            (
                document_create(dpns, "domain"),
                Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                    code: 20000,
                    message: "Identity not found".into(),
                    cause: Some(IdentityNotFoundError::new(owner_id()).into()),
                    receipt: None,
                    state_around_block: None,
                }),
            ),
        ];
        for (transition, error) in cases {
            let addresses = addresses();
            let mut error = Some(error);
            let mut attempts = 0;
            broadcast_with_retries(
                &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
                &addresses,
                RequestSettings::default(),
                |_, _| {
                    attempts += 1;
                    ready(Err(ExecutionError {
                        possibly_accepted: false,
                        inner: error
                            .take()
                            .expect("unrelated rejection must not be retried"),
                        address: addresses.get_live_addresses().into_iter().next(),
                        retries: 0,
                    }))
                },
            )
            .await
            .expect_err("rejection is returned unchanged");
            assert_eq!(attempts, 1);
            assert_eq!(addresses.get_live_addresses().len(), 4);
        }
    }

    #[test]
    fn should_exclude_multi_document_batches_and_non_create_actions() {
        let StateTransition::Batch(mut batch) =
            document_create(SystemDataContract::DPNS.id(), "domain")
        else {
            unreachable!();
        };
        let BatchTransition::V0(ref mut v0) = batch else {
            unreachable!();
        };
        v0.transitions.push(v0.transitions[0].clone());
        assert!(dpns_registration_document_type(&StateTransition::Batch(batch)).is_none());

        let transition = StateTransition::Batch(
            BatchTransitionV0 {
                owner_id: owner_id(),
                transitions: vec![DocumentTransition::Replace(
                    DocumentReplaceTransitionV0::default().into(),
                )],
                ..Default::default()
            }
            .into(),
        );
        assert!(dpns_registration_document_type(&transition).is_none());
    }

    /// The wait request a wait sends at `version` with `settings`.
    fn wait_request_at(
        version: &PlatformVersion,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
    ) -> WaitForStateTransitionResultRequest {
        let transition = document_create(Identifier::from([5; 32]), "note");
        let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
        WaitPolicy::new(require, version).wait_request(&submission, settings.as_ref())
    }

    #[test]
    fn should_wait_with_v1_and_ask_for_the_state_before_the_block_from_protocol_version_16() {
        use dapi_grpc::platform::v0::wait_for_state_transition_result_request::Version;

        for require in [AffectedState, ExecutionProved] {
            // Below 16 every wait is version 0 and asks for nothing it cannot get
            for protocol_version in [1, 14, 15] {
                let request = wait_request_at(
                    PlatformVersion::get(protocol_version).unwrap(),
                    require,
                    None,
                );
                let Some(Version::V0(v0)) = request.version else {
                    panic!("protocol version {protocol_version}: expected a version 0 wait");
                };
                assert!(v0.prove && !v0.prove_state_before_block);
            }
            // From 16 every wait is version 1, so it gets the receipt, and asks for the
            // state before the block unless the settings say not to
            for (prove_state_before_block, asks) in
                [(None, true), (Some(true), true), (Some(false), false)]
            {
                let settings = PutSettings {
                    prove_state_before_block,
                    ..Default::default()
                };
                let request = wait_request_at(PlatformVersion::latest(), require, Some(settings));
                let Some(Version::V1(v1)) = request.version else {
                    panic!("expected a version 1 wait");
                };
                assert!(v1.prove && !v1.request_user_balance);
                assert_eq!(
                    v1.prove_state_before_block, asks,
                    "{prove_state_before_block:?}"
                );
            }
        }
        // Batch intents wait the same way
        for (version, supported) in [
            (PlatformVersion::get(15).unwrap(), false),
            (PlatformVersion::latest(), true),
        ] {
            assert_eq!(WaitPolicy::for_intent(version).v1, supported);
            assert_eq!(
                WaitPolicy::for_intent(version).state_before_block,
                supported
            );
        }
    }

    fn wait(outcome: StateTransitionProofOutcome) -> StateTransitionWaitResult {
        StateTransitionWaitResult {
            outcome,
            metadata: Default::default(),
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    #[test]
    fn should_reject_affected_state_outcomes() {
        let snapshot =
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::from([1u8; 32]));
        let err = wait(StateTransitionProofOutcome::affected_state(snapshot))
            .require_execution_proved()
            .expect_err("affected-state outcomes must be rejected by the strict wait");
        assert!(matches!(err, Error::ExecutionNotProved(_)));

        let proved =
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::from([1u8; 32]));
        wait(StateTransitionProofOutcome::execution_proved(proved))
            .require_execution_proved()
            .expect("execution-proved outcomes must pass the strict wait");
    }

    /// The outcome an erase produces, run through both gates. A transition
    /// family the classifier reports as affected state cannot use the strict
    /// wait: its own valid proof would come back as an error.
    #[test]
    fn should_accept_affected_state_while_the_strict_wait_refuses_it() {
        use std::collections::BTreeMap;

        let erased = || {
            StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(
                Identifier::from([9u8; 32]),
                None,
            )]))
        };

        let err = wait(StateTransitionProofOutcome::affected_state(erased()))
            .require_execution_proved()
            .expect_err("the strict wait must refuse an erase's own outcome");
        assert!(matches!(err, Error::ExecutionNotProved(_)));

        let result = wait(StateTransitionProofOutcome::affected_state(erased()))
            .into_result::<StateTransitionProofResult>()
            .unwrap();
        let StateTransitionProofResult::VerifiedDocuments(documents) = result else {
            panic!("the affected-state wait must return the document observation");
        };
        assert_eq!(documents.len(), 1);
        assert_eq!(documents.get(&Identifier::from([9u8; 32])), Some(&None));
    }
}

#[cfg(test)]
mod transition_protocol_requirement_tests {
    use super::*;
    #[cfg(feature = "mocks")]
    use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    #[cfg(feature = "mocks")]
    use crate::SdkBuilder;
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
        PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
    };
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    #[cfg(feature = "mocks")]
    use dpp::version::PlatformVersion;

    fn action() -> SerializedAction {
        SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        }
    }

    /// A private document create of version 0 is broadcast from protocol version 15, and one
    /// of version 1, which names its targets, from 16, bucket 0 included: a node before 16
    /// refuses it, so the SDK refuses to send it there.
    #[test]
    fn should_require_protocol_16_for_a_private_create_naming_a_bucket() {
        let v0 = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(
                PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    entries: vec![BinaryData::new(vec![7; 64])],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        let v1 = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(
                PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                    targets: vec![PrivateDocumentEntriesTarget {
                        data_contract_id: Identifier::from([2; 32]),
                        document_type_name: "secret".to_string(),
                        bucket: 0,
                        entries: vec![BinaryData::new(vec![7; 64])],
                    }],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        assert_eq!(
            transition_protocol_requirement(&v0).map(|requirement| requirement.protocol_version),
            Some(15)
        );
        assert_eq!(
            transition_protocol_requirement(&v1).map(|requirement| requirement.protocol_version),
            Some(16)
        );
    }

    /// A request built outside `submit`, as identity create builds its own, still passes the
    /// network gate: on a network that does not serve the kind it is refused before any node
    /// is asked.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_check_the_network_before_sending_a_prepared_request() {
        let transition = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(
                PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    entries: vec![BinaryData::new(vec![7; 64])],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        let request = transition
            .broadcast_request_for_state_transition()
            .expect("a request");
        let sdk: Sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(14).expect("protocol version 14"))
            .build()
            .expect("a mock sdk")
            .with_protocol_gate_enforced();

        let error =
            match TransitionSubmission::submit_request(&transition, request.clone(), &sdk, None)
                .await
            {
                Ok((_, broadcast)) => {
                    panic!("expected a refusal before sending, got {broadcast:?}")
                }
                Err(error) => error,
            };

        assert!(
            matches!(
                &error,
                Error::ProtocolVersionNotActive {
                    method: BROADCAST_STATE_TRANSITION_METHOD,
                    required: 15,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            sdk.mock_dapi().lock().await.request_count(&request),
            0,
            "nothing is sent"
        );
    }
}

#[cfg(test)]
mod reported_refusal_tests {
    use super::*;
    use dpp::consensus::signature::IdentityNotFoundError;
    use dpp::consensus::ConsensusError;
    use dpp::prelude::Identifier;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;

    fn missing_identity() -> ConsensusError {
        IdentityNotFoundError::new(Identifier::from([1; 32])).into()
    }

    fn refusal(code: u32, cause: Option<ConsensusError>) -> StateTransitionBroadcastError {
        StateTransitionBroadcastError {
            code,
            message: "refused by the node".into(),
            cause,
            receipt: None,
            state_around_block: None,
        }
    }

    fn reported(code: u32, cause: Option<ConsensusError>) -> Error {
        Error::StateTransitionBroadcastError(refusal(code, cause))
    }

    fn receipt(code: u32) -> VerifiedTransactionReceipt {
        VerifiedTransactionReceipt {
            block_height: 815_000,
            code,
            gas_used: 1_000,
        }
    }

    /// A refusal the wait reported, proved by a block that holds the transition with that
    /// code, is Platform's verdict: returned with its consensus cause and the receipt that
    /// proves it, never as unconfirmed.
    #[test]
    fn should_return_a_reported_refusal_that_a_proved_receipt_confirms() {
        let code = missing_identity().code();

        let error = settle_proved_refusal(
            refusal(code, Some(missing_identity())).proved_by(Some(receipt(code)), None),
        );

        assert!(!error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(error.consensus_error().map(ErrorWithCode::code), Some(code));
        assert_eq!(error.refusal_receipt(), Some(&receipt(code)));
    }

    /// The node's decoded cause is not covered by the receipt: a cause whose code is not the
    /// proved one is dropped, while the proved refusal stands with its receipt.
    #[test]
    fn should_drop_a_reported_cause_whose_code_is_not_the_proved_one() {
        let proved = missing_identity().code() + 1;

        let error = settle_proved_refusal(
            refusal(proved, Some(missing_identity())).proved_by(Some(receipt(proved)), None),
        );

        let Error::StateTransitionBroadcastError(refusal) = &error else {
            panic!("expected the proved refusal, got {error:?}");
        };
        assert_eq!(refusal.code, proved);
        assert!(refusal.cause.is_none());
        assert_eq!(refusal.receipt, Some(receipt(proved)));
    }

    /// Without a receipt that proves the reported code (none found, an executed transition, or
    /// a different code), the refusal is one node's word: no receipt is attached to it, and it
    /// stays unconfirmed, with no consensus verdict to act on. A lookup that failed attaches
    /// nothing either
    /// (`should_keep_a_batch_refusal_unconfirmed_when_its_receipt_cannot_be_read`).
    #[test]
    fn should_keep_a_reported_refusal_unconfirmed_without_a_matching_receipt() {
        let code = missing_identity().code();

        for answer in [None, Some(receipt(0)), Some(receipt(code + 1))] {
            let proved = refusal(code, Some(missing_identity())).proved_by(answer, None);
            assert_eq!(proved.receipt, None, "{answer:?}");

            let error = settle_proved_refusal(proved);

            assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
            assert!(error.consensus_error().is_none());
            assert_eq!(error.refusal_receipt(), None);
        }
    }

    /// Only the kinds that settle a paid refusal are looked up. Another transition's refusal (a
    /// credit transfer here) stays unconfirmed without a request.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_keep_a_refusal_of_a_credit_transfer_unconfirmed() {
        let transition = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransitionV0::default().into(),
        );
        let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
        let sdk = Sdk::new_mock();
        let code = missing_identity().code();

        let error = submission
            .wait_failure(&sdk, None, reported(code, Some(missing_identity())))
            .await;

        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
    }

    /// A batch refusal whose receipt cannot be read (here the mock serves no status) stays
    /// unconfirmed.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_keep_a_batch_refusal_unconfirmed_when_its_receipt_cannot_be_read() {
        let transition = super::tests::document_create(Identifier::from([5; 32]), "note");
        let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
        let sdk = Sdk::new_mock();
        let code = missing_identity().code();

        let error = submission
            .wait_failure(&sdk, None, reported(code, Some(missing_identity())))
            .await;

        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(error.refusal_receipt(), None);
    }
}
