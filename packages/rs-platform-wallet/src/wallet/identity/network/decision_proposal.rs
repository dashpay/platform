//! Decision proposal create and edit on `IdentityWallet` (protocol
//! version 15).

use dash_sdk::platform::decision_proposals::{
    build_decision_proposal_edit, DecisionProposalDocument, DecisionProposalEdit,
    DecisionProposalInput,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::DocumentType;
use dpp::decision_proposal::{DECISION_PROPOSALS_CONTRACT_ID, PROPOSAL_DOCUMENT_TYPE_NAME};
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use crate::error::PlatformWalletError;

use super::document::DocumentPut;
use super::*;

impl IdentityWallet {
    /// Create a decision proposal of `owner_identity_id` asking what
    /// `input` says, and return it as Platform stored it.
    pub async fn create_decision_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        input: &DecisionProposalInput,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = self
            .decision_proposals_document_type(PROPOSAL_DOCUMENT_TYPE_NAME)
            .await?;
        let DecisionProposalDocument { document, entropy } = self
            .core
            .sdk
            .build_decision_proposal(*owner_identity_id, input)
            .await?;
        self.put_document_with_chosen_key(
            &document,
            &document_type,
            Some(entropy.to_buffer()),
            DocumentPut::Create,
            signer,
            None,
            PlatformWalletError::from,
        )
        .await
    }

    /// Give the decision proposal `proposal_id` of `owner_identity_id`
    /// the new text `edit` sets, and return it as Platform stored it.
    ///
    /// Reads the proposal once, applies the edit with rs-sdk's
    /// `build_decision_proposal_edit` (which refuses an edit that changes
    /// nothing and moves to the revision after the one read) and puts
    /// that document as a replace, signed and kept like
    /// [`Self::create_decision_proposal_with_signer`]. The put carries the
    /// revision after the one read: if another edit lands in between,
    /// Platform refuses this one (`InvalidDocumentRevisionError`, 40106)
    /// rather than overwrite it, and the caller reads the proposal again.
    /// Platform also refuses an edit more than a day after the proposal
    /// was created (or a fifth of the time it runs, if that is shorter).
    ///
    /// # Errors
    /// * [`PlatformWalletError::DecisionProposalNotFound`] when there is
    ///   no such proposal;
    /// * [`PlatformWalletError::InvalidParameter`] when the proposal
    ///   belongs to another identity, or the edit changes nothing;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures,
    ///   Platform's refusals included.
    pub async fn edit_decision_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        proposal_id: &Identifier,
        edit: &DecisionProposalEdit,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = self
            .decision_proposals_document_type(PROPOSAL_DOCUMENT_TYPE_NAME)
            .await?;
        let read = self.core.sdk.fetch_decision_proposal(*proposal_id).await?;
        let replacement =
            decision_proposal_replacement(owner_identity_id, proposal_id, read, edit)?;
        self.put_document_with_chosen_key(
            &replacement,
            &document_type,
            None,
            DocumentPut::Change,
            signer,
            None,
            PlatformWalletError::from,
        )
        .await
    }

    pub(super) async fn decision_proposals_document_type(
        &self,
        document_type_name: &str,
    ) -> Result<DocumentType, PlatformWalletError> {
        let contract = self.core.sdk.fetch_decision_proposals_contract().await?;
        self.register_contract_for_proof_verification(&contract);
        contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(e.into())))
    }
}

fn decision_proposal_replacement(
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    edit: &DecisionProposalEdit,
) -> Result<Document, PlatformWalletError> {
    let proposal = read.ok_or(PlatformWalletError::DecisionProposalNotFound {
        proposal_id: *proposal_id,
    })?;
    if proposal.owner_id() != *owner_identity_id {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "decision proposal {proposal_id} belongs to identity {}, not to {owner_identity_id}",
            proposal.owner_id()
        )));
    }
    build_decision_proposal_edit(
        &DECISION_PROPOSALS_CONTRACT_ID,
        PROPOSAL_DOCUMENT_TYPE_NAME,
        &proposal,
        edit,
    )
    .map_err(|error| match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidParameter(message),
        other => PlatformWalletError::Sdk(other),
    })
}

#[cfg(test)]
pub(super) mod tests;
