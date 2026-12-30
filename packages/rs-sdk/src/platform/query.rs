//! Query trait representing criteria for fetching data from Platform.
//!
//! [Query] trait is used to specify individual objects as well as search criteria for fetching multiple objects from Platform.
use super::types::epoch::EpochQuery;
use super::types::evonode::EvoNode;
use crate::error::Error;
use crate::platform::documents::document_history_query::DocumentHistoryQuery;
use crate::platform::documents::document_query::DocumentQuery;
use dapi_grpc::mock::Mockable;
use dapi_grpc::platform::v0::get_contested_resource_identity_votes_request::GetContestedResourceIdentityVotesRequestV0;
use dapi_grpc::platform::v0::get_contested_resource_voters_for_identity_request::GetContestedResourceVotersForIdentityRequestV0;
use dapi_grpc::platform::v0::get_contested_resources_request::GetContestedResourcesRequestV0;
use dapi_grpc::platform::v0::get_current_quorums_info_request::GetCurrentQuorumsInfoRequestV0;
use dapi_grpc::platform::v0::get_evonodes_proposed_epoch_blocks_by_ids_request::GetEvonodesProposedEpochBlocksByIdsRequestV0;
use dapi_grpc::platform::v0::get_evonodes_proposed_epoch_blocks_by_range_request::GetEvonodesProposedEpochBlocksByRangeRequestV0;
use dapi_grpc::platform::v0::get_path_elements_request::GetPathElementsRequestV0;
use dapi_grpc::platform::v0::get_status_request::GetStatusRequestV0;
use dapi_grpc::platform::v0::get_total_credits_in_platform_request::GetTotalCreditsInPlatformRequestV0;
use dapi_grpc::platform::v0::{
    self as proto, get_address_info_request, get_addresses_infos_request,
    get_addresses_trunk_state_request, get_current_quorums_info_request, get_identity_keys_request,
    get_identity_keys_request::GetIdentityKeysRequestV0, get_path_elements_request,
    get_total_credits_in_platform_request, AllKeys, GetAddressInfoRequest,
    GetAddressesInfosRequest, GetAddressesTrunkStateRequest, GetContestedResourceVoteStateRequest,
    GetContestedResourceVotersForIdentityRequest, GetContestedResourcesRequest,
    GetCurrentQuorumsInfoRequest, GetEpochsInfoRequest, GetEvonodesProposedEpochBlocksByIdsRequest,
    GetEvonodesProposedEpochBlocksByRangeRequest, GetIdentityKeysRequest, GetPathElementsRequest,
    GetProtocolVersionUpgradeStateRequest, GetProtocolVersionUpgradeVoteStatusRequest,
    GetTotalCreditsInPlatformRequest, KeyRequestType,
};
use dapi_grpc::platform::v0::{
    get_most_recent_shielded_anchor_request, get_shielded_anchors_request,
    get_shielded_encrypted_notes_request, get_shielded_notes_count_request,
    get_shielded_nullifiers_request, get_shielded_pool_state_request, get_status_request,
    GetContestedResourceIdentityVotesRequest, GetMostRecentShieldedAnchorRequest,
    GetPrefundedSpecializedBalanceRequest, GetShieldedAnchorsRequest,
    GetShieldedEncryptedNotesRequest, GetShieldedNotesCountRequest, GetShieldedNullifiersRequest,
    GetShieldedPoolStateRequest, GetStatusRequest, GetTokenDirectPurchasePricesRequest,
    GetTokenPerpetualDistributionLastClaimRequest, GetVotePollsByEndDateRequest, SpecificKeys,
};
use dpp::address_funds::PlatformAddress;
use dpp::dashcore_rpc::dashcore::ProTxHash;
use dpp::identity::KeyID;
use dpp::version::PlatformVersionError;
use dpp::{block::epoch::EpochIndex, prelude::Identifier};
use drive::query::contested_resource_votes_given_by_identity_query::ContestedResourceVotesGivenByIdentityQuery;
use drive::query::vote_poll_contestant_votes_query::ContestedDocumentVotePollVotesDriveQuery;
use drive::query::vote_poll_vote_state_query::ContestedDocumentVotePollDriveQuery;
use drive::query::vote_polls_by_document_type_query::VotePollsByDocumentTypeQuery;
use drive::query::{DriveDocumentQuery, VotePollsByEndDateDriveQuery};
use drive_proof_verifier::from_request::TryFromRequest;
use drive_proof_verifier::types::{
    KeysInPath, NoParamQuery, ShieldedEncryptedNotesQuery, ShieldedNullifiersQuery,
    TokenShieldedEncryptedNotesQuery, TokenShieldedNullifiersQuery, TokenShieldedPoolQuery,
};
use rs_dapi_client::transport::TransportRequest;
use std::collections::BTreeSet;
use std::fmt::Debug;

/// Default limit of epoch records returned by Platform.
pub const DEFAULT_EPOCH_QUERY_LIMIT: u32 = 100;
/// Default limit of masternode voting records returned by Platform.
pub const DEFAULT_NODES_VOTING_LIMIT: u32 = 100;

/// Trait implemented by objects that can be used as queries.
///
/// [Query] trait is used to specify criteria for fetching data from Platform.
/// It can be used to specify individual objects as well as search criteria for fetching multiple objects from Platform.
///
/// Some examples of queries include:
///
/// 1. [`Identifier`] - fetches an object by its identifier; implemented for
///    [Identity](dpp::prelude::Identity), [DataContract](dpp::prelude::DataContract) and [Document](dpp::document::Document).
/// 2. [`DocumentQuery`] - fetches [Document](dpp::document::Document) based on search conditions; see
///    [query syntax documentation](https://docs.dash.org/projects/platform/en/stable/docs/reference/query-syntax.html)
///    for more details.
///
/// ## Example
///
/// To fetch individual [Identity](dpp::prelude::Identity) object by its [`Identifier`],
/// you just need to create it and use [Fetch](crate::platform::Fetch)
/// or [FetchMany](crate::platform::FetchMany) trait:
///
/// ```rust
/// use dash_sdk::{Sdk, platform::{Query, Identifier, Fetch, Identity}};
///
/// # const SOME_IDENTIFIER : [u8; 32] = [0; 32];
/// let sdk = Sdk::new_mock();
/// let query = Identifier::new(SOME_IDENTIFIER);
/// let identity = Identity::fetch(&sdk, query);
/// ```
///
/// As [`Identifier`] implements [Query], the `query` variable in the code
/// above can be used as a parameter for [Fetch::fetch()](crate::platform::Fetch::fetch())
/// and [FetchMany::fetch_many()](crate::platform::FetchMany::fetch_many()) methods.
pub trait Query<T: Mockable>: Send + Debug + Clone {
    /// Convert the query into a wire-shape [`TransportRequest`].
    ///
    /// # Arguments
    ///
    /// * `settings` - A [`QuerySettings`](crate::platform::QuerySettings) borrowing the encoder
    ///   inputs from the SDK: protocol version (used by encoders that pick wire shapes
    ///   per version — today only [`DocumentQuery`]'s V0/V1 split) and the `prove` flag.
    ///   Construct from an SDK via
    ///   [`Sdk::query_settings`](crate::Sdk::query_settings), or directly in unit tests
    ///   that want to exercise the encoder without spinning up an `Sdk`.
    ///
    /// # Returns
    /// On success, this method yields an instance of the `TransportRequest` type (`T`).
    /// On failure, it yields an [`Error`].
    fn query(&self, settings: &crate::platform::QuerySettings<'_>) -> Result<T, Error>;

    /// The protocol version from which every node serves the request this query encodes
    /// to, or `None` when every node serves it.
    ///
    /// The fetch paths refuse a request the network is not proven to serve, without sending
    /// it ([`Error::ProtocolVersionNotActive`]): nodes below the version would answer a
    /// different question or refuse it in a way that gets them banned. The default encodes
    /// the query with `settings` and reads [`TransportRequest::needs_protocol_version`]; a
    /// query whose features decide it, such as [`DocumentQuery`], overrides it.
    ///
    /// A document request declares nothing on the wire, so the default refuses a query that
    /// encodes one: such a query overrides this, for example from
    /// [`DocumentQuery::required_protocol_version`].
    fn protocol_requirement(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<Option<ProtocolRequirement>, Error>
    where
        T: TransportRequest,
    {
        let request = self.query(settings)?;
        if request.method_name() == proto::GetDocumentsRequest::default().method_name() {
            return Err(Error::Config(
                "a query that encodes a get_documents request must say which protocol version \
                 its features need (Query::protocol_requirement); the wire request does not"
                    .to_string(),
            ));
        }
        Ok(ProtocolRequirement::of_request(&request))
    }

    /// Whether this query asks a node to answer without a proof, although its proved fetch
    /// ([`Fetch`](crate::platform::Fetch), [`FetchMany`](crate::platform::FetchMany)) reads
    /// the answer from one.
    ///
    /// The proved fetch paths refuse such a query without sending it: every node would answer
    /// as asked, and each answer would fail as one without a proof and be asked of the next
    /// node. A wire request says so through [`WireQuery::declines_proof`].
    fn asks_for_no_proof(&self) -> bool {
        false
    }
}

/// A protocol version a request needs: not every node of a network below it serves the
/// request. See [`Query::protocol_requirement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolRequirement {
    /// The first protocol version at which every node serves the request.
    pub protocol_version: u32,
    /// The gRPC method of the request, for example `get_documents`.
    pub method: &'static str,
    /// The feature of the request that needs the version, when the method alone does not,
    /// for example "time-range selections".
    pub feature: Option<&'static str>,
}

impl ProtocolRequirement {
    /// What `request` declares it needs ([`TransportRequest::needs_protocol_version`]).
    ///
    /// A request that lacks its version ([`TransportRequest::lacks_version`]) is refused
    /// without being sent, so it needs nothing of the network, and a fetch of it does not
    /// ask the network which version it runs before that refusal.
    pub fn of_request<R: TransportRequest>(request: &R) -> Option<Self> {
        if request.lacks_version() {
            return None;
        }
        request
            .needs_protocol_version()
            .map(|protocol_version| Self {
                protocol_version,
                method: request.method_name(),
                feature: None,
            })
    }
}

/// Marker for wire proto request types that serve as their own [`Query`]
/// through the blanket identity impl below.
///
/// This local marker exists for trait coherence: [`DocumentQuery`] moved to
/// the transport-free `dash-platform-queries` crate, so it is now foreign to
/// this crate. A blanket bounded only by the (equally foreign)
/// [`TransportRequest`] trait would conflict with the explicit
/// `impl Query<DocumentQuery> for DocumentQuery` — rustc must assume some
/// future upstream crate could implement `TransportRequest` for
/// `DocumentQuery`. Because `WireQuery` is local and only ever implemented
/// explicitly (never via a blanket), the compiler can prove the two impl
/// sets disjoint.
///
/// When adding a new endpoint whose request proto is used directly as its
/// own query (`Fetch::Query = Fetch::Request`), add the proto to one of the
/// lists below: `impl_wire_query_with_proof!` when it has a `prove` flag,
/// `impl_wire_query!` otherwise; a missing entry fails to compile at the fetch
/// call site with a `WireQuery is not satisfied` error.
///
/// `GetDocumentsRequest` is deliberately not in the list. Which networks
/// serve a document request depends on the features of the query it was
/// encoded from ([`DocumentQuery::required_protocol_version`]), which the
/// wire request does not show; fetch documents with a [`DocumentQuery`] or
/// a [`ChainedDocumentQuery`](crate::platform::ChainedDocumentQuery).
///
/// ```
/// fn wire_query<T: dash_sdk::platform::WireQuery>() {}
/// wire_query::<dash_sdk::platform::proto::GetEpochsInfoRequest>();
/// ```
///
/// ```compile_fail
/// fn wire_query<T: dash_sdk::platform::WireQuery>() {}
/// wire_query::<dash_sdk::platform::proto::GetDocumentsRequest>();
/// ```
///
/// # Breaking change for downstream crates
///
/// Before this bound existed, *every* [`TransportRequest`] got `Query<T> for
/// T` automatically. A downstream crate with its own `TransportRequest` type
/// must now opt in explicitly — one line, no members:
///
/// ```rust,ignore
/// impl dash_sdk::platform::WireQuery for MyCustomRequest {}
/// ```
pub trait WireQuery {
    /// Whether the request asks for an answer without a proof: it has a `prove` flag, and
    /// the flag is off. Read by the proved fetch paths, through [`Query::asks_for_no_proof`].
    fn declines_proof(&self) -> bool {
        false
    }
}

macro_rules! impl_wire_query {
    ($($request:ty),+ $(,)?) => {
        $(impl WireQuery for $request {})+
    };
}

/// [`WireQuery`] for requests with a `prove` flag in each of the versions listed.
macro_rules! impl_wire_query_with_proof {
    ($($module:ident :: $request:ident [$($version:ident),+]),+ $(,)?) => {
        $(impl WireQuery for proto::$request {
            fn declines_proof(&self) -> bool {
                match &self.version {
                    $(Some(proto::$module::Version::$version(request)) => !request.prove,)+
                    None => false,
                }
            }
        })+
    };
}

impl_wire_query!(
    proto::BroadcastStateTransitionRequest,
    proto::GetAddressesBranchStateRequest,
    proto::GetAddressesTrunkStateRequest,
    proto::GetCurrentQuorumsInfoRequest,
    proto::GetStatusRequest,
);

impl_wire_query_with_proof!(
    get_address_info_request::GetAddressInfoRequest [V0],
    get_addresses_infos_request::GetAddressesInfosRequest [V0],
    get_addresses_public_keys_request::GetAddressesPublicKeysRequest [V0],
    get_asset_lock_outpoint_info_request::GetAssetLockOutpointInfoRequest [V0],
    get_consensus_params_request::GetConsensusParamsRequest [V0],
    get_contested_resource_identity_votes_request::GetContestedResourceIdentityVotesRequest [V0],
    get_contested_resource_vote_state_request::GetContestedResourceVoteStateRequest [V0],
    get_contested_resource_voters_for_identity_request::GetContestedResourceVotersForIdentityRequest [V0],
    get_contested_resources_request::GetContestedResourcesRequest [V0],
    get_contract_document_removals_request::GetContractDocumentRemovalsRequest [V0],
    get_contract_execution_request::GetContractExecutionRequest [V0],
    get_contract_fee_pots_request::GetContractFeePotsRequest [V0],
    get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequest [V0],
    get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequest [V0],
    get_contract_fee_share_offers_request::GetContractFeeShareOffersRequest [V0],
    get_contract_group_info_request::GetContractGroupInfoRequest [V0],
    get_contract_group_members_request::GetContractGroupMembersRequest [V0],
    get_contract_groups_for_contract_request::GetContractGroupsForContractRequest [V0],
    get_contract_moderation_action_counts_request::GetContractModerationActionCountsRequest [V0],
    get_contract_moderation_entries_request::GetContractModerationEntriesRequest [V0],
    get_contract_moderation_status_request::GetContractModerationStatusRequest [V0],
    get_contract_team_action_signers_request::GetContractTeamActionSignersRequest [V0],
    get_contract_team_actions_request::GetContractTeamActionsRequest [V0],
    get_data_contract_history_request::GetDataContractHistoryRequest [V0],
    get_data_contract_request::GetDataContractRequest [V0],
    get_data_contracts_by_range_request::GetDataContractsByRangeRequest [V0],
    get_data_contracts_latest_versions_request::GetDataContractsLatestVersionsRequest [V0],
    get_data_contracts_request::GetDataContractsRequest [V0],
    get_document_history_request::GetDocumentHistoryRequest [V0, V1],
    get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequest [V0],
    get_emergency_switches_request::GetEmergencySwitchesRequest [V0],
    get_epochs_info_request::GetEpochsInfoRequest [V0],
    get_evonodes_proposed_epoch_blocks_by_ids_request::GetEvonodesProposedEpochBlocksByIdsRequest [V0],
    get_evonodes_proposed_epoch_blocks_by_range_request::GetEvonodesProposedEpochBlocksByRangeRequest [V0],
    get_finalized_epoch_infos_request::GetFinalizedEpochInfosRequest [V0],
    get_group_action_signers_request::GetGroupActionSignersRequest [V0],
    get_group_actions_request::GetGroupActionsRequest [V0],
    get_group_info_request::GetGroupInfoRequest [V0],
    get_group_infos_request::GetGroupInfosRequest [V0],
    get_identities_balances_request::GetIdentitiesBalancesRequest [V0],
    get_identities_contract_keys_request::GetIdentitiesContractKeysRequest [V0],
    get_identities_token_balances_request::GetIdentitiesTokenBalancesRequest [V0],
    get_identities_token_infos_request::GetIdentitiesTokenInfosRequest [V0],
    get_identity_balance_and_revision_request::GetIdentityBalanceAndRevisionRequest [V0],
    get_identity_balance_request::GetIdentityBalanceRequest [V0],
    get_identity_by_non_unique_public_key_hash_request::GetIdentityByNonUniquePublicKeyHashRequest [V0, V1, V2],
    get_identity_by_public_key_hash_request::GetIdentityByPublicKeyHashRequest [V0, V1],
    get_identity_contract_nonce_request::GetIdentityContractNonceRequest [V0],
    get_identity_keys_remaining_budgets_request::GetIdentityKeysRemainingBudgetsRequest [V0],
    get_identity_keys_request::GetIdentityKeysRequest [V0, V1],
    get_identity_nonce_request::GetIdentityNonceRequest [V0],
    get_identity_request::GetIdentityRequest [V0, V1],
    get_identity_token_balances_request::GetIdentityTokenBalancesRequest [V0],
    get_identity_token_infos_request::GetIdentityTokenInfosRequest [V0],
    get_masternode_yes_no_vote_request::GetMasternodeYesNoVoteRequest [V0],
    get_most_recent_shielded_anchor_request::GetMostRecentShieldedAnchorRequest [V0],
    get_path_elements_request::GetPathElementsRequest [V0],
    get_prefunded_specialized_balance_request::GetPrefundedSpecializedBalanceRequest [V0],
    get_private_document_entries_request::GetPrivateDocumentEntriesRequest [V0, V1],
    get_protocol_version_upgrade_state_request::GetProtocolVersionUpgradeStateRequest [V0],
    get_protocol_version_upgrade_vote_status_request::GetProtocolVersionUpgradeVoteStatusRequest [V0],
    get_recent_address_balance_changes_request::GetRecentAddressBalanceChangesRequest [V0],
    get_recent_compacted_address_balance_changes_request::GetRecentCompactedAddressBalanceChangesRequest [V0],
    get_shielded_anchors_request::GetShieldedAnchorsRequest [V0],
    get_shielded_encrypted_notes_request::GetShieldedEncryptedNotesRequest [V0],
    get_shielded_notes_count_request::GetShieldedNotesCountRequest [V0],
    get_shielded_nullifiers_request::GetShieldedNullifiersRequest [V0],
    get_shielded_pool_state_request::GetShieldedPoolStateRequest [V0],
    get_token_contract_info_request::GetTokenContractInfoRequest [V0],
    get_token_direct_purchase_prices_request::GetTokenDirectPurchasePricesRequest [V0],
    get_token_perpetual_distribution_last_claim_request::GetTokenPerpetualDistributionLastClaimRequest [V0],
    get_token_pre_programmed_distributions_request::GetTokenPreProgrammedDistributionsRequest [V0],
    get_token_statuses_request::GetTokenStatusesRequest [V0],
    get_token_total_supply_request::GetTokenTotalSupplyRequest [V0],
    get_total_credits_in_platform_request::GetTotalCreditsInPlatformRequest [V0],
    get_vote_polls_by_end_date_request::GetVotePollsByEndDateRequest [V0],
    get_yes_no_vote_poll_state_request::GetYesNoVotePollStateRequest [V0],
    wait_for_state_transition_result_request::WaitForStateTransitionResultRequest [V0, V1],
);

impl<T> Query<T> for T
where
    T: TransportRequest + WireQuery + Sized + Send + Sync + Clone + Debug,
    T::Response: Send + Sync + Debug,
{
    fn query(&self, settings: &crate::platform::QuerySettings<'_>) -> Result<T, Error> {
        let prove = settings.prove;
        if !prove {
            tracing::warn!(request= ?self, "sending query without proof, ensure data is trusted");
        }
        Ok(self.clone())
    }

    fn protocol_requirement(
        &self,
        _settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<Option<ProtocolRequirement>, Error> {
        Ok(ProtocolRequirement::of_request(self))
    }

    fn asks_for_no_proof(&self) -> bool {
        self.declines_proof()
    }
}

impl Query<proto::GetDataContractRequest> for Identifier {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetDataContractRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let id = self.to_vec();
        Ok(proto::GetDataContractRequest {
            version: Some(proto::get_data_contract_request::Version::V0(
                proto::get_data_contract_request::GetDataContractRequestV0 { id, prove },
            )),
        })
    }
}

impl Query<proto::GetDataContractsRequest> for Vec<Identifier> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetDataContractsRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let ids = self.iter().map(|id| id.to_vec()).collect();
        Ok(proto::GetDataContractsRequest {
            version: Some(proto::get_data_contracts_request::Version::V0(
                proto::get_data_contracts_request::GetDataContractsRequestV0 { ids, prove },
            )),
        })
    }
}

impl Query<proto::GetDataContractHistoryRequest> for LimitQuery<(Identifier, u64)> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetDataContractHistoryRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let (id, start_at_ms) = self.query;

        Ok(proto::GetDataContractHistoryRequest {
            version: Some(proto::get_data_contract_history_request::Version::V0(
                proto::get_data_contract_history_request::GetDataContractHistoryRequestV0 {
                    id: id.to_vec(),
                    limit: self.limit,
                    offset: None,
                    start_at_ms,
                    prove,
                },
            )),
        })
    }
}

impl Query<proto::GetDocumentHistoryRequest> for DocumentHistoryQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetDocumentHistoryRequest, Error> {
        use drive::query::document_history_drive_query::{
            DocumentHistoryDriveQuery, DocumentHistoryFilter,
        };
        use proto::get_document_history_request::{
            get_document_history_request_v1::{Cursor, Filter},
            GetDocumentHistoryRequestV1,
        };
        // Every history fetch verifies its GroveDB proof; there is no
        // unproved decoding path, so a proof-disabled request would only fail
        // after the round trip.
        if !settings.prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_owned(),
            ));
        }
        let limit = self
            .limit
            .map(u16::try_from)
            .transpose()
            .map_err(|_| Error::InvalidRequest("history limit out of bounds".to_owned()))?;
        DocumentHistoryDriveQuery {
            contract_id: self.data_contract_id.to_buffer(),
            document_type_name: self.document_type_name.clone(),
            document_id: self.document_id.to_buffer(),
            filter: self.filter.clone(),
            limit,
        }
        .validate()
        .map_err(|error| match error {
            drive::error::Error::Query(_) => Error::InvalidRequest(error.to_string()),
            other => Error::Drive(other),
        })?;
        let filter = match self.filter {
            DocumentHistoryFilter::StartAtTime(time) => Filter::StartAtMs(time),
            DocumentHistoryFilter::StartAfter { time_ms, revision } => {
                Filter::StartAfter(Cursor { time_ms, revision })
            }
            DocumentHistoryFilter::StartAtRevision(revision) => Filter::StartAtRevision(revision),
            DocumentHistoryFilter::Revision(revision) => Filter::Revision(revision),
        };
        Ok(GetDocumentHistoryRequestV1 {
            data_contract_id: self.data_contract_id.to_vec(),
            document_type_name: self.document_type_name.clone(),
            document_id: self.document_id.to_vec(),
            limit: self.limit,
            filter: Some(filter),
            prove: settings.prove,
        }
        .into())
    }
}

impl Query<proto::GetIdentityKeysRequest> for Identifier {
    /// Get all keys for an identity with provided identifier.
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetIdentityKeysRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let identity_id = self.to_vec();
        Ok(GetIdentityKeysRequest {
            version: Some(get_identity_keys_request::Version::V0(
                GetIdentityKeysRequestV0 {
                    identity_id,
                    prove,
                    limit: None,
                    offset: None,
                    request_type: Some(KeyRequestType {
                        request: Some(proto::key_request_type::Request::AllKeys(AllKeys {})),
                    }),
                },
            )),
        })
    }
}

/// Query for specific identity keys by their IDs
#[derive(Debug, Clone)]
pub struct IdentityKeysQuery {
    /// Identity ID to fetch keys from
    pub identity_id: Identifier,
    /// Specific key IDs to fetch
    pub key_ids: Vec<KeyID>,
    /// Optional limit for the number of keys to return
    pub limit: Option<u32>,
    /// Sent to the node, which ignores it for keys asked for by id
    pub offset: Option<u32>,
}

impl IdentityKeysQuery {
    /// Create a new query for specific identity keys
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity to fetch keys from
    /// * `key_ids` - The specific key IDs to fetch
    ///
    /// # Example
    ///
    /// ```rust
    /// use dash_sdk::platform::{Identifier, IdentityKeysQuery};
    ///
    /// let identity_id = Identifier::new([1; 32]);
    /// let key_ids = vec![0, 1, 2]; // Fetch keys with IDs 0, 1, and 2
    /// let query = IdentityKeysQuery::new(identity_id, key_ids);
    /// ```
    pub fn new(identity_id: Identifier, key_ids: Vec<KeyID>) -> Self {
        Self {
            identity_id,
            key_ids,
            limit: None,
            offset: None,
        }
    }

    /// Set a limit on the number of keys to return
    pub fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Set the offset that is sent to the node. A node ignores it for keys asked for by id: to
    /// page through them, use
    /// [`fetch_filtered_identity_keys`](crate::platform::filtered_identity_keys::fetch_filtered_identity_keys).
    pub fn with_offset(mut self, offset: u32) -> Self {
        self.offset = Some(offset);
        self
    }
}

impl Query<proto::GetIdentityKeysRequest> for IdentityKeysQuery {
    /// Get specific keys for an identity.
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetIdentityKeysRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(GetIdentityKeysRequest {
            version: Some(get_identity_keys_request::Version::V0(
                GetIdentityKeysRequestV0 {
                    identity_id: self.identity_id.to_vec(),
                    prove,
                    limit: self.limit,
                    offset: self.offset,
                    request_type: Some(KeyRequestType {
                        request: Some(proto::key_request_type::Request::SpecificKeys(
                            SpecificKeys {
                                key_ids: self.key_ids.to_vec(),
                            },
                        )),
                    }),
                },
            )),
        })
    }
}

impl Query<GetAddressInfoRequest> for PlatformAddress {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetAddressInfoRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(GetAddressInfoRequest {
            version: Some(get_address_info_request::Version::V0(
                get_address_info_request::GetAddressInfoRequestV0 {
                    address: self.to_bytes(),
                    prove,
                },
            )),
        })
    }
}

impl Query<GetAddressesInfosRequest> for BTreeSet<PlatformAddress> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetAddressesInfosRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        let addresses = self.iter().map(|address| address.to_bytes()).collect();

        Ok(GetAddressesInfosRequest {
            version: Some(get_addresses_infos_request::Version::V0(
                get_addresses_infos_request::GetAddressesInfosRequestV0 { addresses, prove },
            )),
        })
    }
}

impl Query<GetAddressesTrunkStateRequest> for () {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetAddressesTrunkStateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(GetAddressesTrunkStateRequest {
            version: Some(get_addresses_trunk_state_request::Version::V0(
                get_addresses_trunk_state_request::GetAddressesTrunkStateRequestV0 {},
            )),
        })
    }
}

impl Query<DocumentQuery> for DriveDocumentQuery<'_> {
    fn query(&self, settings: &crate::platform::QuerySettings<'_>) -> Result<DocumentQuery, Error> {
        let prove = settings.prove;
        if !prove {
            // dash-sdk only serves proof-verified responses. Raw,
            // unverified gRPC responses are out of scope for the
            // SDK fetch path — callers needing unverified data
            // should talk to DAPI directly via rs-dapi-client.
            return Err(Error::Config(
                "dash-sdk does not support non-proven queries; proof verification is \
                 mandatory on the SDK fetch path"
                    .to_string(),
            ));
        }
        // Fallible: a drive query carrying window resolution provenance has
        // no faithful `DocumentQuery` form (the resolved window equality
        // would demote to a raw-value predicate) and is refused — build a
        // `DocumentQuery` with `with_time_range` / `with_time_range_grid` or
        // `with_integer_range` / `with_integer_range_grid` instead.
        let q: DocumentQuery = self.try_into()?;
        Ok(q)
    }
}

// `DocumentQuery` does not implement [`TransportRequest`] (the wire form is
// [`GetDocumentsRequest`]), so the blanket `Query<T> for T` does not apply
// to it. Provide the identity impl explicitly so the SDK fetch trampoline
// can use a [`DocumentQuery`] both as the user-supplied `Q` and as the
// rich `Self::Query` produced by `Q::query(sdk)`.
impl Query<DocumentQuery> for DocumentQuery {
    fn query(&self, settings: &crate::platform::QuerySettings<'_>) -> Result<DocumentQuery, Error> {
        let prove = settings.prove;
        if !prove {
            tracing::warn!(request= ?self, "sending query without proof, ensure data is trusted");
        }
        Ok(self.clone())
    }
}

#[derive(Debug, Clone)]
pub struct QueryStartInfo {
    pub start_key: Vec<u8>,
    pub start_included: bool,
}

/// Wrapper around query that allows to specify limit.
///
/// A query that can be used specify limit when fetching multiple objects from Platform
/// using [`FetchMany`](crate::platform::FetchMany) trait.
///
/// ## Example
///
/// ```rust
/// use dash_sdk::{Sdk, platform::{Query, LimitQuery, Identifier, FetchMany, Identity}};
/// use drive_proof_verifier::types::ExtendedEpochInfos;
/// use dpp::block::extended_epoch_info::ExtendedEpochInfo;
///
/// # const SOME_IDENTIFIER : [u8; 32] = [0; 32];
/// let sdk = Sdk::new_mock();
/// let query = LimitQuery {
///    query: 1,
///    start_info: None,
///    limit: Some(10),
/// };
/// let epoch = ExtendedEpochInfo::fetch_many(&sdk, query);
/// ```
#[derive(Debug, Clone)]
pub struct LimitQuery<Q> {
    /// Actual query to execute
    pub query: Q,
    /// Start info
    pub start_info: Option<QueryStartInfo>,
    /// Max number of records returned
    pub limit: Option<u32>,
}

impl<Q> From<Q> for LimitQuery<Q> {
    fn from(query: Q) -> Self {
        Self {
            query,
            start_info: None,
            limit: None,
        }
    }
}

impl<E: Into<EpochQuery> + Clone + Debug + Send> Query<GetEpochsInfoRequest> for LimitQuery<E> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEpochsInfoRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let inner: EpochQuery = self.query.clone().into();
        Ok(GetEpochsInfoRequest {
            version: Some(proto::get_epochs_info_request::Version::V0(
                proto::get_epochs_info_request::GetEpochsInfoRequestV0 {
                    prove,
                    start_epoch: inner.start.map(|v| v as u32),
                    count: self.limit.unwrap_or(DEFAULT_EPOCH_QUERY_LIMIT),
                    ascending: inner.ascending,
                },
            )),
        })
    }
}

impl Query<GetEpochsInfoRequest> for EpochIndex {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEpochsInfoRequest, Error> {
        LimitQuery {
            query: *self,
            start_info: None,
            limit: Some(1),
        }
        .query(settings)
    }
}

impl Query<GetProtocolVersionUpgradeStateRequest> for () {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetProtocolVersionUpgradeStateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(proto::get_protocol_version_upgrade_state_request::GetProtocolVersionUpgradeStateRequestV0 {prove}.into())
    }
}

impl Query<GetProtocolVersionUpgradeVoteStatusRequest> for LimitQuery<Option<ProTxHash>> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetProtocolVersionUpgradeVoteStatusRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(proto::get_protocol_version_upgrade_vote_status_request::GetProtocolVersionUpgradeVoteStatusRequestV0 {
            prove,
            // start_pro_tx_hash == [] means "start from beginning"
            start_pro_tx_hash: self.query.as_ref().map(|v|v.to_byte_array().to_vec()).unwrap_or_default(),
            count: self.limit.unwrap_or(DEFAULT_NODES_VOTING_LIMIT),
        }
        .into())
    }
}

/// Convenience method that allows direct use of a ProTxHash
impl Query<GetProtocolVersionUpgradeVoteStatusRequest> for Option<ProTxHash> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetProtocolVersionUpgradeVoteStatusRequest, Error> {
        LimitQuery::from(*self).query(settings)
    }
}

/// Convenience method that allows direct use of a ProTxHash
impl Query<GetProtocolVersionUpgradeVoteStatusRequest> for ProTxHash {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetProtocolVersionUpgradeVoteStatusRequest, Error> {
        Some(*self).query(settings)
    }
}

/// Convenience method that allows direct use of a ProTxHash
impl Query<GetProtocolVersionUpgradeVoteStatusRequest> for LimitQuery<ProTxHash> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetProtocolVersionUpgradeVoteStatusRequest, Error> {
        LimitQuery {
            query: Some(self.query),
            start_info: None,
            limit: self.limit,
        }
        .query(settings)
    }
}

impl Query<GetContestedResourcesRequest> for VotePollsByDocumentTypeQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourcesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        self.clone().try_to_request().map_err(|e| e.into())
    }
}

impl Query<GetContestedResourcesRequest> for LimitQuery<GetContestedResourcesRequest> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourcesRequest, Error> {
        use proto::get_contested_resources_request::{
            get_contested_resources_request_v0::StartAtValueInfo, Version,
        };
        let query = match self.query.query(settings)?.version {
            Some(Version::V0(v0)) => GetContestedResourcesRequestV0 {
                start_at_value_info: self.start_info.clone().map(|v| StartAtValueInfo {
                    start_value: v.start_key,
                    start_value_included: v.start_included,
                }),
                ..v0
            }
            .into(),
            None => {
                return Err(Error::Protocol(
                    PlatformVersionError::UnknownVersionError(
                        "version not present in request".into(),
                    )
                    .into(),
                ))
            }
        };

        Ok(query)
    }
}

impl Query<GetContestedResourceVoteStateRequest> for ContestedDocumentVotePollDriveQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceVoteStateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        if self.offset.is_some() {
            return Err(Error::Generic("ContestedDocumentVotePollDriveQuery.offset field is internal and must be set to None".into()));
        }
        self.clone().try_to_request().map_err(|e| e.into())
    }
}

impl Query<GetContestedResourceVoteStateRequest>
    for LimitQuery<ContestedDocumentVotePollDriveQuery>
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceVoteStateRequest, Error> {
        let prove = settings.prove;
        use proto::get_contested_resource_vote_state_request::get_contested_resource_vote_state_request_v0::StartAtIdentifierInfo;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        let result = match  self.query.query(settings)?.version {
            Some(proto::get_contested_resource_vote_state_request::Version::V0(v0)) =>
                    proto::get_contested_resource_vote_state_request::GetContestedResourceVoteStateRequestV0 {
                        start_at_identifier_info: self.start_info.clone().map(|v| StartAtIdentifierInfo {
                            start_identifier: v.start_key,
                            start_identifier_included: v.start_included,
                        }),
                        ..v0
                    }.into(),

            None =>return  Err(Error::Protocol(
                PlatformVersionError::UnknownVersionError("version not present in request".into()).into(),
            )),
        };

        Ok(result)
    }
}

impl Query<GetContestedResourceVotersForIdentityRequest>
    for ContestedDocumentVotePollVotesDriveQuery
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceVotersForIdentityRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        if self.offset.is_some() {
            return Err(Error::Generic("ContestedDocumentVotePollVotesDriveQuery.offset field is internal and must be set to None".into()));
        }

        self.clone().try_to_request().map_err(|e| e.into())
    }
}

impl Query<GetContestedResourceVotersForIdentityRequest>
    for LimitQuery<GetContestedResourceVotersForIdentityRequest>
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceVotersForIdentityRequest, Error> {
        use proto::get_contested_resource_voters_for_identity_request::{
            get_contested_resource_voters_for_identity_request_v0::StartAtIdentifierInfo, Version,
        };
        let query = match self.query.query(settings)?.version {
            Some(Version::V0(v0)) => GetContestedResourceVotersForIdentityRequestV0 {
                start_at_identifier_info: self.start_info.clone().map(|v| StartAtIdentifierInfo {
                    start_identifier: v.start_key,
                    start_identifier_included: v.start_included,
                }),
                ..v0
            }
            .into(),
            None => {
                return Err(Error::Protocol(
                    PlatformVersionError::UnknownVersionError(
                        "version not present in request".into(),
                    )
                    .into(),
                ))
            }
        };

        Ok(query)
    }
}

impl Query<GetEvonodesProposedEpochBlocksByRangeRequest>
    for LimitQuery<GetEvonodesProposedEpochBlocksByRangeRequest>
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEvonodesProposedEpochBlocksByRangeRequest, Error> {
        use proto::get_evonodes_proposed_epoch_blocks_by_range_request::{
            get_evonodes_proposed_epoch_blocks_by_range_request_v0::Start, Version,
        };
        let query = match self.query.query(settings)?.version {
            Some(Version::V0(v0)) => GetEvonodesProposedEpochBlocksByRangeRequestV0 {
                start: self.start_info.clone().map(|v| {
                    if v.start_included {
                        Start::StartAt(v.start_key)
                    } else {
                        Start::StartAfter(v.start_key)
                    }
                }),
                ..v0
            }
            .into(),
            None => {
                return Err(Error::Protocol(
                    PlatformVersionError::UnknownVersionError(
                        "version not present in request".into(),
                    )
                    .into(),
                ))
            }
        };

        Ok(query)
    }
}

impl Query<GetContestedResourceIdentityVotesRequest>
    for ContestedResourceVotesGivenByIdentityQuery
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceIdentityVotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        if self.offset.is_some() {
            return Err(Error::Generic("ContestedResourceVotesGivenByIdentityQuery.offset field is internal and must be set to None".into()));
        }

        self.clone().try_to_request().map_err(|e| e.into())
    }
}

impl Query<GetContestedResourceIdentityVotesRequest> for ProTxHash {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceIdentityVotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        Ok(GetContestedResourceIdentityVotesRequestV0 {
            identity_id: self.to_byte_array().to_vec(),
            prove,
            limit: None,
            offset: None,
            order_ascending: true,
            start_at_vote_poll_id_info: None,
        }
        .into())
    }
}

impl Query<GetVotePollsByEndDateRequest> for VotePollsByEndDateDriveQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetVotePollsByEndDateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        self.clone().try_to_request().map_err(|e| e.into())
    }
}

impl Query<GetPrefundedSpecializedBalanceRequest> for Identifier {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetPrefundedSpecializedBalanceRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        self.clone().try_to_request().map_err(|e| e.into())
    }
}

/// Query for single vote.
#[derive(Debug, Clone)]
pub struct VoteQuery {
    pub identity_id: Identifier,
    pub vote_poll_id: Identifier,
}
impl VoteQuery {
    pub fn new(identity_id: Identifier, vote_poll_id: Identifier) -> Self {
        Self {
            identity_id,
            vote_poll_id,
        }
    }
}

impl Query<GetContestedResourceIdentityVotesRequest> for VoteQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceIdentityVotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        use proto::get_contested_resource_identity_votes_request::get_contested_resource_identity_votes_request_v0::StartAtVotePollIdInfo;

        Ok(GetContestedResourceIdentityVotesRequestV0 {
            identity_id: self.identity_id.to_vec(),
            prove,
            limit: Some(1),
            offset: None,
            order_ascending: true,
            start_at_vote_poll_id_info: Some(StartAtVotePollIdInfo {
                start_at_poll_identifier: self.vote_poll_id.to_vec(),
                start_poll_identifier_included: true,
            }),
        }
        .into())
    }
}

impl Query<GetContestedResourceIdentityVotesRequest> for LimitQuery<VoteQuery> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetContestedResourceIdentityVotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        use proto::get_contested_resource_identity_votes_request::{
            get_contested_resource_identity_votes_request_v0::StartAtVotePollIdInfo, Version,
        };

        Ok(match self.query.query(settings)?.version {
            None => return Err(Error::Protocol(dpp::ProtocolError::NoProtocolVersionError)),
            Some(Version::V0(v0)) => GetContestedResourceIdentityVotesRequestV0 {
                limit: self.limit,
                start_at_vote_poll_id_info: self.start_info.clone().map(|v| {
                    StartAtVotePollIdInfo {
                        start_at_poll_identifier: v.start_key.to_vec(),
                        start_poll_identifier_included: v.start_included,
                    }
                }),
                ..v0
            },
        }
        .into())
    }
}

impl Query<GetPathElementsRequest> for KeysInPath {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetPathElementsRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        let request: GetPathElementsRequest = GetPathElementsRequest {
            version: Some(get_path_elements_request::Version::V0(
                GetPathElementsRequestV0 {
                    path: self.path.clone(),
                    keys: self.keys.clone(),
                    prove,
                },
            )),
        };

        Ok(request)
    }
}

impl Query<GetTotalCreditsInPlatformRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetTotalCreditsInPlatformRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        let request: GetTotalCreditsInPlatformRequest = GetTotalCreditsInPlatformRequest {
            version: Some(get_total_credits_in_platform_request::Version::V0(
                GetTotalCreditsInPlatformRequestV0 { prove },
            )),
        };

        Ok(request)
    }
}

impl Query<GetCurrentQuorumsInfoRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetCurrentQuorumsInfoRequest, Error> {
        let prove = settings.prove;
        if prove {
            return Err(Error::Config(
                "GetCurrentQuorumsInfo does not support proofs; use FetchUnproved".to_string(),
            ));
        }

        let request: GetCurrentQuorumsInfoRequest = GetCurrentQuorumsInfoRequest {
            version: Some(get_current_quorums_info_request::Version::V0(
                GetCurrentQuorumsInfoRequestV0 {},
            )),
        };

        Ok(request)
    }
}

impl Query<GetEvonodesProposedEpochBlocksByRangeRequest> for LimitQuery<Option<EpochIndex>> {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEvonodesProposedEpochBlocksByRangeRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(GetEvonodesProposedEpochBlocksByRangeRequest {
            version: Some(proto::get_evonodes_proposed_epoch_blocks_by_range_request::Version::V0(
                GetEvonodesProposedEpochBlocksByRangeRequestV0 {
                    epoch: self.query.map(|v| v as u32),
                    start: self.start_info.clone().map(|v| {
                        use proto::get_evonodes_proposed_epoch_blocks_by_range_request::get_evonodes_proposed_epoch_blocks_by_range_request_v0::Start;
                        if v.start_included {
                            Start::StartAt(v.start_key)
                        } else {
                            Start::StartAfter(v.start_key)
                        }
                    }),
                    limit: self.limit,
                    prove,
                },
            )),
        })
    }
}

impl Query<GetStatusRequest> for EvoNode {
    fn query(&self, _ctx: &crate::platform::QuerySettings<'_>) -> Result<GetStatusRequest, Error> {
        // ignore proof

        let request: GetStatusRequest = GetStatusRequest {
            version: Some(get_status_request::Version::V0(GetStatusRequestV0 {})),
        };

        Ok(request)
    }
}

impl Query<GetTokenDirectPurchasePricesRequest> for &[Identifier] {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetTokenDirectPurchasePricesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        let request: GetTokenDirectPurchasePricesRequest = GetTokenDirectPurchasePricesRequest {
            version: Some(proto::get_token_direct_purchase_prices_request::Version::V0(
                proto::get_token_direct_purchase_prices_request::GetTokenDirectPurchasePricesRequestV0 {
                    token_ids: self
                        .iter()
                        .map(|identifier| identifier.to_vec())
                        .collect(),
                    prove,
                },
            )),
        };

        Ok(request)
    }
}

#[derive(Debug, Clone)]
pub struct TokenLastClaimQuery {
    pub token_id: Identifier,
    pub identity_id: Identifier,
}

impl Query<GetTokenPerpetualDistributionLastClaimRequest> for TokenLastClaimQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetTokenPerpetualDistributionLastClaimRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        let request = GetTokenPerpetualDistributionLastClaimRequest {
            version: Some(
                proto::get_token_perpetual_distribution_last_claim_request::Version::V0(
                    proto::get_token_perpetual_distribution_last_claim_request::GetTokenPerpetualDistributionLastClaimRequestV0 {
                        token_id: self.token_id.to_vec(),
                        identity_id: self.identity_id.to_vec(),
                        contract_info: None, // This field is only used in drive-abci `query_token_perpetual_distribution_last_claim`
                        prove,
                    },
                ),
            ),
        };

        Ok(request)
    }
}

/// Query for fetching proposed block counts by specific evonode IDs
#[derive(Debug, Clone)]
pub struct ProposerBlockCountByIdsQuery {
    /// The epoch to query
    pub epoch: Option<EpochIndex>,
    /// The ProTxHashes to query for
    pub pro_tx_hashes: Vec<ProTxHash>,
}

impl Query<GetEvonodesProposedEpochBlocksByIdsRequest> for ProposerBlockCountByIdsQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEvonodesProposedEpochBlocksByIdsRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        // Convert ProTxHash to bytes
        let ids: Vec<Vec<u8>> = self
            .pro_tx_hashes
            .iter()
            .map(|hash| hash.to_byte_array().to_vec())
            .collect();

        Ok(GetEvonodesProposedEpochBlocksByIdsRequest {
            version: Some(
                proto::get_evonodes_proposed_epoch_blocks_by_ids_request::Version::V0(
                    GetEvonodesProposedEpochBlocksByIdsRequestV0 {
                        epoch: self.epoch.map(|e| e as u32),
                        ids,
                        prove,
                    },
                ),
            ),
        })
    }
}

// Convenience implementation for tuple of (epoch, Vec<ProTxHash>)
impl Query<GetEvonodesProposedEpochBlocksByIdsRequest> for (EpochIndex, Vec<ProTxHash>) {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetEvonodesProposedEpochBlocksByIdsRequest, Error> {
        let (epoch, pro_tx_hashes) = self;
        ProposerBlockCountByIdsQuery {
            epoch: Some(*epoch),
            pro_tx_hashes: pro_tx_hashes.clone(),
        }
        .query(settings)
    }
}

/// Query for fetching recent address balance changes starting from a block height
#[derive(Debug, Clone)]
pub struct RecentAddressBalanceChangesQuery {
    /// The block height to start fetching from
    pub start_height: u64,
}

impl RecentAddressBalanceChangesQuery {
    /// Create a new query starting from a specific block height
    pub fn new(start_height: u64) -> Self {
        Self { start_height }
    }
}

impl Query<proto::GetRecentAddressBalanceChangesRequest> for RecentAddressBalanceChangesQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetRecentAddressBalanceChangesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(proto::GetRecentAddressBalanceChangesRequest {
            version: Some(
                proto::get_recent_address_balance_changes_request::Version::V0(
                    proto::get_recent_address_balance_changes_request::GetRecentAddressBalanceChangesRequestV0 {
                        start_height: self.start_height,
                        prove,
                        start_height_exclusive: false,
                    },
                ),
            ),
        })
    }
}

/// Query for fetching recent compacted address balance changes starting from a block height
#[derive(Debug, Clone)]
pub struct RecentCompactedAddressBalanceChangesQuery {
    /// The block height to start fetching from
    pub start_block_height: u64,
}

impl RecentCompactedAddressBalanceChangesQuery {
    /// Create a new query starting from a specific block height
    pub fn new(start_block_height: u64) -> Self {
        Self { start_block_height }
    }
}

impl Query<proto::GetRecentCompactedAddressBalanceChangesRequest>
    for RecentCompactedAddressBalanceChangesQuery
{
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<proto::GetRecentCompactedAddressBalanceChangesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }

        Ok(proto::GetRecentCompactedAddressBalanceChangesRequest {
            version: Some(
                proto::get_recent_compacted_address_balance_changes_request::Version::V0(
                    proto::get_recent_compacted_address_balance_changes_request::GetRecentCompactedAddressBalanceChangesRequestV0 {
                        start_block_height: self.start_block_height,
                        prove,
                    },
                ),
            ),
        })
    }
}

// --- Shielded Pool Queries ---

impl Query<GetShieldedPoolStateRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedPoolStateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedPoolState requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedPoolStateRequest {
            version: Some(get_shielded_pool_state_request::Version::V0(
                get_shielded_pool_state_request::GetShieldedPoolStateRequestV0 {
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

impl Query<GetShieldedNotesCountRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedNotesCountRequest, Error> {
        let prove = settings.prove;
        // GetShieldedNotesCount is proved-only: the count is bound by the
        // Merk value hash, so it is always returned inside a verifiable
        // proof. Return a recoverable error (not a process-aborting
        // `unimplemented!`) if a caller explicitly disables proofs on this
        // public request type.
        if !prove {
            return Err(Error::Generic(
                "GetShieldedNotesCount requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedNotesCountRequest {
            version: Some(get_shielded_notes_count_request::Version::V0(
                get_shielded_notes_count_request::GetShieldedNotesCountRequestV0 {
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

impl Query<GetShieldedAnchorsRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedAnchorsRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedAnchors requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedAnchorsRequest {
            version: Some(get_shielded_anchors_request::Version::V0(
                get_shielded_anchors_request::GetShieldedAnchorsRequestV0 {
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

impl Query<GetMostRecentShieldedAnchorRequest> for NoParamQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetMostRecentShieldedAnchorRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetMostRecentShieldedAnchor requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetMostRecentShieldedAnchorRequest {
            version: Some(get_most_recent_shielded_anchor_request::Version::V0(
                get_most_recent_shielded_anchor_request::GetMostRecentShieldedAnchorRequestV0 {
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

impl Query<GetShieldedEncryptedNotesRequest> for ShieldedEncryptedNotesQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedEncryptedNotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedEncryptedNotes requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedEncryptedNotesRequest {
            version: Some(get_shielded_encrypted_notes_request::Version::V0(
                get_shielded_encrypted_notes_request::GetShieldedEncryptedNotesRequestV0 {
                    start_index: self.start_index,
                    count: self.count,
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

impl Query<GetShieldedNullifiersRequest> for ShieldedNullifiersQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedNullifiersRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedNullifiers requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedNullifiersRequest {
            version: Some(get_shielded_nullifiers_request::Version::V0(
                get_shielded_nullifiers_request::GetShieldedNullifiersRequestV0 {
                    nullifiers: self.0.iter().map(|n| n.to_vec()).collect(),
                    prove,
                    token_id: None,
                },
            )),
        })
    }
}

// --- Token Shielded Pool Queries (protocol version 14+) ---

impl Query<GetShieldedPoolStateRequest> for TokenShieldedPoolQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedPoolStateRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedPoolState requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedPoolStateRequest {
            version: Some(get_shielded_pool_state_request::Version::V0(
                get_shielded_pool_state_request::GetShieldedPoolStateRequestV0 {
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

impl Query<GetShieldedNotesCountRequest> for TokenShieldedPoolQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedNotesCountRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedNotesCount requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedNotesCountRequest {
            version: Some(get_shielded_notes_count_request::Version::V0(
                get_shielded_notes_count_request::GetShieldedNotesCountRequestV0 {
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

impl Query<GetShieldedAnchorsRequest> for TokenShieldedPoolQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedAnchorsRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedAnchors requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedAnchorsRequest {
            version: Some(get_shielded_anchors_request::Version::V0(
                get_shielded_anchors_request::GetShieldedAnchorsRequestV0 {
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

impl Query<GetMostRecentShieldedAnchorRequest> for TokenShieldedPoolQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetMostRecentShieldedAnchorRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetMostRecentShieldedAnchor requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetMostRecentShieldedAnchorRequest {
            version: Some(get_most_recent_shielded_anchor_request::Version::V0(
                get_most_recent_shielded_anchor_request::GetMostRecentShieldedAnchorRequestV0 {
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

impl Query<GetShieldedEncryptedNotesRequest> for TokenShieldedEncryptedNotesQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedEncryptedNotesRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedEncryptedNotes requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedEncryptedNotesRequest {
            version: Some(get_shielded_encrypted_notes_request::Version::V0(
                get_shielded_encrypted_notes_request::GetShieldedEncryptedNotesRequestV0 {
                    start_index: self.start_index,
                    count: self.count,
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

impl Query<GetShieldedNullifiersRequest> for TokenShieldedNullifiersQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<GetShieldedNullifiersRequest, Error> {
        let prove = settings.prove;
        if !prove {
            return Err(Error::Generic(
                "GetShieldedNullifiers requires proofs; unproved queries are not supported"
                    .to_string(),
            ));
        }

        Ok(GetShieldedNullifiersRequest {
            version: Some(get_shielded_nullifiers_request::Version::V0(
                get_shielded_nullifiers_request::GetShieldedNullifiersRequestV0 {
                    nullifiers: self.nullifiers.iter().map(|n| n.to_vec()).collect(),
                    prove,
                    token_id: Some(self.token_id.to_vec()),
                },
            )),
        })
    }
}

#[cfg(test)]
mod history_query_tests {
    use super::*;
    use crate::platform::QuerySettings;
    use dapi_grpc::platform::v0::get_document_history_request::get_document_history_request_v1::Filter;
    use dpp::dashcore::Network;
    use dpp::version::PlatformVersion;
    use drive::query::document_history_drive_query::DocumentHistoryFilter;

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_fetch_history_with_lifecycle_and_same_time_revisions() {
        use crate::platform::Fetch;
        use drive_proof_verifier::types::{
            DocumentHistory, DocumentHistoryEntry, DocumentHistoryLifecycle, DocumentHistoryState,
        };
        let mut sdk = crate::SdkBuilder::default()
            .with_network(Network::Devnet)
            .with_initial_version(PlatformVersion::get(15).unwrap())
            .build()
            .unwrap();
        let query = DocumentHistoryQuery {
            data_contract_id: [1; 32].into(),
            document_type_name: "note".into(),
            document_id: [2; 32].into(),
            filter: DocumentHistoryFilter::StartAtTime(0),
            limit: None,
        };
        let expected = DocumentHistory {
            entries: [1, 2]
                .into_iter()
                .map(|revision| DocumentHistoryEntry {
                    time_ms: 2000,
                    revision,
                    document: dpp::document::Document::V0(dpp::document::DocumentV0 {
                        revision: Some(revision),
                        ..Default::default()
                    }),
                })
                .collect(),
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Active,
                remaining_revisions: 2,
                times: Default::default(),
            }),
        };
        sdk.mock()
            .expect_fetch(query.clone(), Some(expected.clone()))
            .await
            .unwrap();
        let result = DocumentHistory::fetch(&sdk, query).await.unwrap().unwrap();
        assert_eq!(result, expected);
    }

    #[test]
    fn should_classify_invalid_history_selectors_as_invalid_requests() {
        let request_settings = Default::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::latest(),
            verified_protocol_version: 0,
            prove: true,
        };
        let invalid = [
            (DocumentHistoryFilter::StartAtTime(0), Some(0)),
            (DocumentHistoryFilter::StartAtTime(0), Some(11)),
            (DocumentHistoryFilter::StartAtTime(0), Some(u32::MAX)),
            (DocumentHistoryFilter::Revision(1), Some(2)),
            (DocumentHistoryFilter::StartAtRevision(0), Some(1)),
        ];
        for (filter, limit) in invalid {
            let query = DocumentHistoryQuery {
                data_contract_id: [1; 32].into(),
                document_type_name: "note".into(),
                document_id: [2; 32].into(),
                filter,
                limit,
            };
            assert!(
                matches!(query.query(&settings), Err(Error::InvalidRequest(_))),
                "{query:?}: {:?}",
                query.query(&settings)
            );
        }
        for limit in [None, Some(1), Some(10)] {
            let query = DocumentHistoryQuery {
                data_contract_id: [1; 32].into(),
                document_type_name: "note".into(),
                document_id: [2; 32].into(),
                filter: DocumentHistoryFilter::StartAtTime(0),
                limit,
            };
            assert!(query.query(&settings).is_ok());
        }
    }

    #[test]
    fn should_report_oversized_history_limits_as_request_errors() {
        let request_settings = Default::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::get(15).unwrap(),
            verified_protocol_version: 0,
            prove: true,
        };
        for limit in [u16::MAX as u32 + 1, u32::MAX] {
            let query = DocumentHistoryQuery {
                data_contract_id: [1; 32].into(),
                document_type_name: "note".into(),
                document_id: [2; 32].into(),
                filter: DocumentHistoryFilter::StartAtTime(0),
                limit: Some(limit),
            };
            assert!(
                matches!(query.query(&settings), Err(Error::InvalidRequest(message))
                if message == "history limit out of bounds")
            );
        }
    }

    #[test]
    fn should_reject_proof_disabled_history_queries_before_sending() {
        let request_settings = Default::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::get(15).unwrap(),
            verified_protocol_version: 0,
            prove: false,
        };
        let query = DocumentHistoryQuery {
            data_contract_id: [1; 32].into(),
            document_type_name: "note".into(),
            document_id: [2; 32].into(),
            filter: DocumentHistoryFilter::StartAtTime(0),
            limit: Some(1),
        };
        assert!(matches!(query.query(&settings), Err(Error::Config(message))
            if message == "unproved queries are not supported for this query; enable proofs"));
    }

    #[test]
    fn should_encode_complete_history_selectors_before_protocol_discovery() {
        let request_settings = Default::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::get(15).unwrap(),
            verified_protocol_version: 0,
            prove: true,
        };
        let mut query = DocumentHistoryQuery {
            data_contract_id: [1; 32].into(),
            document_type_name: "note".into(),
            document_id: [2; 32].into(),
            filter: DocumentHistoryFilter::StartAfter {
                time_ms: 1000,
                revision: 22,
            },
            limit: Some(10),
        };
        let request = query.query(&settings).unwrap();
        let Some(proto::get_document_history_request::Version::V1(request)) = request.version
        else {
            panic!("expected history version one");
        };
        let Some(Filter::StartAfter(cursor)) = request.filter else {
            panic!("expected composite cursor");
        };
        assert_eq!((cursor.time_ms, cursor.revision), (1000, 22));
        for protocol in [12, 13, 14] {
            let settings = QuerySettings {
                protocol_version: PlatformVersion::get(protocol).unwrap(),
                ..settings
            };
            for filter in [
                DocumentHistoryFilter::StartAfter {
                    time_ms: 1000,
                    revision: 22,
                },
                DocumentHistoryFilter::StartAtRevision(2),
                DocumentHistoryFilter::Revision(2),
            ] {
                query.filter = filter;
                query.limit = Some(1);
                assert!(query.query(&settings).is_ok());
            }
        }
        query.filter = DocumentHistoryFilter::Revision(2);
        query.limit = Some(10);
        assert!(query.query(&settings).is_err());
        query.limit = Some(1);
        assert!(query.query(&settings).is_ok());
        query.filter = DocumentHistoryFilter::StartAtRevision(65536);
        assert!(query.query(&settings).is_ok());
        query.filter = DocumentHistoryFilter::StartAtRevision(65537);
        assert!(query.query(&settings).is_err());
    }

    #[test]
    fn should_reject_malformed_history_filters_before_protocol_discovery() {
        let request_settings = Default::default();
        for version in [
            PlatformVersion::get(13).unwrap(),
            PlatformVersion::get(14).unwrap(),
            PlatformVersion::latest(),
        ] {
            let settings = QuerySettings {
                request_settings: &request_settings,
                protocol_version: version,
                verified_protocol_version: 0,
                prove: true,
            };
            for (filter, limit) in [
                (DocumentHistoryFilter::StartAtTime(0), Some(0)),
                (DocumentHistoryFilter::StartAtTime(0), Some(11)),
                (DocumentHistoryFilter::StartAtTime(1 << 63), None),
                (
                    DocumentHistoryFilter::StartAfter {
                        time_ms: 1 << 63,
                        revision: 1,
                    },
                    None,
                ),
                (
                    DocumentHistoryFilter::StartAfter {
                        time_ms: 0,
                        revision: 0,
                    },
                    None,
                ),
                (DocumentHistoryFilter::Revision(0), None),
                (DocumentHistoryFilter::Revision(65537), None),
                (DocumentHistoryFilter::StartAtRevision(0), None),
                (DocumentHistoryFilter::StartAtRevision(65537), None),
                (DocumentHistoryFilter::Revision(1), Some(2)),
            ] {
                let query = DocumentHistoryQuery {
                    data_contract_id: [1; 32].into(),
                    document_type_name: "note".into(),
                    document_id: [2; 32].into(),
                    filter,
                    limit,
                };
                assert!(query.query(&settings).is_err());
            }
        }
    }
}
