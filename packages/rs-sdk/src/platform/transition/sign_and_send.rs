//! Signing a write and sending it, once more when another client used its nonce.
//!
//! The SDK remembers the last nonce of an identity and counts on from it, so that a write does
//! not have to ask Platform first. When another client wrote for the same identity meanwhile,
//! the next write here carries a nonce that client used, and Platform refuses it when it
//! arrives: nothing is applied and nothing is charged. [`Sdk::sign_and_send`] then reads the
//! nonce again, signs the write again and sends it once more, so its caller never sees the
//! refusal.
//!
//! Only the writes that build, sign and send in one call go through here. A transition the
//! caller signed or keeps is sent as it is and its refusal returned as it is: the SDK never
//! replaces one.

use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::broadcast_request::TransitionSubmission;
use super::identity_intent::IdentityTransitionIntent;
use super::node_status::NodeTransitionStatus;
use super::outcome::SignedNonce;
use super::put_settings::PutSettings;
use crate::platform::{DocumentQuery, Fetch};
use crate::{Error, Sdk};
use dpp::document::{Document, DocumentV0Getters};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use std::future::Future;
use std::pin::Pin;
use tracing::debug;

/// What a write signed: the transition it sends.
pub(crate) trait SignedWrite {
    /// The transition, with the nonce it takes.
    fn transition(&self) -> &StateTransition;
    /// The id of the bytes sent last.
    fn transaction_id(&self) -> Result<[u8; 32], Error>;
}

impl SignedWrite for StateTransition {
    fn transition(&self) -> &StateTransition {
        self
    }

    fn transaction_id(&self) -> Result<[u8; 32], Error> {
        Ok(StateTransition::transaction_id(self)?)
    }
}

impl SignedWrite for IdentityTransitionIntent {
    fn transition(&self) -> &StateTransition {
        self.unsigned()
    }

    fn transaction_id(&self) -> Result<[u8; 32], Error> {
        Ok(self.current_attempt().id())
    }
}

/// The future `start` returns, boxed where it is made. The write's own future then holds a
/// pointer to it and its poll never has it on the stack: a write is awaited deep inside the
/// wallet's operations, whose stack is small.
pub(super) fn boxed<F: Future>(start: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(start())
}

impl Sdk {
    /// Sign a write with `sign` and send it with `send`, and do both once more when Platform
    /// refused the first for a nonce another client used
    /// ([`Self::another_client_used_its_nonce`]). Returns what `send` made of the one sent last.
    ///
    /// `sign` reserves the nonce it signs, so the second call signs a new one: the refusal
    /// marked the remembered nonce stale. `send` hands back what it sent, and returns the error
    /// of the broadcast as the broadcast gave it, which is what tells a refusal from a
    /// transition a node may have accepted. When the second signing fails, the refusal of the
    /// first stands: nothing else was sent. When the second is sent, its result is returned
    /// whatever it is.
    ///
    /// The whole operation is boxed, as signing is ([`Self::sign_with_identity_nonce`]), and so
    /// is what was signed: a transition is large, and is moved from step to step.
    pub(crate) fn sign_and_send<'a, W, T, Sign, Signing, Dispatch, Sending>(
        &'a self,
        settings: Option<PutSettings>,
        sign: Sign,
        send: Dispatch,
    ) -> Pin<Box<impl Future<Output = Result<T, Error>> + 'a>>
    where
        W: SignedWrite + 'a,
        T: 'a,
        Sign: Fn() -> Signing + 'a,
        Signing: Future<Output = Result<W, Error>> + 'a,
        Dispatch: Fn(Box<W>) -> Sending + 'a,
        Sending: Future<Output = (Box<W>, Result<T, Error>)> + 'a,
    {
        Box::pin(async move {
            let signed = boxed(&sign).await.map(Box::new)?;
            let (signed, sent) = boxed(|| send(signed)).await;
            let refusal = match sent {
                Ok(sent) => return Ok(sent),
                Err(error) => error,
            };
            if !boxed(|| self.another_client_used_its_nonce(&*signed, &refusal, settings)).await {
                return Err(refusal);
            }
            debug!(%refusal, "another client used the nonce of this write; signing it again");
            let signed_again = match boxed(&sign).await.map(Box::new) {
                Ok(signed_again) => signed_again,
                Err(error) => {
                    debug!(%error, "the refused write could not be signed again");
                    return Err(refusal);
                }
            };
            boxed(|| send(signed_again)).await.1
        })
    }

    /// [`Self::sign_and_send`] for a write that is broadcast and waited for with the guarantee
    /// `require`.
    pub(crate) fn sign_and_wait<'a, T, Sign, Signing>(
        &'a self,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        sign: Sign,
    ) -> Pin<Box<impl Future<Output = Result<TypedWaitResult<T>, Error>> + 'a>>
    where
        T: TryFrom<StateTransitionProofResult> + Send + 'a,
        Sign: Fn() -> Signing + 'a,
        Signing: Future<Output = Result<StateTransition, Error>> + 'a,
    {
        self.sign_and_send(settings, sign, move |transition| async move {
            let waited = match require {
                StateTransitionProofGuarantee::ExecutionProved => {
                    boxed(|| transition.broadcast_and_wait_with_wait_result(self, settings)).await
                }
                StateTransitionProofGuarantee::AffectedState => {
                    boxed(|| {
                        transition
                            .broadcast_and_wait_for_affected_state_with_wait_result(self, settings)
                    })
                    .await
                }
            };
            (transition, waited)
        })
    }

    /// [`Self::sign_and_send`] for the write of one document, waited for with the guarantee its
    /// proof gives it.
    pub(crate) fn sign_and_wait_for_document<'a, Sign, Signing>(
        &'a self,
        settings: Option<PutSettings>,
        sign: Sign,
    ) -> Pin<Box<impl Future<Output = Result<TypedWaitResult<Document>, Error>> + 'a>>
    where
        Sign: Fn() -> Signing + 'a,
        Signing: Future<Output = Result<StateTransition, Error>> + 'a,
    {
        self.sign_and_send(settings, sign, move |transition| async move {
            let waited = boxed(|| self.submit_and_wait_for_document(&transition, settings)).await;
            (transition, waited)
        })
    }

    async fn submit_and_wait_for_document(
        &self,
        transition: &StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Document>, Error> {
        let (submission, broadcast) =
            boxed(|| TransitionSubmission::submit(transition, self, settings)).await?;
        let submission = &submission;
        let wait = boxed(|| {
            submission.wait_for_document_with_wait_result(
                self,
                settings,
                StateTransitionProofGuarantee::AffectedState,
            )
        });
        boxed(|| submission.wait_after_broadcast(self, settings, broadcast, wait)).await
    }

    /// [`Self::sign_and_send`] for a write that is broadcast and not waited for. Returns the
    /// transition that was sent.
    pub(crate) fn sign_and_broadcast<'a, Sign, Signing>(
        &'a self,
        settings: Option<PutSettings>,
        sign: Sign,
    ) -> Pin<Box<impl Future<Output = Result<StateTransition, Error>> + 'a>>
    where
        Sign: Fn() -> Signing + 'a,
        Signing: Future<Output = Result<StateTransition, Error>> + 'a,
    {
        self.sign_and_send(settings, sign, move |transition| async move {
            let broadcast = transition.broadcast(self, settings).await;
            let sent = broadcast.map(|()| StateTransition::clone(&transition));
            (transition, sent)
        })
    }

    /// Whether `error`, which sending `signed` ended with, is Platform's refusal of its nonce
    /// because another client used it, so that the write was not made and signing it again
    /// makes it once.
    ///
    /// All of this has to hold, and whatever cannot be found out counts as "no":
    ///
    /// - every node that was sent it refused it when it arrived, the last one for a nonce used
    ///   already. The broadcast decides that: once any attempt may have been accepted, its
    ///   error is [`Error::StateTransitionResultUnconfirmed`], which is no such refusal;
    /// - the SDK took the nonce from memory and for the first time
    ///   ([`NonceCache::is_from_memory`](crate::internal_cache::NonceCache::is_from_memory)), so
    ///   no transition it built whose outcome may be open holds it;
    /// - a proved read shows the nonce used, so what was refused can not execute later, beside
    ///   what is signed in its place;
    /// - a node asked for the refused bytes does not know them, so they are not what used it.
    ///   That answer is unproved, and so it only ever stops the second send: the three before
    ///   it are what allows one;
    /// - the document it changes, if it changes one, is still as the write needs it
    ///   ([`Self::document_is_where_it_was`]).
    async fn another_client_used_its_nonce(
        &self,
        signed: &impl SignedWrite,
        error: &Error,
        settings: Option<PutSettings>,
    ) -> bool {
        let Error::Protocol(ProtocolError::ConsensusError(cause)) = error else {
            return false;
        };
        let Some(signed_nonce) = SignedNonce::of(signed.transition()) else {
            return false;
        };
        if !signed_nonce.is_refused_as_taken(cause) {
            return false;
        }
        let SignedNonce {
            identity_id,
            contract_id,
            nonce,
            ..
        } = signed_nonce;
        if !self
            .nonce_cache
            .is_from_memory(identity_id, contract_id, nonce)
            .await
        {
            return false;
        }
        let taken = signed_nonce.proved_taken_at(self).await;
        let Ok(Some(taken_at)) = taken else {
            debug!(?taken, "the nonce of the refused write is not proved used");
            return false;
        };
        let Ok(id) = signed.transaction_id() else {
            return false;
        };
        let seen = self
            .recent_state_transition_status(id, settings.map(|settings| settings.request_settings))
            .await
            .map(|view| view.status);
        if !matches!(seen, Ok(NodeTransitionStatus::Unknown)) {
            debug!(?seen, "the refused write may itself have used its nonce");
            return false;
        }
        let unmoved = self
            .document_is_where_it_was(signed.transition(), taken_at, settings)
            .await;
        if !matches!(unmoved, Ok(true)) {
            debug!(
                ?unmoved,
                "the document of the refused write is not proved unchanged"
            );
            return false;
        }
        true
    }

    /// Whether the document `transition` changes is proved to be as the write needs it: at the
    /// revision before the one a replace, a transfer, a price or a purchase writes, and there at
    /// all for a delete. `true` for a write that changes no stored document; a create has a new
    /// id. `false` for a delete of an indexOnly entry, an erase, a moderation of a document
    /// and an approval of a team action, which a read of the document by its id does not answer.
    ///
    /// The read has to be of a block no older than `nonce_taken_at`, the one the nonce was
    /// proved used at: an older one may not show what the other client wrote.
    ///
    /// The client that used the nonce may have changed that very document. The write can then
    /// not succeed on any nonce, and Platform charges for refusing it, where the refusal of its
    /// nonce was free.
    async fn document_is_where_it_was(
        &self,
        transition: &StateTransition,
        nonce_taken_at: u64,
        settings: Option<PutSettings>,
    ) -> Result<bool, Error> {
        let batch = match transition {
            StateTransition::Batch(batch) => batch,
            StateTransition::ContractUserModeration(moderation) => {
                return Ok(match moderation.action() {
                    ContractUserModerationAction::Ban { .. }
                    | ContractUserModerationAction::Unban { .. }
                    | ContractUserModerationAction::Suspend { .. }
                    | ContractUserModerationAction::Unsuspend { .. }
                    | ContractUserModerationAction::Warn { .. }
                    | ContractUserModerationAction::ClearWarnings { .. } => true,
                    ContractUserModerationAction::DeleteDocument { .. }
                    | ContractUserModerationAction::RestoreDocument { .. }
                    | ContractUserModerationAction::ChangeDocumentFields { .. }
                    | ContractUserModerationAction::DeleteSettledDocument { .. }
                    | ContractUserModerationAction::ApproveTeamAction { .. } => false,
                })
            }
            _ => return Ok(true),
        };
        // Its only item: a batch of several is never sent again ([`SignedNonce::of`]).
        let Some(BatchedTransitionRef::Document(document)) = batch.first_transition() else {
            return Ok(true);
        };
        match document {
            DocumentTransition::Create(_) => return Ok(true),
            DocumentTransition::IndexOnlyDelete(_) | DocumentTransition::Erase(_) => {
                return Ok(false)
            }
            DocumentTransition::Replace(_)
            | DocumentTransition::Delete(_)
            | DocumentTransition::Transfer(_)
            | DocumentTransition::UpdatePrice(_)
            | DocumentTransition::Purchase(_) => {}
        }
        let contract_id = document.data_contract_id();
        let contract = self
            .context_provider_arc()
            .get_data_contract(&contract_id, self.version())?
            .ok_or_else(|| {
                Error::MissingDependency("data contract".to_string(), format!("{contract_id}"))
            })?;
        let query = DocumentQuery::new(contract, document.document_type_name())?
            .with_document_id(&document.get_id());
        let (stored, metadata) = Document::fetch_with_metadata(
            self,
            query,
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        if metadata.height < nonce_taken_at {
            return Ok(false);
        }
        Ok(match (stored, document.revision()) {
            (None, _) => false,
            // A delete names no revision.
            (Some(_), None) => true,
            (Some(stored), Some(revision)) => stored
                .revision()
                .is_some_and(|stored| stored.checked_add(1) == Some(revision)),
        })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests;
