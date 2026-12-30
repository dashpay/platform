use super::*;
use crate::test_support::signing::{
    assert_sent_once_with_the_next_key, available, identity, lock_checking_signer,
    wallet_with_signing_keys_on, CancelledPrompt, MismatchedStoredKeys,
};
use crate::{error::SIGNER_KEY_UNAVAILABLE_PREFIX, test_support::prelude::*, PaymentDelivery};
use async_trait::async_trait;
use dash_sdk::{
    dapi_grpc::platform::v0::GetDocumentsRequest,
    error::StateTransitionBroadcastError,
    platform::{
        decision_proposals::build_decision_proposal_document,
        transition::broadcast_request::BroadcastRequestForStateTransition, DocumentQuery, Query,
    },
    query_types::IdentityContractNonceFetcher,
};
use dpp::{
    address_funds::AddressWitness,
    consensus::{
        basic::BasicError,
        state::{
            document::invalid_document_revision_error::InvalidDocumentRevisionError,
            state_error::StateError,
        },
        ConsensusError,
    },
    data_contract::{accessors::v0::DataContractV0Getters, DataContract},
    decision_proposal::properties,
    document::{DocumentV0Setters, INITIAL_REVISION},
    platform_value::{Bytes32, Value},
    state_transition::batch_transition::{
        methods::v0::DocumentsBatchTransitionMethodsV0, BatchTransition,
    },
    system_data_contracts::{load_system_data_contract, SystemDataContract},
    ProtocolError,
};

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
        .expect("the decision proposals contract loads at the latest version"),
    )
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
    .unwrap()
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

/// Serves the bundled decision proposals contract and the contracts registered with it, the way a
/// host's context provider does, so rs-sdk resolves the bundled one without a network fetch or a
/// dump directory, and one it fetched for a write when the proof of that write is read.
pub(crate) struct ProposalsContractProvider {
    bundled: Arc<DataContract>,
    registered: std::sync::Mutex<BTreeMap<Identifier, Arc<DataContract>>>,
}

impl ProposalsContractProvider {
    pub(crate) fn new(bundled: Arc<DataContract>) -> Self {
        Self {
            bundled,
            registered: std::sync::Mutex::new(BTreeMap::new()),
        }
    }
}

impl dash_sdk::platform::ContextProvider for ProposalsContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, dash_sdk::error::ContextProviderError> {
        if *id == self.bundled.id() {
            return Ok(Some(Arc::clone(&self.bundled)));
        }
        Ok(self
            .registered
            .lock()
            .ok()
            .and_then(|registered| registered.get(id).cloned()))
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        if let Ok(mut registered) = self.registered.lock() {
            registered.insert(contract.id(), contract);
        }
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<
        Option<dpp::data_contract::associated_token::token_configuration::TokenConfiguration>,
        dash_sdk::error::ContextProviderError,
    > {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], dash_sdk::error::ContextProviderError> {
        Err(dash_sdk::error::ContextProviderError::Config(
            "no quorum keys in this test".to_string(),
        ))
    }

    fn get_platform_activation_height(
        &self,
    ) -> Result<dpp::prelude::CoreBlockHeight, dash_sdk::error::ContextProviderError> {
        Ok(1)
    }
}

fn proposal_query(proposal_id: Identifier) -> DocumentQuery {
    DocumentQuery::new(proposals_contract(), PROPOSAL_DOCUMENT_TYPE_NAME)
        .unwrap()
        .with_document_id(&proposal_id)
}

pub(crate) fn proposals_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(ProposalsContractProvider::new(proposals_contract()))
        .build()
        .unwrap()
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

/// Signs with a fixed signature, so the transition it signs is known.
#[derive(Debug)]
pub(crate) struct FixedSignatureSigner;

#[async_trait]
impl Signer<IdentityPublicKey> for FixedSignatureSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(BinaryData::new(vec![7; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "a document transition has no witness".to_string(),
        ))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[test]
fn should_move_the_proposal_read_to_its_next_revision_with_only_the_edited_text() {
    let read = stored_proposal(owner());
    let replacement = decision_proposal_replacement(&owner(), &read, &retitle()).unwrap();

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
}

#[test]
fn should_keep_the_revision_read_when_another_edit_lands_before_the_put() {
    let read = stored_proposal(owner());
    let replacement = decision_proposal_replacement(&owner(), &read, &retitle()).unwrap();

    let concurrent = build_decision_proposal_edit(
        &DECISION_PROPOSALS_CONTRACT_ID,
        PROPOSAL_DOCUMENT_TYPE_NAME,
        &read,
        &DecisionProposalEdit {
            description: Some("Yes doubles it.".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(concurrent.revision(), Some(INITIAL_REVISION + 1));

    assert_eq!(replacement.revision(), Some(INITIAL_REVISION + 1));
    let accepted_after_concurrent = concurrent.revision().map(|revision| revision + 1);
    assert_ne!(replacement.revision(), accepted_after_concurrent);
    assert_eq!(
        replacement.get(properties::DESCRIPTION),
        read.get(properties::DESCRIPTION)
    );
}

#[test]
fn should_refuse_an_edit_that_changes_nothing() {
    let read = stored_proposal(owner());
    let error = decision_proposal_replacement(
        &owner(),
        &read,
        &DecisionProposalEdit {
            title: Some(input().title),
            ..Default::default()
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
        .edit_decision_proposal_with_signer(
            &owner(),
            &proposal_id,
            &retitle(),
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));
    assert_eq!(times_read(&mut sdk, proposal_id).await, 1);

    let returned = sdk
        .fetch_decision_proposal(proposal_id)
        .await
        .unwrap()
        .unwrap();
    let contract = proposals_contract();
    let document_type = contract
        .document_type_for_name(PROPOSAL_DOCUMENT_TYPE_NAME)
        .unwrap();
    let mut put_document = returned;
    put_document.set(properties::TITLE, Value::Text(NEW_TITLE.to_string()));
    put_document.set_revision(Some(INITIAL_REVISION + 1));
    let signing_key = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    )
    .public_keys()
    .get(&1)
    .unwrap()
    .clone();
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        put_document,
        document_type,
        &signing_key,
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
    let proposal_id = Identifier::from([4; 32]);
    let mut sdk = sdk_storing(proposal_id, None).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &available(&[]))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::DecisionProposalNotFound { proposal_id: id }
            if id == proposal_id);
    assert_eq!(times_read(&mut sdk, proposal_id).await, 1);
}

#[tokio::test]
async fn should_refuse_to_edit_a_proposal_of_another_identity() {
    let read = stored_proposal(Identifier::from([3; 32]));
    let proposal_id = read.id();
    let sdk = sdk_storing(proposal_id, Some(read)).await;
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &available(&[]))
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
        .create_decision_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));

    let stranger = Identifier::from([5; 32]);
    let error = wallet
        .identity()
        .create_decision_proposal_with_signer(&stranger, &input(), &available(&[1]))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger);
}

#[tokio::test]
async fn should_send_a_proposal_once_signed_with_the_next_key() {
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
        .create_decision_proposal_with_signer(&owner(), &input(), &signer)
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
        .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("edit", error));
}

#[test]
fn should_keep_platforms_refusal_of_a_stale_revision() {
    let cause = ConsensusError::StateError(StateError::InvalidDocumentRevisionError(
        InvalidDocumentRevisionError::new(Identifier::from([4; 32]), Some(2), 2),
    ));
    let refusal = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 40106,
        message: cause.to_string(),
        cause: Some(cause),
        receipt: None,
        state_around_block: None,
    });
    let error = PlatformWalletError::from(refusal);
    assert_matches!(
            error.consensus_error(),
            Some(ConsensusError::StateError(StateError::InvalidDocumentRevisionError(refused)))
                if refused.previous_revision() == &Some(2) && refused.desired_revision() == &2);
}

async fn wallet_creating_proposals() -> Arc<PlatformWallet> {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

#[tokio::test]
async fn should_refuse_a_proposal_outside_the_contracts_limits_before_signing() {
    let wallet = wallet_creating_proposals().await;
    for outside in [
        DecisionProposalInput {
            pass_percent: 49,
            ..input()
        },
        DecisionProposalInput {
            pass_percent: 81,
            ..input()
        },
        DecisionProposalInput {
            minimum_turnout_percent: 51,
            ..input()
        },
        DecisionProposalInput {
            title: String::new(),
            ..input()
        },
    ] {
        let signer = MismatchedStoredKeys::holding_every_key();
        let error = wallet
            .identity()
            .create_decision_proposal_with_signer(&owner(), &outside, &signer)
            .await
            .unwrap_err();
        assert_matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(BasicError::JsonSchemaError(_))),
            "{outside:?}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "{outside:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// A wallet that reads `stored` as the proposal it edits, once per edit.
async fn wallet_editing(stored: &Document) -> Arc<PlatformWallet> {
    let mut sdk = sdk_storing(stored.id(), Some(stored.clone())).await;
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

#[tokio::test]
async fn should_refuse_an_edit_outside_the_contracts_limits_before_signing() {
    let stored = stored_proposal(owner());
    let wallet = wallet_editing(&stored).await;
    let longest_title = 128;
    for title in [String::new(), "x".repeat(longest_title + 1)] {
        let signer = MismatchedStoredKeys::holding_every_key();
        let error = wallet
            .identity()
            .edit_decision_proposal_with_signer(
                &owner(),
                &stored.id(),
                &DecisionProposalEdit {
                    title: Some(title.clone()),
                    ..Default::default()
                },
                &signer,
            )
            .await
            .unwrap_err();
        assert_matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(BasicError::JsonSchemaError(_))),
            "{title:?}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "{title:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }

    let signer = MismatchedStoredKeys::holding_every_key();
    let error = wallet
        .identity()
        .edit_decision_proposal_with_signer(
            &owner(),
            &stored.id(),
            &DecisionProposalEdit {
                title: Some("x".repeat(longest_title)),
                ..Default::default()
            },
            &signer,
        )
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_sent_once_with_the_next_key(&signer, &[], 1, &error);
}

#[tokio::test]
async fn should_report_an_edit_whose_signature_was_cancelled_as_not_sent() {
    let stored = stored_proposal(owner());
    let wallet = wallet_editing(&stored).await;
    let signer = CancelledPrompt::default();
    let error = wallet
        .identity()
        .edit_decision_proposal_with_signer(&owner(), &stored.id(), &retitle(), &signer)
        .await
        .unwrap_err();
    assert_eq!(signer.times_asked(), 1, "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_send_a_proposal_at_the_contracts_limits() {
    let wallet = wallet_creating_proposals().await;
    for (pass_percent, minimum_turnout_percent) in [(50, 0), (80, 50)] {
        let signer = MismatchedStoredKeys::holding_every_key();
        let error = wallet
            .identity()
            .create_decision_proposal_with_signer(
                &owner(),
                &DecisionProposalInput {
                    pass_percent,
                    minimum_turnout_percent,
                    ..input()
                },
                &signer,
            )
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_sent_once_with_the_next_key(&signer, &[], 1, &error);
    }
}

#[tokio::test]
async fn should_report_a_proposal_whose_signature_was_cancelled_as_not_sent() {
    let wallet = wallet_creating_proposals().await;
    let signer = CancelledPrompt::default();
    let error = wallet
        .identity()
        .create_decision_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .unwrap_err();
    assert_eq!(signer.times_asked(), 1, "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}
