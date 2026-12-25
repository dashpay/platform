use super::super::decision_proposal::tests::{
    owner, proposals_contract, proposals_sdk, FixedSignatureSigner, STORED_NONCE,
};
use super::*;
use crate::test_support::signing::{
    assert_sent_once_with_the_next_key, available, identity, lock_checking_signer,
    wallet_with_signing_keys_on, CancelledPrompt, MismatchedStoredKeys,
};
use crate::{error::SIGNER_KEY_UNAVAILABLE_PREFIX, test_support::prelude::*, PaymentDelivery};
use dash_sdk::{
    dapi_grpc::platform::v0::{GetContestedResourceVoteStateRequest, GetDocumentsRequest},
    drive::{
        config::DEFAULT_QUERY_LIMIT,
        query::vote_poll_vote_state_query::{
            ContestedDocumentVotePollDriveQuery, ContestedDocumentVotePollDriveQueryResultType,
        },
    },
    platform::{
        decision_proposals::multiple_choice::{
            build_multiple_choice_proposal_document, multiple_choice_proposal_vote_poll,
            DescriptionDocument,
        },
        transition::broadcast_request::BroadcastRequestForStateTransition,
        DocumentQuery, Query,
    },
    query_types::{Contenders, IdentityContractNonceFetcher},
};
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    data_contract::accessors::v0::DataContractV0Getters,
    decision_proposal::multiple_choice::proposal_properties,
    document::{DocumentV0Setters, INITIAL_REVISION},
    platform_value::{Bytes32, Value},
    state_transition::batch_transition::{
        methods::v0::DocumentsBatchTransitionMethodsV0, BatchTransition,
    },
    voting::contender_structs::ContenderWithSerializedDocument,
    ProtocolError,
};

const CREATED_AT: u64 = 1_700_000_000_000;
const NEW_URL: &str = "https://forum.dash.org/t/block-size-4mb";

fn description_document() -> DescriptionDocument {
    DescriptionDocument {
        id: identifier(5),
        contract_id: identifier(6),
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
        proposal_id: identifier(7),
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
    .unwrap()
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

fn proposal_query(proposal_id: Identifier) -> DocumentQuery {
    DocumentQuery::new(
        proposals_contract(),
        MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME,
    )
    .expect("the multiple choice proposal type")
    .with_document_id(&proposal_id)
}

async fn sdk_storing(proposal_id: Identifier, stored: Option<Document>) -> dash_sdk::Sdk {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(proposal_query(proposal_id), stored)
        .await
        .unwrap();
    sdk
}

async fn times_read(sdk: &mut dash_sdk::Sdk, proposal_id: Identifier) -> usize {
    let request: GetDocumentsRequest =
        Query::<GetDocumentsRequest>::query(&proposal_query(proposal_id), &sdk.query_settings())
            .unwrap();
    sdk.mock().request_count(&request).await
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

fn owners_first_key() -> IdentityPublicKey {
    identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    )
    .public_keys()
    .get(&1)
    .unwrap()
    .clone()
}

#[test]
fn should_move_the_proposal_read_to_its_next_revision_with_only_the_edited_fields() {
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
    for property in [
        proposal_properties::DESCRIPTION_ID,
        proposal_properties::DESCRIPTION_CONTRACT_ID,
        proposal_properties::DESCRIPTION_DOCUMENT_TYPE,
    ] {
        expected.remove(property);
    }
    expected.insert(
        proposal_properties::URL.to_string(),
        Value::Text(NEW_URL.to_string()),
    );
    assert_eq!(replacement.properties(), &expected);
}

#[test]
fn should_refuse_an_edit_that_changes_nothing() {
    let read = stored_proposal(owner());
    let error = multiple_choice_proposal_replacement(
        &owner(),
        &read.id(),
        Some(read.clone()),
        &MultipleChoiceProposalEdit {
            title: Some(input().title),
            description_document: Some(Some(description_document())),
            url: Some(input().url),
        },
    )
    .unwrap_err();
    assert_matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("changes nothing"));
}

#[tokio::test]
async fn should_put_the_proposal_read_once_at_the_revision_after_it() {
    let read = stored_proposal(owner());
    let proposal_id = read.id();
    let mut sdk = sdk_storing(proposal_id, Some(read.clone())).await;
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .edit_multiple_choice_proposal_with_signer(
            &owner(),
            &proposal_id,
            &readdress(),
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));
    assert_eq!(times_read(&mut sdk, proposal_id).await, 1);

    let returned = sdk
        .fetch_multiple_choice_proposal(proposal_id)
        .await
        .unwrap()
        .unwrap();
    let contract = proposals_contract();
    let document_type = contract
        .document_type_for_name(MULTIPLE_CHOICE_PROPOSAL_DOCUMENT_TYPE_NAME)
        .unwrap();
    let mut put_document = returned;
    for property in [
        proposal_properties::DESCRIPTION_ID,
        proposal_properties::DESCRIPTION_CONTRACT_ID,
        proposal_properties::DESCRIPTION_DOCUMENT_TYPE,
    ] {
        put_document.remove(property);
    }
    put_document.set(proposal_properties::URL, Value::Text(NEW_URL.to_string()));
    put_document.set_revision(Some(INITIAL_REVISION + 1));
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        put_document,
        document_type,
        &owners_first_key(),
        STORED_NONCE + 1,
        0,
        None,
        &FixedSignatureSigner,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let broadcast = replace.broadcast_request_for_state_transition().unwrap();
    assert!(
        sdk.mock().request_count(&broadcast).await > 0,
        "the put must broadcast the replace of the proposal as read, at revision {}",
        INITIAL_REVISION + 1
    );
}

#[tokio::test]
async fn should_refuse_to_edit_a_proposal_that_does_not_exist() {
    let proposal_id = identifier(4);
    let mut sdk = sdk_storing(proposal_id, None).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .edit_multiple_choice_proposal_with_signer(
            &owner(),
            &proposal_id,
            &readdress(),
            &available(&[]),
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::DecisionProposalNotFound { proposal_id: id }
            if id == proposal_id);
    assert_eq!(times_read(&mut sdk, proposal_id).await, 1);
}

#[tokio::test]
async fn should_refuse_to_edit_a_proposal_of_another_identity() {
    let read = stored_proposal(identifier(3));
    let proposal_id = read.id();
    let sdk = sdk_storing(proposal_id, Some(read)).await;
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .edit_multiple_choice_proposal_with_signer(
            &owner(),
            &proposal_id,
            &readdress(),
            &available(&[]),
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("belongs to identity"));
}

#[tokio::test]
async fn should_create_only_for_an_owner_with_a_key_the_signer_holds() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let signer = lock_checking_signer(wallet.identity());

    let error = wallet
        .identity()
        .create_multiple_choice_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));

    let stranger = identifier(5);
    let error = wallet
        .identity()
        .create_multiple_choice_proposal_with_signer(&stranger, &input(), &available(&[1]))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger);
}

#[tokio::test]
async fn should_enter_a_choice_only_for_an_owner_with_a_key_the_signer_holds() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let signer = lock_checking_signer(wallet.identity());

    let error = wallet
        .identity()
        .enter_choice_with_signer(&owner(), &choice_input(), &signer)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));

    let stranger = identifier(5);
    let error = wallet
        .identity()
        .enter_choice_with_signer(&stranger, &choice_input(), &available(&[1]))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger);
}

#[tokio::test]
async fn should_read_the_contest_fund_before_putting_a_choice() {
    let proposal_id = choice_input().proposal_id;
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
            contest_fund_query(proposal_id),
            Some(Contenders::default()),
        )
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .enter_choice_with_signer(&owner(), &choice_input(), &FixedSignatureSigner)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::Sdk(_))
            && format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "{error:?}"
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
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .create_multiple_choice_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", error));

    let read = stored_proposal(owner());
    let proposal_id = read.id();
    let mut sdk = sdk_storing(proposal_id, Some(read)).await;
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .edit_multiple_choice_proposal_with_signer(&owner(), &proposal_id, &readdress(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("edit", error));

    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
            contest_fund_query(choice_input().proposal_id),
            Some(Contenders::default()),
        )
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .enter_choice_with_signer(&owner(), &choice_input(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("choice", error));
}

/// A wallet that can create a multiple choice proposal, edit `stored` and enter a choice.
async fn wallet_writing(stored: &Document) -> Arc<PlatformWallet> {
    let mut sdk = sdk_storing(stored.id(), Some(stored.clone())).await;
    sdk.mock()
        .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
            contest_fund_query(choice_input().proposal_id),
            Some(Contenders::default()),
        )
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

/// Create a proposal, edit `stored` and enter a choice, each with `title`, and return the errors.
async fn write_each_titled(
    wallet: &PlatformWallet,
    stored: &Document,
    title: &str,
    signer: &impl Signer<IdentityPublicKey>,
) -> [(&'static str, PlatformWalletError); 3] {
    let identity = wallet.identity();
    let title = title.to_string();
    [
        (
            "create",
            identity
                .create_multiple_choice_proposal_with_signer(
                    &owner(),
                    &MultipleChoiceProposalInput {
                        title: title.clone(),
                        ..input()
                    },
                    signer,
                )
                .await
                .unwrap_err(),
        ),
        (
            "edit",
            identity
                .edit_multiple_choice_proposal_with_signer(
                    &owner(),
                    &stored.id(),
                    &MultipleChoiceProposalEdit {
                        title: Some(title.clone()),
                        ..Default::default()
                    },
                    signer,
                )
                .await
                .unwrap_err(),
        ),
        (
            "choice",
            identity
                .enter_choice_with_signer(
                    &owner(),
                    &ChoiceInput {
                        title,
                        ..choice_input()
                    },
                    signer,
                )
                .await
                .unwrap_err(),
        ),
    ]
}

#[tokio::test]
async fn should_refuse_a_multiple_choice_write_its_contract_refuses_before_signing() {
    let stored = stored_proposal(owner());
    let wallet = wallet_writing(&stored).await;
    for title in [String::new(), "x".repeat(1_000)] {
        let signer = MismatchedStoredKeys::holding_every_key();
        for (write, error) in write_each_titled(&wallet, &stored, &title, &signer).await {
            assert_matches!(
                error.consensus_error(),
                Some(ConsensusError::BasicError(BasicError::JsonSchemaError(_))),
                "{write}: {error:?}"
            );
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::NotSent,
                "{write}"
            );
        }
        assert!(signer.asked().is_empty());
    }
}

#[tokio::test]
async fn should_refuse_a_proposal_described_nowhere_before_signing() {
    let stored = stored_proposal(owner());
    let wallet = wallet_writing(&stored).await;
    let identity = wallet.identity();
    let signer = MismatchedStoredKeys::holding_every_key();
    let created = identity
        .create_multiple_choice_proposal_with_signer(
            &owner(),
            &MultipleChoiceProposalInput {
                description_document: None,
                url: None,
                ..input()
            },
            &signer,
        )
        .await
        .unwrap_err();
    let edited = identity
        .edit_multiple_choice_proposal_with_signer(
            &owner(),
            &stored.id(),
            &MultipleChoiceProposalEdit {
                description_document: Some(None),
                url: Some(None),
                ..Default::default()
            },
            &signer,
        )
        .await
        .unwrap_err();
    for (write, error) in [("create", created), ("edit", edited)] {
        assert_matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DocumentPropertyConstraintViolatedError(_)
            )),
            "{write}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{write}"
        );
    }
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_report_a_multiple_choice_write_whose_signature_was_cancelled_as_not_sent() {
    let stored = stored_proposal(owner());
    let wallet = wallet_writing(&stored).await;
    let signer = CancelledPrompt::default();
    for (write, error) in write_each_titled(&wallet, &stored, "Another title", &signer).await {
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{write}: {error:?}"
        );
    }
    assert_eq!(signer.times_asked(), 3);
}
