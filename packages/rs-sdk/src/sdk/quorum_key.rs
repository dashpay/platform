//! Verifying a proof signed by a quorum the context provider has not cached.

use super::{verifier_version, MetadataArrival, ProofResponseMetadata, Sdk};
use crate::Error;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dash_context_provider::{is_platform_quorum_type, ContextProvider, ContextProviderError};
use dpp::dashcore::Network;
use drive_proof_verifier::{
    verify_state_transition_result_around_verified_inclusion, FromProof,
    StateTransitionResultAroundBlock, VerifiedTransactionReceipt,
};

/// The method name a wait's answer is accepted under.
const WAIT_METHOD: &str = "wait_for_state_transition_result";

/// How verifying a response, with quorum keys fetched as needed, ended without a result.
pub(crate) enum KeyFetchFailure {
    /// The verifier refused the response for a reason of its own. The caller says what
    /// that means for the node that sent it.
    Refused(Box<drive_proof_verifier::Error>),
    /// Getting a quorum key decided the outcome. The error is final.
    Decided(Box<Error>),
}

/// Only a missing Platform key can be explained by a historical block.
/// A different quorum type is the responder's fault at any height.
pub(crate) fn lacks_platform_quorum_key(network: Network, error: &Error) -> bool {
    matches!(error, Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { quorum_type, .. })
        if is_platform_quorum_type(network, *quorum_type))
}

/// Run `verify` against `provider`, fetching the key of a quorum the provider has not
/// cached.
///
/// Proof verification is synchronous, so a provider that caches quorum keys cannot fetch
/// a missing one while it runs. When `verify` fails only because the provider has no key
/// for a quorum the response names, the provider is asked to fetch it
/// ([`ContextProvider::fetch_quorum_public_key`]) and `verify` runs again on the same
/// response, signatures included. No request is sent again.
///
/// A response can name several quorums, as a page of blocks does when the validator set
/// rotated within it, and the same quorum at several Core heights. A provider may hold a
/// fetched key only for the Core heights near the one it was fetched for, so a quorum is
/// fetched once at most for each Core height it is named at. `max_fetches` bounds how many
/// fetches there are: a response that needs more is refused with the verifier's error.
///
/// What the provider's source said decides the result:
/// * the key: the result of the next verification;
/// * the quorum is absent: the original proof error. Current reads and waits,
///   even for an old receipt, ban a node while it alone names the quorum.
///   A second node naming the same type and hash lifts the ban
///   ([`crate::sync::ban_unless_quorum_is_shared`]). An impossible Core height
///   or a type that signs no Platform blocks always incurs a ban. Block queries
///   and subscriptions can need older keys, so a missing key for this network's
///   Platform type never incurs a health ban there.
/// * no answer: [`ContextProviderError::QuorumSourceUnavailable`]. It is not retryable,
///   so the node is not banned for the source's failure; [`crate::sync::retry`] only
///   steps over it briefly to ask another one;
/// * nothing, because the provider cannot fetch: the original error.
pub(crate) async fn verify_fetching_quorum_keys<T>(
    provider: &dyn ContextProvider,
    max_fetches: usize,
    verify: impl Fn() -> Result<T, drive_proof_verifier::Error>,
) -> Result<T, KeyFetchFailure> {
    // The quorum type, quorum hash and Core height of each fetch that returned a key
    let mut fetched: Vec<(u32, [u8; 32], u32)> = Vec::new();
    loop {
        let missing = match verify() {
            Ok(verified) => return Ok(verified),
            Err(error) => error,
        };
        let unavailable = |quorum_type: u32,
                           quorum_hash: [u8; 32],
                           core_chain_locked_height: u32,
                           reason: String| {
            tracing::warn!(
                quorum_type,
                quorum_hash = %hex::encode(quorum_hash),
                core_chain_locked_height,
                %reason,
                "could not get the key of the quorum a proof names"
            );
            KeyFetchFailure::Decided(Box::new(
                ContextProviderError::QuorumSourceUnavailable(reason).into(),
            ))
        };
        let (quorum_type, quorum_hash, core_chain_locked_height) = match &missing {
            drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
                error,
            } => {
                // The provider broke its contract, for example by not caching the key it
                // returned. The node is not to blame for that. A miss at another Core
                // height is no such breach: the fetched key may not be served there.
                if fetched.contains(&(*quorum_type, *quorum_hash, *core_chain_locked_height)) {
                    return Err(unavailable(
                        *quorum_type,
                        *quorum_hash,
                        *core_chain_locked_height,
                        format!(
                            "the provider fetched the key but its lookup still misses it: {error}"
                        ),
                    ));
                }
                (*quorum_type, *quorum_hash, *core_chain_locked_height)
            }
            drive_proof_verifier::Error::InvalidPublicKey { .. } => {
                return Err(match fetched.last() {
                    Some((quorum_type, quorum_hash, core_chain_locked_height)) => unavailable(
                        *quorum_type,
                        *quorum_hash,
                        *core_chain_locked_height,
                        format!("the provider supplied an unusable quorum key: {missing}"),
                    ),
                    None => KeyFetchFailure::Refused(Box::new(missing)),
                });
            }
            _ => return Err(KeyFetchFailure::Refused(Box::new(missing))),
        };
        if fetched.len() >= max_fetches {
            return Err(KeyFetchFailure::Decided(Box::new(missing.into())));
        }
        let Some(fetch) =
            provider.fetch_quorum_public_key(quorum_type, quorum_hash, core_chain_locked_height)
        else {
            return Err(KeyFetchFailure::Decided(Box::new(missing.into())));
        };

        match fetch.await {
            Ok(Some(_)) => fetched.push((quorum_type, quorum_hash, core_chain_locked_height)),
            Ok(None) => {
                tracing::warn!(
                    quorum_type,
                    quorum_hash = %hex::encode(quorum_hash),
                    core_chain_locked_height,
                    "proof names a quorum the provider's quorum source does not know"
                );
                // A fresh answer from the provider's source supersedes the
                // initial lookup's failure: the node named a quorum that
                // source does not know.
                return Err(KeyFetchFailure::Decided(Box::new(Error::Proof(missing))));
            }
            Err(ContextProviderError::QuorumSourceUnavailable(reason)) => {
                return Err(unavailable(
                    quorum_type,
                    quorum_hash,
                    core_chain_locked_height,
                    reason,
                ));
            }
            Err(error) => {
                return Err(unavailable(
                    quorum_type,
                    quorum_hash,
                    core_chain_locked_height,
                    error.to_string(),
                ));
            }
        }
    }
}

impl Sdk {
    /// Verify `response` against `provider`, fetching the key of a quorum the
    /// provider has not cached ([`verify_fetching_quorum_keys`]).
    ///
    /// A verified response's metadata is then accepted
    /// ([`Sdk::accept_verified_metadata`]). `arrival` holds the SDK's anchors when the
    /// response arrived. One that waited for a fetch is
    /// judged as fresh as it was when it arrived: neither time spent fetching
    /// nor responses other requests accepted while it waited make it stale.
    pub(crate) async fn verify_fetching_quorum_key<R, O: FromProof<R>>(
        &self,
        request: O::Request,
        response: O::Response,
        provider: &dyn ContextProvider,
        method_name: &'static str,
        arrival: MetadataArrival,
    ) -> Result<(Option<O>, ResponseMetadata, Proof), Error>
    where
        O::Request: Clone,
        O::Response: Clone + ProofResponseMetadata,
    {
        // Every verification uses the same protocol version. The request and
        // response are copied on every call so a second verification can
        // follow a fetch; the copy is small next to proof verification itself.
        let metadata = response.response_metadata()?.clone();
        let version = verifier_version(arrival.version, metadata.protocol_version);
        let network = self.network;
        let verify = move || {
            O::maybe_from_proof_with_metadata(
                request.clone(),
                response.clone(),
                network,
                version,
                provider,
            )
        };

        // One quorum signs a response of this kind
        match verify_fetching_quorum_keys(provider, 1, verify).await {
            Ok(verified) => {
                self.accept_verified_metadata(method_name, &verified.1, Some(arrival))?;
                Ok(verified)
            }
            Err(KeyFetchFailure::Refused(error)) => Err(self
                .classify_refused_answer(*error, method_name, Some(&metadata), arrival)
                .await),
            Err(KeyFetchFailure::Decided(error)) => Err(*error),
        }
    }

    /// Verify a wait's answer for `request`, and the state before the answer's block when the
    /// answer carries it ([`verify_state_transition_result_around_verified_inclusion`]),
    /// fetching the key of a quorum the provider has not cached, as
    /// [`Self::verify_fetching_quorum_key`] does.
    ///
    /// `response` is the answer as it arrived, and `inclusion` its receipt, verified already
    /// over the exact bytes submitted, which for a split-form transaction are not `request`'s:
    /// the state before the block is read only beside it.
    ///
    /// A state before the block that does not verify fails the answer as a whole, as a proof
    /// of the answer's own block that does not verify does: the after side is never returned
    /// alone. An answer without one, or with one this build has no reader for, verifies as the
    /// answer's own proof does.
    ///
    /// `arrival` holds the SDK's anchors when the answer arrived, taken before anything the
    /// wait awaited after it (the quorum key of its receipt): the answer is judged as fresh as
    /// it was then, and one already stale then is still refused.
    pub(crate) async fn verify_wait_fetching_quorum_keys(
        &self,
        request: BroadcastStateTransitionRequest,
        response: WaitForStateTransitionResultResponse,
        inclusion: Option<VerifiedTransactionReceipt>,
        provider: &dyn ContextProvider,
        arrival: MetadataArrival,
    ) -> Result<StateTransitionResultAroundBlock, Error> {
        let metadata = response.response_metadata()?.clone();
        let version = verifier_version(arrival.version, metadata.protocol_version);
        let verify = move || {
            verify_state_transition_result_around_verified_inclusion(
                request.clone(),
                response.clone(),
                inclusion.clone(),
                provider,
                version,
            )
        };

        // The block and the block before it can be signed by two quorums
        match verify_fetching_quorum_keys(provider, 2, verify).await {
            Ok(verified) => {
                self.accept_verified_metadata(WAIT_METHOD, &verified.metadata, Some(arrival))?;
                Ok(verified)
            }
            Err(KeyFetchFailure::Refused(error)) => Err(self
                .classify_refused_answer(*error, WAIT_METHOD, Some(&metadata), arrival)
                .await),
            Err(KeyFetchFailure::Decided(error)) => Err(*error),
        }
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use crate::error::StaleNodeError;
    use crate::platform::transition::broadcast::default_wait_request;
    use crate::platform::transition::broadcast::BroadcastStateTransition;
    use crate::platform::transition::broadcast_request::{
        BroadcastRequestForStateTransition, TransitionSubmission,
    };
    use crate::platform::transition::put_settings::PutSettings;
    use crate::platform::ContextProvider;
    use crate::sdk::SdkInstance;
    use crate::sync::retry;
    use crate::{Error, Sdk, SdkBuilder};
    use dapi_grpc::platform::v0::get_epochs_info_response::{
        get_epochs_info_response_v0::Result as EpochsResult, Version as EpochsVersion,
    };
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v0::Result as WaitResult,
        wait_for_state_transition_result_response_v1::{
            Result as WaitV1Result, TransactionReceipt,
        },
        Version as WaitVersion, WaitForStateTransitionResultResponseV0,
        WaitForStateTransitionResultResponseV1,
    };
    use dapi_grpc::platform::v0::{
        GetEpochsInfoRequest, GetEpochsInfoResponse, Proof, ResponseMetadata,
        WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
    };
    use dash_context_provider::{
        AdaptiveContextProvider, ContextProviderError, ContextProviderMode, QuorumKeyFuture,
        QuorumKeySource, SpvQuorumRead, SpvQuorumReader, SpvReadiness,
    };
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;
    use dpp::dashcore::Network;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::identity_credit_withdrawal_transition::v0::IdentityCreditWithdrawalTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use dpp::state_transition::proof_result::{
        StateTransitionProofGuarantee, StateTransitionProofResult,
    };
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::block_proof::fixtures as block_fixtures;
    use rs_dapi_client::mock::MockDapiClient;
    use rs_dapi_client::{
        Address, AddressBanInfo, AddressList, CanRetry, DumpData, ExecutionError,
        ExecutionResponse, RequestSettings,
    };
    use rs_sdk_trusted_context_provider::{LocalContextResolver, TrustedHttpContextProvider};
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::num::NonZeroUsize;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    /// The quorum that signed the recorded epoch proof, and its public key.
    const SIGNING_QUORUM_HASH: &str =
        "1f0a25d463a2912cd31dd4f91b899a143d6ae990bb9bc89cb34f7c5db8b1b705";

    fn vectors() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/test_epoch_fetch")
    }

    fn signing_quorum_key() -> String {
        std::fs::read_to_string(
            vectors().join(format!("quorum_pubkey-106-{SIGNING_QUORUM_HASH}.json")),
        )
        .expect("read recorded quorum key")
        .trim()
        .to_string()
    }

    /// The recorded request and response of a proved epoch fetch.
    fn recorded_epoch_fetch() -> (GetEpochsInfoRequest, GetEpochsInfoResponse) {
        let (request, response) = DumpData::<GetEpochsInfoRequest>::load(vectors().join(
            "msg_GetEpochsInfoRequest_b2b426ac4a52cb4cb08904c63386caf3663c40a12d3b03827006d66058e439ac.json",
        ))
        .expect("load recorded epoch fetch")
        .deserialize();
        (request, response.expect("recorded response").inner)
    }

    /// Withdrawals authenticate a balance snapshot. The recorded balance
    /// proof therefore exercises their real outcome verifier without
    /// asserting that the withdrawal executed.
    fn recorded_withdrawal_wait() -> (
        StateTransition,
        WaitForStateTransitionResultResponse,
        [u8; 48],
        u64,
    ) {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rs-drive-proof-verifier/tests/vectors/identity-balance");
        let read =
            |file| std::fs::read_to_string(directory.join(file)).expect("read balance vector");
        let manifest: serde_json::Value = serde_json::from_str(&read("manifest.json"))
            .expect("recorded fixture and mock response must be well formed");
        let decode = |file| hex::decode(read(file).trim()).expect("decode recorded proof hex");
        let block = &manifest["block"];
        let metadata = ResponseMetadata {
            height: block["height"]
                .as_u64()
                .expect("integer in vector manifest"),
            core_chain_locked_height: block["core_chain_locked_height"]
                .as_u64()
                .expect("integer in vector manifest")
                .try_into()
                .expect("recorded value fits wire field"),
            epoch: block["epoch"]
                .as_u64()
                .expect("integer in vector manifest")
                .try_into()
                .expect("recorded value fits wire field"),
            time_ms: block["time_ms"]
                .as_u64()
                .expect("integer in vector manifest"),
            protocol_version: block["protocol_version"]
                .as_u64()
                .expect("integer in vector manifest")
                .try_into()
                .expect("recorded value fits wire field"),
            chain_id: block["chain_id"]
                .as_str()
                .expect("string in vector manifest")
                .to_string(),
        };
        let proof_meta = &manifest["proof_meta"];
        let proof = Proof {
            grovedb_proof: decode("proof.hex"),
            signature: decode("signature.hex"),
            quorum_hash: hex::decode(
                proof_meta["quorum_hash_hex"]
                    .as_str()
                    .expect("string in vector manifest"),
            )
            .expect("recorded fixture and mock response must be well formed"),
            block_id_hash: hex::decode(
                proof_meta["block_id_hash_hex"]
                    .as_str()
                    .expect("string in vector manifest"),
            )
            .expect("recorded fixture and mock response must be well formed"),
            round: proof_meta["round"]
                .as_u64()
                .expect("integer in vector manifest")
                .try_into()
                .expect("recorded value fits wire field"),
            quorum_type: proof_meta["quorum_type"]
                .as_u64()
                .expect("integer in vector manifest")
                .try_into()
                .expect("recorded value fits wire field"),
        };
        let identity_id = Identifier::from_bytes(
            &hex::decode(
                manifest["request"]["identity_id"]
                    .as_str()
                    .expect("string in vector manifest"),
            )
            .expect("recorded fixture and mock response must be well formed"),
        )
        .expect("recorded fixture and mock response must be well formed");
        let transition = StateTransition::IdentityCreditWithdrawal(
            IdentityCreditWithdrawalTransition::V0(IdentityCreditWithdrawalTransitionV0 {
                identity_id,
                amount: 100,
                ..Default::default()
            }),
        );
        let response = WaitForStateTransitionResultResponse {
            version: Some(WaitVersion::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(WaitResult::Proof(proof)),
                metadata: Some(metadata),
                state_before_block: None,
                transaction_receipt: None,
            })),
        };
        (
            transition,
            response,
            decode("quorum_pubkey.hex")
                .try_into()
                .expect("recorded value fits wire field"),
            manifest["expected"]["balance"]
                .as_u64()
                .expect("integer in vector manifest"),
        )
    }

    struct WaitQuorumSource {
        key: [u8; 48],
        cached: AtomicBool,
        unavailable: bool,
        dapi: Arc<tokio::sync::Mutex<MockDapiClient>>,
        request: WaitForStateTransitionResultRequest,
        failover_response: Option<(WaitForStateTransitionResultResponse, Address)>,
        addresses: AddressList,
        exclusion_seen: Arc<std::sync::Mutex<Option<AddressBanInfo>>>,
    }

    impl ContextProvider for WaitQuorumSource {
        fn get_data_contract(
            &self,
            id: &Identifier,
            version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            CannotFetch.get_data_contract(id, version)
        }

        fn get_token_configuration(
            &self,
            id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            CannotFetch.get_token_configuration(id)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if self.cached.load(Ordering::SeqCst) {
                if self.failover_response.is_some() {
                    *self.exclusion_seen.lock().expect("exclusion lock") =
                        self.addresses.ban_info().into_iter().find(|ban| ban.banned);
                }
                Ok(self.key)
            } else {
                Err(ContextProviderError::InvalidQuorum(
                    "not cached".to_string(),
                ))
            }
        }

        fn fetch_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Option<QuorumKeyFuture> {
            // Remove the transport response once it has been buffered: a
            // second wait request must fail instead of silently replaying it.
            assert!(self
                .dapi
                .try_lock()
                .expect("transport lock is free during fetch")
                .remove(&self.request));
            if self.unavailable {
                if let Some((response, address)) = &self.failover_response {
                    self.dapi
                        .try_lock()
                        .expect("transport lock is free during fetch")
                        .expect(
                            &self.request,
                            &Ok(ExecutionResponse {
                                inner: response.clone(),
                                address: address.clone(),
                                retries: 0,
                            }),
                        )
                        .expect("configure another node's response");
                    // Another request may fill the cache while this source
                    // lookup fails; the next node can then verify normally.
                    self.cached.store(true, Ordering::SeqCst);
                }
                Some(Box::pin(async {
                    Err(ContextProviderError::QuorumSourceUnavailable(
                        "source offline".to_string(),
                    ))
                }))
            } else {
                self.cached.store(true, Ordering::SeqCst);
                let key = self.key;
                Some(Box::pin(async move { Ok(Some(key)) }))
            }
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    #[derive(Clone, Copy)]
    enum WaitScenario {
        KeyAcquired,
        SourceUnavailable,
        AlreadyStale,
        ForgedSignature,
        SourceFailover,
    }

    /// Key recovery must verify the buffered response even with retries enabled.
    /// Source outages cannot cause a health ban; forged signatures must cause one.
    /// A response stale on arrival remains stale, and source failover uses only
    /// a brief exclusion when another node can be verified.
    #[test_case::test_case(WaitScenario::KeyAcquired; "key_acquired")]
    #[test_case::test_case(WaitScenario::SourceUnavailable; "trusted_source_unavailable")]
    #[test_case::test_case(WaitScenario::AlreadyStale; "already_stale")]
    #[test_case::test_case(WaitScenario::ForgedSignature; "forged_signature_bans")]
    #[test_case::test_case(WaitScenario::SourceFailover; "source_failover_is_brief")]
    #[tokio::test]
    async fn should_verify_the_buffered_broadcast_wait_after_fetching_its_quorum_key(
        scenario: WaitScenario,
    ) {
        let unavailable = matches!(
            scenario,
            WaitScenario::SourceUnavailable | WaitScenario::SourceFailover
        );
        let initially_stale = matches!(scenario, WaitScenario::AlreadyStale);
        let forged_signature = matches!(scenario, WaitScenario::ForgedSignature);
        let failover = matches!(scenario, WaitScenario::SourceFailover);
        let (transition, mut response, key, expected_balance) = recorded_withdrawal_wait();
        let expected_identity = transition.owner_id().expect("withdrawal owner");
        if forged_signature {
            let Some(WaitVersion::V0(v0)) = response.version.as_mut() else {
                panic!("v0 wait");
            };
            let Some(WaitResult::Proof(proof)) = v0.result.as_mut() else {
                panic!("proved wait");
            };
            proof.signature[10] ^= 1;
        }
        let Some(WaitVersion::V0(v0)) = response.version.as_ref() else {
            panic!("v0 wait");
        };
        let metadata = v0.metadata.clone().expect("signed wait metadata");
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(
                PlatformVersion::get(metadata.protocol_version)
                    .expect("recorded fixture and mock response must be well formed"),
            )
            .with_time_tolerance(None)
            .with_height_tolerance(Some(1))
            .with_trusted_initial_height(metadata.height + if initially_stale { 20 } else { 0 })
            .build()
            .expect("build mock wait SDK");
        let SdkInstance::Mock {
            dapi, address_list, ..
        } = &mut sdk.inner
        else {
            panic!("mock SDK");
        };
        // MockDapiClient reconstructs every response with this address,
        // so bans must be checked against it rather than the supplied metadata.
        let address: Address = "http://127.0.0.1:9000"
            .parse()
            .expect("mock responder address");
        *address_list = address.to_string().parse().expect("valid fixture address");
        let second: Address = "http://127.0.0.1:3002".parse().expect("second address");
        if matches!(
            scenario,
            WaitScenario::KeyAcquired | WaitScenario::SourceFailover
        ) {
            address_list.add(second.clone());
        }
        let failover_response = failover.then(|| (response.clone(), second));
        let request = transition
            .wait_for_state_transition_result_request()
            .expect("construct withdrawal wait request");
        dapi.lock()
            .await
            .expect(
                &request,
                &Ok(ExecutionResponse {
                    inner: response,
                    address: address.clone(),
                    retries: 0,
                }),
            )
            .expect("recorded fixture and mock response must be well formed");
        let exclusion_seen = Arc::new(std::sync::Mutex::new(None));
        let provider = Counting::new(WaitQuorumSource {
            key,
            cached: AtomicBool::new(false),
            unavailable,
            dapi: Arc::clone(dapi),
            request,
            failover_response,
            addresses: address_list.clone(),
            exclusion_seen: Arc::clone(&exclusion_seen),
        });
        if !failover {
            *provider.raise_on_fetch.lock().expect("test state lock") = Some((
                Arc::clone(&sdk.metadata_last_seen_height),
                metadata.height + 10,
            ));
        }
        sdk.set_context_provider(provider.clone())
            .expect("the test provider states no requirements");
        let settings = PutSettings {
            request_settings: RequestSettings {
                ban_failed_address: Some(true),
                retries: Some(usize::from(matches!(
                    scenario,
                    WaitScenario::KeyAcquired | WaitScenario::SourceFailover
                ))),
                ..Default::default()
            },
            ..Default::default()
        };

        let result = transition
            .wait_for_outcome(
                &sdk,
                StateTransitionProofGuarantee::AffectedState,
                Some(settings),
            )
            .await;

        if unavailable && !failover {
            let error = result.unwrap_err();
            assert!(
                matches!(
                    error,
                    Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
                ),
                "got {error:?}"
            );
            assert!(!error.can_retry());
            assert!(!sdk.address_list().is_banned(&address));
            assert_eq!(provider.lookups.load(Ordering::SeqCst), 1);
        } else if forged_signature {
            let error = result.expect_err("a forged signature cannot verify");
            assert!(
                error.can_retry(),
                "a forged signature is the responding node's fault"
            );
            assert!(matches!(error, Error::Proof(_)), "got {error:?}");
            assert!(
                sdk.address_list().is_banned(&address),
                "banning is enabled for this control case"
            );
            let ban = sdk
                .address_list()
                .ban_info()
                .into_iter()
                .find(|ban| ban.uri == address.to_string())
                .expect("responding node ban");
            assert!(
                ban.banned_until.expect("health ban expiry") - chrono::Utc::now()
                    > chrono::Duration::seconds(30)
            );
            assert_eq!(provider.lookups.load(Ordering::SeqCst), 2);
        } else if initially_stale {
            assert!(matches!(result, Err(Error::StaleNode(_))), "got {result:?}");
            assert_eq!(provider.lookups.load(Ordering::SeqCst), 2);
        } else {
            let wait = result.expect("the buffered wait proof verifies after key acquisition");
            assert_eq!(wait.metadata, metadata);
            assert!(!wait.is_execution_proved());
            let StateTransitionProofResult::VerifiedPartialIdentity(identity) =
                wait.outcome.result()
            else {
                panic!("withdrawal balance snapshot");
            };
            assert_eq!(identity.id, expected_identity);
            assert_eq!(identity.balance, Some(expected_balance));
            assert!(matches!(
                wait.require_execution_proved(),
                Err(Error::ExecutionNotProved(_))
            ));
            assert_eq!(provider.lookups.load(Ordering::SeqCst), 2);
        }
        if failover {
            let observed = exclusion_seen.lock().expect("exclusion lock");
            let ban = observed
                .as_ref()
                .expect("first responder excluded before retry verification");
            assert_eq!(ban.uri, address.to_string());
            assert!(ban.banned);
            assert_eq!(
                ban.ban_count, 1,
                "a brief exclusion stays at the ladder floor"
            );
            assert!(
                ban.banned_until.expect("exclusion expiry") - chrono::Utc::now()
                    <= chrono::Duration::seconds(2),
                "source failure must not incur the 60-second health ban"
            );
        }
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(
            sdk.metadata_last_seen_height.load(Ordering::SeqCst),
            metadata.height
                + if initially_stale {
                    20
                } else if failover {
                    0
                } else {
                    10
                }
        );
    }

    /// The wait verifies the proof against the request that was broadcast, not against a fresh
    /// serialization of the transition the submission holds. Here the two name different
    /// identities and the recorded proof covers only the one that was sent, so verifying a
    /// rebuilt request would fail.
    #[tokio::test]
    async fn should_verify_the_wait_proof_against_the_request_that_was_sent() {
        let (sent, response, key, expected_balance) = recorded_withdrawal_wait();
        let sent_identity = sent.owner_id().expect("withdrawal owner");
        let request = sent
            .broadcast_request_for_state_transition()
            .expect("serialize the sent withdrawal");
        let mut held = sent.clone();
        let StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V0(
            withdrawal,
        )) = &mut held
        else {
            panic!("recorded withdrawal is v0");
        };
        withdrawal.identity_id = Identifier::from([9; 32]);
        assert_ne!(held.owner_id(), Some(sent_identity));

        let Some(WaitVersion::V0(v0)) = response.version.as_ref() else {
            panic!("v0 wait");
        };
        let metadata = v0.metadata.clone().expect("signed wait metadata");
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(
                PlatformVersion::get(metadata.protocol_version)
                    .expect("recorded fixture and mock response must be well formed"),
            )
            .with_time_tolerance(None)
            .with_height_tolerance(Some(1))
            .with_trusted_initial_height(metadata.height)
            .build()
            .expect("build mock wait SDK");
        let SdkInstance::Mock {
            dapi, address_list, ..
        } = &mut sdk.inner
        else {
            panic!("mock SDK");
        };
        let address: Address = "http://127.0.0.1:9000"
            .parse()
            .expect("mock responder address");
        *address_list = address.to_string().parse().expect("valid fixture address");
        let wait = sent
            .wait_for_state_transition_result_request()
            .expect("construct withdrawal wait request");
        dapi.lock()
            .await
            .expect(
                &wait,
                &Ok(ExecutionResponse {
                    inner: response,
                    address,
                    retries: 0,
                }),
            )
            .expect("recorded fixture and mock response must be well formed");
        let provider = WaitQuorumSource {
            key,
            cached: AtomicBool::new(true),
            unavailable: false,
            dapi: Arc::clone(dapi),
            request: wait,
            failover_response: None,
            addresses: address_list.clone(),
            exclusion_seen: Arc::new(std::sync::Mutex::new(None)),
        };
        sdk.set_context_provider(provider)
            .expect("the test provider states no requirements");
        let settings = PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        };

        let submission = TransitionSubmission::from_request(&held, request);
        let wait = submission
            .wait_for_outcome(
                &sdk,
                StateTransitionProofGuarantee::AffectedState,
                Some(settings),
            )
            .await
            .expect("the proof verifies against the sent request");

        assert_eq!(wait.metadata, metadata);
        let StateTransitionProofResult::VerifiedPartialIdentity(identity) = wait.outcome.result()
        else {
            panic!("withdrawal balance snapshot");
        };
        assert_eq!(identity.id, sent_identity);
        assert_eq!(identity.balance, Some(expected_balance));
    }

    fn with_proof(
        mut response: GetEpochsInfoResponse,
        change: impl FnOnce(&mut dapi_grpc::platform::v0::Proof),
    ) -> GetEpochsInfoResponse {
        let Some(EpochsVersion::V0(v0)) = response.version.as_mut() else {
            panic!("recorded response is v0");
        };
        let Some(EpochsResult::Proof(proof)) = v0.result.as_mut() else {
            panic!("recorded response carries a proof");
        };
        change(proof);
        response
    }

    fn current_list(quorum_hash: &str, key: &str) -> String {
        format!(
            r#"{{"success":true,"data":[{{"quorum_hash":"{quorum_hash}","key":"{key}","height":1,"valid_members_count":3}}]}}"#
        )
    }

    fn empty_previous_list() -> String {
        r#"{"success":true,"data":{"height":1,"quorums":[]}}"#.to_string()
    }

    /// A quorum service that answers each listed path once, then stops. The
    /// returned handle yields the paths it was asked for.
    fn quorum_service(
        responses: Vec<(&'static str, u16, String)>,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind quorum service");
        listener
            .set_nonblocking(true)
            .expect("make quorum service accept bounded");
        let address = listener.local_addr().expect("quorum service address");
        let mut pending = responses;
        let handle = thread::spawn(move || {
            let mut asked = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !pending.is_empty() && Instant::now() < deadline {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("accept quorum request: {error}"),
                };
                stream
                    .set_nonblocking(false)
                    .expect("make quorum request blocking");
                let path = read_path(&stream);
                let index = pending
                    .iter()
                    .position(|(expected, _, _)| *expected == path)
                    .unwrap_or_else(|| panic!("unexpected quorum request {path}"));
                let (_, status, body) = pending.remove(index);
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("answer quorum request");
                asked.push(path);
            }
            asked
        });
        (format!("http://{address}"), handle)
    }

    fn read_path(stream: &TcpStream) -> String {
        let mut reader = BufReader::new(stream.try_clone().expect("clone quorum request"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request line");
        let path = line
            .split_whitespace()
            .nth(1)
            .expect("request line has a path")
            .to_string();
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("read request header");
            if header == "\r\n" || header.is_empty() {
                return path;
            }
        }
    }

    /// A context provider that counts the lookups and fetches the SDK makes,
    /// and records the quorum it asked to fetch.
    struct Counting {
        inner: Box<dyn ContextProvider>,
        lookups: AtomicUsize,
        fetches: AtomicUsize,
        fetched: std::sync::Mutex<Option<(u32, [u8; 32], u32)>>,
        /// A height mark to raise when the SDK asks for a fetch, as other
        /// requests that complete during the fetch would.
        raise_on_fetch: std::sync::Mutex<Option<(Arc<std::sync::atomic::AtomicU64>, u64)>>,
        /// Earliest fetch completion time, allowing signed-time expiration
        /// to occur during asynchronous key acquisition.
        finish_fetch_after_ms: AtomicU64,
        /// Earliest synchronous lookup completion time, including refetch.
        finish_lookup_after_ms: AtomicU64,
        /// Run once, the first time the SDK asks for a fetch, before the inner
        /// fetch starts.
        on_fetch: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl Counting {
        fn new(inner: impl ContextProvider + 'static) -> Arc<Self> {
            Arc::new(Self {
                inner: Box::new(inner),
                lookups: AtomicUsize::new(0),
                fetches: AtomicUsize::new(0),
                fetched: std::sync::Mutex::new(None),
                raise_on_fetch: std::sync::Mutex::new(None),
                finish_fetch_after_ms: AtomicU64::new(0),
                finish_lookup_after_ms: AtomicU64::new(0),
                on_fetch: std::sync::Mutex::new(None),
            })
        }
    }

    impl ContextProvider for Counting {
        fn get_data_contract(
            &self,
            id: &Identifier,
            platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            self.inner.get_data_contract(id, platform_version)
        }

        fn get_token_configuration(
            &self,
            token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            self.inner.get_token_configuration(token_id)
        }

        fn get_quorum_public_key(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let result = self.inner.get_quorum_public_key(
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
            );
            let deadline = self.finish_lookup_after_ms.load(Ordering::SeqCst);
            loop {
                let now = chrono::Utc::now().timestamp_millis() as u64;
                if now > deadline {
                    return result;
                }
                thread::sleep(Duration::from_millis(deadline - now + 1));
            }
        }

        fn fetch_quorum_public_key(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) -> Option<QuorumKeyFuture> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            *self.fetched.lock().expect("fetched lock") =
                Some((quorum_type, quorum_hash, core_chain_locked_height));
            if let Some((mark, height)) = self.raise_on_fetch.lock().expect("raise lock").as_ref() {
                mark.fetch_max(*height, Ordering::SeqCst);
            }
            let on_fetch = self.on_fetch.lock().expect("hook lock").take();
            if let Some(on_fetch) = on_fetch {
                on_fetch();
            }
            let fetch = self.inner.fetch_quorum_public_key(
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
            )?;
            let deadline = self.finish_fetch_after_ms.load(Ordering::SeqCst);
            Some(Box::pin(async move {
                let result = fetch.await;
                loop {
                    let now = chrono::Utc::now().timestamp_millis() as u64;
                    if now > deadline {
                        return result;
                    }
                    tokio::time::sleep(Duration::from_millis(deadline - now + 1)).await;
                }
            }))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            self.inner.get_platform_activation_height()
        }
    }

    /// A trusted provider as wasm builds it: an empty cache, and no blocking
    /// refetch inside the synchronous lookup.
    fn trusted_provider(base_url: String) -> TrustedHttpContextProvider {
        TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            base_url,
            NonZeroUsize::new(100).expect("non-zero cache size"),
        )
        .expect("trusted provider")
        .with_refetch_if_not_found(false)
    }

    /// A network SDK that verifies proofs with `provider`. It never connects:
    /// the tests hand it recorded responses.
    fn network_sdk(provider: Arc<Counting>) -> Sdk {
        SdkBuilder::new(AddressList::new())
            .with_network(Network::Regtest)
            .with_time_tolerance(None)
            .with_height_tolerance(Some(1))
            .with_trusted_initial_height(2)
            .with_context_provider(provider)
            .build()
            .expect("network sdk")
    }

    async fn verify(
        sdk: &Sdk,
        request: GetEpochsInfoRequest,
        response: GetEpochsInfoResponse,
    ) -> Result<Option<ExtendedEpochInfo>, Error> {
        sdk.parse_proof_with_metadata_and_proof::<GetEpochsInfoRequest, ExtendedEpochInfo>(
            request,
            response,
            "get_epochs_info",
            sdk.metadata_arrival(),
        )
        .await
        .map(|(epoch, _, _)| epoch)
    }

    /// A browser SDK fetched its quorum keys when it connected; once
    /// Platform signs with a newer quorum, every read must still verify,
    /// by fetching that quorum's key and checking the response already
    /// received, instead of failing on every node.
    #[tokio::test]
    async fn should_verify_a_proof_signed_by_a_quorum_the_cache_has_not_seen() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let core_chain_locked_height = match response.version.as_ref() {
            Some(EpochsVersion::V0(v0)) => {
                v0.metadata
                    .as_ref()
                    .expect("recorded metadata")
                    .core_chain_locked_height
            }
            None => panic!("recorded response is v0"),
        };

        let epoch = verify(&sdk, request, response)
            .await
            .expect("the proof verifies once the signing quorum's key is fetched");

        assert!(epoch.is_some(), "the recorded epoch is proved to exist");
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        let signing_quorum: [u8; 32] = hex::decode(SIGNING_QUORUM_HASH)
            .expect("hex")
            .try_into()
            .expect("32 bytes");
        assert_eq!(
            *provider.fetched.lock().expect("fetched lock"),
            Some((106, signing_quorum, core_chain_locked_height)),
            "the fetch asks for exactly the quorum the proof names"
        );
        assert_eq!(
            provider.lookups.load(Ordering::SeqCst),
            2,
            "the same response is verified twice: before and after the fetch"
        );
        let mut asked = service.join().expect("quorum service");
        asked.sort();
        assert_eq!(asked, ["/previous", "/quorums"]);
    }

    /// An SDK in Auto with SPV synced still verifies a proof signed by a
    /// quorum SPV has not caught up with yet, with the key the trusted
    /// service lists: the node that sent it is honest, and would otherwise
    /// be banned for SPV lagging behind.
    #[tokio::test]
    async fn should_verify_a_proof_whose_quorum_spv_has_not_seen_with_the_trusted_key() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let trusted = Arc::new(trusted_provider(base_url));
        let adaptive = AdaptiveContextProvider::new(
            Arc::clone(&trusted) as Arc<dyn ContextProvider>,
            trusted.local_resolver(),
            Network::Regtest,
        )
        .expect("a trusted provider of the same network");
        let spv_client = Arc::new(SpvWithoutTheQuorum::new(
            SpvReadiness::Ready,
            SpvReadiness::Ready,
            false,
        ));
        let spv = adaptive
            .spv_source_slot()
            .expect("an SPV slot")
            .claim()
            .expect("an empty slot");
        spv.publish(spv_client.clone());
        assert_eq!(
            adaptive.quorum_source(),
            Some(QuorumKeySource::Spv),
            "a synced SPV client is asked first"
        );
        let provider = Counting::new(adaptive);
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let epoch = verify(&sdk, request, response)
            .await
            .expect("the trusted key verifies the proof SPV cannot");

        assert!(epoch.is_some(), "the recorded epoch is proved to exist");
        assert_eq!(
            spv_client.lookups.load(Ordering::SeqCst),
            2,
            "SPV is asked first, before and after the fetch"
        );
        assert_eq!(
            provider.fetches.load(Ordering::SeqCst),
            1,
            "the key SPV lacks is fetched"
        );
        let mut asked = service.join().expect("quorum service");
        asked.sort();
        assert_eq!(
            asked,
            ["/previous", "/quorums"],
            "the key comes from the trusted service"
        );
    }

    /// A route can see a synced client and a lookup can see its replacement.
    struct SpvWithoutTheQuorum {
        readiness: SpvReadiness,
        at_read: SpvReadiness,
        uncovered: bool,
        lookups: AtomicUsize,
    }

    impl SpvWithoutTheQuorum {
        fn new(readiness: SpvReadiness, at_read: SpvReadiness, uncovered: bool) -> Self {
            Self {
                readiness,
                at_read,
                uncovered,
                lookups: AtomicUsize::new(0),
            }
        }
    }

    impl SpvQuorumReader for SpvWithoutTheQuorum {
        fn network(&self) -> Option<Network> {
            None
        }

        fn readiness(&self) -> Result<SpvReadiness, ContextProviderError> {
            Ok(self.readiness)
        }

        fn read_quorum_key(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            height: u32,
        ) -> Result<SpvQuorumRead, ContextProviderError> {
            if self.at_read == SpvReadiness::NotReady {
                self.lookups.fetch_add(1, Ordering::SeqCst);
                return Ok(SpvQuorumRead::NotReady);
            }
            Ok(SpvQuorumRead::Answered {
                tip_is_stale: self.at_read == SpvReadiness::TipStale,
                key: self.get_quorum_public_key(quorum_type, quorum_hash, height),
            })
        }
    }

    impl ContextProvider for SpvWithoutTheQuorum {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            if self.uncovered {
                return Err(ContextProviderError::QuorumHistoryNotCovered(
                    core_chain_locked_height,
                ));
            }
            Err(ContextProviderError::Generic(
                "SPV error: quorum not found".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    struct TrustedMiss {
        fetch: bool,
        unreachable: bool,
    }

    impl ContextProvider for TrustedMiss {
        fn get_data_contract(
            &self,
            _: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }
        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }
        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }

        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if !self.fetch && self.unreachable {
                Err(ContextProviderError::QuorumSourceUnavailable(
                    "offline".into(),
                ))
            } else {
                Err(ContextProviderError::InvalidQuorum("unlisted".into()))
            }
        }

        fn fetch_quorum_public_key(&self, _: u32, _: [u8; 32], _: u32) -> Option<QuorumKeyFuture> {
            if !self.fetch {
                return None;
            }
            let unreachable = self.unreachable;
            Some(Box::pin(async move {
                if unreachable {
                    Err(ContextProviderError::QuorumSourceUnavailable(
                        "offline".into(),
                    ))
                } else {
                    Ok(None)
                }
            }))
        }
    }

    fn responder_and_alternative() -> ([Address; 2], AddressList) {
        let nodes = ["http://127.0.0.1:9000", "http://127.0.0.1:9001"]
            .map(|uri| uri.parse::<Address>().unwrap());
        let mut addresses = AddressList::new();
        for node in &nodes {
            addresses.add(node.clone());
        }
        (nodes, addresses)
    }

    fn assert_penalty(addresses: &AddressList, address: &Address, punished: bool) {
        let ban = addresses
            .ban_info()
            .into_iter()
            .find(|ban| ban.uri == address.to_string())
            .unwrap();
        assert_eq!(ban.banned, punished);
        if punished {
            assert!(ban.banned_until.unwrap() - chrono::Utc::now() > chrono::Duration::seconds(30));
        } else {
            assert_eq!(ban.ban_count, 0);
        }
    }

    async fn current_state_miss(
        readiness: SpvReadiness,
        mode: ContextProviderMode,
        fetch: bool,
        unreachable: bool,
        heights: &[u32],
    ) -> (Error, [Address; 2], AddressList) {
        let trusted = Counting::new(TrustedMiss { fetch, unreachable });
        let adaptive = AdaptiveContextProvider::new(
            trusted.clone(),
            Arc::new(LocalContextResolver::new()),
            Network::Regtest,
        )
        .unwrap();
        adaptive.set_quorum_mode(mode).unwrap();
        let lease = adaptive.spv_source_slot().unwrap().claim().unwrap();
        let spv = Arc::new(SpvWithoutTheQuorum::new(readiness, readiness, true));
        lease.publish(spv.clone());
        let sdk = network_sdk(Counting::new(adaptive));
        let (request, response) = recorded_epoch_fetch();
        let (nodes, addresses) = responder_and_alternative();
        let settings = RequestSettings {
            retries: Some(heights.len() - 1),
            ban_failed_address: Some(true),
            ..Default::default()
        };
        let mut attempts = 0;
        let error = retry(&addresses, settings, |_| {
            if attempts == 1 {
                assert_penalty(&addresses, &nodes[0], true);
            }
            let height = heights[attempts];
            let address = nodes[attempts].clone();
            attempts += 1;
            let (sdk, mut response) = (&sdk, response.clone());
            async move {
                let Some(EpochsVersion::V0(v0)) = response.version.as_mut() else {
                    panic!("epoch response")
                };
                v0.metadata.as_mut().unwrap().core_chain_locked_height = height;
                let inner = verify(sdk, request, response).await.unwrap_err();
                if readiness == SpvReadiness::Ready {
                    assert_uncovered(&inner, height);
                }
                Err::<ExecutionResponse<()>, _>(ExecutionError {
                    inner,
                    address: Some(address),
                    retries: 0,
                    possibly_accepted: false,
                })
            }
        })
        .await
        .unwrap_err()
        .inner;
        assert_eq!(attempts, heights.len());
        let auto = mode == ContextProviderMode::Auto;
        assert_eq!(
            trusted.lookups.load(Ordering::SeqCst),
            attempts * usize::from(auto)
        );
        assert_eq!(
            trusted.fetches.load(Ordering::SeqCst),
            attempts * usize::from(auto)
        );
        assert_eq!(
            spv.lookups.load(Ordering::SeqCst),
            attempts * (1 + usize::from(auto && fetch))
        );
        (error, nodes, addresses)
    }

    fn assert_uncovered(error: &Error, height: u32) {
        assert!(
            matches!(
                error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                    error: ContextProviderError::QuorumHistoryNotCovered(h), ..
                }) if *h == height
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_not_ban_a_node_when_spv_restarts_during_a_lookup() {
        let trusted = Counting::new(TrustedMiss {
            fetch: true,
            unreachable: false,
        });
        let adaptive = AdaptiveContextProvider::new(
            trusted.clone(),
            Arc::new(LocalContextResolver::new()),
            Network::Regtest,
        )
        .unwrap();
        adaptive.set_quorum_mode(ContextProviderMode::Spv).unwrap();
        let lease = adaptive.spv_source_slot().unwrap().claim().unwrap();
        let spv = Arc::new(SpvWithoutTheQuorum::new(
            SpvReadiness::Ready,
            SpvReadiness::NotReady,
            true,
        ));
        lease.publish(spv.clone());
        let sdk = network_sdk(Counting::new(adaptive));
        let (request, response) = recorded_epoch_fetch();
        let ([address, _], addresses) = responder_and_alternative();
        let settings = RequestSettings {
            retries: Some(0),
            ban_failed_address: Some(true),
            ..Default::default()
        };
        let error = retry(&addresses, settings, |_| {
            let (sdk, response, address) = (&sdk, response.clone(), address.clone());
            async move {
                Err::<ExecutionResponse<()>, _>(ExecutionError {
                    inner: verify(sdk, request, response).await.unwrap_err(),
                    address: Some(address),
                    retries: 0,
                    possibly_accepted: false,
                })
            }
        })
        .await
        .unwrap_err()
        .inner;
        assert_eq!(spv.lookups.load(Ordering::SeqCst), 1);
        assert_eq!(trusted.lookups.load(Ordering::SeqCst), 0);
        assert_eq!(trusted.fetches.load(Ordering::SeqCst), 0);
        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "{error:?}"
        );
        assert_penalty(&addresses, &address, false);
    }

    #[tokio::test]
    async fn should_ban_a_node_naming_an_uncovered_height_for_current_state() {
        for height in [1, u32::MAX] {
            for mode in [ContextProviderMode::Spv, ContextProviderMode::Auto] {
                for unreachable in [false, true] {
                    for fetch in [false, true] {
                        let (error, nodes, addresses) = current_state_miss(
                            SpvReadiness::Ready,
                            mode,
                            fetch,
                            unreachable,
                            &[height],
                        )
                        .await;
                        assert_uncovered(&error, height);
                        assert_penalty(&addresses, &nodes[0], true);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn should_lift_the_ban_for_uncovered_history_once_a_second_node_names_the_same_quorum() {
        for (mode, unreachable) in [
            (ContextProviderMode::Spv, false),
            (ContextProviderMode::Auto, false),
            (ContextProviderMode::Auto, true),
        ] {
            for heights in [[1, 1], [u32::MAX, u32::MAX], [1, u32::MAX]] {
                let (error, nodes, addresses) =
                    current_state_miss(SpvReadiness::Ready, mode, true, unreachable, &heights)
                        .await;
                // An impossible Core height cannot corroborate the first answer.
                let agreed = heights == [1, 1];
                if agreed {
                    assert!(
                        matches!(
                            error,
                            Error::ContextProviderError(
                                ContextProviderError::QuorumSourceUnavailable(_)
                            )
                        ),
                        "{error:?}"
                    );
                } else {
                    assert_uncovered(&error, u32::MAX);
                }
                for node in &nodes {
                    assert_penalty(&addresses, node, !agreed);
                }
            }
        }
    }

    #[tokio::test]
    async fn should_leave_a_current_state_miss_to_trusted_when_the_tip_is_stale() {
        for height in [1, u32::MAX] {
            for unreachable in [false, true] {
                for fetch in [false, true] {
                    let (error, nodes, addresses) = current_state_miss(
                        SpvReadiness::TipStale,
                        ContextProviderMode::Auto,
                        fetch,
                        unreachable,
                        &[height],
                    )
                    .await;
                    if unreachable {
                        assert!(
                            matches!(
                                error,
                                Error::ContextProviderError(
                                    ContextProviderError::QuorumSourceUnavailable(_)
                                )
                            ),
                            "{error:?}"
                        );
                    } else {
                        assert!(
                            matches!(
                                error,
                                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                                    error: ContextProviderError::InvalidQuorum(_),
                                    ..
                                })
                            ),
                            "{error:?}"
                        );
                    }
                    assert_penalty(&addresses, &nodes[0], !unreachable);
                }
            }
        }
    }

    /// A provider set while a verification fetches a missing quorum key does
    /// not take that verification over: the response is verified again with
    /// the provider the verification started with, whose cache now holds the
    /// key, and only verifications that start later use the new provider.
    #[tokio::test]
    async fn should_finish_a_verification_with_the_provider_it_started_with() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let replacement = Counting::new(CannotFetch);
        let setter = sdk.clone();
        let installed = Arc::clone(&replacement);
        *provider.on_fetch.lock().expect("hook lock") = Some(Box::new(move || {
            setter
                .set_context_provider(installed)
                .expect("the replacement states no requirements");
        }));
        let (request, response) = recorded_epoch_fetch();

        let epoch = verify(&sdk, request, response.clone())
            .await
            .expect("the provider that fetched the key verifies the proof");

        assert!(epoch.is_some(), "the recorded epoch is proved to exist");
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(
            provider.lookups.load(Ordering::SeqCst),
            2,
            "both verifications of the response ask the provider they started with"
        );
        assert_eq!(replacement.lookups.load(Ordering::SeqCst), 0);
        assert_eq!(replacement.fetches.load(Ordering::SeqCst), 0);
        service.join().expect("quorum service");

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the replacement has no key");
        assert!(
            matches!(
                error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { .. })
            ),
            "got {error:?}"
        );
        assert_eq!(
            replacement.lookups.load(Ordering::SeqCst),
            1,
            "a verification that starts after the change uses the new provider"
        );
        assert_eq!(provider.lookups.load(Ordering::SeqCst), 2);
    }

    /// A mock SDK verifies an answer it holds no expectation for through the
    /// clone of the SDK it took when it was built, which verifies with a
    /// provider set afterwards.
    #[tokio::test]
    async fn should_verify_a_mock_answer_with_a_provider_set_after_build() {
        let provider = Counting::new(CannotFetch);
        let sdk = SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.set_context_provider(Arc::clone(&provider))
            .expect("the test provider states no requirements");
        let (request, response) = recorded_epoch_fetch();

        verify(&sdk, request, response)
            .await
            .expect_err("the provider has no key");

        assert_eq!(provider.lookups.load(Ordering::SeqCst), 1);
    }

    /// The second verification is a full one: a key that arrived does not
    /// make a forged signature acceptable.
    #[tokio::test]
    async fn should_still_check_the_signature_after_fetching_the_key() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let response = with_proof(response, |proof| proof.signature[10] ^= 0x01);

        let error = verify(&sdk, request, response)
            .await
            .expect_err("a forged signature never verifies");

        assert!(
            matches!(
                error,
                Error::Proof(
                    drive_proof_verifier::Error::InvalidSignature { .. }
                        | drive_proof_verifier::Error::SignatureVerificationError { .. }
                        | drive_proof_verifier::Error::InvalidSignatureFormat { .. }
                )
            ),
            "got {error:?}"
        );
        assert!(
            error.can_retry(),
            "a forged signature remains attributable to the node"
        );
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        service.join().expect("quorum service");
    }

    /// A node that names a quorum the trusted service, asked after the
    /// response arrived, does not list is answerable for it: the request
    /// fails over to another node and this one is banned, as before. The
    /// response is verified only once.
    #[tokio::test]
    async fn should_report_a_quorum_the_trusted_service_does_not_list_against_the_node() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let response = with_proof(response, |proof| proof.quorum_hash = vec![0x99; 32]);

        let error = verify(&sdk, request, response)
            .await
            .expect_err("an unknown quorum never verifies");

        assert!(
            matches!(
                &error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                    quorum_hash,
                    ..
                }) if *quorum_hash == [0x99; 32]
            ),
            "got {error:?}"
        );
        assert!(error.can_retry(), "a retryable proof error bans the node");
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(provider.lookups.load(Ordering::SeqCst), 1);
        let mut asked = service.join().expect("quorum service");
        asked.sort();
        assert_eq!(
            asked,
            ["/previous", "/quorums"],
            "the node is held to account only after the trusted service was asked"
        );
    }

    /// The whole path as a mobile or browser SDK takes it. Platform has moved to a quorum
    /// the trusted service does not list yet, so the proof of every node names a quorum
    /// the service, asked afresh for each answer, does not know. The first node is held
    /// to account as before. The second names the same quorum: the service is behind,
    /// neither node stays banned, and the request ends as a failure of the quorum source.
    #[tokio::test]
    async fn should_not_ban_two_nodes_that_name_a_quorum_the_trusted_service_lacks() {
        let listed = "99".repeat(32);
        let lists = || {
            [
                (
                    "/quorums",
                    200,
                    current_list(&listed, &signing_quorum_key()),
                ),
                ("/previous", 200, empty_previous_list()),
            ]
        };
        let (base_url, service) = quorum_service(lists().into_iter().chain(lists()).collect());
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let nodes: Vec<Address> = ["http://127.0.0.1:3001", "http://127.0.0.1:3002"]
            .into_iter()
            .map(|uri| uri.parse().expect("address"))
            .collect();
        let mut addresses = AddressList::new();
        for node in &nodes {
            addresses.add(node.clone());
        }
        let attempts = AtomicUsize::new(0);
        let settings = RequestSettings {
            retries: Some(1),
            ..Default::default()
        };

        let error = retry(&addresses, settings, |_| {
            let address = nodes[attempts.fetch_add(1, Ordering::SeqCst)].clone();
            let (sdk, response) = (&sdk, response.clone());
            async move {
                match verify(sdk, request, response).await {
                    Ok(inner) => Ok(ExecutionResponse {
                        inner,
                        address,
                        retries: 0,
                    }),
                    Err(inner) => Err(ExecutionError {
                        possibly_accepted: false,
                        inner,
                        retries: 0,
                        address: Some(address),
                    }),
                }
            }
        })
        .await
        .expect_err("no key, so no answer verifies");

        assert!(
            matches!(
                &error.inner,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(reason))
                    if reason.contains(SIGNING_QUORUM_HASH)
            ),
            "got {:?}",
            error.inner
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 2);
        for node in &nodes {
            assert!(!addresses.is_banned(node), "{node} is not banned");
        }
        assert_eq!(addresses.get_live_addresses().len(), 2);
        assert_eq!(service.join().expect("quorum service").len(), 4);
    }

    /// When the trusted service cannot answer, the client cannot tell
    /// whether the node lied, so the node is not banned: the error is not
    /// retryable, and the retry loop only steps over the node briefly.
    #[tokio::test]
    async fn should_not_hold_an_unreachable_quorum_service_against_the_node() {
        let (base_url, service) = quorum_service(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 500, "{}".to_string()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response)
            .await
            .expect_err("no key, no verification");

        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {error:?}"
        );
        assert!(!error.can_retry(), "a non-retryable error bans no node");
        assert_eq!(provider.lookups.load(Ordering::SeqCst), 1);
        service.join().expect("quorum service");
    }

    /// Uninterpretable hashes in successful trusted responses leave absence
    /// unproven, so an honest node must not incur a health ban.
    #[test_case::test_case("zz", true; "invalid_hex_current")]
    #[test_case::test_case("zz", false; "invalid_hex_previous")]
    #[test_case::test_case("11", true; "wrong_length_current")]
    #[test_case::test_case("11", false; "wrong_length_previous")]
    #[tokio::test]
    async fn should_not_ban_a_node_for_uninterpretable_trusted_quorum_hashes(
        invalid_hash: &str,
        malformed_current: bool,
    ) {
        let malformed = current_list(invalid_hash, &signing_quorum_key());
        let (current, previous) = if malformed_current {
            (malformed, empty_previous_list())
        } else {
            let malformed: serde_json::Value = serde_json::from_str(&malformed).unwrap();
            (
                r#"{"success":true,"data":[]}"#.to_string(),
                serde_json::json!({
                    "success": true,
                    "data": {"height": 1, "quorums": malformed["data"]}
                })
                .to_string(),
            )
        };
        let (base_url, service) = quorum_service(vec![
            ("/quorums", 200, current),
            ("/previous", 200, previous),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the trusted list cannot identify its quorum");

        assert!(
            matches!(
                &error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "unproven absence must remain a source failure: {error:?}"
        );
        assert!(!error.can_retry(), "a source failure must not ban the node");
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        let mut asked = service.join().expect("quorum service");
        asked.sort();
        assert_eq!(asked, ["/previous", "/quorums"]);
    }

    /// A provider that cannot fetch keys keeps today's behaviour: the
    /// verification error is reported unchanged.
    #[tokio::test]
    async fn should_report_the_original_error_when_the_provider_cannot_fetch() {
        let cannot_fetch = Counting::new(CannotFetch);
        let sdk = network_sdk(Arc::clone(&cannot_fetch));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the provider has no key");

        assert!(
            matches!(
                error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { .. })
            ),
            "got {error:?}"
        );
        assert_eq!(cannot_fetch.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(cannot_fetch.lookups.load(Ordering::SeqCst), 1);
        assert!(
            error.can_retry(),
            "a missing quorum remains node-attributed"
        );
    }

    /// Source outages must retain their attribution even when the provider
    /// uses only the synchronous hook, so honest responses incur no health ban.
    #[tokio::test]
    async fn should_not_ban_a_node_when_a_synchronous_quorum_source_is_unavailable() {
        let provider = Counting::new(SynchronousSourceUnavailable);
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response).await.unwrap_err();

        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "a synchronous source outage must retain its attribution: {error:?}"
        );
        assert!(!error.can_retry());
        assert_eq!(provider.lookups.load(Ordering::SeqCst), 1);
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
    }

    /// Fresh trusted absence supersedes an earlier cache error: the node
    /// named an unknown quorum and remains answerable for that response.
    #[tokio::test]
    async fn should_blame_the_node_for_authoritative_absence_after_a_cached_source_failure() {
        let (base_url, service) = quorum_service(vec![
            ("/quorums", 200, current_list(SIGNING_QUORUM_HASH, "zz")),
            ("/previous", 200, empty_previous_list()),
            ("/quorums", 200, r#"{"success":true,"data":[]}"#.to_string()),
            ("/previous", 200, empty_previous_list()),
        ]);
        let trusted = trusted_provider(base_url);
        trusted
            .refresh_quorum_caches()
            .await
            .expect("initial source lists arrive");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let provider = Counting::new(trusted);
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response).await.unwrap_err();

        assert!(
            matches!(
                error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { .. })
            ),
            "fresh authoritative absence must blame the node: {error:?}"
        );
        assert!(error.can_retry());
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(service.join().expect("quorum service").len(), 4);
    }

    struct SynchronousSourceUnavailable;

    #[test]
    fn should_keep_quorum_context_when_normalizing_a_source_failure() {
        let error = Error::from(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 106,
            quorum_hash: [0x11; 32],
            core_chain_locked_height: 2000,
            error: ContextProviderError::QuorumSourceUnavailable("offline".to_string()),
        });
        let Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(reason)) =
            error
        else {
            panic!("source error must retain its category");
        };
        assert!(reason.contains("106"), "missing quorum type: {reason}");
        assert!(
            reason.contains(&hex::encode([0x11; 32])),
            "missing quorum hash: {reason}"
        );
        assert!(reason.contains("2000"), "missing Core height: {reason}");
    }

    impl ContextProvider for SynchronousSourceUnavailable {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::QuorumSourceUnavailable(
                "synchronous quorum source is offline".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// A provider with no quorum keys and no way to fetch them.
    struct CannotFetch;

    impl ContextProvider for CannotFetch {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::InvalidQuorum(
                "not cached".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// Verification errors that have nothing to do with a missing key never
    /// make the provider fetch.
    #[tokio::test]
    async fn should_not_fetch_for_errors_other_than_a_missing_key() {
        let cannot_fetch = Counting::new(CannotFetch);
        let sdk = network_sdk(Arc::clone(&cannot_fetch));
        let (request, response) = recorded_epoch_fetch();
        let response = with_proof(response, |proof| proof.grovedb_proof = vec![0xff; 8]);

        let error = verify(&sdk, request, response)
            .await
            .expect_err("a corrupt proof never verifies");

        assert!(
            !matches!(
                error,
                Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { .. })
            ),
            "got {error:?}"
        );
        assert_eq!(cannot_fetch.fetches.load(Ordering::SeqCst), 0);
    }

    /// A key the trusted service sends that cannot be parsed is the service's
    /// fault, not the node's: no ban.
    #[test_case::test_case("zz"; "invalid_hex")]
    #[test_case::test_case(&"00".repeat(47); "wrong_length")]
    #[test_case::test_case(&"00".repeat(48); "invalid_bls_point")]
    #[test_case::test_case(&format!("c0{}", "00".repeat(47)); "identity_bls_point")]
    #[tokio::test]
    async fn should_not_hold_a_malformed_key_from_the_quorum_service_against_the_node(key: &str) {
        let (base_url, service) = quorum_service(vec![
            ("/quorums", 200, current_list(SIGNING_QUORUM_HASH, key)),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        for _ in 0..2 {
            let error = verify(&sdk, request, response.clone())
                .await
                .expect_err("a malformed key verifies nothing");

            assert!(
                matches!(
                    error,
                    Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
                ),
                "got {error:?}"
            );
            assert!(!error.can_retry());
        }
        service.join().expect("quorum service");
    }

    /// A provider that reports a key but whose lookup still misses it broke
    /// its contract; the node that sent the proof is not banned for that.
    #[tokio::test]
    async fn should_not_hold_a_provider_that_forgets_a_fetched_key_against_the_node() {
        let forgetful = Counting::new(Forgetful::default());
        let sdk = network_sdk(Arc::clone(&forgetful));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the lookup still misses");

        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {error:?}"
        );
        assert!(!error.can_retry());
        assert_eq!(forgetful.lookups.load(Ordering::SeqCst), 2);
    }

    /// A provider that reports a key without a usable matching lookup, or
    /// fails its trusted source fetch.
    #[derive(Default)]
    struct Forgetful {
        fetch_error: bool,
        invalid_key: bool,
        fetched: AtomicBool,
    }

    impl ContextProvider for Forgetful {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if self.invalid_key && self.fetched.load(Ordering::SeqCst) {
                return Ok([0; 48]);
            }
            Err(ContextProviderError::InvalidQuorum(
                "not cached".to_string(),
            ))
        }

        fn fetch_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Option<QuorumKeyFuture> {
            if self.fetch_error {
                Some(Box::pin(async {
                    Err(ContextProviderError::Generic("source offline".to_string()))
                }))
            } else {
                self.fetched.store(true, Ordering::SeqCst);
                Some(Box::pin(async { Ok(Some([7u8; 48])) }))
            }
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    #[tokio::test]
    async fn should_display_provider_fetch_failures_without_debug_variant_formatting() {
        let provider = Counting::new(Forgetful {
            fetch_error: true,
            ..Default::default()
        });
        let sdk = network_sdk(provider);
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response).await.unwrap_err();

        assert!(
            matches!(error, Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(ref reason))
                if reason == &ContextProviderError::Generic("source offline".to_string()).to_string()),
            "got {error:?}"
        );
        assert!(!error.can_retry());
    }

    #[tokio::test]
    async fn should_not_blame_a_node_for_an_invalid_key_on_the_second_verification() {
        let provider = Counting::new(Forgetful {
            invalid_key: true,
            ..Default::default()
        });
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the fetched key is unusable");

        assert!(
            matches!(
                error,
                Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {error:?}"
        );
        assert!(
            !error.can_retry(),
            "an unusable provider key must not ban the responding node"
        );
        assert_eq!(provider.lookups.load(Ordering::SeqCst), 2);
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
    }

    fn recorded_height(response: &GetEpochsInfoResponse) -> u64 {
        match response.version.as_ref() {
            Some(EpochsVersion::V0(v0)) => v0.metadata.as_ref().expect("recorded metadata").height,
            None => panic!("recorded response is v0"),
        }
    }

    /// Key acquisition may cross the signed-time deadline on either path;
    /// only signed metadata already stale on arrival is blamed on the node.
    #[test_case::test_case(false, false; "fresh_on_arrival")]
    #[test_case::test_case(true, false; "stale_on_arrival")]
    #[test_case::test_case(false, true; "synchronous_fresh_on_arrival")]
    #[test_case::test_case(true, true; "synchronous_stale_on_arrival")]
    #[tokio::test]
    async fn should_judge_signed_time_when_the_response_arrives_before_key_acquisition(
        stale_on_arrival: bool,
        synchronous_refetch: bool,
    ) {
        let mut responses = vec![(
            "/quorums",
            200,
            current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
        )];
        if !synchronous_refetch {
            responses.push(("/previous", 200, empty_previous_list()));
        }
        let (base_url, service) = quorum_service(responses);
        let provider = Counting::new(
            trusted_provider(base_url).with_refetch_if_not_found(synchronous_refetch),
        );
        let mut sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let signed_time = match response.version.as_ref() {
            Some(EpochsVersion::V0(v0)) => v0.metadata.as_ref().expect("signed metadata").time_ms,
            None => panic!("recorded response is v0"),
        };
        let before = chrono::Utc::now().timestamp_millis() as u64;
        let age = before.abs_diff(signed_time);
        let tolerance = if stale_on_arrival {
            age.checked_sub(1_000).expect("recorded response is old")
        } else {
            age + 1_000
        };
        sdk.metadata_time_tolerance_ms = Some(tolerance);
        let deadline = if synchronous_refetch {
            &provider.finish_lookup_after_ms
        } else {
            &provider.finish_fetch_after_ms
        };
        deadline.store(before + 1_100, Ordering::SeqCst);

        let result = verify(&sdk, request, response).await;

        assert!(
            chrono::Utc::now().timestamp_millis() as u64 > signed_time + tolerance,
            "the signed time must have expired before key acquisition completes"
        );
        if stale_on_arrival {
            let error = result.expect_err("signed time was already stale on arrival");
            assert!(
                matches!(error, Error::StaleNode(StaleNodeError::Time { .. })),
                "got {error:?}"
            );
            assert!(
                error.can_retry(),
                "arrival-time staleness is node-attributed"
            );
        } else {
            assert!(result
                .expect("client key acquisition must not make a node stale")
                .is_some());
        }
        assert_eq!(
            provider.fetches.load(Ordering::SeqCst),
            usize::from(!synchronous_refetch)
        );
        assert_eq!(
            provider.lookups.load(Ordering::SeqCst),
            if synchronous_refetch { 1 } else { 2 }
        );
        service.join().expect("quorum service");
    }

    /// Other requests keep raising the SDK's height mark while one waits for
    /// a quorum key. The response that waited was fresh when it arrived, so it
    /// must be judged as of then; otherwise an honest node is banned for the
    /// client's own wait.
    #[tokio::test]
    async fn should_judge_a_response_that_waited_for_a_key_as_fresh_as_when_it_arrived() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        let height = recorded_height(&response);
        *provider.raise_on_fetch.lock().expect("raise lock") =
            Some((Arc::clone(&sdk.metadata_last_seen_height), height + 10));

        let epoch = verify(&sdk, request, response)
            .await
            .expect("the response was fresh when it arrived");

        assert!(epoch.is_some());
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        service.join().expect("quorum service");
    }

    /// Waiting for a key never makes a response that was already stale when
    /// it arrived acceptable.
    #[tokio::test]
    async fn should_still_reject_a_response_that_was_stale_when_it_arrived() {
        let (base_url, service) = quorum_service(vec![
            (
                "/quorums",
                200,
                current_list(SIGNING_QUORUM_HASH, &signing_quorum_key()),
            ),
            ("/previous", 200, empty_previous_list()),
        ]);
        let provider = Counting::new(trusted_provider(base_url));
        let sdk = network_sdk(Arc::clone(&provider));
        let (request, response) = recorded_epoch_fetch();
        sdk.metadata_last_seen_height
            .fetch_max(recorded_height(&response) + 10, Ordering::SeqCst);

        let error = verify(&sdk, request, response)
            .await
            .expect_err("the response was stale when it arrived");

        assert!(matches!(error, Error::StaleNode(_)), "got {error:?}");
        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        service.join().expect("quorum service");
    }

    fn indexed_receipt(
        transition: &StateTransition,
        recorded: WaitForStateTransitionResultResponse,
    ) -> (WaitForStateTransitionResultResponse, ResponseMetadata) {
        let Some(WaitVersion::V0(v0)) = recorded.version else {
            panic!("v0 wait");
        };
        let metadata = v0.metadata.expect("signed wait metadata");
        let Some(WaitResult::Proof(proof)) = v0.result else {
            panic!("proved wait");
        };
        // The receipt of the withdrawal in the block before the recorded one, on the recorded
        // chain, signed by the test quorum. A proof of a later block than the receipt's may be
        // of any block; one of the receipt's own height would have to be signed under this
        // fixture block's id, which the recorded proof is not.
        let transaction = transition.serialize_to_bytes().expect("withdrawal bytes");
        let transactions = [(transaction, 0, vec![], 123)];
        let mut header = block_fixtures::header_of(metadata.height - 1, &transactions);
        header.chain_id = metadata.chain_id.clone();
        let mut block = block_fixtures::owner_answer_of(header, &transactions, &[0]);
        let included = block.transactions.pop().expect("the withdrawal's paths");
        let answer = WaitForStateTransitionResultResponse {
            version: Some(WaitVersion::V1(WaitForStateTransitionResultResponseV1 {
                result: Some(WaitV1Result::Proof(proof)),
                metadata: Some(metadata.clone()),
                state_before_block: None,
                transaction_receipt: Some(TransactionReceipt {
                    code: 0,
                    result_data: included.result_data,
                    gas_used: included.gas_used,
                    block_proof: block.proof,
                    transaction_proof: included.proof,
                }),
                state_after_block: None,
            })),
        };
        (answer, metadata)
    }

    async fn check_wait_miss(indexed: bool) {
        let (transition, recorded, state_key, _) = recorded_withdrawal_wait();
        let (answer, version) = if indexed {
            (
                indexed_receipt(&transition, recorded).0,
                PlatformVersion::latest(),
            )
        } else {
            let Some(WaitVersion::V0(v0)) = &recorded.version else {
                panic!("v0 wait")
            };
            let version =
                PlatformVersion::get(v0.metadata.as_ref().unwrap().protocol_version).unwrap();
            (recorded, version)
        };
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(version)
            .with_time_tolerance(None)
            .build()
            .unwrap();
        let ([address, _], addresses) = responder_and_alternative();
        let SdkInstance::Mock { address_list, .. } = &mut sdk.inner else {
            panic!("mock SDK")
        };
        *address_list = addresses.clone();
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &default_wait_request(transition.transaction_id().unwrap(), version),
                &Ok(ExecutionResponse {
                    inner: answer,
                    address: address.clone(),
                    retries: 0,
                }),
            )
            .unwrap();
        let provider = ReceiptQuorumSource {
            state_key,
            receipt_key_cached: AtomicBool::new(false),
            forgotten: true,
        };
        if indexed {
            sdk.set_context_provider(provider).unwrap();
        } else {
            sdk.set_context_provider(SpvWithoutTheQuorum::new(
                SpvReadiness::Ready,
                SpvReadiness::Ready,
                true,
            ))
            .unwrap();
        }
        let settings = PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ban_failed_address: Some(true),
                ..Default::default()
            },
            ..Default::default()
        };
        let error = transition
            .wait_for_outcome(
                &sdk,
                StateTransitionProofGuarantee::AffectedState,
                Some(settings),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_hash, error: ContextProviderError::QuorumHistoryNotCovered(_), ..
        }) if (quorum_hash == block_fixtures::QUORUM_HASH) == indexed),
            "{error:?}"
        );
        assert_penalty(&addresses, &address, true);
    }

    #[tokio::test]
    async fn should_ban_a_node_naming_an_unknown_quorum_in_a_wait_answer() {
        check_wait_miss(false).await;
    }

    /// An honest node may attach an old indexed receipt to a current proof. The SDK cannot
    /// trust the answer's own height to exempt that receipt from the wait policy.
    #[tokio::test]
    async fn should_still_ban_a_node_for_an_indexed_receipt_signed_by_a_forgotten_quorum() {
        check_wait_miss(true).await;
    }

    /// The test quorum that signs receipt blocks, which the provider holds only once fetched,
    /// and the recorded state proof's quorum, which it holds from the start.
    struct ReceiptQuorumSource {
        forgotten: bool,
        state_key: [u8; 48],
        receipt_key_cached: AtomicBool,
    }

    impl ContextProvider for ReceiptQuorumSource {
        fn get_data_contract(
            &self,
            id: &Identifier,
            version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            CannotFetch.get_data_contract(id, version)
        }

        fn get_token_configuration(
            &self,
            id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            CannotFetch.get_token_configuration(id)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if quorum_hash != block_fixtures::QUORUM_HASH {
                return Ok(self.state_key);
            }
            if self.forgotten {
                return Err(ContextProviderError::QuorumHistoryNotCovered(
                    core_chain_locked_height,
                ));
            }
            if self.receipt_key_cached.load(Ordering::SeqCst) {
                Ok(block_fixtures::quorum_public_key(quorum_hash))
            } else {
                Err(ContextProviderError::InvalidQuorum(
                    "not cached".to_string(),
                ))
            }
        }

        fn fetch_quorum_public_key(
            &self,
            _quorum_type: u32,
            quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Option<QuorumKeyFuture> {
            if self.forgotten {
                return None;
            }
            self.receipt_key_cached.store(true, Ordering::SeqCst);
            let key = block_fixtures::quorum_public_key(quorum_hash);
            Some(Box::pin(async move { Ok(Some(key)) }))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// From protocol version 16 a single transition's wait is version 1, and the wait may fetch
    /// the quorum key of its receipt before it reads the state proof. Other requests can raise
    /// the SDK's height mark meanwhile: the answer was fresh when it arrived and is judged as of
    /// then. One that was already stale when it arrived is still refused.
    #[test_case::test_case(false; "fresh_on_arrival")]
    #[test_case::test_case(true; "stale_on_arrival")]
    #[tokio::test]
    async fn should_judge_a_wait_that_fetched_its_receipt_key_as_fresh_as_when_it_arrived(
        stale_on_arrival: bool,
    ) {
        let (transition, recorded, state_key, expected_balance) = recorded_withdrawal_wait();
        let (answer, metadata) = indexed_receipt(&transition, recorded);
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_time_tolerance(None)
            .with_height_tolerance(Some(1))
            .with_trusted_initial_height(metadata.height + if stale_on_arrival { 20 } else { 0 })
            .build()
            .expect("build mock wait SDK");
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &default_wait_request(
                    transition.transaction_id().expect("withdrawal id"),
                    PlatformVersion::latest(),
                ),
                &Ok(ExecutionResponse {
                    inner: answer,
                    address: "http://127.0.0.1:9000".parse().expect("mock address"),
                    retries: 0,
                }),
            )
            .expect("expect the wait");
        let provider = Counting::new(ReceiptQuorumSource {
            forgotten: false,
            state_key,
            receipt_key_cached: AtomicBool::new(false),
        });
        // Another request accepts a later block while the receipt's key is fetched
        *provider.raise_on_fetch.lock().expect("raise lock") = Some((
            Arc::clone(&sdk.metadata_last_seen_height),
            metadata.height + 10,
        ));
        sdk.set_context_provider(provider.clone())
            .expect("the test provider states no requirements");
        let settings = PutSettings {
            request_settings: RequestSettings {
                retries: Some(0),
                ..Default::default()
            },
            ..Default::default()
        };

        let result = transition
            .wait_for_outcome(
                &sdk,
                StateTransitionProofGuarantee::AffectedState,
                Some(settings),
            )
            .await;

        assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
        if stale_on_arrival {
            let error = result.expect_err("the answer was stale when it arrived");
            assert!(matches!(error, Error::StaleNode(_)), "got {error:?}");
            return;
        }
        let wait = result.expect("the answer was fresh when it arrived");
        assert_eq!(wait.metadata, metadata);
        assert_eq!(wait.receipt.expect("the verified receipt").code, 0);
        assert!(wait.is_execution_proved());
        let StateTransitionProofResult::VerifiedPartialIdentity(identity) = wait.outcome.result()
        else {
            panic!("withdrawal balance snapshot");
        };
        assert_eq!(identity.balance, Some(expected_balance));
    }
}
