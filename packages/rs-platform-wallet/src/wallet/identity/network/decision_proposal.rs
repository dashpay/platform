//! Decision proposal create and edit on `IdentityWallet` (protocol
//! version 15).

use crate::WalletResult;
use std::sync::Arc;

use dash_sdk::platform::decision_proposals::{
    build_decision_proposal_edit, DecisionProposalDocument, DecisionProposalEdit,
    DecisionProposalInput,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::property_constraints::{
    DocumentSystemValues, StoredVersion,
};
use dpp::data_contract::document_type::DocumentType;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::DataContract;
use dpp::decision_proposal::{DECISION_PROPOSALS_CONTRACT_ID, PROPOSAL_DOCUMENT_TYPE_NAME};
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

use super::document::DocumentPut;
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
    pub async fn create_decision_proposal_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        input: &DecisionProposalInput,
        signer: &S,
    ) -> WalletResult<Document>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        async {
            let contract = self.decision_proposals_contract().await?;
            let document_type = decision_proposals_type_of(&contract, PROPOSAL_DOCUMENT_TYPE_NAME)?;
            let DecisionProposalDocument { document, entropy } = self
                .core
                .sdk
                .build_decision_proposal(*owner_identity_id, input)
                .await?;
            refuse_proposal_its_contract_refuses(&contract, &document, self.core.sdk.version())?;
            self.put_document_with_chosen_key(
                &document,
                &document_type,
                Some(entropy.to_buffer()),
                DocumentPut::Create,
                attempts,
                None,
                PlatformWalletError::from,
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
    ) -> WalletResult<Document>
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
    ) -> WalletResult<DocumentType> {
        let contract = self.decision_proposals_contract().await?;
        decision_proposals_type_of(&contract, document_type_name)
    }

    async fn decision_proposals_contract(&self) -> WalletResult<Arc<DataContract>> {
        let contract = self.core.sdk.fetch_decision_proposals_contract().await?;
        self.register_contract_for_proof_verification(&contract);
        Ok(contract)
    }
}

fn decision_proposals_type_of(
    contract: &DataContract,
    document_type_name: &str,
) -> WalletResult<DocumentType> {
    contract
        .document_type_cloned_for_name(document_type_name)
        .map_err(|e| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(e.into())))
}

/// Refuses to create `proposal` when dpp's check of a document against its contract, the one
/// Platform runs, refuses it, with that check's consensus error. A rule that reads the block
/// or other state is not judged here and is left to Platform.
fn refuse_proposal_its_contract_refuses(
    contract: &DataContract,
    proposal: &Document,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let verdict = contract
        .validate_document_properties(
            PROPOSAL_DOCUMENT_TYPE_NAME,
            Value::from(proposal.properties().clone()),
            &DocumentSystemValues {
                owner_id: Some(proposal.owner_id()),
                stored: Some(StoredVersion::Absent),
                ..Default::default()
            },
            platform_version,
        )
        .map_err(dash_sdk::Error::from)?;
    match verdict.errors.into_iter().next() {
        Some(refusal) => Err(PlatformWalletError::Sdk(refusal.into())),
        None => Ok(()),
    }
}

fn decision_proposal_replacement(
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    edit: &DecisionProposalEdit,
) -> WalletResult<Document> {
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
