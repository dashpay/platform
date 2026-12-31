//! Decision proposal create and edit on `IdentityWallet` (protocol
//! version 15).

use crate::WalletResult;
use dash_sdk::platform::decision_proposals::{
    build_decision_proposal_edit, DecisionProposalDocument, DecisionProposalEdit,
    DecisionProposalInput,
};
use dpp::data_contract::document_type::property_constraints::StoredVersion;
use dpp::decision_proposal::{DECISION_PROPOSALS_CONTRACT_ID, PROPOSAL_DOCUMENT_TYPE_NAME};
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use crate::error::PlatformWalletError;
use crate::write_evidence::Written;

use super::proposals_contract::ProposalsPut;
use super::signing_key::SigningAttempts;
use super::*;

impl IdentityWallet {
    /// Create a decision proposal of `owner_identity_id` asking what
    /// `input` says, and return it as Platform stored it.
    ///
    /// A proposal outside the contract's limits (a pass percent below 50, say) is refused
    /// before it is signed, with the error Platform would refuse it with. The end date's
    /// window depends on the block that creates the proposal, so Platform checks that one.
    ///
    /// Every failure before the signer returned a signature is
    /// [`PaymentDelivery::NotSent`](crate::PaymentDelivery::NotSent).
    ///
    /// Returns the confirmed document with what the wait for it established: a create is
    /// `WriteStep::DocumentCreate`, an edit `WriteStep::DocumentReplace`.
    pub async fn create_decision_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        input: &DecisionProposalInput,
        signer: &S,
    ) -> WalletResult<Written<Document>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        async {
            let contract = self.decision_proposals_contract().await?;
            let DecisionProposalDocument { document, entropy } = self
                .core
                .sdk
                .build_decision_proposal(*owner_identity_id, input)
                .await?;
            self.put_proposals_document(
                &contract,
                PROPOSAL_DOCUMENT_TYPE_NAME,
                &document,
                ProposalsPut::Create { entropy },
                attempts,
            )
            .await
        }
        .await
        .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }

    /// Give the decision proposal `proposal_id` of `owner_identity_id`
    /// the new text `edit` sets, and return it as Platform stored it.
    ///
    /// Reads the proposal once, applies the edit with rs-sdk's `build_decision_proposal_edit`
    /// (which refuses an edit that changes nothing and moves to the revision after the one read)
    /// and puts that document as a replace, signed and kept like
    /// [`Self::create_decision_proposal_with_signer`]. The put carries the revision after the one
    /// read: if another edit lands in between, Platform refuses this one
    /// (`InvalidDocumentRevisionError`, 40106) rather than overwrite it, and the caller reads the
    /// proposal again. Platform also refuses an edit more than a day after the proposal was created
    /// (or a fifth of the time it runs, if that is shorter).
    ///
    /// An edit outside the contract's limits is refused before it is signed, as in
    /// [`Self::create_decision_proposal_with_signer`], and every failure before the signer returned
    /// a signature is [`PaymentDelivery::NotSent`](crate::PaymentDelivery::NotSent).
    ///
    /// # Errors
    /// * [`PlatformWalletError::DecisionProposalNotFound`] when there is
    ///   no such proposal;
    /// * [`PlatformWalletError::InvalidParameter`] when the proposal
    ///   belongs to another identity, or the edit changes nothing;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures,
    ///   Platform's refusals included.
    ///
    /// Returns the confirmed document with what the wait for it established: a create is
    /// `WriteStep::DocumentCreate`, an edit `WriteStep::DocumentReplace`.
    pub async fn edit_decision_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        proposal_id: &Identifier,
        edit: &DecisionProposalEdit,
        signer: &S,
    ) -> WalletResult<Written<Document>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        async {
            let contract = self.decision_proposals_contract().await?;
            let read = self
                .core
                .sdk
                .fetch_decision_proposal(*proposal_id)
                .await?
                .ok_or(PlatformWalletError::DecisionProposalNotFound {
                    proposal_id: *proposal_id,
                })?;
            let replacement = decision_proposal_replacement(owner_identity_id, &read, edit)?;
            self.put_proposals_document(
                &contract,
                PROPOSAL_DOCUMENT_TYPE_NAME,
                &replacement,
                ProposalsPut::Edit {
                    replaced: StoredVersion::of_document(&read),
                },
                attempts,
            )
            .await
        }
        .await
        .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }
}

fn decision_proposal_replacement(
    owner_identity_id: &Identifier,
    read: &Document,
    edit: &DecisionProposalEdit,
) -> WalletResult<Document> {
    if read.owner_id() != *owner_identity_id {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "decision proposal {} belongs to identity {}, not to {owner_identity_id}",
            read.id(),
            read.owner_id()
        )));
    }
    build_decision_proposal_edit(
        &DECISION_PROPOSALS_CONTRACT_ID,
        PROPOSAL_DOCUMENT_TYPE_NAME,
        read,
        edit,
    )
    .map_err(|error| match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidParameter(message),
        other => PlatformWalletError::Sdk(other),
    })
}

#[cfg(test)]
pub(super) mod tests;
