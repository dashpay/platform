//! Decision proposal create and edit on `IdentityWallet` (protocol
//! version 15).
//!
//! rs-sdk decides what a proposal is (`dash_sdk::platform::decision_proposals`):
//! the properties a new proposal is created with, the decision proposal
//! fund its create states, refusing an edit that changes nothing, and the
//! revision an edit moves to. These operations orchestrate: they resolve
//! the contract, read the proposal, select the signing key, put the
//! document and keep the owner's proven balance, through the steps the
//! generic document create in `document.rs` takes.
//!
//! An edit reads the proposal once and puts that document at the revision
//! after the one it read. Nothing reads the proposal again before the put,
//! so when another edit lands in between, the stored revision has already
//! moved past the one this edit was built from and Platform refuses the
//! replace (`InvalidDocumentRevisionError`, 40106) instead of letting it
//! overwrite text it never saw. The refusal reaches the caller as
//! [`PlatformWalletError::Sdk`], which keeps Platform's consensus error.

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

use super::*;

impl IdentityWallet {
    /// Create a decision proposal of `owner_identity_id` asking what
    /// `input` says, and return it as Platform stored it.
    ///
    /// rs-sdk builds the proposal (`Sdk::build_decision_proposal`); its
    /// create states the decision proposal fund (0.5 Dash), which the
    /// owner pays on top of the fees. The transition is signed with the
    /// owner's key that `select_document_create_signing_key` picks for the
    /// `proposal` type: the first AUTHENTICATION key (ECDSA_SECP256K1,
    /// else ECDSA_HASH160) at a security level the type accepts, whose
    /// contract bounds allow it and any type its create consumes, that
    /// `signer` can sign with. The
    /// owner's balance the proof carries is kept. Platform refuses a rule
    /// outside the contract's limits and an end date less than a week or
    /// more than four weeks after the block that creates the proposal.
    /// The proposal's id is the id of the returned document.
    ///
    /// A network below protocol version 15 has no decision proposals
    /// contract, which is an error. SDK and Platform failures, a refusal
    /// included, arrive as [`PlatformWalletError::Sdk`].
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

    /// The document type `document_type_name` of the decision proposals
    /// contract, which rs-sdk resolves (refusing a network below protocol
    /// version 15). The contract is registered for the proof check that
    /// follows the put.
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

/// The document an edit of the proposal `proposal_id` puts: `read`, the
/// proposal as read once for this edit, with the text `edit` sets and the
/// revision after the one read. A proposal that is not there, or that
/// belongs to an identity other than `owner_identity_id`, is refused.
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
        // rs-sdk refuses the edit itself (one that changes nothing) with
        // its own text; anything else keeps its SDK error.
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidParameter(message),
        other => PlatformWalletError::Sdk(other),
    })
}

#[cfg(test)]
pub(super) mod tests;
