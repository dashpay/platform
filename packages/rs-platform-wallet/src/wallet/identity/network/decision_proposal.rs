//! Decision proposal create and edit on [`IdentityWallet`] (protocol version 15).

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
    /// Create a decision proposal owned by `owner_identity_id` and return the
    /// confirmed document.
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
        let built = self
            .sdk
            .build_decision_proposal(*owner_identity_id, input)
            .await?;
        self.put_proposal_document(&document_type, built, signer)
            .await
    }

    /// Edit an existing decision proposal by reading once, incrementing its
    /// revision, and broadcasting the replacement.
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
        let read = self.sdk.fetch_decision_proposal(*proposal_id).await?;
        let replacement =
            decision_proposal_replacement(owner_identity_id, proposal_id, read, edit)?;
        self.put_proposal_replacement(&document_type, &replacement, signer)
            .await
    }

    /// Resolve `document_type_name` on the decision proposals contract and
    /// register the contract for proof verification.
    pub(super) async fn decision_proposals_document_type(
        &self,
        document_type_name: &str,
    ) -> Result<DocumentType, PlatformWalletError> {
        let contract = self.sdk.fetch_decision_proposals_contract().await?;
        self.register_contract_for_proof_verification(&contract);
        contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(e.into())))
    }

    /// Broadcast a newly built proposal/choice document using the wallet-chosen key.
    pub(super) async fn put_proposal_document<S>(
        &self,
        document_type: &DocumentType,
        built: DecisionProposalDocument,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.put_document_with_chosen_key(
            &built.document,
            document_type,
            Some(built.entropy.to_buffer()),
            DocumentPut::Create,
            signer,
            None,
            PlatformWalletError::from,
        )
        .await
    }

    /// Broadcast an edited proposal document as a replace transition.
    pub(super) async fn put_proposal_replacement<S>(
        &self,
        document_type: &DocumentType,
        replacement: &Document,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.put_document_with_chosen_key(
            replacement,
            document_type,
            None,
            DocumentPut::Change,
            signer,
            None,
            PlatformWalletError::from,
        )
        .await
    }
}

/// Shared ownership + edit-building helper for yes/no and multiple-choice proposals.
pub(super) fn build_proposal_replacement(
    kind: &str,
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    build_edit: impl FnOnce(&Document) -> Result<Document, dash_sdk::Error>,
) -> Result<Document, PlatformWalletError> {
    let proposal = read.ok_or(PlatformWalletError::DecisionProposalNotFound {
        proposal_id: *proposal_id,
    })?;
    if proposal.owner_id() != *owner_identity_id {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "{kind} {proposal_id} belongs to identity {}, not to {owner_identity_id}",
            proposal.owner_id()
        )));
    }
    build_edit(&proposal).map_err(|error| match error {
        dash_sdk::Error::Generic(message) => PlatformWalletError::InvalidParameter(message),
        other => PlatformWalletError::Sdk(other),
    })
}

fn decision_proposal_replacement(
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    edit: &DecisionProposalEdit,
) -> Result<Document, PlatformWalletError> {
    build_proposal_replacement(
        "decision proposal",
        owner_identity_id,
        proposal_id,
        read,
        |proposal| {
            build_decision_proposal_edit(
                &DECISION_PROPOSALS_CONTRACT_ID,
                PROPOSAL_DOCUMENT_TYPE_NAME,
                proposal,
                edit,
            )
        },
    )
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use dash_sdk::dapi_grpc::platform::v0::GetDocumentsRequest;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::decision_proposals::build_decision_proposal_document;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::{DocumentQuery, Query};
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dpp::consensus::state::document::invalid_document_revision_error::InvalidDocumentRevisionError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::DataContract;
    use dpp::decision_proposal::properties;
    use dpp::document::{DocumentV0Setters, INITIAL_REVISION};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::{Bytes32, Value};
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::wallet::persister::NoPlatformPersistence;

    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, available, identity, lock_checking_signer,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::super::tx_pipeline::test_helpers::mock_sdk_with_contracts;
    use super::*;

    const CREATED_AT: u64 = 1_700_000_000_000;
    pub(crate) const STORED_NONCE: u64 = 4;
    const NEW_TITLE: &str = "Raise the block size to 4 MB?";

    pub(crate) fn owner() -> Identifier {
        Identifier::default()
    }

    pub(crate) fn proposals_contract() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(
                SystemDataContract::DecisionProposals,
                PlatformVersion::latest(),
            )
            .expect("decision proposals contract loads"),
        )
    }

    pub(crate) fn proposals_sdk() -> dash_sdk::Sdk {
        mock_sdk_with_contracts([proposals_contract()])
    }

    pub(crate) fn doc_query(document_type: &str, proposal_id: Identifier) -> DocumentQuery {
        DocumentQuery::new(proposals_contract(), document_type)
            .expect("proposal type")
            .with_document_id(&proposal_id)
    }

    pub(crate) async fn sdk_storing_doc(
        document_type: &str,
        proposal_id: Identifier,
        stored: Option<Document>,
    ) -> dash_sdk::Sdk {
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(doc_query(document_type, proposal_id), stored)
            .await
            .expect("expects proposal read");
        sdk
    }

    pub(crate) async fn expect_owner_nonce(sdk: &mut dash_sdk::Sdk) {
        sdk.mock()
            .expect_fetch(
                (owner(), DECISION_PROPOSALS_CONTRACT_ID),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .expect("expects nonce read");
    }

    pub(crate) async fn times_read_doc(
        sdk: &mut dash_sdk::Sdk,
        document_type: &str,
        proposal_id: Identifier,
    ) -> usize {
        let request: GetDocumentsRequest = Query::<GetDocumentsRequest>::query(
            &doc_query(document_type, proposal_id),
            &sdk.query_settings(),
        )
        .expect("encodes");
        sdk.mock().request_count(&request).await
    }

    pub(crate) fn owners_first_key() -> IdentityPublicKey {
        identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        )
        .public_keys()
        .get(&1)
        .expect("owner's first key")
        .clone()
    }

    fn input() -> DecisionProposalInput {
        DecisionProposalInput {
            title: "Raise the block size?".to_string(),
            description: "Yes doubles it; no keeps it.".to_string(),
            url: Some("https://forum.dash.org/t/block-size".to_string()),
            pass_percent: 60,
            minimum_turnout_percent: 10,
            end_date: CREATED_AT + 14 * 86_400_000,
        }
    }

    fn stored_proposal(owner_id: Identifier) -> Document {
        let mut document = build_decision_proposal_document(
            &proposals_contract(),
            owner_id,
            &input(),
            Bytes32::new([9; 32]),
        )
        .expect("builds")
        .document;
        document.set_created_at(Some(CREATED_AT));
        document.set_updated_at(Some(CREATED_AT));
        document
    }

    fn retitle() -> DecisionProposalEdit {
        DecisionProposalEdit {
            title: Some(NEW_TITLE.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn should_build_replacement_at_next_revision_and_reject_noop_edit() {
        let read = stored_proposal(owner());
        let replacement =
            decision_proposal_replacement(&owner(), &read.id(), Some(read.clone()), &retitle())
                .expect("edits");

        assert_eq!(replacement.id(), read.id());
        assert_eq!(replacement.owner_id(), owner());
        assert_eq!(replacement.revision(), Some(INITIAL_REVISION + 1));
        assert_eq!(replacement.created_at(), Some(CREATED_AT));
        let mut expected = read.properties().clone();
        expected.insert(
            properties::TITLE.to_string(),
            Value::Text(NEW_TITLE.to_string()),
        );
        assert_eq!(replacement.properties(), &expected);

        // Concurrent edit produces the same next revision; our edit does not overwrite unseen text.
        let concurrent = build_decision_proposal_edit(
            &DECISION_PROPOSALS_CONTRACT_ID,
            PROPOSAL_DOCUMENT_TYPE_NAME,
            &read,
            &DecisionProposalEdit {
                description: Some("Yes doubles it.".to_string()),
                ..Default::default()
            },
        )
        .expect("concurrent edit");
        assert_eq!(concurrent.revision(), Some(INITIAL_REVISION + 1));
        assert_ne!(replacement.revision(), concurrent.revision().map(|r| r + 1));
        assert_eq!(
            replacement.get(properties::DESCRIPTION),
            read.get(properties::DESCRIPTION)
        );

        let err = decision_proposal_replacement(
            &owner(),
            &read.id(),
            Some(read),
            &DecisionProposalEdit {
                title: Some(input().title),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidParameter(ref m) if m.contains("changes nothing")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn should_put_the_proposal_read_once_at_the_revision_after_it() {
        let read = stored_proposal(owner());
        let proposal_id = read.id();
        let mut sdk = sdk_storing_doc(PROPOSAL_DOCUMENT_TYPE_NAME, proposal_id, Some(read)).await;
        expect_owner_nonce(&mut sdk).await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let signer = ScriptedIdentitySigner::fixed();

        let err = wallet
            .identity()
            .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &signer)
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::Sdk(_)), "{err:?}");
        assert_eq!(
            times_read_doc(&mut sdk, PROPOSAL_DOCUMENT_TYPE_NAME, proposal_id).await,
            1
        );

        let mut put_document = sdk
            .fetch_decision_proposal(proposal_id)
            .await
            .unwrap()
            .unwrap();
        put_document.set(properties::TITLE, Value::Text(NEW_TITLE.to_string()));
        put_document.set_revision(Some(INITIAL_REVISION + 1));
        let contract = proposals_contract();
        let document_type = contract
            .document_type_for_name(PROPOSAL_DOCUMENT_TYPE_NAME)
            .unwrap();
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            put_document,
            document_type,
            &owners_first_key(),
            STORED_NONCE + 1,
            0,
            None,
            &signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap();
        let broadcast = replace.broadcast_request_for_state_transition().unwrap();
        assert!(sdk.mock().request_count(&broadcast).await > 0);
    }

    #[tokio::test]
    async fn should_refuse_missing_or_foreign_proposal_edits() {
        let missing_id = Identifier::from([4; 32]);
        let mut sdk = sdk_storing_doc(PROPOSAL_DOCUMENT_TYPE_NAME, missing_id, None).await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let err = wallet
            .identity()
            .edit_decision_proposal_with_signer(&owner(), &missing_id, &retitle(), &available(&[]))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::DecisionProposalNotFound { proposal_id } if proposal_id == missing_id
        ));
        assert_eq!(
            times_read_doc(&mut sdk, PROPOSAL_DOCUMENT_TYPE_NAME, missing_id).await,
            1
        );

        let foreign = stored_proposal(Identifier::from([3; 32]));
        let foreign_id = foreign.id();
        let sdk = sdk_storing_doc(PROPOSAL_DOCUMENT_TYPE_NAME, foreign_id, Some(foreign)).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let err = wallet
            .identity()
            .edit_decision_proposal_with_signer(&owner(), &foreign_id, &retitle(), &available(&[]))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::InvalidParameter(ref m) if m.contains("belongs to identity")
        ));
    }

    #[tokio::test]
    async fn should_create_only_for_an_owner_with_a_key_the_signer_holds() {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let signer = lock_checking_signer(wallet.identity());
        let err = wallet
            .identity()
            .create_decision_proposal_with_signer(&owner(), &input(), &signer)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref m)))
                if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ));

        let stranger = Identifier::from([5; 32]);
        let err = wallet
            .identity()
            .create_decision_proposal_with_signer(&stranger, &input(), &available(&[1]))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::IdentityNotFound(id) if id == stranger));
    }

    #[tokio::test]
    async fn should_send_a_proposal_once_signed_with_the_next_key() {
        let mut sdk = proposals_sdk();
        expect_owner_nonce(&mut sdk).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .create_decision_proposal_with_signer(&owner(), &input(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", err));

        let read = stored_proposal(owner());
        let proposal_id = read.id();
        let mut sdk = sdk_storing_doc(PROPOSAL_DOCUMENT_TYPE_NAME, proposal_id, Some(read)).await;
        expect_owner_nonce(&mut sdk).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("edit", err));
    }

    #[test]
    fn should_keep_platforms_refusal_of_a_stale_revision() {
        let cause = ConsensusError::StateError(StateError::InvalidDocumentRevisionError(
            InvalidDocumentRevisionError::new(Identifier::from([4; 32]), Some(2), 2),
        ));
        let refusal =
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 40106,
                message: cause.to_string(),
                cause: Some(cause),
            });
        let err = PlatformWalletError::from(refusal);
        assert!(matches!(
            err.consensus_error(),
            Some(ConsensusError::StateError(StateError::InvalidDocumentRevisionError(r)))
                if r.previous_revision() == &Some(2) && r.desired_revision() == &2
        ));
    }
}
