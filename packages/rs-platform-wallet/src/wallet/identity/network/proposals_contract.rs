//! Writes to the decision proposals contract: decision proposals, multiple choice proposals and
//! their choices are all put through here.

use std::sync::Arc;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::property_constraints::{
    DocumentSystemValues, StoredVersion,
};
use dpp::data_contract::document_type::DocumentType;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::{Bytes32, Value};
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;
use crate::WalletResult;

use super::document::DocumentPut;
use super::signing_key::SigningAttempts;
use super::*;

/// How a document of the decision proposals contract is put.
pub(super) enum ProposalsPut {
    Create {
        entropy: Bytes32,
    },
    /// A replace of the version read, `replaced`.
    Edit {
        replaced: StoredVersion,
    },
}

impl IdentityWallet {
    /// Put `document`, of the decision proposals contract's type `document_type_name`, once its
    /// contract does not refuse it ([`refuse_what_the_contract_refuses`]).
    pub(super) async fn put_proposals_document<S>(
        &self,
        contract: &DataContract,
        document_type_name: &str,
        document: &Document,
        put: ProposalsPut,
        attempts: &SigningAttempts<'_, S>,
    ) -> WalletResult<Document>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let document_type = decision_proposals_type_of(contract, document_type_name)?;
        let (entropy, stored, put) = match put {
            ProposalsPut::Create { entropy } => (
                Some(entropy.to_buffer()),
                StoredVersion::Absent,
                DocumentPut::Create,
            ),
            ProposalsPut::Edit { replaced } => (None, replaced, DocumentPut::Change),
        };
        refuse_what_the_contract_refuses(
            contract,
            document_type_name,
            document,
            stored,
            self.core.sdk.version(),
        )?;
        self.put_document_with_chosen_key(
            document,
            &document_type,
            entropy,
            put,
            attempts,
            None,
            PlatformWalletError::from,
        )
        .await
        // The proposal writes do not hand out the evidence of this wait yet.
        .map(|written| written.value)
    }

    pub(super) async fn decision_proposals_contract(&self) -> WalletResult<Arc<DataContract>> {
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

/// Refuses to put `document` when dpp's check of a document against its contract, the one Platform
/// runs, refuses it, with that check's consensus error. `stored` is the version the put replaces. A
/// rule that reads the block or other state is not judged here and is left to Platform.
fn refuse_what_the_contract_refuses(
    contract: &DataContract,
    document_type_name: &str,
    document: &Document,
    stored: StoredVersion,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let verdict = contract
        .validate_document_properties(
            document_type_name,
            Value::from(document.properties().clone()),
            &DocumentSystemValues {
                owner_id: Some(document.owner_id()),
                stored: Some(stored),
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
