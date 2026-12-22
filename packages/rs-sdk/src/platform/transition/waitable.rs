use std::collections::BTreeMap;

use super::broadcast::{
    BroadcastStateTransition, StateBeforeBlockVerification, StateTransitionWaitResult,
    TypedWaitResult,
};
use super::broadcast_request::TransitionSubmission;
use super::put_identity::identity_from_create_wait;
use super::put_settings::PutSettings;
use crate::platform::Fetch;
use crate::Error;
use crate::Sdk;
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::prelude::{DataContract, Identifier, Identity};
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::StateTransition;
use dpp::state_transition::StateTransitionLike;
use dpp::voting::votes::Vote;
use dpp::ProtocolError;
use rs_dapi_client::RequestSettings;

/// Waitable trait provides a way to wait for a response of a state transition after it has been broadcast and
/// receive altered objects. The transition must have been sent in the legacy form.
///
/// This is a simple convenience trait wrapping the [`BroadcastStateTransition::wait_for_response`] method.
#[async_trait::async_trait]
pub trait Waitable: Sized {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error>;
}

/// [`Waitable`] that returns the object with what the wait established: the guarantee, the
/// owner's balance, the metadata, the receipt and the state before the transition's block.
/// The transition must have been sent in the legacy form.
#[async_trait::async_trait]
pub trait WaitableWithWaitResult: Waitable {
    /// [`Waitable::wait_for_response`] that returns the object with what the wait established.
    async fn wait_for_response_with_wait_result(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error>;
}

#[async_trait::async_trait]
impl Waitable for DataContract {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<DataContract, Error> {
        Self::wait_for_response_with_wait_result(sdk, state_transition, settings)
            .await
            .map(|waited| waited.value)
    }
}

#[async_trait::async_trait]
impl WaitableWithWaitResult for DataContract {
    async fn wait_for_response_with_wait_result(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<DataContract>, Error> {
        match &state_transition {
            // A contract update proof authenticates the current contract
            // body — a height-pinned snapshot — and cannot bind this
            // update's execution, so the snapshot wait is required. So is it
            // for a create from protocol version 16: a create of the same id
            // carrying the other contract format, schemas before 16 and typed
            // definitions from it, leaves the same contract, so its proof is
            // a snapshot too. A create proven by a producer before 16 is
            // still proven executed, which this wait accepts as well.
            StateTransition::DataContractUpdate(_) | StateTransition::DataContractCreate(_) => {
                state_transition
                    .wait_for_affected_state_with_wait_result(sdk, settings)
                    .await
            }
            _ => {
                state_transition
                    .wait_for_response_with_wait_result(sdk, settings)
                    .await
            }
        }
    }
}

#[async_trait::async_trait]
impl Waitable for Document {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        Self::wait_for_response_with_wait_result(sdk, state_transition, settings)
            .await
            .map(|waited| waited.value)
    }
}

#[async_trait::async_trait]
impl WaitableWithWaitResult for Document {
    async fn wait_for_response_with_wait_result(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error> {
        let doc_id = single_document_id(&state_transition)?;
        state_transition
            .wait_for_response_with_wait_result::<BTreeMap<Identifier, Option<Document>>>(
                sdk, settings,
            )
            .await?
            .try_map(|mut documents| take_document(&mut documents, doc_id))
    }
}

/// Waits for the proof of a legacy-form document batch and returns the document it left
/// together with the credit balance of the batch's owner after it: from
/// protocol version 14 the proof carries both, read from one state, and the
/// verified outcome hands the balance out; a proof made at an earlier version
/// carries only the document and the balance is `None`. The balance is a
/// snapshot at the proof's block, so it may already include later transitions
/// of the same identity.
///
/// Unlike [`Waitable::wait_for_response`] for a document, this accepts an
/// affected-state outcome too: it takes the guarantee the verifier gives this
/// write, as the typed document waits do. The proof of a write to an indexOnly
/// type, of a write whose token cost is paid from a shielded pool, and, on a
/// document type with permissions, of any write but a create shows the state
/// the write leaves; every other document write is proved executed.
pub async fn wait_for_document_and_owner_balance(
    sdk: &Sdk,
    state_transition: StateTransition,
    settings: Option<PutSettings>,
) -> Result<(Document, Option<Credits>), Error> {
    wait_for_document_and_owner_balance_with_wait_result(sdk, state_transition, settings)
        .await
        .map(|waited| (waited.value, waited.owner_balance))
}

/// [`wait_for_document_and_owner_balance`] that also returns the verified
/// metadata of the response: its height is the block the balance is a
/// snapshot at, so a caller that keeps the balance can order it against
/// balances it read elsewhere.
pub(crate) async fn wait_for_document_and_owner_balance_with_metadata(
    sdk: &Sdk,
    state_transition: StateTransition,
    settings: Option<PutSettings>,
) -> Result<(Document, Option<Credits>, ResponseMetadata), Error> {
    wait_for_document_and_owner_balance_with_wait_result(sdk, state_transition, settings)
        .await
        .map(|waited| (waited.value, waited.owner_balance, waited.metadata))
}

/// [`wait_for_document_and_owner_balance`] that returns the document with what the wait
/// established: the owner's balance and the metadata, as the other forms do, and the guarantee,
/// the receipt and the state before the transition's block.
pub async fn wait_for_document_and_owner_balance_with_wait_result(
    sdk: &Sdk,
    state_transition: StateTransition,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<Document>, Error> {
    let doc_id = single_document_id(&state_transition)?;
    let wait = state_transition
        .wait_for_outcome(sdk, StateTransitionProofGuarantee::AffectedState, settings)
        .await?;
    proved_document(wait, doc_id)
}

impl TransitionSubmission<'_> {
    /// The document this submission's verified proof holds, the proof held to
    /// `requirement`, with what the wait established.
    pub(crate) async fn wait_for_document_with_wait_result(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        requirement: StateTransitionProofGuarantee,
    ) -> Result<TypedWaitResult<Document>, Error> {
        let doc_id = single_document_id(self.transition)?;
        let wait = self.wait_for_outcome(sdk, requirement, settings).await?;
        proved_document(wait, doc_id)
    }
}

/// The document `doc_id` names out of `wait`, with the rest of what the wait established.
fn proved_document(
    wait: StateTransitionWaitResult,
    doc_id: Identifier,
) -> Result<TypedWaitResult<Document>, Error> {
    wait.into_typed::<BTreeMap<Identifier, Option<Document>>>()?
        .try_map(|mut documents| take_document(&mut documents, doc_id))
}

/// The id of the one document a batch transition modifies.
fn single_document_id(state_transition: &StateTransition) -> Result<Identifier, Error> {
    if let StateTransition::Batch(transition) = state_transition {
        let ids = transition.modified_data_ids();
        if ids.len() != 1 {
            return Err(Error::Protocol(
                dpp::ProtocolError::InvalidStateTransitionType(format!(
                    "expected state transition with exactly one document, got {}",
                    ids.into_iter()
                        .map(|id| id
                            .to_string(dpp::platform_value::string_encoding::Encoding::Base58))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            ));
        }
        Ok(ids[0])
    } else {
        Err(Error::Protocol(ProtocolError::InvalidStateTransitionType(
            format!(
                "expected state transition to be a DocumentsBatchTransition, got {}",
                state_transition.name()
            ),
        )))
    }
}

/// The proved document out of a verified documents result.
fn take_document(
    documents: &mut BTreeMap<Identifier, Option<Document>>,
    doc_id: Identifier,
) -> Result<Document, Error> {
    documents
        .remove(&doc_id)
        .ok_or(Error::InvalidProvedResponse(
            "did not prove the sent document".to_string(),
        ))?
        .ok_or(Error::InvalidProvedResponse(
            "expected there to actually be a document".to_string(),
        ))
}

#[async_trait::async_trait]
impl Waitable for Identity {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        Self::wait_for_response_with_wait_result(sdk, state_transition, settings)
            .await
            .map(|waited| waited.value)
    }
}

/// The created identity with what the wait for its create established
/// ([`TransitionSubmission::wait_for_identity_with_wait_result`]).
#[async_trait::async_trait]
impl WaitableWithWaitResult for Identity {
    async fn wait_for_response_with_wait_result(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error> {
        TransitionSubmission::for_legacy_wait(&state_transition)?
            .wait_for_identity_with_wait_result(sdk, settings)
            .await
    }
}

impl TransitionSubmission<'_> {
    /// The identity this identity create made, with what its wait established.
    ///
    /// The identity is what [`identity_from_create_wait`] makes of the wait: built from the
    /// keys the create names when they are its whole key set, otherwise read whole. A read is
    /// `value` only: the other fields are the wait's, and its `metadata` is the block of the
    /// proof of the create, not of the read. For a create, `state_before_block` shows the keys
    /// the create names as absent before its block, not a whole identity.
    ///
    /// When the result wait reports the identity already exists, the identity is read instead
    /// of waited for: the result then carries that read's metadata, the
    /// [`AffectedState`](StateTransitionProofGuarantee::AffectedState) guarantee, no receipt and
    /// [`StateBeforeBlockVerification::NotInResponse`].
    pub(super) async fn wait_for_identity_with_wait_result(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Identity>, Error> {
        // The affected state: from protocol version 16 the proof of a create holds the keys it
        // names, which stand for the identity with or without the receipt that proves this
        // create executed; any other result needs that proof ([`identity_from_create_wait`])
        match self
            .wait_for_outcome(sdk, StateTransitionProofGuarantee::AffectedState, settings)
            .await
        {
            Ok(wait) => {
                wait.into_typed_with(|wait| identity_from_create_wait(sdk, wait))
                    .await
            }
            // TODO: We need to refactor sdk Error to be able to retrieve gRPC error code and identify conflicts
            Err(Error::AlreadyExists(_)) => {
                let identity_id = if let StateTransition::IdentityCreate(st) = self.transition {
                    st.identity_id()
                } else {
                    return Err(Error::Generic(format!(
                        "expected identity create state transition, got {:?}",
                        self.transition.name()
                    )));
                };

                tracing::debug!(
                    ?identity_id,
                    "attempt to create identity that already exists"
                );
                // Read as `Identity::fetch` reads it, keeping the metadata for the result
                let (identity, metadata) = Identity::fetch_with_metadata(
                    sdk,
                    identity_id,
                    Some(RequestSettings::default()),
                )
                .await?;
                let identity = identity.ok_or(Error::Generic(
                    "identity was proved to not exist but was said to exist".to_string(),
                ))?;
                // Read, not waited for: the read's proof shows the identity at its block, a
                // snapshot, and there is no receipt or state before a block
                Ok(TypedWaitResult {
                    value: identity,
                    guarantee: StateTransitionProofGuarantee::AffectedState,
                    owner_balance: None,
                    metadata,
                    receipt: None,
                    state_before_block: StateBeforeBlockVerification::NotInResponse,
                })
            }
            Err(e) => Err(e),
        }
    }
}

#[async_trait::async_trait]
impl Waitable for Vote {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        Self::wait_for_response_with_wait_result(sdk, state_transition, settings)
            .await
            .map(|waited| waited.value)
    }
}

#[async_trait::async_trait]
impl WaitableWithWaitResult for Vote {
    async fn wait_for_response_with_wait_result(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error> {
        state_transition
            .wait_for_response_with_wait_result(sdk, settings)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::document::DocumentV0;
    use dpp::state_transition::proof_result::{
        StateTransitionProofOutcome, StateTransitionProofResult,
    };

    const OWNER_BALANCE: Credits = 2_743_797_100;

    fn document_id() -> Identifier {
        Identifier::from([7u8; 32])
    }

    fn document() -> Document {
        Document::V0(DocumentV0 {
            id: document_id(),
            owner_id: Identifier::from([2u8; 32]),
            ..Default::default()
        })
    }

    fn proved_documents(document: Option<Document>) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(document_id(), document)]))
    }

    /// A wait that verified `outcome`, without a receipt or a state before the block.
    fn wait_with(outcome: StateTransitionProofOutcome) -> StateTransitionWaitResult {
        StateTransitionWaitResult {
            outcome,
            metadata: ResponseMetadata::default(),
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// The document and the owner's balance [`proved_document`] reads out of `outcome`.
    fn document_and_owner_balance(
        outcome: StateTransitionProofOutcome,
        doc_id: Identifier,
    ) -> Result<(Document, Option<Credits>), Error> {
        proved_document(wait_with(outcome), doc_id)
            .map(|waited| (waited.value, waited.owner_balance))
    }

    #[test]
    fn should_return_document_and_owner_balance_from_an_execution_proof() {
        let outcome =
            StateTransitionProofOutcome::execution_proved(proved_documents(Some(document())))
                .with_owner_balance(Some(OWNER_BALANCE));

        let (proved, owner_balance) = document_and_owner_balance(outcome, document_id())
            .expect("an execution proof of the sent document must be accepted");

        assert_eq!(proved, document());
        assert_eq!(owner_balance, Some(OWNER_BALANCE));
    }

    #[test]
    fn should_return_no_owner_balance_for_a_proof_made_before_protocol_version_14() {
        let outcome =
            StateTransitionProofOutcome::execution_proved(proved_documents(Some(document())));

        let (proved, owner_balance) = document_and_owner_balance(outcome, document_id())
            .expect("a document-only proof must still give the document");

        assert_eq!(proved, document());
        assert_eq!(owner_balance, None);
    }

    #[test]
    fn should_accept_an_affected_state_outcome_with_its_owner_balance_when_not_required() {
        let outcome =
            StateTransitionProofOutcome::affected_state(proved_documents(Some(document())))
                .with_owner_balance(Some(OWNER_BALANCE));

        let (proved, owner_balance) = document_and_owner_balance(outcome, document_id())
            .expect("an indexOnly document's snapshot must be accepted");

        assert_eq!(proved, document());
        assert_eq!(owner_balance, Some(OWNER_BALANCE));
    }

    #[test]
    fn should_reject_an_outcome_that_does_not_prove_the_sent_document() {
        for result in [
            StateTransitionProofResult::VerifiedDocuments(BTreeMap::new()),
            proved_documents(None),
        ] {
            let outcome = StateTransitionProofOutcome::execution_proved(result)
                .with_owner_balance(Some(OWNER_BALANCE));

            let error = document_and_owner_balance(outcome, document_id())
                .expect_err("an outcome without the sent document must be rejected");

            assert!(matches!(error, Error::InvalidProvedResponse(_)));
        }
    }

    #[test]
    fn should_reject_an_outcome_that_is_not_a_documents_result() {
        let outcome = StateTransitionProofOutcome::execution_proved(
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(document_id()),
        );

        let error = document_and_owner_balance(outcome, document_id())
            .expect_err("a non-document result must be rejected");

        assert!(matches!(error, Error::InvalidProvedResponse(_)));
    }
}
