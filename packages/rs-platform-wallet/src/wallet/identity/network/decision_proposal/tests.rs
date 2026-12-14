use super::super::signing_key::tests::{
    assert_sent_once_with_the_next_key, available, identity, lock_checking_signer,
    wallet_with_signing_keys_on, MismatchedStoredKeys,
};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::persister::NoPlatformPersistence;
use async_trait::async_trait;
use dash_sdk::dapi_grpc::platform::v0::GetDocumentsRequest;
use dash_sdk::error::StateTransitionBroadcastError;
use dash_sdk::platform::decision_proposals::build_decision_proposal_document;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::{DocumentQuery, Query};
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::address_funds::AddressWitness;
use dpp::consensus::state::document::invalid_document_revision_error::InvalidDocumentRevisionError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::DataContract;
use dpp::decision_proposal::properties;
use dpp::document::{DocumentV0Setters, INITIAL_REVISION};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Bytes32, Value};
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::sync::Arc;

const CREATED_AT: u64 = 1_700_000_000_000;
/// The identity contract nonce Platform reports for the owner.
pub(crate) const STORED_NONCE: u64 = 4;
const NEW_TITLE: &str = "Raise the block size to 4 MB?";

/// The owner identity `wallet_with_signing_keys_on` holds.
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

/// A proposal of `owner_id` built by rs-sdk, as Platform stores it at
/// its first revision.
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

/// Serves the bundled decision proposals contract (nothing else), the
/// way a host's context provider does, so rs-sdk resolves it without a
/// network fetch or a dump directory.
pub(crate) struct ProposalsContractProvider(pub(crate) Arc<DataContract>);

impl dash_sdk::platform::ContextProvider for ProposalsContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, dash_sdk::error::ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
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

/// The query rs-sdk reads the proposal `proposal_id` with.
fn proposal_query(proposal_id: Identifier) -> DocumentQuery {
    DocumentQuery::new(proposals_contract(), PROPOSAL_DOCUMENT_TYPE_NAME)
        .expect("the proposal type")
        .with_document_id(&proposal_id)
}

/// A mock SDK at the latest protocol version that resolves the
/// decision proposals contract. A request without an expectation
/// fails.
pub(crate) fn proposals_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(ProposalsContractProvider(proposals_contract()))
        .build()
        .expect("mock sdk")
}

/// [`proposals_sdk`] answering a read of the proposal `proposal_id`
/// with `stored`.
async fn sdk_storing(proposal_id: Identifier, stored: Option<Document>) -> dash_sdk::Sdk {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(proposal_query(proposal_id), stored)
        .await
        .expect("expects the proposal read");
    sdk
}

/// Times the proposal `proposal_id` was read through `sdk`.
async fn times_read(sdk: &mut dash_sdk::Sdk, proposal_id: Identifier) -> usize {
    let request: GetDocumentsRequest =
        Query::<GetDocumentsRequest>::query(&proposal_query(proposal_id), &sdk.query_settings())
            .expect("encodes");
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
}

/// Another client's edit lands between this edit's read and its put.
/// The put carries the revision after the one read and the text as
/// read plus this edit; it is not rebuilt on top of the newer
/// revision. Platform takes a replace of the proposal it now stores
/// only at the revision after that one, so it refuses this put
/// (`InvalidDocumentRevisionError`) instead of publishing the
/// description the other edit replaced.
#[test]
fn should_keep_the_revision_read_when_another_edit_lands_before_the_put() {
    let read = stored_proposal(owner());
    let replacement =
        decision_proposal_replacement(&owner(), &read.id(), Some(read.clone()), &retitle())
            .expect("edits");

    let concurrent = build_decision_proposal_edit(
        &DECISION_PROPOSALS_CONTRACT_ID,
        PROPOSAL_DOCUMENT_TYPE_NAME,
        &read,
        &DecisionProposalEdit {
            description: Some("Yes doubles it.".to_string()),
            ..Default::default()
        },
    )
    .expect("the other client's edit");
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
        &read.id(),
        Some(read.clone()),
        &DecisionProposalEdit {
            title: Some(input().title),
            ..Default::default()
        },
    )
    .expect_err("changes nothing");
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("changes nothing")),
        "{error:?}"
    );
}

/// The edit reads the proposal once, then puts exactly that document
/// at the revision after the one read: the broadcast the put sends is
/// the replace built from it, signed with the owner's first eligible
/// key at the next identity contract nonce. The mock answers no
/// broadcast, so the put fails after sending it.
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
        .expect("expects the nonce read");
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
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");
    assert_eq!(times_read(&mut sdk, proposal_id).await, 1);

    // The proposal as the read returned it: the mock answers with the
    // document re-encoded, so its integer values come back as Platform
    // returns them rather than as the builder made them.
    let returned = sdk
        .fetch_decision_proposal(proposal_id)
        .await
        .expect("reads")
        .expect("the stored proposal");
    let contract = proposals_contract();
    let document_type = contract
        .document_type_for_name(PROPOSAL_DOCUMENT_TYPE_NAME)
        .expect("the proposal type");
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
    .expect("the owner's first key")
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
    .expect("the replace");
    let broadcast = replace
        .broadcast_request_for_state_transition()
        .expect("serializes");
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
        .expect_err("no such proposal");
    assert!(
        matches!(error, PlatformWalletError::DecisionProposalNotFound { proposal_id: id }
            if id == proposal_id),
        "{error:?}"
    );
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
        .expect_err("another identity's proposal");
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("belongs to identity")),
        "{error:?}"
    );
}

/// The create builds the proposal through rs-sdk, then asks the signer
/// for a key with the wallet manager lock released: a signer that holds
/// no key keeps the structured key-unavailable failure, and an owner
/// the wallet does not hold is refused.
#[tokio::test]
async fn should_create_only_for_an_owner_with_a_key_the_signer_holds() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let signer = lock_checking_signer(wallet.identity());

    let error = wallet
        .identity()
        .create_decision_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .expect_err("no key available");
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)),
        "{error:?}"
    );

    let stranger = Identifier::from([5; 32]);
    let error = wallet
        .identity()
        .create_decision_proposal_with_signer(&stranger, &input(), &available(&[1]))
        .await
        .expect_err("not an identity of this wallet");
    assert!(
        matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger),
        "{error:?}"
    );
}

/// A proposal's create and its edit pass over a key whose stored private
/// key is not the key's, and send one transition, signed with the next
/// key: see [`assert_sent_once_with_the_next_key`].
#[tokio::test]
async fn should_send_a_proposal_once_signed_with_the_next_key() {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(
            (owner(), DECISION_PROPOSALS_CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .create_decision_proposal_with_signer(&owner(), &input(), &signer)
        .await
        .expect_err("the mock answers no broadcast");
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
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .edit_decision_proposal_with_signer(&owner(), &proposal_id, &retitle(), &signer)
        .await
        .expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("edit", error));
}

/// Platform's refusal of a stale replace keeps its consensus error, so
/// the FFI hands the host its code (40106) to read the proposal again.
#[test]
fn should_keep_platforms_refusal_of_a_stale_revision() {
    let cause = ConsensusError::StateError(StateError::InvalidDocumentRevisionError(
        InvalidDocumentRevisionError::new(Identifier::from([4; 32]), Some(2), 2),
    ));
    let refusal = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 40106,
        message: cause.to_string(),
        cause: Some(cause),
    });
    let error = PlatformWalletError::from(refusal);
    assert!(
        matches!(
            error.consensus_error(),
            Some(ConsensusError::StateError(StateError::InvalidDocumentRevisionError(refused)))
                if refused.previous_revision() == &Some(2) && refused.desired_revision() == &2
        ),
        "{error:?}"
    );
}
