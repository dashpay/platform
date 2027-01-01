//! Reads whose answer is verified with a data contract the context provider does not hold,
//! against the recorded, signed answers of the contest reads.

use super::{Sdk, SdkBuilder, SdkInstance};
use crate::error::StaleNodeError;
use crate::platform::transition::broadcast::{
    default_wait_request, BroadcastStateTransition, StateBeforeBlockVerification,
};
use crate::platform::{ContextProvider, DataContract, FetchMany, Identifier};
use crate::Error;
use dapi_grpc::mock::Mockable;
use dapi_grpc::platform::v0::get_contested_resource_identity_votes_response::{
    get_contested_resource_identity_votes_response_v0::Result as IdentityVotesResult,
    Version as IdentityVotesVersion,
};
use dapi_grpc::platform::v0::get_contested_resource_vote_state_response::{
    get_contested_resource_vote_state_response_v0::Result as VoteStateResult,
    Version as VoteStateVersion,
};
use dapi_grpc::platform::v0::{
    GetContestedResourceIdentityVotesRequest, GetContestedResourceIdentityVotesResponse,
    GetContestedResourceVoteStateRequest, GetContestedResourceVoteStateResponse,
    GetContestedResourceVotersForIdentityRequest, GetContestedResourcesRequest,
    GetDataContractRequest, WaitForStateTransitionResultResponse,
};
use dapi_grpc::Message;
use dash_context_provider::{ContextProviderError, MockContextProvider};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::CoreBlockHeight;
use dpp::serialization::{
    PlatformDeserializableUntrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
};
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::voting::contender_structs::ContenderWithSerializedDocument;
use drive_proof_verifier::types::{ContestedResource, ResourceVoteWithCount, Voter};
use rs_dapi_client::transport::TransportRequest;
use rs_dapi_client::{Address, DumpData, ExecutionError, ExecutionResponse, RequestSettings};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const VOTE_STATE: &str = "contested_resource_vote_states_ok";
const IDENTITY_VOTES: &str = "contested_resource_identity_votes_ok";
const VOTERS: &str = "contested_resource_voters_for_existing_contestant";
const RESOURCES: &str = "test_contested_resources_ok";

/// The DPNS contract, which every recorded contest is on.
const CONTRACT: Identifier = dpp::system_data_contracts::dpns_contract::ID;

fn vectors(namespace: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/vectors")
        .join(namespace)
}

/// The recorded request of type `R` in `namespace` whose file name contains `key`, with its
/// answer.
fn recorded<R>(namespace: &str, key: &str) -> (R, R::Response)
where
    R: TransportRequest + Mockable,
    R::Response: Mockable,
{
    let request_type = std::any::type_name::<R>().rsplit("::").next().unwrap();
    let prefix = format!("msg_{request_type}_{key}");
    let file = vectors(namespace)
        .read_dir()
        .expect("the vector directory")
        .map(|entry| entry.expect("a directory entry").path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
        })
        .unwrap_or_else(|| panic!("no {prefix} in {namespace}"));
    let (request, response) = DumpData::<R>::load(file).expect("load").deserialize();
    (request, response.expect("a recorded answer").inner)
}

/// Serves the recorded quorum keys, and holds no data contract until it is given one. One that
/// does not `keep` contracts ignores what it is given, as the trait's default does.
#[derive(Clone)]
struct StartsWithoutContracts {
    keys: Arc<MockContextProvider>,
    /// The key of every quorum, in place of the recorded ones.
    only_key: Option<[u8; 48]>,
    held: Arc<Mutex<Option<Arc<DataContract>>>>,
    keep: bool,
}

impl StartsWithoutContracts {
    fn new(namespace: &str, keep: bool) -> Self {
        let mut keys = MockContextProvider::new();
        keys.quorum_keys_dir(Some(vectors(namespace)));
        Self {
            keys: Arc::new(keys),
            only_key: None,
            held: Arc::default(),
            keep,
        }
    }

    fn holds_contract(&self) -> bool {
        self.held.lock().unwrap().is_some()
    }
}

impl ContextProvider for StartsWithoutContracts {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        let held = self.held.lock().unwrap().clone();
        Ok(held.filter(|contract| contract.id() == *id))
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        if self.keep {
            *self.held.lock().unwrap() = Some(contract);
        }
    }

    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        match self.only_key {
            Some(key) => Ok(key),
            None => self
                .keys
                .get_quorum_public_key(quorum_type, quorum_hash, height),
        }
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

/// The node at `index`. The mock DAPI client gives every answer as sent by the first.
fn node(index: u16) -> Address {
    format!("http://127.0.0.1:{}", 9000 + index)
        .parse()
        .expect("a node address")
}

/// An SDK of three nodes, the first of which sends the answers set up with [`answer`].
fn sdk_with(provider: StartsWithoutContracts) -> Sdk {
    with_three_nodes(SdkBuilder::new_mock(), provider)
}

fn with_three_nodes(builder: SdkBuilder, provider: StartsWithoutContracts) -> Sdk {
    let mut sdk = builder.build().expect("a mock SDK");
    sdk.set_context_provider(provider).expect("the provider");
    let SdkInstance::Mock { address_list, .. } = &mut sdk.inner else {
        panic!("mock SDK")
    };
    for index in 0..3 {
        address_list.add(node(index));
    }
    sdk
}

async fn answer<R>(sdk: &Sdk, request: &R, response: R::Response)
where
    R: TransportRequest + Mockable,
    R::Response: Mockable,
{
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            request,
            &Ok(ExecutionResponse {
                inner: response,
                retries: 0,
                address: node(0),
            }),
        )
        .expect("set up the answer");
}

async fn times_sent<R: Mockable>(sdk: &Sdk, request: &R) -> usize {
    sdk.mock_dapi().lock().await.request_count(request)
}

/// How many nodes are banned.
fn banned_nodes(sdk: &Sdk) -> usize {
    sdk.address_list()
        .ban_info()
        .iter()
        .filter(|node| node.ban_count > 0)
        .count()
}

fn two_retries() -> Option<RequestSettings> {
    Some(RequestSettings {
        retries: Some(2),
        ban_failed_address: Some(true),
        ..Default::default()
    })
}

fn assert_not_held<T: std::fmt::Debug>(result: Result<T, Error>) {
    assert!(
        matches!(
            &result,
            Err(Error::ContextProviderError(
                ContextProviderError::DataContractsNotHeld { contract_ids }
            )) if *contract_ids == [CONTRACT]
        ),
        "{result:?}"
    );
}

/// Each contest read works on a client that has not loaded the contract: the SDK fetches the
/// contract once, reads the answer it has, and takes no node out of use. The next read has the
/// contract.
#[tokio::test]
async fn should_fetch_the_contract_a_contest_read_needs_and_ban_no_node() {
    macro_rules! check {
        ($item:ty, $request:ty, $namespace:expr, $key:expr) => {{
            let (request, response) = recorded::<$request>($namespace, $key);
            let (contract_request, contract) = recorded::<GetDataContractRequest>($namespace, "");
            let provider = StartsWithoutContracts::new($namespace, true);
            let sdk = sdk_with(provider.clone());
            answer(&sdk, &request, response).await;
            answer(&sdk, &contract_request, contract).await;

            <$item>::fetch_many(&sdk, request.clone())
                .await
                .unwrap_or_else(|error| panic!("{}: {error:?}", $namespace));
            assert!(provider.holds_contract(), "{}", $namespace);
            assert_eq!(times_sent(&sdk, &contract_request).await, 1);
            assert_eq!(times_sent(&sdk, &request).await, 1, "{}", $namespace);

            <$item>::fetch_many(&sdk, request.clone())
                .await
                .expect("the contract is held now");
            assert_eq!(times_sent(&sdk, &contract_request).await, 1);
            assert_eq!(times_sent(&sdk, &request).await, 2, "{}", $namespace);
            assert_eq!(banned_nodes(&sdk), 0, "{}", $namespace);
        }};
    }
    check!(
        ContenderWithSerializedDocument,
        GetContestedResourceVoteStateRequest,
        VOTE_STATE,
        ""
    );
    check!(
        ContestedResource,
        GetContestedResourcesRequest,
        RESOURCES,
        ""
    );
    check!(
        Voter,
        GetContestedResourceVotersForIdentityRequest,
        VOTERS,
        "1a81"
    );
    // The contracts of these votes are named by the answer, not by the request.
    check!(
        ResourceVoteWithCount,
        GetContestedResourceIdentityVotesRequest,
        IDENTITY_VOTES,
        "a2b9"
    );
}

/// A provider that keeps no contracts cannot be helped by another node: the read fails with
/// the contract's id, after one fetch of it, and no node is taken out of use.
#[tokio::test]
async fn should_name_the_contract_and_ban_no_node_when_the_provider_keeps_none() {
    let (contract_request, contract) = recorded::<GetDataContractRequest>(VOTE_STATE, "");
    let sdk = sdk_with(StartsWithoutContracts::new(VOTE_STATE, false));
    let (request, response) = recorded::<GetContestedResourceVoteStateRequest>(VOTE_STATE, "");
    answer(&sdk, &request, response).await;
    answer(&sdk, &contract_request, contract).await;

    let result = ContenderWithSerializedDocument::fetch_many_with_metadata_and_proof(
        &sdk,
        request.clone(),
        two_retries(),
    )
    .await;

    assert_not_held(result);
    assert_eq!(times_sent(&sdk, &contract_request).await, 1);
    assert_eq!(
        times_sent(&sdk, &request).await,
        1,
        "neither this node nor another is asked again"
    );
    assert_eq!(banned_nodes(&sdk), 0);
}

/// A contract that cannot be fetched fails the read with the reason of that fetch, and the
/// node that answered the read stays in use. The fetch runs under the read's settings.
#[tokio::test]
async fn should_not_blame_the_node_of_the_read_for_a_contract_that_cannot_be_fetched() {
    let (contract_request, _) = recorded::<GetDataContractRequest>(VOTE_STATE, "");
    let sdk = sdk_with(StartsWithoutContracts::new(VOTE_STATE, true));
    let (request, response) = recorded::<GetContestedResourceVoteStateRequest>(VOTE_STATE, "");
    answer(&sdk, &request, response).await;

    let error = ContenderWithSerializedDocument::fetch_many_with_metadata_and_proof(
        &sdk,
        request.clone(),
        two_retries(),
    )
    .await
    .expect_err("no answer is set up for the contract");

    assert!(matches!(error, Error::DapiClientError(_)), "{error:?}");
    assert_eq!(times_sent(&sdk, &request).await, 1);
    assert_eq!(banned_nodes(&sdk), 0);
    let settings = sdk
        .mock_dapi()
        .lock()
        .await
        .last_request_settings(&contract_request)
        .expect("the contract was asked for");
    assert_eq!(settings.retries, Some(2));
}

/// A contract the network proves absent, although a node answered a read of it, is a missing
/// dependency. An honest node refuses such a read itself, as an invalid request.
#[tokio::test]
async fn should_report_a_contract_the_network_proves_absent_as_missing() {
    let mut sdk = sdk_with(StartsWithoutContracts::new(VOTE_STATE, true));
    sdk.mock()
        .expect_fetch::<DataContract, _>(CONTRACT, None)
        .await
        .expect("the contract is absent");
    let (request, response) = recorded::<GetContestedResourceVoteStateRequest>(VOTE_STATE, "");
    answer(&sdk, &request, response).await;

    let error = ContenderWithSerializedDocument::fetch_many(&sdk, request)
        .await
        .expect_err("the contract does not exist");

    assert!(
        matches!(&error, Error::MissingDependency(what, id)
            if what == "data contract" && *id == format!("{CONTRACT}")),
        "{error:?}"
    );
    assert_eq!(banned_nodes(&sdk), 0);
}

/// The result of a transition is read with its contract too. From protocol version 16 the
/// answer to a wait holds the state before the transition's block, which only a node that
/// watched for the transition can give. So the client reads the answer it has once it fetched
/// the contract, and does not wait again; the node that proved the result stays in use.
#[tokio::test]
async fn should_read_the_answer_of_a_wait_once_its_contract_is_fetched() {
    let vectors: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../wasm-sdk/tests/fixtures/state-transition-waits/signed-responses.json"),
        )
        .expect("read the recorded waits"),
    )
    .expect("the recorded waits");
    let bytes = |value: &serde_json::Value| -> Vec<u8> {
        serde_json::from_value(value.clone()).expect("an array of bytes")
    };
    let version = PlatformVersion::get(16).expect("protocol version 16");
    let pair = &vectors["pair"];
    let transition =
        StateTransition::deserialize_from_bytes_untrusted(&bytes(&pair["transition_bytes"]))
            .expect("the transition");
    let response =
        WaitForStateTransitionResultResponse::decode(bytes(&pair["response_bytes"]).as_slice())
            .expect("the answer");
    let contract = DataContract::versioned_deserialize_trusted(
        &bytes(&vectors["contract_bytes"]),
        false,
        version,
    )
    .expect("the contract");

    let mut provider = StartsWithoutContracts::new(VOTE_STATE, true);
    provider.only_key = Some(
        bytes(&vectors["quorum_public_key"])
            .try_into()
            .expect("a quorum key"),
    );
    let mut sdk = with_three_nodes(
        SdkBuilder::new_mock()
            .with_version(version)
            .with_time_tolerance(None),
        provider.clone(),
    );
    sdk.mock()
        .expect_fetch::<DataContract, _>(contract.id(), Some(contract))
        .await
        .expect("the network has the contract");
    let wait = default_wait_request(transition.transaction_id().expect("its id"), version);
    answer(&sdk, &wait, response).await;

    let waited = transition
        .wait_for_outcome(&sdk, StateTransitionProofGuarantee::ExecutionProved, None)
        .await
        .expect("the result is read once the contract is held");

    assert!(waited.receipt.is_some());
    assert!(
        matches!(
            waited.state_before_block,
            StateBeforeBlockVerification::Verified(_)
        ),
        "the state before the block is kept"
    );
    assert!(provider.holds_contract());
    assert_eq!(times_sent(&sdk, &wait).await, 1);
    assert_eq!(banned_nodes(&sdk), 0);
}

fn with_bad_vote_state_signature(
    mut response: GetContestedResourceVoteStateResponse,
) -> GetContestedResourceVoteStateResponse {
    let Some(VoteStateVersion::V0(v0)) = response.version.as_mut() else {
        panic!("a version 0 answer")
    };
    let Some(VoteStateResult::Proof(proof)) = v0.result.as_mut() else {
        panic!("a proved answer")
    };
    proof.block_id_hash[0] ^= 1;
    response
}

fn with_bad_identity_votes_signature(
    mut response: GetContestedResourceIdentityVotesResponse,
) -> GetContestedResourceIdentityVotesResponse {
    let Some(IdentityVotesVersion::V0(v0)) = response.version.as_mut() else {
        panic!("a version 0 answer")
    };
    let Some(IdentityVotesResult::Proof(proof)) = v0.result.as_mut() else {
        panic!("a proved answer")
    };
    proof.block_id_hash[0] ^= 1;
    response
}

/// An answer whose signature is wrong still bans its node, also when the client did not hold
/// the contract at first: once the contract is held, the answer is judged, not one that
/// another node would give to the same request.
#[tokio::test]
async fn should_ban_the_node_of_a_wrong_answer_although_the_contract_was_not_held() {
    let (contract_request, contract) = recorded::<GetDataContractRequest>(VOTE_STATE, "");
    let sdk = sdk_with(StartsWithoutContracts::new(VOTE_STATE, true));
    let (request, response) = recorded::<GetContestedResourceVoteStateRequest>(VOTE_STATE, "");
    answer(&sdk, &request, with_bad_vote_state_signature(response)).await;
    answer(&sdk, &contract_request, contract).await;

    let error = ContenderWithSerializedDocument::fetch_many_with_metadata_and_proof(
        &sdk,
        request.clone(),
        Some(RequestSettings {
            retries: Some(0),
            ..Default::default()
        }),
    )
    .await
    .expect_err("the signature is wrong");

    assert!(matches!(error, Error::Proof(_)), "{error:?}");
    assert_eq!(times_sent(&sdk, &request).await, 1);
    assert_eq!(banned_nodes(&sdk), 1);
}

/// Nothing is fetched for an answer the network has left behind: it is refused as stale, and
/// its node banned, before its contracts are asked for.
#[tokio::test]
async fn should_fetch_no_contract_for_a_stale_answer() {
    let (contract_request, contract) = recorded::<GetDataContractRequest>(IDENTITY_VOTES, "");
    let sdk = with_three_nodes(
        SdkBuilder::new_mock()
            .with_height_tolerance(Some(1))
            .with_trusted_initial_height(1_000_000),
        StartsWithoutContracts::new(IDENTITY_VOTES, true),
    );
    let (request, response) =
        recorded::<GetContestedResourceIdentityVotesRequest>(IDENTITY_VOTES, "a2b9");
    answer(&sdk, &request, response).await;
    answer(&sdk, &contract_request, contract).await;

    let error = ResourceVoteWithCount::fetch_many(&sdk, request)
        .await
        .expect_err("the answer is stale");

    assert!(matches!(error, Error::StaleNode(_)), "{error:?}");
    assert_eq!(banned_nodes(&sdk), 1);
    assert_eq!(times_sent(&sdk, &contract_request).await, 0);
}

/// The answer to an identity's votes names their contracts itself. One whose signature is
/// wrong proves no such contract: its node is banned, and no contract is fetched on its word.
#[tokio::test]
async fn should_ban_a_node_that_names_a_contract_in_an_answer_no_quorum_signed() {
    let (contract_request, contract) = recorded::<GetDataContractRequest>(IDENTITY_VOTES, "");
    let sdk = sdk_with(StartsWithoutContracts::new(IDENTITY_VOTES, true));
    let (request, response) =
        recorded::<GetContestedResourceIdentityVotesRequest>(IDENTITY_VOTES, "a2b9");
    answer(&sdk, &request, with_bad_identity_votes_signature(response)).await;
    answer(&sdk, &contract_request, contract).await;

    let error = ResourceVoteWithCount::fetch_many(&sdk, request)
        .await
        .expect_err("the signature is wrong");

    assert!(matches!(error, Error::Proof(_)), "{error:?}");
    assert_eq!(banned_nodes(&sdk), 1);
    assert_eq!(times_sent(&sdk, &contract_request).await, 0);
}

/// The outcome of one attempt of a request: the node asked, and what its answer came to.
type Attempt = (u16, Result<(), Error>);

/// Run `attempts` in order as one request with `retries` retries, on an SDK whose network has
/// the contract. Returns the SDK, the result, and how many attempts ran.
async fn run_attempts(
    retries: usize,
    before_attempt: impl Fn(&Sdk, usize),
    attempts: Vec<Attempt>,
) -> (Sdk, Result<(), Error>, usize) {
    let (contract_request, contract) = recorded::<GetDataContractRequest>(VOTE_STATE, "");
    let sdk = sdk_with(StartsWithoutContracts::new(VOTE_STATE, true));
    answer(&sdk, &contract_request, contract).await;
    let expected = attempts.len();
    let attempts = Mutex::new(attempts.into_iter());
    let result = sdk
        .retry_with_data_contracts_held(
            None,
            RequestSettings {
                retries: Some(retries),
                ban_failed_address: Some(true),
                ..Default::default()
            },
            |_| {
                let mut attempts = attempts.lock().unwrap();
                before_attempt(&sdk, expected - attempts.len());
                let (from, outcome) = attempts.next().expect("no more attempts are allowed");
                async move {
                    match outcome {
                        Ok(inner) => Ok(ExecutionResponse {
                            inner,
                            retries: 0,
                            address: node(from),
                        }),
                        Err(inner) => Err(ExecutionError {
                            possibly_accepted: false,
                            inner,
                            retries: 0,
                            address: Some(node(from)),
                        }),
                    }
                }
            },
        )
        .await;
    let ran = expected - attempts.lock().unwrap().len();
    (sdk, result, ran)
}

fn not_held() -> Error {
    ContextProviderError::DataContractsNotHeld {
        contract_ids: vec![CONTRACT],
    }
    .into()
}

fn bad_proof() -> Error {
    Error::Proof(drive_proof_verifier::Error::InvalidSignature {
        error: "not the quorum's".to_string(),
    })
}

/// A request goes on with the retries it had left when a contract was fetched for it: the
/// answer kept is no new request, and the requests before it stay counted.
#[tokio::test]
async fn should_send_no_more_requests_than_allowed_after_a_contract_is_fetched() {
    // Two requests, whose second answer waits for the contract and then fails. The contract
    // comes from node 0, which would lift a ban of it.
    let attempts = || {
        vec![
            (1, Err(bad_proof())),
            (2, Err(not_held())),
            (2, Err(bad_proof())),
            (0, Ok(())),
        ]
    };
    let (sdk, result, ran) = run_attempts(1, |_, _| {}, attempts()).await;
    assert!(matches!(result, Err(Error::Proof(_))), "{result:?}");
    assert_eq!(ran, 3, "one retry was allowed, and was used before");
    assert_eq!(banned_nodes(&sdk), 2);

    let (sdk, result, ran) = run_attempts(2, |_, _| {}, attempts()).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(ran, 4);
    assert_eq!(banned_nodes(&sdk), 2);
}

/// What the earlier attempts of a request came to still decides how it ends after a contract
/// was fetched for it: a request whose every answer is below the SDK's protocol version may be
/// a mistake of the SDK's setup, and one that also failed otherwise is not.
#[tokio::test]
async fn should_end_a_request_by_all_its_attempts_after_a_contract_is_fetched() {
    let older_version = || {
        Error::StaleNode(StaleNodeError::ProtocolVersion {
            expected_protocol_version: 16,
            received_protocol_version: 15,
        })
    };
    let attempts = |first| {
        vec![
            (1, Err(first)),
            (2, Err(not_held())),
            (2, Err(older_version())),
        ]
    };
    let (_, result, ran) = run_attempts(1, |_, _| {}, attempts(bad_proof())).await;
    assert!(
        matches!(
            result,
            Err(Error::StaleNode(StaleNodeError::ProtocolVersion { .. }))
        ),
        "{result:?}"
    );
    assert_eq!(ran, 3);

    let (_, result, ran) = run_attempts(1, |_, _| {}, attempts(older_version())).await;
    assert!(matches!(result, Err(Error::Config(_))), "{result:?}");
    assert_eq!(ran, 3);
}

/// An answer that verifies once its contract is held was sent before the contract was fetched,
/// so it does not lift a ban its node got meanwhile.
#[tokio::test]
async fn should_keep_a_ban_a_node_got_while_its_answer_waited_for_a_contract() {
    let ban_before_the_second = |sdk: &Sdk, attempt: usize| {
        if attempt == 1 {
            sdk.address_list().ban(&node(1));
        }
    };
    let (sdk, result, ran) = run_attempts(
        2,
        ban_before_the_second,
        vec![(1, Err(not_held())), (1, Ok(()))],
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(ran, 2);
    assert_eq!(banned_nodes(&sdk), 1);
}
