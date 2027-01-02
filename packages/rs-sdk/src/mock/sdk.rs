//! Mocking mechanisms for Dash Platform SDK.
//!
//! See [MockDashPlatformSdk] for more details.
use super::MockResponse;
use crate::sdk::{verifier_version, ProofResponseMetadata};
use crate::{
    platform::{
        types::{evonode::EvoNode, identity::IdentityRequest},
        Fetch, FetchMany, Query,
    },
    sync::block_on,
    Error, Sdk,
};
use arc_swap::ArcSwapOption;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dapi_grpc::{
    mock::Mockable,
    platform::v0::{self as proto},
};
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::dashcore::Network;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::version::PlatformVersion;
use drive_proof_verifier::{FromProof, RefusalStateVerification, StateBeforeBlockVerification};
use rs_dapi_client::mock::MockError;
use rs_dapi_client::{
    mock::{Key, MockDapiClient},
    transport::TransportRequest,
    DapiClient, ExecutionResponse,
};
use std::{collections::BTreeMap, convert::identity, path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// Mechanisms to mock Dash Platform SDK.
///
/// This object is returned by [Sdk::mock()](crate::Sdk::mock()) and is used to define mock expectations.
///
/// Use [MockDashPlatformSdk::expect_fetch_many()] to define expectations for [FetchMany] requests
/// and [MockDashPlatformSdk::expect_fetch()] for [Fetch] requests.
///
/// ## Panics
///
/// Can panic on errors.
#[derive(Debug)]
pub struct MockDashPlatformSdk {
    from_proof_expectations: BTreeMap<Key, Vec<u8>>,
    /// The reading of the two state proofs a legacy wait stubs, by transaction id: the state
    /// the block left, its block and the state before it.
    pub(crate) batch_snapshots: BTreeMap<
        [u8; 32],
        (
            StateTransitionProofOutcome,
            ResponseMetadata,
            StateBeforeBlockVerification,
        ),
    >,
    /// The reading of the two state proofs around the block of a refusal that a wait stubs, by
    /// transaction id. The receipt and the block ids the pair names are still verified.
    pub(crate) refusal_states: BTreeMap<[u8; 32], RefusalStateVerification>,
    dapi: Arc<Mutex<MockDapiClient>>,
    sdk: ArcSwapOption<Sdk>,
    /// The block time the metadata of a response answered from an expectation reports
    /// ([Self::set_response_time_ms]); 0 unless set.
    response_time_ms: u64,
    /// The protocol version the metadata of a response answered from an expectation reports
    /// ([Self::set_response_protocol_version]); the latest unless set.
    response_protocol_version: u32,
    /// The block height the metadata of a response answered from an expectation reports
    /// ([Self::set_response_height]); 0 unless set.
    response_height: u64,
    /// The chain-locked Core height the metadata of a response answered from an expectation
    /// reports ([Self::set_response_core_chain_locked_height]); 0 unless set.
    response_core_chain_locked_height: u32,
    /// The block height the metadata of a response of one type answered from an expectation
    /// reports, by the type's name ([Self::set_response_height_of]), over `response_height`.
    response_heights_of: BTreeMap<&'static str, u64>,
    /// The block height the metadata of the response to one request answered from an
    /// expectation reports, by the request's key ([Self::set_response_height_for]), over
    /// `response_heights_of`.
    response_heights_for: BTreeMap<Key, u64>,
    /// The protocol version expectations registered now are encoded at, over the SDK's
    /// ([Self::encode_expectations_at]); `None` for the SDK's.
    encoding_version: Option<&'static PlatformVersion>,
}

impl MockDashPlatformSdk {
    /// Number of transport executions of this exact request, including failures.
    pub async fn request_count<R: Mockable>(&self, request: &R) -> usize {
        self.dapi.lock().await.request_count(request)
    }

    /// Expect a request that is not a proved fetch, such as a Core query, and
    /// answer it with `response`.
    pub(crate) async fn expect_request<R>(
        &mut self,
        request: &R,
        response: R::Response,
    ) -> Result<&mut Self, Error>
    where
        R: TransportRequest + Mockable,
        R::Response: Mockable,
    {
        self.dapi
            .lock()
            .await
            .expect(request, &Ok(mock_execution_response(response)))?;
        Ok(self)
    }

    /// Returns true when requests should use proofs.
    ///
    /// ## Panics
    ///
    /// Panics when sdk is not set during initialization.
    pub fn prove(&self) -> bool {
        if let Some(sdk) = self.sdk.load().as_ref() {
            sdk.prove()
        } else {
            panic!("sdk must be set when creating mock ")
        }
    }

    /// Create new mock SDK.
    ///
    /// ## Note
    ///
    /// You have to call [MockDashPlatformSdk::set_sdk()] to set sdk, otherwise Mock SDK will panic.
    pub(crate) fn new(dapi: Arc<Mutex<MockDapiClient>>) -> Self {
        Self {
            from_proof_expectations: Default::default(),
            batch_snapshots: Default::default(),
            refusal_states: Default::default(),
            dapi,
            sdk: ArcSwapOption::new(None),
            response_time_ms: 0,
            response_protocol_version: dpp::version::LATEST_VERSION,
            response_height: 0,
            response_core_chain_locked_height: 0,
            response_heights_of: BTreeMap::new(),
            response_heights_for: BTreeMap::new(),
            encoding_version: None,
        }
    }

    /// Encodes the expectations registered from now on at `version` instead of the SDK's own,
    /// until called again with `None`; their answers are still decoded at the SDK's version
    /// when a fetch reads them. For a test that prepares answers of a protocol version the
    /// SDK under test has not reached yet, without advancing it.
    #[cfg(test)]
    pub(crate) fn encode_expectations_at(
        &mut self,
        version: Option<&'static PlatformVersion>,
    ) -> &mut Self {
        self.encoding_version = version;
        self
    }

    /// Sets the block time, in milliseconds, the metadata of every response answered from an
    /// expectation reports, for code under test that reads the time a response was proved at.
    pub fn set_response_time_ms(&mut self, time_ms: u64) -> &mut Self {
        self.response_time_ms = time_ms;
        self
    }

    /// Sets the protocol version the metadata of every response answered from an expectation
    /// reports, for code under test that needs the SDK to learn a newer version at a chosen
    /// moment: the SDK ratchets to the version of the next response it verifies.
    pub fn set_response_protocol_version(&mut self, protocol_version: u32) -> &mut Self {
        self.response_protocol_version = protocol_version;
        self
    }

    /// Sets the block height the metadata of every response answered from an expectation
    /// reports, for code under test that reads the height a response was proved at.
    pub fn set_response_height(&mut self, height: u64) -> &mut Self {
        self.response_height = height;
        self
    }

    /// Sets the chain-locked Core height the metadata of every response answered from an
    /// expectation reports, for code under test that reads the Core height a response was
    /// proved at.
    pub fn set_response_core_chain_locked_height(&mut self, height: u32) -> &mut Self {
        self.response_core_chain_locked_height = height;
        self
    }

    /// Sets the block height the metadata of every response of type `O` answered from an
    /// expectation reports, over [Self::set_response_height]: for code under test that reads
    /// two kinds of responses proved at different heights.
    pub fn set_response_height_of<O>(&mut self, height: u64) -> &mut Self {
        self.response_heights_of
            .insert(std::any::type_name::<O>(), height);
        self
    }

    /// Sets the block height the metadata of the response to `query`, a fetch of `O` answered
    /// from an expectation, reports, over [Self::set_response_height_of]: for code under test
    /// that reads responses of one type proved at different heights.
    pub fn set_response_height_for<O: Fetch, Q: Query<<O as Fetch>::Query>>(
        &mut self,
        query: Q,
        height: u64,
    ) -> &mut Self {
        let (rich, _) = self
            .encode_rich_to_wire::<Q, <O as Fetch>::Query, <O as Fetch>::Request>(query, identity);
        self.response_heights_for.insert(Key::new(&rich), height);
        self
    }

    /// [Self::set_response_height_for] for the response to `query`, a fetch of many `O`
    /// answered from an expectation.
    pub fn set_response_height_for_many<K, O, Q, R>(&mut self, query: Q, height: u64) -> &mut Self
    where
        K: Ord,
        O: FetchMany<K, R>,
        Q: Query<<O as FetchMany<K, R>>::Query>,
        R: FromIterator<(K, Option<O>)>
            + MockResponse
            + FromProof<
                <O as FetchMany<K, R>>::Query,
                Request = <O as FetchMany<K, R>>::Query,
                Response = <<O as FetchMany<K, R>>::Request as TransportRequest>::Response,
            > + Sync
            + Send
            + Default,
    {
        let (rich, _) = self
            .encode_rich_to_wire::<Q, <O as FetchMany<K, R>>::Query, <O as FetchMany<K, R>>::Request>(
                query,
                <O as FetchMany<K, R>>::prepare_query,
            );
        self.response_heights_for.insert(Key::new(&rich), height);
        self
    }

    pub(crate) fn set_sdk(&mut self, sdk: Sdk) {
        self.sdk.store(Some(Arc::new(sdk)));
    }

    /// Returns the current `PlatformVersion` from the outer [`Sdk`]'s
    /// auto-detect-aware atomic. Both request-encode (`sdk.query_settings()`)
    /// and proof-decode (`parse_proof_with_metadata`) read through this
    /// single source, so a mock ratchet from response metadata is visible
    /// to both paths.
    ///
    /// ## Panics
    ///
    /// Panics when sdk is not set during initialization.
    pub(crate) fn version<'v>(&self) -> &'v PlatformVersion {
        if let Some(version) = self.encoding_version {
            return version;
        }
        if let Some(sdk) = self.sdk.load().as_ref() {
            sdk.version()
        } else {
            panic!("sdk must be set when creating mock ")
        }
    }

    /// Load all expectations from files in a directory asynchronously.
    ///
    /// See [MockDashPlatformSdk::load_expectations_sync()] for more details.
    #[deprecated(since = "1.4.0", note = "use load_expectations_sync")]
    pub async fn load_expectations<P: AsRef<std::path::Path> + Send + 'static>(
        &mut self,
        dir: P,
    ) -> Result<&mut Self, Error> {
        self.load_expectations_sync(dir)
    }

    /// Load all expectations from files in a directory.
    ///
    ///
    /// By default, mock expectations are loaded when Sdk is built with [SdkBuilder::build()](crate::SdkBuilder::build()).
    /// This function can be used to load expectations after the Sdk is created, or use alternative location.
    /// Expectation files must be prefixed with [DapiClient::DUMP_FILE_PREFIX] and
    /// have `.json` extension.
    pub fn load_expectations_sync<P: AsRef<std::path::Path>>(
        &mut self,
        dir: P,
    ) -> Result<&mut Self, Error> {
        let prefix = DapiClient::DUMP_FILE_PREFIX;

        let entries = dir.as_ref().read_dir().map_err(|e| {
            Error::Config(format!(
                "cannot load mock expectations from {}: {}",
                dir.as_ref().display(),
                e
            ))
        })?;

        let files: Vec<PathBuf> = entries
            .into_iter()
            .filter_map(|x| x.ok())
            .filter(|f| {
                f.file_type().is_ok_and(|t| t.is_file())
                    && f.file_name().to_string_lossy().starts_with(prefix)
                    && f.file_name().to_string_lossy().ends_with(".json")
            })
            .map(|f| f.path())
            .collect();

        let mut dapi = block_on(self.dapi.clone().lock_owned())?;

        for filename in &files {
            let basename = filename.file_name().unwrap().to_str().unwrap();
            let request_type = basename.split('_').nth(1).unwrap_or_default();

            match request_type {
                "GetDocumentsRequest" => {
                    load_expectation::<proto::GetDocumentsRequest>(&mut dapi, filename)?
                }
                "GetEpochsInfoRequest" => {
                    load_expectation::<proto::GetEpochsInfoRequest>(&mut dapi, filename)?
                }
                "GetDataContractRequest" => {
                    load_expectation::<proto::GetDataContractRequest>(&mut dapi, filename)?
                }
                "GetDataContractsRequest" => {
                    load_expectation::<proto::GetDataContractsRequest>(&mut dapi, filename)?
                }
                "GetDataContractsByRangeRequest" => {
                    load_expectation::<proto::GetDataContractsByRangeRequest>(&mut dapi, filename)?
                }
                "GetDataContractsLatestVersionsRequest" => load_expectation::<
                    proto::GetDataContractsLatestVersionsRequest,
                >(&mut dapi, filename)?,
                "GetDataContractHistoryRequest" => {
                    load_expectation::<proto::GetDataContractHistoryRequest>(&mut dapi, filename)?
                }
                "GetContractGroupInfoRequest" => {
                    load_expectation::<proto::GetContractGroupInfoRequest>(&mut dapi, filename)?
                }
                "GetContractGroupMembersRequest" => {
                    load_expectation::<proto::GetContractGroupMembersRequest>(&mut dapi, filename)?
                }
                "GetContractGroupsForContractRequest" => load_expectation::<
                    proto::GetContractGroupsForContractRequest,
                >(&mut dapi, filename)?,
                "GetContractModerationStatusRequest" => load_expectation::<
                    proto::GetContractModerationStatusRequest,
                >(&mut dapi, filename)?,
                "GetContractModerationEntriesRequest" => load_expectation::<
                    proto::GetContractModerationEntriesRequest,
                >(&mut dapi, filename)?,
                "GetContractDocumentRemovalsRequest" => load_expectation::<
                    proto::GetContractDocumentRemovalsRequest,
                >(&mut dapi, filename)?,
                "GetContractTeamActionsRequest" => {
                    load_expectation::<proto::GetContractTeamActionsRequest>(&mut dapi, filename)?
                }
                "GetContractTeamActionSignersRequest" => load_expectation::<
                    proto::GetContractTeamActionSignersRequest,
                >(&mut dapi, filename)?,
                "GetContractModerationActionCountsRequest" => {
                    load_expectation::<proto::GetContractModerationActionCountsRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetContractExecutionRequest" => {
                    load_expectation::<proto::GetContractExecutionRequest>(&mut dapi, filename)?
                }
                "GetContractFeePotsRequest" => {
                    load_expectation::<proto::GetContractFeePotsRequest>(&mut dapi, filename)?
                }
                "GetContractFeeShareHoldingRequest" => load_expectation::<
                    proto::GetContractFeeShareHoldingRequest,
                >(&mut dapi, filename)?,
                "GetContractFeeShareHoldersRequest" => load_expectation::<
                    proto::GetContractFeeShareHoldersRequest,
                >(&mut dapi, filename)?,
                "GetContractFeeShareOffersRequest" => load_expectation::<
                    proto::GetContractFeeShareOffersRequest,
                >(&mut dapi, filename)?,
                "GetYesNoVotePollStateRequest" => {
                    load_expectation::<proto::GetYesNoVotePollStateRequest>(&mut dapi, filename)?
                }
                "GetMasternodeYesNoVoteRequest" => {
                    load_expectation::<proto::GetMasternodeYesNoVoteRequest>(&mut dapi, filename)?
                }
                "GetEmergencySwitchesRequest" => {
                    load_expectation::<proto::GetEmergencySwitchesRequest>(&mut dapi, filename)?
                }
                "GetEmergencySwitchFlipsRequest" => {
                    load_expectation::<proto::GetEmergencySwitchFlipsRequest>(&mut dapi, filename)?
                }
                "GetPrivateDocumentEntriesRequest" => load_expectation::<
                    proto::GetPrivateDocumentEntriesRequest,
                >(&mut dapi, filename)?,
                "GetOwnerTransactionsInBlockRequest" => load_expectation::<
                    proto::GetOwnerTransactionsInBlockRequest,
                >(&mut dapi, filename)?,
                "GetBlocksRequest" => {
                    load_expectation::<proto::GetBlocksRequest>(&mut dapi, filename)?
                }
                "GetRecentStateTransitionStatusRequest" => load_expectation::<
                    proto::GetRecentStateTransitionStatusRequest,
                >(&mut dapi, filename)?,
                "GetDocumentHistoryRequest" => {
                    load_expectation::<proto::GetDocumentHistoryRequest>(&mut dapi, filename)?
                }
                "IdentityRequest" => load_expectation::<IdentityRequest>(&mut dapi, filename)?,
                "GetIdentityRequest" => {
                    load_expectation::<proto::GetIdentityRequest>(&mut dapi, filename)?
                }

                "GetIdentityBalanceRequest" => {
                    load_expectation::<proto::GetIdentityBalanceRequest>(&mut dapi, filename)?
                }
                "GetIdentityContractNonceRequest" => {
                    load_expectation::<proto::GetIdentityContractNonceRequest>(&mut dapi, filename)?
                }
                "GetIdentityBalanceAndRevisionRequest" => load_expectation::<
                    proto::GetIdentityBalanceAndRevisionRequest,
                >(&mut dapi, filename)?,
                "GetAddressInfoRequest" => {
                    load_expectation::<proto::GetAddressInfoRequest>(&mut dapi, filename)?
                }
                "GetAddressesInfosRequest" => {
                    load_expectation::<proto::GetAddressesInfosRequest>(&mut dapi, filename)?
                }
                "GetAddressesPublicKeysRequest" => {
                    load_expectation::<proto::GetAddressesPublicKeysRequest>(&mut dapi, filename)?
                }
                "GetIdentityKeysRequest" => {
                    load_expectation::<proto::GetIdentityKeysRequest>(&mut dapi, filename)?
                }
                "GetProtocolVersionUpgradeStateRequest" => load_expectation::<
                    proto::GetProtocolVersionUpgradeStateRequest,
                >(&mut dapi, filename)?,
                "GetProtocolVersionUpgradeVoteStatusRequest" => {
                    load_expectation::<proto::GetProtocolVersionUpgradeVoteStatusRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetContestedResourcesRequest" => {
                    load_expectation::<proto::GetContestedResourcesRequest>(&mut dapi, filename)?
                }
                "GetContestedResourceVoteStateRequest" => load_expectation::<
                    proto::GetContestedResourceVoteStateRequest,
                >(&mut dapi, filename)?,
                "GetContestedResourceVotersForIdentityRequest" => {
                    load_expectation::<proto::GetContestedResourceVotersForIdentityRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetContestedResourceIdentityVotesRequest" => {
                    load_expectation::<proto::GetContestedResourceIdentityVotesRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetVotePollsByEndDateRequest" => {
                    load_expectation::<proto::GetVotePollsByEndDateRequest>(&mut dapi, filename)?
                }
                "GetPrefundedSpecializedBalanceRequest" => load_expectation::<
                    proto::GetPrefundedSpecializedBalanceRequest,
                >(&mut dapi, filename)?,
                "GetPathElementsRequest" => {
                    load_expectation::<proto::GetPathElementsRequest>(&mut dapi, filename)?
                }
                "GetTotalCreditsInPlatformRequest" => load_expectation::<
                    proto::GetTotalCreditsInPlatformRequest,
                >(&mut dapi, filename)?,
                "GetIdentityKeysRemainingBudgetsRequest" => load_expectation::<
                    proto::GetIdentityKeysRemainingBudgetsRequest,
                >(&mut dapi, filename)?,
                "GetIdentityTokenBalancesRequest" => {
                    load_expectation::<proto::GetIdentityTokenBalancesRequest>(&mut dapi, filename)?
                }
                "GetIdentitiesTokenBalancesRequest" => load_expectation::<
                    proto::GetIdentitiesTokenBalancesRequest,
                >(&mut dapi, filename)?,
                "GetIdentityTokenInfosRequest" => {
                    load_expectation::<proto::GetIdentityTokenInfosRequest>(&mut dapi, filename)?
                }
                "GetIdentitiesTokenInfosRequest" => {
                    load_expectation::<proto::GetIdentitiesTokenInfosRequest>(&mut dapi, filename)?
                }
                "GetTokenStatusesRequest" => {
                    load_expectation::<proto::GetTokenStatusesRequest>(&mut dapi, filename)?
                }
                "GetTokenTotalSupplyRequest" => {
                    load_expectation::<proto::GetTokenTotalSupplyRequest>(&mut dapi, filename)?
                }
                "GetGroupInfoRequest" => {
                    load_expectation::<proto::GetGroupInfoRequest>(&mut dapi, filename)?
                }
                "GetGroupInfosRequest" => {
                    load_expectation::<proto::GetGroupInfosRequest>(&mut dapi, filename)?
                }
                "GetGroupActionsRequest" => {
                    load_expectation::<proto::GetGroupActionsRequest>(&mut dapi, filename)?
                }
                "GetGroupActionSignersRequest" => {
                    load_expectation::<proto::GetGroupActionSignersRequest>(&mut dapi, filename)?
                }
                "BroadcastStateTransitionRequest" => {
                    load_expectation::<proto::BroadcastStateTransitionRequest>(&mut dapi, filename)?
                }
                "WaitForStateTransitionResultRequest" => load_expectation::<
                    proto::WaitForStateTransitionResultRequest,
                >(&mut dapi, filename)?,
                "EvoNode" => load_expectation::<EvoNode>(&mut dapi, filename)?,
                "GetTokenDirectPurchasePricesRequest" => load_expectation::<
                    proto::GetTokenDirectPurchasePricesRequest,
                >(&mut dapi, filename)?,
                "GetTokenPerpetualDistributionLastClaimRequest" => {
                    load_expectation::<proto::GetTokenPerpetualDistributionLastClaimRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetTokenPreProgrammedDistributionsRequest" => {
                    load_expectation::<proto::GetTokenPreProgrammedDistributionsRequest>(
                        &mut dapi, filename,
                    )?
                }
                "GetAddressesTrunkStateRequest" => {
                    load_expectation::<proto::GetAddressesTrunkStateRequest>(&mut dapi, filename)?
                }
                "GetAssetLockOutpointInfoRequest" => {
                    load_expectation::<proto::GetAssetLockOutpointInfoRequest>(&mut dapi, filename)?
                }
                _ => {
                    return Err(Error::Config(format!(
                        "unknown request type {} in {}, missing match arm in load_expectations?",
                        request_type,
                        filename.display()
                    )))
                }
            };
        }

        Ok(self)
    }

    /// Expect a [Fetch] request and return provided object.
    ///
    /// This method is used to define mock expectations for [Fetch] requests.
    ///
    /// ## Generic Parameters
    ///
    /// - `O`: Type of the object that will be returned in response to the query. Must implement [Fetch] and [MockResponse].
    /// - `Q`: Type of the query that will be sent to Platform. Must implement [Query].
    ///
    /// ## Arguments
    ///
    /// - `query`: Query that will be sent to Platform.
    /// - `object`: Object that will be returned in response to `query`, or None if the object is expected to not exist.
    ///
    /// ## Returns
    ///
    /// * Reference to self on success, to allow chaining
    /// * Error when expectation cannot be set or is already defined for this request
    ///
    /// ## Panics
    ///
    /// Can panic on errors.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// # let r = tokio::runtime::Runtime::new().unwrap();
    /// #
    /// # r.block_on(async {
    ///     use dash_sdk::{Sdk, platform::{Identity, Fetch, dpp::identity::accessors::IdentityGettersV0}};
    ///
    ///     let mut api = Sdk::new_mock();
    ///     // Define expected response
    ///     let expected: Identity = Identity::random_identity(1, None, api.version())
    ///         .expect("create expected identity");
    ///     // Define query that will be sent
    ///     let query = expected.id();
    ///     // Expect that in response to `query`, `expected` will be returned
    ///     api.mock().expect_fetch(query, Some(expected.clone())).await.unwrap();
    ///
    ///     // Fetch the identity
    ///     let retrieved = dpp::prelude::Identity::fetch(&api, query)
    ///         .await
    ///         .unwrap()
    ///         .expect("object should exist");
    ///
    ///     // Check that the identity is the same as expected
    ///     assert_eq!(retrieved, expected);
    /// # });
    /// ```
    pub async fn expect_fetch<O: Fetch + MockResponse, Q: Query<<O as Fetch>::Query>>(
        &mut self,
        query: Q,
        object: Option<O>,
    ) -> Result<&mut Self, Error>
    where
        <<O as Fetch>::Request as TransportRequest>::Response: Default,
    {
        let (rich, wire) = self
            .encode_rich_to_wire::<Q, <O as Fetch>::Query, <O as Fetch>::Request>(query, identity);
        self.expect(&rich, wire, object).await?;

        Ok(self)
    }

    /// Remove previously defined expectation for a [Fetch] request.
    ///
    /// Returns `true` if any expectation was removed.
    pub async fn remove_fetch_expectation<O, Q>(&mut self, query: Q) -> bool
    where
        O: Fetch,
        Q: Query<<O as Fetch>::Query>,
    {
        let (rich, wire) = self
            .encode_rich_to_wire::<Q, <O as Fetch>::Query, <O as Fetch>::Request>(query, identity);
        self.remove(&rich, wire).await
    }

    /// Expect a [FetchMany] request and return provided object.
    ///
    /// This method is used to define mock expectations for [FetchMany] requests.
    ///
    /// ## Generic Parameters
    ///
    /// - `O`: Type of the object that will be returned in response to the query.
    ///   Must implement [FetchMany].
    /// - `Q`: Type of the query that will be sent to Platform. Must implement [Query].
    /// - `R`: Collection type for the results. Must implement [MockResponse].
    ///
    /// ## Arguments
    ///
    /// - `query`: Query that will be sent to Platform.
    /// - `objects`: Collection of objects that will be returned in response to `query`, or None if no objects are expected.
    ///
    /// ## Returns
    ///
    /// * Reference to self on success, to allow chaining
    /// * Error when expectation cannot be set or is already defined for this request
    ///
    /// ## Panics
    ///
    /// Can panic on errors.
    ///
    /// ## Example
    ///
    /// Usage example is similar to
    /// [MockDashPlatformSdk::expect_fetch()], but the expected
    /// object must be a vector of objects.
    pub async fn expect_fetch_many<
        K: Ord,
        O: FetchMany<K, R>,
        Q: Query<<O as FetchMany<K, R>>::Query>,
        R,
    >(
        &mut self,
        query: Q,
        objects: Option<R>,
    ) -> Result<&mut Self, Error>
    where
        R: FromIterator<(K, Option<O>)>
            + MockResponse
            + FromProof<
                <O as FetchMany<K, R>>::Query,
                Request = <O as FetchMany<K, R>>::Query,
                Response = <<O as FetchMany<K, R>>::Request as TransportRequest>::Response,
            > + Sync
            + Send
            + Default,
        <<O as FetchMany<K, R>>::Request as TransportRequest>::Response: Default,
    {
        let (rich, wire) = self
            .encode_rich_to_wire::<Q, <O as FetchMany<K, R>>::Query, <O as FetchMany<K, R>>::Request>(
                query,
                <O as FetchMany<K, R>>::prepare_query,
            );
        self.expect(&rich, wire, objects).await?;

        Ok(self)
    }

    /// Convert the user-facing query to its rich form (`R`), prepare the owned
    /// value, then encode its wire form (`W`) using the SDK's current `QuerySettings`.
    /// Return `(rich, wire)` for proof and DAPI mock expectation keys.
    ///
    /// ## Panics
    ///
    /// INTENTIONAL(SEC-001): test-harness fail-fast — encoder errors
    /// for V1-only `DocumentQuery` features against a V0
    /// `PlatformVersion` crash the test setup loudly rather than
    /// silently propagate. Panics also if `set_sdk` was not called.
    fn encode_rich_to_wire<Q, R, W>(&self, query: Q, prepare: impl FnOnce(R) -> R) -> (R, W)
    where
        Q: Query<R>,
        R: Query<W> + Mockable,
        W: TransportRequest,
    {
        let sdk_guard = self.sdk.load();
        let sdk = sdk_guard
            .as_ref()
            .expect("sdk must be set when creating mock");
        let settings = sdk.query_settings();
        let rich: R = prepare(query.query(&settings).expect("query must be correct"));
        let wire: W = rich.query(&settings).expect("wire encoding must succeed");
        (rich, wire)
    }

    /// Remove a [FetchMany] expectation set with [`Self::expect_fetch_many`], so that another can be
    /// set for the same query. Returns whether there was one.
    pub async fn remove_fetch_many_expectation<K: Ord, O: FetchMany<K, R>, Q, R>(
        &mut self,
        query: Q,
    ) -> bool
    where
        Q: Query<<O as FetchMany<K, R>>::Query>,
        R: FromIterator<(K, Option<O>)>
            + MockResponse
            + FromProof<
                <O as FetchMany<K, R>>::Query,
                Request = <O as FetchMany<K, R>>::Query,
                Response = <<O as FetchMany<K, R>>::Request as TransportRequest>::Response,
            > + Sync
            + Send
            + Default,
    {
        let (rich, wire) = self
            .encode_rich_to_wire::<Q, <O as FetchMany<K, R>>::Query, <O as FetchMany<K, R>>::Request>(
                query,
                <O as FetchMany<K, R>>::prepare_query,
            );
        self.remove(&rich, wire).await
    }

    /// Save expectations for a request.
    ///
    /// `rich_request` is the user-facing query (what [`FromProof`] binds to) and seeds
    /// the proof-mock cache key. `wire_request` is the proto that flows over the wire
    /// and seeds the DAPI executor mock. For non-versioned operations both arguments
    /// are the same value; for documents the rich form is [`DocumentQuery`] and the
    /// wire is [`GetDocumentsRequest`].
    async fn expect<R: Mockable + std::fmt::Debug, W: TransportRequest, O: MockResponse>(
        &mut self,
        rich_request: &R,
        wire_request: W,
        returned_object: Option<O>,
    ) -> Result<(), Error>
    where
        W::Response: Default,
    {
        let key = Key::new(rich_request);

        if self.from_proof_expectations.contains_key(&key) {
            return Err(MockError::MockExpectationConflict(format!(
                "proof expectation key {} already defined for {} request: {:?}",
                key,
                std::any::type_name::<R>(),
                rich_request
            ))
            .into());
        }

        self.from_proof_expectations
            .insert(key, returned_object.mock_serialize(self));

        let mut dapi_guard = self.dapi.lock().await;
        dapi_guard.expect(
            &wire_request,
            &Ok(mock_execution_response(Default::default())),
        )?;

        Ok(())
    }

    /// Remove expectations for a request.
    async fn remove<R: Mockable, W: TransportRequest>(
        &mut self,
        rich_request: &R,
        wire_request: W,
    ) -> bool {
        let key = Key::new(rich_request);
        let removed_from_proof = self.from_proof_expectations.remove(&key).is_some();

        let mut dapi_guard = self.dapi.lock().await;
        let removed_from_dapi = dapi_guard.remove(&wire_request);

        removed_from_proof || removed_from_dapi
    }

    /// Wrapper around [FromProof] that uses mock expectations, falling back to [FromProof] if no expectation is found.
    ///
    /// The flag is `true` when an expectation answered, so the metadata was made up
    /// rather than verified.
    #[allow(clippy::type_complexity)]
    pub(crate) fn parse_proof_with_metadata<I, O: FromProof<I>>(
        &self,
        request: O::Request,
        response: O::Response,
        platform_version: &'static PlatformVersion,
    ) -> Result<((Option<O>, ResponseMetadata, Proof), bool), drive_proof_verifier::Error>
    where
        O::Request: Mockable,
        O::Response: ProofResponseMetadata,
        Option<O>: MockResponse,
        // O: FromProof<<O as FromProof<I>>::Request>,
    {
        let key = Key::new(&request);

        let data = match self.from_proof_expectations.get(&key) {
            // Report the latest protocol version unless set, so the proof path's ratchet
            // (`maybe_update_protocol_version`) fires as it would against a real
            // network; `default()` reports 0, which the ratchet ignores.
            Some(d) => (
                (
                    Option::<O>::mock_deserialize(self, d),
                    ResponseMetadata {
                        protocol_version: self.response_protocol_version,
                        time_ms: self.response_time_ms,
                        height: self
                            .response_heights_for
                            .get(&key)
                            .or_else(|| self.response_heights_of.get(std::any::type_name::<O>()))
                            .copied()
                            .unwrap_or(self.response_height),
                        core_chain_locked_height: self.response_core_chain_locked_height,
                        ..Default::default()
                    },
                    Proof::default(),
                ),
                true,
            ),
            None => {
                let platform_version = verifier_version(
                    platform_version,
                    response.response_metadata()?.protocol_version,
                );
                let provider = self.context_provider()
                    .ok_or(ContextProviderError::InvalidQuorum(
                        "expectation not found and quorum info provider not initialized with sdk.mock().quorum_info_dir()".to_string()
                    ))?;
                (
                    O::maybe_from_proof_with_metadata(
                        request,
                        response,
                        Network::Regtest,
                        platform_version,
                        &provider,
                    )?,
                    false,
                )
            }
        };

        Ok(data)
    }
    /// Return context provider implementation defined for upstream Sdk object.
    fn context_provider(&self) -> Option<impl ContextProvider> {
        if let Some(sdk) = self.sdk.load_full() {
            sdk.clone().context_provider()
        } else {
            None
        }
    }
}

/// Load expectation from file and save it to `dapi_guard` mock Dapi client.
///
/// This function is used to load expectations from files in a directory.
/// It is implemented without reference to the `MockDashPlatformSdk` object
/// to make it easier to use in async context.
fn load_expectation<T: TransportRequest>(
    dapi_guard: &mut OwnedMutexGuard<MockDapiClient>,
    path: &PathBuf,
) -> Result<(), Error> {
    let _ = dapi_guard.load::<T, _>(path).map_err(|e| {
        Error::Config(format!(
            "cannot load mock expectations from {}: {}",
            path.display(),
            e
        ))
    })?;
    Ok(())
}

/// A transport answer from the mock DAPI client carrying `inner`.
fn mock_execution_response<T>(inner: T) -> ExecutionResponse<T> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1".parse().expect("failed to parse address"),
    }
}

#[cfg(test)]
mod recording_tests {
    use super::*;
    use crate::SdkBuilder;
    use dapi_grpc::tonic::metadata::MetadataValue;
    use dapi_grpc::tonic::{ConnectError, Status};
    use rs_dapi_client::transport::TransportError;
    use rs_dapi_client::DumpData;
    use rs_dapi_client::{DapiClientError, DapiRequestExecutor, ExecutionError, RequestSettings};
    use std::io;

    #[tokio::test(flavor = "multi_thread")]
    async fn should_preserve_recorded_submission_classification_through_sdk_loaders() {
        let connector = Status::from_error(Box::new(ConnectError(Box::new(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "connection refused",
        )))));
        let mut refusal = Status::unavailable("application refusal");
        refusal.metadata_mut().insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(&[1]),
        );
        for status in [connector, refusal] {
            for possibly_accepted in [false, true] {
                let request = proto::BroadcastStateTransitionRequest::default();
                let directory = tempfile::tempdir().unwrap();
                let dump = DumpData::new(
                    &request,
                    &Err(ExecutionError {
                        inner: DapiClientError::Transport(TransportError::Grpc(status.clone())),
                        possibly_accepted,
                        address: None,
                        retries: 0,
                    }),
                );
                dump.save(&directory.path().join(dump.filename().unwrap()))
                    .unwrap();
                for builder in [false, true] {
                    let sdk = if builder {
                        SdkBuilder::new_mock()
                            .with_dump_dir(directory.path())
                            .build()
                            .unwrap()
                    } else {
                        let mut sdk = Sdk::new_mock();
                        sdk.mock().load_expectations_sync(directory.path()).unwrap();
                        sdk
                    };
                    let error = sdk
                        .mock_dapi()
                        .lock()
                        .await
                        .execute(request.clone(), RequestSettings::default())
                        .await
                        .unwrap_err();
                    assert_eq!(error.possibly_accepted, possibly_accepted);
                }
            }
        }
    }
}
