//! Multiple choice proposal create and edit, and entering a choice, on
//! `IdentityWallet` (protocol version 15).

use dash_sdk::platform::decision_proposals::multiple_choice::{
    build_multiple_choice_proposal_edit, ChoiceInput, MultipleChoiceProposalEdit,
    MultipleChoiceProposalInput,
};
use dash_sdk::platform::decision_proposals::DecisionProposalDocument;
use dpp::decision_proposal::multiple_choice::CHOICE_DOCUMENT_TYPE_NAME;
use dpp::decision_proposal::{
    DECISION_PROPOSALS_CONTRACT_ID, MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
};
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use crate::error::PlatformWalletError;

use super::*;

impl IdentityWallet {
    /// Create a multiple choice proposal of `owner_identity_id` asking
    /// what `input` says, and return it as Platform stored it.
    ///
    /// rs-sdk builds the proposal (`Sdk::build_multiple_choice_proposal`).
    /// Platform charges the owner the multiple choice proposal processing
    /// fee (0.2 Dash, `Sdk::multiple_choice_proposal_processing_fee`) on
    /// top of the fees; the create does not state it. The transition is
    /// signed with the owner's key that `select_document_create_signing_key`
    /// picks for the `multipleChoiceProposal` type: the first
    /// AUTHENTICATION key (ECDSA_SECP256K1, else ECDSA_HASH160) at a
    /// security level the type accepts, whose contract bounds allow it and
    /// any type its create consumes, that `signer` can sign with. The owner's balance the proof carries
    /// is kept. Platform refuses a proposal that gives neither a
    /// description document nor a url. The proposal's id is the id of the
    /// returned document.
    pub async fn create_multiple_choice_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        input: &MultipleChoiceProposalInput,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = self
            .decision_proposals_document_type(MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME)
            .await?;
        let DecisionProposalDocument { document, entropy } = self
            .core
            .sdk
            .build_multiple_choice_proposal(*owner_identity_id, input)
            .await?;
        let signing_key = self
            .select_document_create_signing_key(owner_identity_id, &document_type, signer)
            .await?;
        Ok(self
            .put_document_keeping_owner_balance(
                &document,
                document_type,
                Some(entropy.to_buffer()),
                signing_key,
                signer,
                None,
            )
            .await?)
    }

    /// Give the multiple choice proposal `proposal_id` of
    /// `owner_identity_id` what `edit` changes, and return it as Platform
    /// stored it.
    ///
    /// Reads the proposal once, applies the edit with rs-sdk's
    /// `build_multiple_choice_proposal_edit` (which refuses an edit that
    /// changes nothing and moves to the revision after the one read) and
    /// puts that document as a replace, signed and kept like
    /// [`Self::create_multiple_choice_proposal_with_signer`]. The put
    /// carries the revision after the one read: if another edit lands in
    /// between, Platform refuses this one (`InvalidDocumentRevisionError`,
    /// 40106) rather than overwrite it, and the caller reads the proposal
    /// again. Platform also refuses an edit more than two hours after the
    /// proposal was created, and one that leaves it with neither a
    /// description document nor a url.
    ///
    /// # Errors
    /// * [`PlatformWalletError::DecisionProposalNotFound`] when there is
    ///   no such proposal;
    /// * [`PlatformWalletError::InvalidParameter`] when the proposal
    ///   belongs to another identity, or the edit changes nothing;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures,
    ///   Platform's refusals included.
    pub async fn edit_multiple_choice_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        proposal_id: &Identifier,
        edit: &MultipleChoiceProposalEdit,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = self
            .decision_proposals_document_type(MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME)
            .await?;
        let read = self
            .core
            .sdk
            .fetch_multiple_choice_proposal(*proposal_id)
            .await?;
        let replacement =
            multiple_choice_proposal_replacement(owner_identity_id, proposal_id, read, edit)?;
        let signing_key = self
            .select_document_signing_key(owner_identity_id, &document_type, signer)
            .await?;
        Ok(self
            .put_document_keeping_owner_balance(
                &replacement,
                document_type,
                None,
                signing_key,
                signer,
                None,
            )
            .await?)
    }

    /// Enter the choice `input` describes, owned by `owner_identity_id`,
    /// for the multiple choice proposal it names, and return it as
    /// Platform stored it.
    ///
    /// rs-sdk builds the choice (`Sdk::build_choice`), and its put reads
    /// the fund of the contest among the proposal's choices just before
    /// it is signed and states it (`Sdk::choice_fund_to_join`, doubled
    /// once the vote holds 250 choices and again for every 50 more); the
    /// owner pays it on top of the fees. The first choice opens the vote.
    /// The transition is signed and the owner's proven balance kept like
    /// [`Self::create_multiple_choice_proposal_with_signer`]. Platform
    /// refuses a choice for a proposal that is not open from anyone but
    /// its owner, and one entered once the vote's join window closed. The
    /// choice's id, which a masternode vote towards it names, is the id of
    /// the returned document.
    pub async fn enter_choice_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        input: &ChoiceInput,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = self
            .decision_proposals_document_type(CHOICE_DOCUMENT_TYPE_NAME)
            .await?;
        let DecisionProposalDocument { document, entropy } = self
            .core
            .sdk
            .build_choice(*owner_identity_id, input)
            .await?;
        let signing_key = self
            .select_document_create_signing_key(owner_identity_id, &document_type, signer)
            .await?;
        Ok(self
            .put_document_keeping_owner_balance(
                &document,
                document_type,
                Some(entropy.to_buffer()),
                signing_key,
                signer,
                None,
            )
            .await?)
    }
}

fn multiple_choice_proposal_replacement(
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    edit: &MultipleChoiceProposalEdit,
) -> Result<Document, PlatformWalletError> {
    let proposal = read.ok_or(PlatformWalletError::DecisionProposalNotFound {
        proposal_id: *proposal_id,
    })?;
    if proposal.owner_id() != *owner_identity_id {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "multiple choice proposal {proposal_id} belongs to identity {}, not to \
             {owner_identity_id}",
            proposal.owner_id()
        )));
    }
    build_multiple_choice_proposal_edit(
        &DECISION_PROPOSALS_CONTRACT_ID,
        MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
        &proposal,
        edit,
    )
    .map_err(|error| match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidParameter(message),
        other => PlatformWalletError::Sdk(other),
    })
}

#[cfg(test)]
mod tests;
