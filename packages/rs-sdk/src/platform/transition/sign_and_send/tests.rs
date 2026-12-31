//! A write refused because another client used its nonce, through the SDK's own writes.

use super::*;
use crate::platform::documents::transitions::DocumentDeleteTransitionBuilder;
use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use crate::platform::transition::put_document::{prepare_document_state_transition, PutDocument};
use crate::platform::transition::transfer::TransferToIdentity;
use crate::platform::transition::vote::PutVote;
use crate::platform::transition::withdraw_from_identity::WithdrawFromIdentity;
use crate::sdk::put_test_support::{
    broadcast_count, expect_executed, verify_receipts_of_test_quorum, CountingSigner, PutFixture,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
    GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{
    Committed, Pending, Status as Seen, Unknown,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::{
    GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionResponse, GetRecentStateTransitionStatusRequest,
    GetRecentStateTransitionStatusResponse,
};
use dapi_grpc::tonic::metadata::MetadataValue;
use dapi_grpc::tonic::Status;
use dpp::consensus::basic::document::NonceOutOfBoundsError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::consensus::state::identity::invalid_identity_contract_nonce_error::InvalidIdentityNonceError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::signer;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::DocumentV0Setters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::MergeIdentityNonceResult;
use dpp::identity::signer::Signer;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::version::PlatformVersion;
use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
use dpp::voting::votes::yes_no_vote::YesNoVote;
use dpp::voting::votes::Vote;
use dash_context_provider::ContextProvider;
use drive_proof_verifier::block_proof::fixtures::TestQuorum;
use drive_proof_verifier::types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
use dapi_grpc::mock::Mockable;
use rs_dapi_client::mock::MockResult;
use rs_dapi_client::transport::{TransportError, TransportRequest};
use rs_dapi_client::{DapiClientError, ExecutionError, ExecutionResponse};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The nonce this client remembers: the last one it handed out.
const REMEMBERED: IdentityNonce = 1;
/// The nonce the next write takes from memory, which another client used.
const USED: IdentityNonce = 2;
/// The nonce the write is signed again with.
const NEXT: IdentityNonce = 3;

fn nonce_refusal(
    identity_id: Identifier,
    nonce: IdentityNonce,
    why: MergeIdentityNonceResult,
) -> ConsensusError {
    InvalidIdentityNonceError::new(identity_id, Some(nonce), nonce, why).into()
}

fn used_already(identity_id: Identifier, nonce: IdentityNonce) -> ConsensusError {
    nonce_refusal(
        identity_id,
        nonce,
        MergeIdentityNonceResult::NonceAlreadyPresentAtTip,
    )
}

/// The status of a node that refuses a transition with `cause` when it arrives, with the index
/// of the refused item when the transition is a batch, as DAPI sends it.
fn refused_with(cause: &ConsensusError, in_batch: bool) -> Status {
    let bytes = cause
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .expect("the cause serializes");
    let mut status = Status::invalid_argument("refused on arrival");
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(&bytes),
    );
    let code = cause.code().to_string().parse().expect("a header value");
    status.metadata_mut().insert("code", code);
    if in_batch {
        let index = "0".parse().expect("a header value");
        status.metadata_mut().insert("dash-batch-item-index", index);
    }
    status
}

/// Answers the broadcast of `transition` with `cause`. With `possibly_accepted`, an earlier
/// attempt of the same broadcast ended without a clear answer.
async fn refuse(
    sdk: &Sdk,
    transition: &StateTransition,
    cause: &ConsensusError,
    possibly_accepted: bool,
) {
    answer(
        sdk,
        &transition.broadcast_request_for_state_transition().unwrap(),
        Err(ExecutionError {
            possibly_accepted,
            inner: DapiClientError::Transport(TransportError::Grpc(refused_with(
                cause,
                matches!(transition, StateTransition::Batch(_)),
            ))),
            address: None,
            retries: 0,
        }),
    )
    .await;
}

async fn accept(sdk: &Sdk, transition: &StateTransition) {
    answer(
        sdk,
        &transition.broadcast_request_for_state_transition().unwrap(),
        Ok(ExecutionResponse {
            inner: BroadcastStateTransitionResponse {},
            retries: 0,
            address: "http://127.0.0.1".parse().unwrap(),
        }),
    )
    .await;
}

/// Answers what a node saw of `transition` with `seen`.
async fn seen_as(sdk: &Sdk, transition: &StateTransition, seen: Seen) {
    seen_id_as(sdk, transition.transaction_id().unwrap(), seen).await;
}

async fn seen_id_as(sdk: &Sdk, id: [u8; 32], seen: Seen) {
    answer(
        sdk,
        &GetRecentStateTransitionStatusRequest {
            version: Some(StatusRequestVersion::V0(
                GetRecentStateTransitionStatusRequestV0 {
                    state_transition_hash: id.to_vec(),
                },
            )),
        },
        Ok(ExecutionResponse {
            inner: GetRecentStateTransitionStatusResponse {
                version: Some(StatusResponseVersion::V0(
                    GetRecentStateTransitionStatusResponseV0 {
                        status: Some(seen),
                        metadata: None,
                    },
                )),
            },
            retries: 0,
            address: "http://127.0.0.1".parse().unwrap(),
        }),
    )
    .await;
}

/// Answers `request` with `answer`, in place of an earlier answer to it.
async fn answer<R>(sdk: &Sdk, request: &R, answer: MockResult<R>)
where
    R: TransportRequest + Mockable,
    R::Response: Mockable,
{
    let mut dapi = sdk.mock_dapi().lock().await;
    dapi.remove(request);
    dapi.expect(request, &answer)
        .expect("the answer is recorded");
}

async fn times_sent(sdk: &Sdk, transition: &StateTransition) -> usize {
    broadcast_count(
        sdk,
        &transition.broadcast_request_for_state_transition().unwrap(),
    )
    .await
}

/// A document replace of an identity that wrote before on this client, whose next nonce another
/// client has used since.
struct Write {
    fixture: PutFixture,
    /// The write on the nonce this client remembers to be next.
    first: StateTransition,
    /// The write on the nonce after the one the other client used.
    again: StateTransition,
}

impl Write {
    async fn new() -> Self {
        let mut fixture = PutFixture::new().await;
        // Every write is signed on a client of its own to know its bytes, `CountingSigner`
        // signing the same way each time.
        let mut signed = Vec::new();
        for nonce in [USED, NEXT] {
            let other = PutFixture::new().await;
            for _ in 1..nonce {
                next_contract_nonce(&other.sdk, &fixture).await;
            }
            signed.push(sign(&other.sdk, &fixture).await);
        }
        let again = signed.pop().unwrap();
        let first = signed.pop().unwrap();
        fixture.signer.0.store(0, Ordering::SeqCst);

        assert_eq!(
            next_contract_nonce(&fixture.sdk, &fixture).await,
            REMEMBERED
        );
        platform_stores(&mut fixture, USED).await;
        seen_as(&fixture.sdk, &first, Seen::Unknown(Unknown {})).await;
        document_stored_at(&mut fixture, Some(1)).await;
        accept(&fixture.sdk, &again).await;
        Self {
            fixture,
            first,
            again,
        }
    }

    fn owner(&self) -> Identifier {
        self.fixture.document.owner_id()
    }

    async fn put(&self) -> Result<StateTransition, Error> {
        put(&self.fixture, &self.fixture.signer).await
    }

    /// The write was signed and sent once, and ended with the refusal it was given.
    async fn assert_sent_once(&self, result: Result<StateTransition, Error>, case: &str) {
        let error = result.expect_err(case);
        assert_eq!(
            times_sent(&self.fixture.sdk, &self.first).await,
            1,
            "{case}"
        );
        assert_eq!(
            times_sent(&self.fixture.sdk, &self.again).await,
            0,
            "{case}: {error}"
        );
        assert_eq!(self.fixture.signer.0.load(Ordering::SeqCst), 1, "{case}");
    }
}

async fn next_contract_nonce(sdk: &Sdk, fixture: &PutFixture) -> IdentityNonce {
    sdk.get_identity_contract_nonce(
        fixture.document.owner_id(),
        fixture.contract.id(),
        true,
        PutFixture::settings(),
    )
    .await
    .expect("a nonce")
}

async fn platform_stores(fixture: &mut PutFixture, nonce: IdentityNonce) {
    let key = (fixture.document.owner_id(), fixture.contract.id());
    let mut mock = fixture.sdk.mock();
    mock.remove_fetch_expectation::<IdentityContractNonceFetcher, _>(key)
        .await;
    mock.expect_fetch(key, Some(IdentityContractNonceFetcher(nonce)))
        .await
        .expect("the nonce read is expected");
}

/// Platform holds the document at `revision`, or not at all. The write replaces revision 1.
async fn document_stored_at(fixture: &mut PutFixture, revision: Option<u64>) {
    let provider = TestQuorum::new();
    provider.register_data_contract(Arc::new(fixture.contract.clone()));
    fixture
        .sdk
        .set_context_provider(provider)
        .expect("the test quorum is set");
    let query = DocumentQuery::new(fixture.contract.clone(), fixture.document_type.name())
        .expect("a query")
        .with_document_id(&fixture.document.id());
    let stored = revision.map(|revision| {
        let mut stored = fixture.document.clone();
        stored.set_revision(Some(revision));
        stored
    });
    let mut mock = fixture.sdk.mock();
    mock.remove_fetch_expectation::<Document, _>(query.clone())
        .await;
    mock.expect_fetch(query, stored)
        .await
        .expect("the document read is expected");
}

async fn sign(sdk: &Sdk, fixture: &PutFixture) -> StateTransition {
    prepare_document_state_transition(
        &fixture.document,
        sdk,
        &fixture.document_type,
        None,
        fixture.key.clone(),
        None,
        &fixture.signer,
        PutFixture::settings(),
    )
    .await
    .expect("the write is signed")
}

async fn put<S: Signer<IdentityPublicKey>>(
    fixture: &PutFixture,
    signer: &S,
) -> Result<StateTransition, Error> {
    fixture
        .document
        .put_to_platform(
            &fixture.sdk,
            fixture.document_type.clone(),
            None,
            fixture.key.clone(),
            None,
            signer,
            PutFixture::settings(),
        )
        .await
}

fn is_nonce_refusal(error: &Error, nonce: IdentityNonce) -> bool {
    matches!(
        error,
        Error::Protocol(ProtocolError::ConsensusError(cause)) if matches!(
            cause.as_ref(),
            ConsensusError::StateError(dpp::consensus::state::state_error::StateError::InvalidIdentityNonceError(refused))
                if *refused.setting_identity_contract_nonce() == nonce
        )
    )
}

/// The defect: another client wrote for the identity since this one did, and nothing read the
/// nonce again. The write goes through on the first call.
#[tokio::test]
async fn should_send_a_write_once_more_when_another_client_used_its_nonce() {
    let write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;

    let sent = write.put().await.expect("the write goes through");

    assert_eq!(
        sent, write.again,
        "the caller is given the transition that was sent"
    );
    assert_eq!(times_sent(&write.fixture.sdk, &write.first).await, 1);
    assert_eq!(times_sent(&write.fixture.sdk, &write.again).await, 1);
    assert_eq!(write.fixture.signer.0.load(Ordering::SeqCst), 2);
}

/// The path the apps take, with the wait: the result is that of the transition sent last.
#[tokio::test]
async fn should_wait_for_the_write_that_was_sent_again() {
    let mut write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;
    write.fixture.sdk.mock_dapi().lock().await.remove(
        &write
            .again
            .broadcast_request_for_state_transition()
            .unwrap(),
    );
    let document = write.fixture.document.clone();
    expect_executed(
        &mut write.fixture.sdk,
        &write.again,
        StateTransitionProofOutcome::affected_state(StateTransitionProofResult::VerifiedDocuments(
            BTreeMap::from([(document.id(), Some(document.clone()))]),
        )),
        None,
    )
    .await;

    let confirmed = document
        .put_to_platform_and_wait_for_response(
            &write.fixture.sdk,
            write.fixture.document_type.clone(),
            None,
            write.fixture.key.clone(),
            None,
            &write.fixture.signer,
            PutFixture::settings(),
        )
        .await
        .expect("the write is confirmed");

    assert_eq!(confirmed, document);
    assert_eq!(times_sent(&write.fixture.sdk, &write.first).await, 1);
    assert_eq!(times_sent(&write.fixture.sdk, &write.again).await, 1);
}

/// A nonce that fell out of the window behind the other client's is used up as well.
#[tokio::test]
async fn should_send_a_write_once_more_when_its_nonce_is_too_old() {
    let write = Write::new().await;
    let refusal = nonce_refusal(
        write.owner(),
        USED,
        MergeIdentityNonceResult::NonceTooFarInPast,
    );
    refuse(&write.fixture.sdk, &write.first, &refusal, false).await;
    assert_eq!(
        write.put().await.expect("the write goes through"),
        write.again
    );
}

#[tokio::test]
async fn should_send_a_write_twice_at_most() {
    let write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;
    refuse(
        &write.fixture.sdk,
        &write.again,
        &used_already(write.owner(), NEXT),
        false,
    )
    .await;
    seen_as(&write.fixture.sdk, &write.again, Seen::Unknown(Unknown {})).await;

    let error = write.put().await.expect_err("the second refusal stands");

    assert!(is_nonce_refusal(&error, NEXT), "{error:?}");
    assert_eq!(times_sent(&write.fixture.sdk, &write.first).await, 1);
    assert_eq!(times_sent(&write.fixture.sdk, &write.again).await, 1);
    assert_eq!(write.fixture.signer.0.load(Ordering::SeqCst), 2);
}

/// One of the attempts of the broadcast may have been accepted, so the nonce may have been used
/// by this very write: it stays unconfirmed and nothing is signed again.
#[tokio::test]
async fn should_not_send_again_when_an_attempt_may_have_been_accepted() {
    let write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        true,
    )
    .await;
    let result = write.put().await;
    assert!(
        result
            .as_ref()
            .is_err_and(Error::is_state_transition_result_unconfirmed),
        "{result:?}"
    );
    write.assert_sent_once(result, "possibly accepted").await;
}

#[tokio::test]
async fn should_not_send_again_after_another_refusal() {
    let owner = Write::new().await.owner();
    let stranger = Identifier::new([77; 32]);
    for (case, refusal) in [
        (
            "a nonce too far ahead may still be accepted",
            nonce_refusal(owner, USED, MergeIdentityNonceResult::NonceTooFarInFuture),
        ),
        ("another identity's nonce", used_already(stranger, USED)),
        ("another nonce", used_already(owner, NEXT)),
        (
            "a nonce out of bounds",
            BasicError::NonceOutOfBoundsError(NonceOutOfBoundsError::new(USED)).into(),
        ),
        (
            "not about a nonce",
            IdentityNotFoundError::new(owner).into(),
        ),
    ] {
        let write = Write::new().await;
        assert_eq!(write.owner(), owner, "the fixture is seeded");
        refuse(&write.fixture.sdk, &write.first, &refusal, false).await;
        write.assert_sent_once(write.put().await, case).await;
    }
}

/// While Platform's proved state shows the nonce free, the refused write could still execute,
/// beside the one signed in its place.
#[tokio::test]
async fn should_not_send_again_while_the_nonce_is_not_proved_used() {
    let mut write = Write::new().await;
    platform_stores(&mut write.fixture, REMEMBERED).await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;
    let result = write.put().await;
    assert!(is_nonce_refusal(result.as_ref().unwrap_err(), USED));
    write.assert_sent_once(result, "nonce free").await;
}

/// A node that knows the refused bytes says the refusal may be the effect of the write itself.
#[tokio::test]
async fn should_not_send_again_when_a_node_knows_the_refused_write() {
    for (case, seen) in [
        ("pending", Seen::Pending(Pending {})),
        (
            "committed",
            Seen::Committed(Committed {
                height: 7,
                error: None,
            }),
        ),
    ] {
        let write = Write::new().await;
        seen_as(&write.fixture.sdk, &write.first, seen).await;
        refuse(
            &write.fixture.sdk,
            &write.first,
            &used_already(write.owner(), USED),
            false,
        )
        .await;
        write.assert_sent_once(write.put().await, case).await;
    }
}

/// The other client changed the very document this write replaces, or deleted it: Platform
/// would refuse the write on any nonce, for a fee. The refusal of its nonce was free.
#[tokio::test]
async fn should_not_send_again_when_the_document_moved() {
    for (case, revision) in [("changed", Some(2)), ("deleted", None)] {
        let mut write = Write::new().await;
        document_stored_at(&mut write.fixture, revision).await;
        refuse(
            &write.fixture.sdk,
            &write.first,
            &used_already(write.owner(), USED),
            false,
        )
        .await;
        let result = write.put().await;
        assert!(is_nonce_refusal(result.as_ref().unwrap_err(), USED));
        write.assert_sent_once(result, case).await;
    }
}

/// This client has written nothing since it read the nonce, so what used the next one could be a
/// transition it signed before a restart, whose write is asked for a second time now.
#[tokio::test]
async fn should_not_send_again_when_the_nonce_is_the_first_after_a_read() {
    let mut write = Write::new().await;
    // A restart, and a read that hands out nothing.
    write.fixture.sdk = PutFixture::new().await.sdk;
    platform_stores(&mut write.fixture, REMEMBERED).await;
    let read = write
        .fixture
        .sdk
        .get_identity_contract_nonce(write.owner(), write.fixture.contract.id(), false, None)
        .await
        .expect("a nonce");
    assert_eq!(read, REMEMBERED);
    // Everything else would allow a second send.
    document_stored_at(&mut write.fixture, Some(1)).await;
    platform_stores(&mut write.fixture, USED).await;
    seen_as(&write.fixture.sdk, &write.first, Seen::Unknown(Unknown {})).await;
    accept(&write.fixture.sdk, &write.again).await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;

    write
        .assert_sent_once(write.put().await, "first after a read")
        .await;
}

/// Bytes the caller signed are sent as they are, whoever keeps them.
#[tokio::test]
async fn should_never_replace_a_transition_the_caller_signed() {
    let write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;
    let signed = sign(&write.fixture.sdk, &write.fixture).await;
    assert_eq!(signed, write.first);

    let error = signed
        .broadcast(&write.fixture.sdk, PutFixture::settings())
        .await
        .expect_err("the refusal is the caller's to handle");

    assert!(is_nonce_refusal(&error, USED), "{error:?}");
    write
        .assert_sent_once(Err(error), "signed by the caller")
        .await;
}

async fn sign_delete(sdk: &Sdk, fixture: &PutFixture) -> Result<StateTransition, Error> {
    DocumentDeleteTransitionBuilder::from_document(
        Arc::new(fixture.contract.clone()),
        fixture.document_type.name().clone(),
        &fixture.document,
    )
    .sign(sdk, &fixture.key, &fixture.signer, sdk.version())
    .await
}

/// A delete names no revision, so it goes through whatever the other client wrote, as long as
/// the document is there: Platform charges for refusing the delete of one that is gone.
#[tokio::test]
async fn should_send_a_delete_once_more_only_while_the_document_is_there() {
    for (case, stored, sent_again) in [("changed", Some(7), 1), ("deleted", None, 0)] {
        let mut write = Write::new().await;
        document_stored_at(&mut write.fixture, stored).await;
        let fixture = &write.fixture;
        let mut signed = Vec::new();
        for nonce in [USED, NEXT] {
            let other = PutFixture::new().await;
            for _ in 1..nonce {
                next_contract_nonce(&other.sdk, fixture).await;
            }
            signed.push(
                sign_delete(&other.sdk, fixture)
                    .await
                    .expect("the delete is signed"),
            );
        }
        let [first, again] = &signed[..] else {
            unreachable!("two were signed")
        };
        refuse(
            &fixture.sdk,
            first,
            &used_already(write.owner(), USED),
            false,
        )
        .await;
        seen_as(&fixture.sdk, first, Seen::Unknown(Unknown {})).await;
        accept(&fixture.sdk, again).await;

        let result = fixture
            .sdk
            .sign_and_broadcast(PutFixture::settings(), || {
                sign_delete(&fixture.sdk, fixture)
            })
            .await;

        assert_eq!(result.is_ok(), sent_again == 1, "{case}: {result:?}");
        assert_eq!(times_sent(&fixture.sdk, first).await, 1, "{case}");
        assert_eq!(times_sent(&fixture.sdk, again).await, sent_again, "{case}");
    }
}

/// Signs with an ECDSA key, as the split form checks each signature, and counts.
#[derive(Clone, Debug)]
struct RealSignatures(Vec<u8>, Arc<AtomicUsize>);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for RealSignatures {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(signer::sign(data, &self.0)?.to_vec().into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, ProtocolError> {
        panic!("an identity key signs")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// From protocol version 16 a credit transfer is sent in the split form, by an intent the call
/// makes for itself: refused for its nonce, it is made anew, once.
#[tokio::test]
async fn should_send_a_split_credit_transfer_once_more_when_another_client_used_its_nonce() {
    const AMOUNT: u64 = 1_000_000;
    let version = PlatformVersion::latest();
    let recipient = Identifier::new([6; 32]);
    let (key, private_key) =
        IdentityPublicKey::random_masternode_transfer_key(0, Some(7), version).unwrap();
    let mut identity = Identity::create_basic_identity(Identifier::new([5; 32]), version).unwrap();
    identity.add_public_key(key.clone());
    let signatures = Arc::new(AtomicUsize::new(0));
    let signer = RealSignatures(private_key.to_vec(), signatures.clone());
    let (identity, key, signer) = (&identity, &key, &signer);
    let request = |nonce| async move {
        let (unsigned, key) = IdentityCreditTransferTransition::prepare_transfer(
            identity,
            recipient,
            AMOUNT,
            0,
            signer,
            Some(key),
            nonce,
            version,
        )
        .expect("the transfer is prepared");
        let intent = IdentityTransitionIntent::sign(unsigned, key, signer, None, version)
            .await
            .expect("the transfer is signed");
        assert!(intent.first_attempt().witness.is_some(), "the split form");
        (
            intent
                .first_attempt()
                .broadcast_request_for_state_transition()
                .unwrap(),
            intent.first_attempt().id(),
        )
    };
    let ((first, first_id), (again, _)) = (request(USED).await, request(NEXT).await);
    let sdk = sdk_behind_on(identity.id()).await;
    answer(
        &sdk,
        &first,
        Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(refused_with(
                &used_already(identity.id(), USED),
                false,
            ))),
            address: None,
            retries: 0,
        }),
    )
    .await;
    seen_id_as(&sdk, first_id, Seen::Unknown(Unknown {})).await;
    answer(
        &sdk,
        &again,
        Ok(ExecutionResponse {
            inner: BroadcastStateTransitionResponse {},
            retries: 0,
            address: "http://127.0.0.1".parse().unwrap(),
        }),
    )
    .await;

    signatures.store(0, Ordering::SeqCst);
    let error = identity
        .transfer_credits(
            &sdk,
            recipient,
            AMOUNT,
            Some(key),
            signer.clone(),
            PutFixture::settings(),
        )
        .await
        .expect_err("the mock answers no wait");

    assert!(
        error.is_state_transition_result_unconfirmed(),
        "the second one was sent: {error:?}"
    );
    assert_eq!(broadcast_count(&sdk, &first).await, 1);
    assert_eq!(broadcast_count(&sdk, &again).await, 1);
    assert_eq!(signatures.load(Ordering::SeqCst), 2);
}

/// A block older than the one that shows the nonce used may not show what the other client wrote.
#[tokio::test]
async fn should_not_trust_a_document_read_from_before_the_nonce_was_used() {
    let mut write = Write::new().await;
    write.fixture.sdk.mock().set_response_height(100);
    for (nonce_taken_at, expected) in [(99, true), (100, true), (101, false)] {
        let unmoved = write
            .fixture
            .sdk
            .document_is_where_it_was(&write.first, nonce_taken_at, PutFixture::settings())
            .await
            .expect("the document is read");
        assert_eq!(unmoved, expected, "{nonce_taken_at}");
    }
}

/// Another client may have moderated the document the same way, and Platform charges for
/// refusing a moderation that changes nothing. Whether it still does is not read.
#[tokio::test]
async fn should_not_send_the_moderation_of_a_document_again() {
    let sdk = PutFixture::new().await.sdk;
    let of = |action| {
        StateTransition::ContractUserModeration(
            ContractUserModerationTransitionV0 {
                action,
                ..Default::default()
            }
            .into(),
        )
    };
    let delete = of(ContractUserModerationAction::DeleteDocument {
        document_type_name: "note".to_string(),
        document_id: Identifier::new([1; 32]),
        reason: Default::default(),
    });
    let unban = of(ContractUserModerationAction::Unban {
        identity_id: Identifier::new([1; 32]),
    });
    for (moderation, expected) in [(delete, false), (unban, true)] {
        let allowed = sdk
            .document_is_where_it_was(&moderation, 1, None)
            .await
            .expect("nothing is read");
        assert_eq!(allowed, expected, "{moderation:?}");
    }
}

/// Signs once, and refuses the second time, as a user who dismisses a second prompt.
#[derive(Debug, Default)]
struct SignsOnce(CountingSigner);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SignsOnce {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if self.0 .0.load(Ordering::SeqCst) > 0 {
            return Err(ProtocolError::Generic("dismissed".to_string()));
        }
        self.0.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[tokio::test]
async fn should_return_the_refusal_when_the_second_signing_fails() {
    let write = Write::new().await;
    refuse(
        &write.fixture.sdk,
        &write.first,
        &used_already(write.owner(), USED),
        false,
    )
    .await;

    let error = put(&write.fixture, &SignsOnce::default())
        .await
        .expect_err("nothing was written");

    assert!(is_nonce_refusal(&error, USED), "{error:?}");
    assert_eq!(times_sent(&write.fixture.sdk, &write.again).await, 0);
}

/// Counts the signatures of a signer that is given away.
#[derive(Debug)]
struct SharedCount(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SharedCount {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![7; 65].into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, ProtocolError> {
        panic!("an identity key signs")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// An SDK that handed out the first nonce of `identity_id`, on a network where another client
/// used the second.
async fn sdk_behind_on(identity_id: Identifier) -> Sdk {
    let mut sdk = PutFixture::new().await.sdk;
    sdk.mock()
        .expect_fetch(identity_id, Some(IdentityNonceFetcher(0)))
        .await
        .unwrap();
    assert_eq!(
        sdk.get_identity_nonce(identity_id, true, None)
            .await
            .unwrap(),
        REMEMBERED
    );
    let mut mock = sdk.mock();
    mock.remove_fetch_expectation::<IdentityNonceFetcher, _>(identity_id)
        .await;
    mock.expect_fetch(identity_id, Some(IdentityNonceFetcher(USED)))
        .await
        .unwrap();
    drop(mock);
    sdk
}

/// A payment out of an identity's credits, which takes the identity's own nonce: paid once.
#[tokio::test]
async fn should_send_a_withdrawal_once_more_when_another_client_used_its_nonce() {
    use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
        IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
    };
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use dpp::withdrawal::Pooling;

    const AMOUNT: u64 = 1_000_000_000;
    let version = PlatformVersion::latest();
    let key = IdentityPublicKey::random_masternode_transfer_key(0, Some(7), version)
        .unwrap()
        .0;
    let mut identity = Identity::create_basic_identity(Identifier::new([5; 32]), version).unwrap();
    identity.add_public_key(key.clone());
    let key = &key;
    let withdrawal = |nonce| {
        IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            None,
            AMOUNT,
            Pooling::Never,
            1,
            0,
            CountingSigner::default(),
            Some(key),
            PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
            nonce,
            version,
            None,
        )
    };
    let (first, again) = (
        withdrawal(USED).await.unwrap(),
        withdrawal(NEXT).await.unwrap(),
    );
    let mut sdk = sdk_behind_on(identity.id()).await;
    refuse(&sdk, &first, &used_already(identity.id(), USED), false).await;
    seen_as(&sdk, &first, Seen::Unknown(Unknown {})).await;
    verify_receipts_of_test_quorum(&sdk);
    expect_executed(
        &mut sdk,
        &again,
        StateTransitionProofOutcome::affected_state(
            StateTransitionProofResult::VerifiedPartialIdentity(dpp::identity::PartialIdentity {
                id: identity.id(),
                loaded_public_keys: Default::default(),
                balance: Some(11),
                revision: None,
                not_found_public_keys: Default::default(),
            }),
        ),
        None,
    )
    .await;

    let signatures = Arc::new(AtomicUsize::new(0));
    let balance = identity
        .withdraw(
            &sdk,
            None,
            AMOUNT,
            Some(1),
            Some(key),
            SharedCount(signatures.clone()),
            PutFixture::settings(),
        )
        .await
        .expect("the withdrawal goes through");

    assert_eq!(balance, 11);
    assert_eq!(times_sent(&sdk, &first).await, 1);
    assert_eq!(times_sent(&sdk, &again).await, 1);
    assert_eq!(signatures.load(Ordering::SeqCst), 2);
}

/// A masternode's vote takes the nonce of its voter identity.
#[tokio::test]
async fn should_send_a_vote_once_more_when_another_client_used_its_nonce() {
    use dpp::identifier::MasternodeIdentifiers;
    use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::state_transition::masternode_vote_transition::methods::MasternodeVoteTransitionMethodsV0;
    use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;

    let fixture = PutFixture::new().await;
    let version = PlatformVersion::latest();
    let voting_key: IdentityPublicKey = IdentityPublicKeyV0 {
        purpose: Purpose::VOTING,
        security_level: SecurityLevel::MEDIUM,
        key_type: KeyType::ECDSA_HASH160,
        data: vec![3; 20].into(),
        ..Default::default()
    }
    .into();
    let pro_tx_hash = Identifier::new([4; 32]);
    let voter = Identifier::create_voter_identifier(
        pro_tx_hash.as_bytes(),
        &voting_key.public_key_hash().unwrap(),
    );
    let vote = Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
        vote_poll_id: Identifier::new([6; 32]),
        vote_choice: YesNoAbstainVoteChoice::Yes,
    }));
    let (vote, voting_key) = (&vote, &voting_key);
    let signed = |nonce| {
        MasternodeVoteTransition::try_from_vote_with_signer(
            vote.clone(),
            &fixture.signer,
            pro_tx_hash,
            voting_key,
            nonce,
            version,
            None,
        )
    };
    let (first, again) = (signed(USED).await.unwrap(), signed(NEXT).await.unwrap());
    let sdk = sdk_behind_on(voter).await;
    refuse(&sdk, &first, &used_already(voter, USED), false).await;
    seen_as(&sdk, &first, Seen::Unknown(Unknown {})).await;
    accept(&sdk, &again).await;

    vote.put_to_platform(
        pro_tx_hash,
        voting_key,
        &sdk,
        &fixture.signer,
        PutFixture::settings(),
    )
    .await
    .expect("the vote goes through");

    assert_eq!(times_sent(&sdk, &first).await, 1);
    assert_eq!(times_sent(&sdk, &again).await, 1);
}
