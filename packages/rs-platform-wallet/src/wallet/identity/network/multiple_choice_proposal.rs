//! Multiple-choice proposal create/edit and choice entry on [`IdentityWallet`]
//! (protocol version 15).

use dash_sdk::platform::decision_proposals::multiple_choice::{
    build_multiple_choice_proposal_edit, ChoiceInput, MultipleChoiceProposalEdit,
    MultipleChoiceProposalInput,
};
use dpp::decision_proposal::multiple_choice::CHOICE_DOCUMENT_TYPE_NAME;
use dpp::decision_proposal::{
    DECISION_PROPOSALS_CONTRACT_ID, MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
};
use dpp::document::Document;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use crate::error::PlatformWalletError;

use super::decision_proposal::build_proposal_replacement;
use super::*;

impl IdentityWallet {
    /// Create a multiple-choice proposal owned by `owner_identity_id`.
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
        let built = self
            .sdk
            .build_multiple_choice_proposal(*owner_identity_id, input)
            .await?;
        self.put_proposal_document(&document_type, built, signer)
            .await
    }

    /// Edit an existing multiple-choice proposal (read once, bump revision, replace).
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
            .sdk
            .fetch_multiple_choice_proposal(*proposal_id)
            .await?;
        let replacement =
            multiple_choice_proposal_replacement(owner_identity_id, proposal_id, read, edit)?;
        self.put_proposal_replacement(&document_type, &replacement, signer)
            .await
    }

    /// Enter a choice for a multiple-choice proposal owned by `owner_identity_id`.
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
        let built = self.sdk.build_choice(*owner_identity_id, input).await?;
        self.put_proposal_document(&document_type, built, signer)
            .await
    }
}

fn multiple_choice_proposal_replacement(
    owner_identity_id: &Identifier,
    proposal_id: &Identifier,
    read: Option<Document>,
    edit: &MultipleChoiceProposalEdit,
) -> Result<Document, PlatformWalletError> {
    build_proposal_replacement(
        "multiple choice proposal",
        owner_identity_id,
        proposal_id,
        read,
        |proposal| {
            build_multiple_choice_proposal_edit(
                &DECISION_PROPOSALS_CONTRACT_ID,
                MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
                proposal,
                edit,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_sdk::dapi_grpc::platform::v0::GetContestedResourceVoteStateRequest;
    use dash_sdk::drive::config::DEFAULT_QUERY_LIMIT;
    use dash_sdk::drive::query::vote_poll_vote_state_query::{
        ContestedDocumentVotePollDriveQuery, ContestedDocumentVotePollDriveQueryResultType,
    };
    use dash_sdk::platform::decision_proposals::multiple_choice::{
        build_multiple_choice_proposal_document, multiple_choice_proposal_vote_poll,
        DescriptionDocument,
    };
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::Query;
    use dash_sdk::query_types::Contenders;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::decision_proposal::multiple_choice::proposal_properties;
    use dpp::document::{DocumentV0Getters, DocumentV0Setters, INITIAL_REVISION};
    use dpp::platform_value::{Bytes32, Value};
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::version::PlatformVersion;
    use dpp::voting::contender_structs::ContenderWithSerializedDocument;
    use dpp::ProtocolError;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::wallet::persister::NoPlatformPersistence;

    use super::super::decision_proposal::tests::{
        expect_owner_nonce, owner, owners_first_key, proposals_contract, proposals_sdk,
        sdk_storing_doc, times_read_doc, STORED_NONCE,
    };
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, available, lock_checking_signer,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::*;

    const CREATED_AT: u64 = 1_700_000_000_000;
    const NEW_URL: &str = "https://forum.dash.org/t/block-size-4mb";

    fn description_document() -> DescriptionDocument {
        DescriptionDocument {
            id: Identifier::from([5; 32]),
            contract_id: Identifier::from([6; 32]),
            document_type: "post".to_string(),
        }
    }

    fn input() -> MultipleChoiceProposalInput {
        MultipleChoiceProposalInput {
            title: "Which block size?".to_string(),
            description_document: Some(description_document()),
            url: Some("https://forum.dash.org/t/block-size".to_string()),
            open: true,
        }
    }

    fn choice_input() -> ChoiceInput {
        ChoiceInput {
            proposal_id: Identifier::from([7; 32]),
            title: "Double it".to_string(),
            description: Some("Twice the size it is today.".to_string()),
        }
    }

    fn stored_proposal(owner_id: Identifier) -> Document {
        let mut document = build_multiple_choice_proposal_document(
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

    fn readdress() -> MultipleChoiceProposalEdit {
        MultipleChoiceProposalEdit {
            description_document: Some(None),
            url: Some(Some(NEW_URL.to_string())),
            ..Default::default()
        }
    }

    fn contest_fund_query(proposal_id: Identifier) -> ContestedDocumentVotePollDriveQuery {
        ContestedDocumentVotePollDriveQuery {
            vote_poll: multiple_choice_proposal_vote_poll(proposal_id),
            result_type: ContestedDocumentVotePollDriveQueryResultType::VoteTally,
            offset: None,
            limit: Some(DEFAULT_QUERY_LIMIT),
            start_at: None,
            allow_include_locked_and_abstaining_vote_tally: false,
        }
    }

    async fn expect_empty_contest(sdk: &mut dash_sdk::Sdk, proposal_id: Identifier) {
        sdk.mock()
            .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
                contest_fund_query(proposal_id),
                Some(Contenders::default()),
            )
            .await
            .expect("expects contest read");
    }

    #[test]
    fn should_build_replacement_with_edited_fields_and_reject_noop_edit() {
        let read = stored_proposal(owner());
        let replacement = multiple_choice_proposal_replacement(
            &owner(),
            &read.id(),
            Some(read.clone()),
            &readdress(),
        )
        .unwrap();
        assert_eq!(replacement.id(), read.id());
        assert_eq!(replacement.owner_id(), owner());
        assert_eq!(replacement.revision(), Some(INITIAL_REVISION + 1));
        assert_eq!(replacement.created_at(), Some(CREATED_AT));
        let mut expected = read.properties().clone();
        for p in [
            proposal_properties::DESCRIPTION_ID,
            proposal_properties::DESCRIPTION_CONTRACT_ID,
            proposal_properties::DESCRIPTION_DOCUMENT_TYPE,
        ] {
            expected.remove(p);
        }
        expected.insert(
            proposal_properties::URL.to_string(),
            Value::Text(NEW_URL.to_string()),
        );
        assert_eq!(replacement.properties(), &expected);

        let err = multiple_choice_proposal_replacement(
            &owner(),
            &read.id(),
            Some(read),
            &MultipleChoiceProposalEdit {
                title: Some(input().title),
                description_document: Some(Some(description_document())),
                url: Some(input().url),
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::InvalidParameter(ref m) if m.contains("changes nothing")
        ));
    }

    #[tokio::test]
    async fn should_put_the_proposal_read_once_at_the_revision_after_it() {
        let read = stored_proposal(owner());
        let proposal_id = read.id();
        let mut sdk = sdk_storing_doc(
            MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
            proposal_id,
            Some(read),
        )
        .await;
        expect_owner_nonce(&mut sdk).await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let signer = ScriptedIdentitySigner::fixed();

        let err = wallet
            .identity()
            .edit_multiple_choice_proposal_with_signer(
                &owner(),
                &proposal_id,
                &readdress(),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::Sdk(_)), "{err:?}");
        assert_eq!(
            times_read_doc(
                &mut sdk,
                MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
                proposal_id
            )
            .await,
            1
        );

        let mut put_document = sdk
            .fetch_multiple_choice_proposal(proposal_id)
            .await
            .unwrap()
            .unwrap();
        for p in [
            proposal_properties::DESCRIPTION_ID,
            proposal_properties::DESCRIPTION_CONTRACT_ID,
            proposal_properties::DESCRIPTION_DOCUMENT_TYPE,
        ] {
            put_document.remove(p);
        }
        put_document.set(proposal_properties::URL, Value::Text(NEW_URL.to_string()));
        put_document.set_revision(Some(INITIAL_REVISION + 1));
        let contract = proposals_contract();
        let doc_type = contract
            .document_type_for_name(MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME)
            .unwrap();
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            put_document,
            doc_type,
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
        let mut sdk = sdk_storing_doc(
            MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
            missing_id,
            None,
        )
        .await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let err = wallet
            .identity()
            .edit_multiple_choice_proposal_with_signer(
                &owner(),
                &missing_id,
                &readdress(),
                &available(&[]),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::DecisionProposalNotFound { proposal_id } if proposal_id == missing_id
        ));
        assert_eq!(
            times_read_doc(
                &mut sdk,
                MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
                missing_id
            )
            .await,
            1
        );

        let foreign = stored_proposal(Identifier::from([3; 32]));
        let foreign_id = foreign.id();
        let sdk = sdk_storing_doc(
            MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
            foreign_id,
            Some(foreign),
        )
        .await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let err = wallet
            .identity()
            .edit_multiple_choice_proposal_with_signer(
                &owner(),
                &foreign_id,
                &readdress(),
                &available(&[]),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::InvalidParameter(ref m) if m.contains("belongs to identity")
        ));
    }

    #[tokio::test]
    async fn should_require_owned_identity_and_available_key_for_proposal_and_choice() {
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let signer = lock_checking_signer(wallet.identity());
        let stranger = Identifier::from([5; 32]);

        let err = wallet
            .identity()
            .create_multiple_choice_proposal_with_signer(&owner(), &input(), &signer)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref m)))
                if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ));
        let err = wallet
            .identity()
            .create_multiple_choice_proposal_with_signer(&stranger, &input(), &available(&[1]))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::IdentityNotFound(id) if id == stranger));

        let err = wallet
            .identity()
            .enter_choice_with_signer(&owner(), &choice_input(), &signer)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref m)))
                if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ));
        let err = wallet
            .identity()
            .enter_choice_with_signer(&stranger, &choice_input(), &available(&[1]))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::IdentityNotFound(id) if id == stranger));
    }

    #[tokio::test]
    async fn should_read_the_contest_fund_before_putting_a_choice() {
        let proposal_id = choice_input().proposal_id;
        let mut sdk = proposals_sdk();
        expect_empty_contest(&mut sdk, proposal_id).await;
        expect_owner_nonce(&mut sdk).await;
        let wallet =
            wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
        let err = wallet
            .identity()
            .enter_choice_with_signer(&owner(), &choice_input(), &ScriptedIdentitySigner::fixed())
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::Sdk(_))
                && format!("{err:?}").contains("BroadcastStateTransitionRequest"),
            "{err:?}"
        );
        let contest_read: GetContestedResourceVoteStateRequest =
            Query::<GetContestedResourceVoteStateRequest>::query(
                &contest_fund_query(proposal_id),
                &sdk.query_settings(),
            )
            .unwrap();
        assert_eq!(sdk.mock().request_count(&contest_read).await, 1);
    }

    #[tokio::test]
    async fn should_send_a_multiple_choice_write_once_signed_with_the_next_key() {
        let mut sdk = proposals_sdk();
        expect_owner_nonce(&mut sdk).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .create_multiple_choice_proposal_with_signer(&owner(), &input(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", err));

        let read = stored_proposal(owner());
        let proposal_id = read.id();
        let mut sdk = sdk_storing_doc(
            MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
            proposal_id,
            Some(read),
        )
        .await;
        expect_owner_nonce(&mut sdk).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .edit_multiple_choice_proposal_with_signer(
                &owner(),
                &proposal_id,
                &readdress(),
                &signer,
            )
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("edit", err));

        let mut sdk = proposals_sdk();
        expect_empty_contest(&mut sdk, choice_input().proposal_id).await;
        expect_owner_nonce(&mut sdk).await;
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .enter_choice_with_signer(&owner(), &choice_input(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("choice", err));
    }
}
