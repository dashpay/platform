use crate::error::execution::ExecutionError;
use crate::error::query::QueryError;
use crate::error::Error;
use crate::metrics::{abci_response_code_metric_label, query_duration_metric};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transition_execution_proofs::{
    ProofOfStateAtBlock, RegistrationLease, RegistrationRefused, StateTransitionExecutionProofs,
    StateTransitionHash,
};
use crate::query::QueryValidationResult;
use crate::rpc::core::DefaultCoreRPC;
use crate::utils::spawn_blocking_task_with_name_if_supported;
use async_trait::async_trait;
use dapi_grpc::drive::v0::drive_internal_server::DriveInternal;
use dapi_grpc::drive::v0::get_state_transition_execution_proof_response::StateAtBlock;
use dapi_grpc::drive::v0::{
    GetProofsRequest, GetProofsResponse, GetStateTransitionExecutionProofRequest,
    GetStateTransitionExecutionProofResponse, RegisterStateTransitionExecutionProofRequest,
    RegisterStateTransitionExecutionProofResponse, UnregisterStateTransitionExecutionProofRequest,
    UnregisterStateTransitionExecutionProofResponse,
};
use dapi_grpc::platform::v0::get_path_elements_request;
use dapi_grpc::platform::v0::platform_server::Platform as PlatformService;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, GetAddressInfoRequest,
    GetAddressInfoResponse, GetAddressesBranchStateRequest, GetAddressesBranchStateResponse,
    GetAddressesInfosRequest, GetAddressesInfosResponse, GetAddressesPublicKeysRequest,
    GetAddressesPublicKeysResponse, GetAddressesTrunkStateRequest, GetAddressesTrunkStateResponse,
    GetAssetLockOutpointInfoRequest, GetAssetLockOutpointInfoResponse, GetBlocksRequest,
    GetBlocksResponse, GetConsensusParamsRequest, GetConsensusParamsResponse,
    GetContestedResourceIdentityVotesRequest, GetContestedResourceIdentityVotesResponse,
    GetContestedResourceVoteStateRequest, GetContestedResourceVoteStateResponse,
    GetContestedResourceVotersForIdentityRequest, GetContestedResourceVotersForIdentityResponse,
    GetContestedResourcesRequest, GetContestedResourcesResponse,
    GetContractDocumentRemovalsRequest, GetContractDocumentRemovalsResponse,
    GetContractFeePotsRequest, GetContractFeePotsResponse, GetContractFeeShareHoldersRequest,
    GetContractFeeShareHoldersResponse, GetContractFeeShareHoldingRequest,
    GetContractFeeShareHoldingResponse, GetContractGroupInfoRequest, GetContractGroupInfoResponse,
    GetContractGroupMembersRequest, GetContractGroupMembersResponse,
    GetContractGroupsForContractRequest, GetContractGroupsForContractResponse,
    GetContractModerationActionCountsRequest, GetContractModerationActionCountsResponse,
    GetContractModerationEntriesRequest, GetContractModerationEntriesResponse,
    GetContractModerationStatusRequest, GetContractModerationStatusResponse,
    GetContractTeamActionSignersRequest, GetContractTeamActionSignersResponse,
    GetContractTeamActionsRequest, GetContractTeamActionsResponse, GetCurrentQuorumsInfoRequest,
    GetCurrentQuorumsInfoResponse, GetDataContractHistoryRequest, GetDataContractHistoryResponse,
    GetDataContractRequest, GetDataContractResponse, GetDataContractsByRangeRequest,
    GetDataContractsLatestVersionsRequest, GetDataContractsLatestVersionsResponse,
    GetDataContractsRequest, GetDataContractsResponse, GetDocumentHistoryRequest,
    GetDocumentHistoryResponse, GetDocumentsRequest, GetDocumentsResponse,
    GetEmergencySwitchFlipsRequest, GetEmergencySwitchFlipsResponse, GetEmergencySwitchesRequest,
    GetEmergencySwitchesResponse, GetEpochsInfoRequest, GetEpochsInfoResponse,
    GetEvonodesProposedEpochBlocksByIdsRequest, GetEvonodesProposedEpochBlocksByRangeRequest,
    GetEvonodesProposedEpochBlocksResponse, GetFinalizedEpochInfosRequest,
    GetFinalizedEpochInfosResponse, GetGroupActionSignersRequest, GetGroupActionSignersResponse,
    GetGroupActionsRequest, GetGroupActionsResponse, GetGroupInfoRequest, GetGroupInfoResponse,
    GetGroupInfosRequest, GetGroupInfosResponse, GetIdentitiesBalancesRequest,
    GetIdentitiesBalancesResponse, GetIdentitiesContractKeysRequest,
    GetIdentitiesContractKeysResponse, GetIdentitiesTokenBalancesRequest,
    GetIdentitiesTokenBalancesResponse, GetIdentitiesTokenInfosRequest,
    GetIdentitiesTokenInfosResponse, GetIdentityBalanceAndRevisionRequest,
    GetIdentityBalanceAndRevisionResponse, GetIdentityBalanceRequest, GetIdentityBalanceResponse,
    GetIdentityByNonUniquePublicKeyHashRequest, GetIdentityByNonUniquePublicKeyHashResponse,
    GetIdentityByPublicKeyHashRequest, GetIdentityByPublicKeyHashResponse,
    GetIdentityContractNonceRequest, GetIdentityContractNonceResponse,
    GetIdentityKeysRemainingBudgetsRequest, GetIdentityKeysRemainingBudgetsResponse,
    GetIdentityKeysRequest, GetIdentityKeysResponse, GetIdentityNonceRequest,
    GetIdentityNonceResponse, GetIdentityRequest, GetIdentityResponse,
    GetIdentityTokenBalancesRequest, GetIdentityTokenBalancesResponse,
    GetIdentityTokenInfosRequest, GetIdentityTokenInfosResponse, GetMasternodeYesNoVoteRequest,
    GetMasternodeYesNoVoteResponse, GetMostRecentShieldedAnchorRequest,
    GetMostRecentShieldedAnchorResponse, GetOwnerTransactionsInBlockRequest,
    GetOwnerTransactionsInBlockResponse, GetPathElementsRequest, GetPathElementsResponse,
    GetPrefundedSpecializedBalanceRequest, GetPrefundedSpecializedBalanceResponse,
    GetPrivateDocumentEntriesRequest, GetPrivateDocumentEntriesResponse,
    GetProtocolVersionUpgradeStateRequest, GetProtocolVersionUpgradeStateResponse,
    GetProtocolVersionUpgradeVoteStatusRequest, GetProtocolVersionUpgradeVoteStatusResponse,
    GetRecentAddressBalanceChangesRequest, GetRecentAddressBalanceChangesResponse,
    GetRecentCompactedAddressBalanceChangesRequest,
    GetRecentCompactedAddressBalanceChangesResponse, GetRecentStateTransitionStatusRequest,
    GetRecentStateTransitionStatusResponse, GetShieldedAnchorsRequest, GetShieldedAnchorsResponse,
    GetShieldedEncryptedNotesRequest, GetShieldedEncryptedNotesResponse,
    GetShieldedNotesCountRequest, GetShieldedNotesCountResponse, GetShieldedNullifiersRequest,
    GetShieldedNullifiersResponse, GetShieldedPoolStateRequest, GetShieldedPoolStateResponse,
    GetStatusRequest, GetStatusResponse, GetTokenContractInfoRequest, GetTokenContractInfoResponse,
    GetTokenDirectPurchasePricesRequest, GetTokenDirectPurchasePricesResponse,
    GetTokenPerpetualDistributionLastClaimRequest, GetTokenPerpetualDistributionLastClaimResponse,
    GetTokenPreProgrammedDistributionsRequest, GetTokenPreProgrammedDistributionsResponse,
    GetTokenStatusesRequest, GetTokenStatusesResponse, GetTokenTotalSupplyRequest,
    GetTokenTotalSupplyResponse, GetTotalCreditsInPlatformRequest,
    GetTotalCreditsInPlatformResponse, GetVotePollsByEndDateRequest, GetVotePollsByEndDateResponse,
    GetYesNoVotePollStateRequest, GetYesNoVotePollStateResponse, SubscribeToEventsRequest,
    SubscribeToEventsResponse, WaitForStateTransitionResultRequest,
    WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::codegen::BoxStream;
use dapi_grpc::tonic::{Code, Request, Response, Status};
use dpp::version::PlatformVersion;
use drive::error::drive::DriveError as DriveInternalError;
use drive::error::Error as DriveError;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;
use tracing::Instrument;

const MAX_PATH_COMPONENTS: usize = 256;
const MAX_GROVEDB_KEY_BYTES: usize = 255;
const MAX_PATH_QUERY_BYTES: usize = 64 * 1024;
/// Longest part of a status message the service keeps; a longer message is cut there and gets
/// a short note with the number of bytes dropped. Tonic sends the message in the
/// `grpc-message` header, and an HTTP/2 peer refuses an oversized header list. The client then
/// sees a transport error instead of the original status and may retry it on other nodes.
/// A message can echo a request field of any length, such as a document type name.
const MAX_STATUS_MESSAGE_BYTES: usize = 1024;
/// How long a query waits before it checks again that the platform state and the committed
/// Drive state are of the same block.
const COMMITTED_STATE_WAIT_INTERVAL: Duration = Duration::from_millis(10);
/// How many times one query waits, 4 seconds in total, before it is refused. This stays well
/// under the default 10 second request timeout of the clients, so they get the error and can
/// retry on another node.
const MAX_COMMITTED_STATE_WAITS: usize = 400;

/// Service to handle platform queries
pub struct QueryService {
    platform: Arc<Platform<DefaultCoreRPC>>,
}

type QueryMethod<RQ, RS> = fn(
    &Platform<DefaultCoreRPC>,
    RQ,
    &PlatformState,
    &PlatformVersion,
) -> Result<QueryValidationResult<RS>, Error>;

impl QueryService {
    /// Creates new QueryService
    pub fn new(platform: Arc<Platform<DefaultCoreRPC>>) -> Self {
        Self { platform }
    }

    async fn handle_blocking_query<RQ, RS>(
        &self,
        request: Request<RQ>,
        query_method: QueryMethod<RQ, RS>,
        endpoint_name: &'static str,
    ) -> Result<Response<RS>, Status>
    where
        RS: Clone + Send + 'static,
        RQ: Send + Clone + 'static,
    {
        let mut response_duration_metric = query_duration_metric(endpoint_name);

        let platform = Arc::clone(&self.platform);

        let result = spawn_blocking_task_with_name_if_supported("query", move || {
            let mut result;

            let query_request = request.into_inner();

            let mut query_counter = 0;
            let mut wait_counter = 0;

            loop {
                let platform_state = platform.state.load();

                let platform_version = platform_state
                    .current_platform_version()
                    .map_err(|_| Status::unavailable("platform is not initialized"))?;

                // Query is using Platform execution state and Drive state to during the execution.
                // They are updating every block in finalize block ABCI handler.
                // The problem is that these two operations aren't atomic and some latency between
                // them could lead to data races. `committed_block_height_guard` counter that represents
                // the latest the height of latest committed Drive state and logic bellow ensures
                // that query is executed only after/before both states are updated.
                let committed_block_height_guard = platform
                    .committed_block_height_guard
                    .load(Ordering::Relaxed);

                if platform_state.last_committed_block_height() != committed_block_height_guard {
                    if wait_counter >= MAX_COMMITTED_STATE_WAITS {
                        tracing::warn!(
                            endpoint_name,
                            state_block_height = platform_state.last_committed_block_height(),
                            committed_block_height = committed_block_height_guard,
                            "query refused: the platform state and the committed Drive state \
                             stayed at different blocks",
                        );
                        return Err(query_error_into_status(QueryError::NotServiceable(
                            "platform is saturated (did not attempt query)".to_string(),
                        )));
                    }

                    // The loaded state may be the outdated one, so it is loaded again after the wait
                    wait_counter += 1;
                    sleep(COMMITTED_STATE_WAIT_INTERVAL);
                    continue;
                }

                result = query_method(
                    &platform,
                    query_request.clone(),
                    &platform_state,
                    platform_version,
                );

                let committed_block_height_guard = platform
                    .committed_block_height_guard
                    .load(Ordering::Relaxed);

                if platform_state.last_committed_block_height() == committed_block_height_guard {
                    // in this case the query almost certainly executed correctly
                    break;
                } else {
                    query_counter += 1;

                    if query_counter > 2 {
                        // This should never be possible
                        return Err(query_error_into_status(QueryError::NotServiceable(
                            "platform is saturated".to_string(),
                        )));
                    }
                }
            }

            query_result_into_response(result).map(Response::new)
        })?
        .instrument(tracing::trace_span!("query", endpoint_name))
        .await
        .map_err(|error| Status::internal(format!("query thread failed: {}", error)))?;

        // Query logging and metrics
        let code = match &result {
            Ok(_) => Code::Ok,
            Err(status) => status.code(),
        };

        let code_label = format!("{:?}", code).to_lowercase();

        // Add code to response duration metric
        let label = abci_response_code_metric_label(code);
        response_duration_metric.add_label(label);

        match code {
            // User errors
            Code::Ok
            | Code::InvalidArgument
            | Code::NotFound
            | Code::AlreadyExists
            | Code::ResourceExhausted
            | Code::PermissionDenied
            | Code::Unavailable
            | Code::Aborted
            | Code::FailedPrecondition
            | Code::OutOfRange
            | Code::Cancelled
            | Code::DeadlineExceeded
            | Code::Unauthenticated => {
                let elapsed_time = response_duration_metric.elapsed().as_secs_f64();

                tracing::trace!(
                    elapsed_time,
                    endpoint_name,
                    code = code_label,
                    "query '{}' executed with code {:?} in {} secs",
                    endpoint_name,
                    code,
                    elapsed_time
                );
            }
            // System errors
            Code::Unknown | Code::Unimplemented | Code::Internal | Code::DataLoss => {
                tracing::error!(
                    endpoint_name,
                    code = code_label,
                    "query '{}' execution failed with code {:?}",
                    endpoint_name,
                    code
                );
            }
        }

        result
    }
}

fn respond_with_unimplemented<RS>(name: &str) -> Result<Response<RS>, Status> {
    tracing::error!("{} endpoint is called but it's not supported", name);

    Err(Status::unimplemented("the endpoint is not supported"))
}

#[async_trait]
impl PlatformService for QueryService {
    // Served by DAPI from the Tenderdash block store, not by Drive.
    type subscribeToEventsStream = BoxStream<SubscribeToEventsResponse>;

    async fn subscribe_to_events(
        &self,
        _request: Request<SubscribeToEventsRequest>,
    ) -> Result<Response<Self::subscribeToEventsStream>, Status> {
        respond_with_unimplemented("subscribe_to_events")
    }

    async fn broadcast_state_transition(
        &self,
        _request: Request<BroadcastStateTransitionRequest>,
    ) -> Result<Response<BroadcastStateTransitionResponse>, Status> {
        respond_with_unimplemented("broadcast_state_transition")
    }

    async fn get_identity(
        &self,
        request: Request<GetIdentityRequest>,
    ) -> Result<Response<GetIdentityResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity,
            "get_identity",
        )
        .await
    }

    async fn get_identities_contract_keys(
        &self,
        request: Request<GetIdentitiesContractKeysRequest>,
    ) -> Result<Response<GetIdentitiesContractKeysResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identities_contract_keys,
            "get_identities_contract_keys",
        )
        .await
    }

    async fn get_identity_keys(
        &self,
        request: Request<GetIdentityKeysRequest>,
    ) -> Result<Response<GetIdentityKeysResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_keys,
            "get_identity_keys",
        )
        .await
    }

    async fn get_identity_nonce(
        &self,
        request: Request<GetIdentityNonceRequest>,
    ) -> Result<Response<GetIdentityNonceResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_nonce,
            "get_identity_nonce",
        )
        .await
    }

    async fn get_identity_contract_nonce(
        &self,
        request: Request<GetIdentityContractNonceRequest>,
    ) -> Result<Response<GetIdentityContractNonceResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_contract_nonce,
            "get_identity_contract_nonce",
        )
        .await
    }

    async fn get_identity_keys_remaining_budgets(
        &self,
        request: Request<GetIdentityKeysRemainingBudgetsRequest>,
    ) -> Result<Response<GetIdentityKeysRemainingBudgetsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_keys_remaining_budgets,
            "get_identity_keys_remaining_budgets",
        )
        .await
    }

    async fn get_identity_balance(
        &self,
        request: Request<GetIdentityBalanceRequest>,
    ) -> Result<Response<GetIdentityBalanceResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_balance,
            "get_identity_balance",
        )
        .await
    }

    async fn get_identity_balance_and_revision(
        &self,
        request: Request<GetIdentityBalanceAndRevisionRequest>,
    ) -> Result<Response<GetIdentityBalanceAndRevisionResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_balance_and_revision,
            "get_identity_balance_and_revision",
        )
        .await
    }

    async fn get_asset_lock_outpoint_info(
        &self,
        request: Request<GetAssetLockOutpointInfoRequest>,
    ) -> Result<Response<GetAssetLockOutpointInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_asset_lock_outpoint_info,
            "get_asset_lock_outpoint_info",
        )
        .await
    }

    async fn get_data_contract(
        &self,
        request: Request<GetDataContractRequest>,
    ) -> Result<Response<GetDataContractResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_data_contract,
            "get_data_contract",
        )
        .await
    }

    async fn get_data_contract_history(
        &self,
        request: Request<GetDataContractHistoryRequest>,
    ) -> Result<Response<GetDataContractHistoryResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_data_contract_history,
            "get_data_contract_history",
        )
        .await
    }

    async fn get_data_contracts(
        &self,
        request: Request<GetDataContractsRequest>,
    ) -> Result<Response<GetDataContractsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_data_contracts,
            "get_data_contracts",
        )
        .await
    }

    async fn get_data_contracts_by_range(
        &self,
        request: Request<GetDataContractsByRangeRequest>,
    ) -> Result<Response<GetDataContractsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_data_contracts_by_range,
            "get_data_contracts_by_range",
        )
        .await
    }

    async fn get_data_contracts_latest_versions(
        &self,
        request: Request<GetDataContractsLatestVersionsRequest>,
    ) -> Result<Response<GetDataContractsLatestVersionsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_data_contracts_latest_versions,
            "get_data_contracts_latest_versions",
        )
        .await
    }

    async fn get_contract_group_info(
        &self,
        request: Request<GetContractGroupInfoRequest>,
    ) -> Result<Response<GetContractGroupInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_group_info,
            "get_contract_group_info",
        )
        .await
    }

    async fn get_contract_moderation_status(
        &self,
        request: Request<GetContractModerationStatusRequest>,
    ) -> Result<Response<GetContractModerationStatusResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_moderation_status,
            "get_contract_moderation_status",
        )
        .await
    }

    async fn get_contract_document_removals(
        &self,
        request: Request<GetContractDocumentRemovalsRequest>,
    ) -> Result<Response<GetContractDocumentRemovalsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_document_removals,
            "get_contract_document_removals",
        )
        .await
    }

    async fn get_contract_team_actions(
        &self,
        request: Request<GetContractTeamActionsRequest>,
    ) -> Result<Response<GetContractTeamActionsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_team_actions,
            "get_contract_team_actions",
        )
        .await
    }

    async fn get_contract_team_action_signers(
        &self,
        request: Request<GetContractTeamActionSignersRequest>,
    ) -> Result<Response<GetContractTeamActionSignersResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_team_action_signers,
            "get_contract_team_action_signers",
        )
        .await
    }

    async fn get_contract_moderation_action_counts(
        &self,
        request: Request<GetContractModerationActionCountsRequest>,
    ) -> Result<Response<GetContractModerationActionCountsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_moderation_action_counts,
            "get_contract_moderation_action_counts",
        )
        .await
    }

    async fn get_contract_moderation_entries(
        &self,
        request: Request<GetContractModerationEntriesRequest>,
    ) -> Result<Response<GetContractModerationEntriesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_moderation_entries,
            "get_contract_moderation_entries",
        )
        .await
    }

    async fn get_contract_fee_pots(
        &self,
        request: Request<GetContractFeePotsRequest>,
    ) -> Result<Response<GetContractFeePotsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_fee_pots,
            "get_contract_fee_pots",
        )
        .await
    }

    async fn get_contract_fee_share_holding(
        &self,
        request: Request<GetContractFeeShareHoldingRequest>,
    ) -> Result<Response<GetContractFeeShareHoldingResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_fee_share_holding,
            "get_contract_fee_share_holding",
        )
        .await
    }

    async fn get_contract_fee_share_holders(
        &self,
        request: Request<GetContractFeeShareHoldersRequest>,
    ) -> Result<Response<GetContractFeeShareHoldersResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_fee_share_holders,
            "get_contract_fee_share_holders",
        )
        .await
    }

    async fn get_contract_group_members(
        &self,
        request: Request<GetContractGroupMembersRequest>,
    ) -> Result<Response<GetContractGroupMembersResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_group_members,
            "get_contract_group_members",
        )
        .await
    }

    async fn get_contract_groups_for_contract(
        &self,
        request: Request<GetContractGroupsForContractRequest>,
    ) -> Result<Response<GetContractGroupsForContractResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contract_groups_for_contract,
            "get_contract_groups_for_contract",
        )
        .await
    }

    async fn get_document_history(
        &self,
        request: Request<GetDocumentHistoryRequest>,
    ) -> Result<Response<GetDocumentHistoryResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_document_history,
            "get_document_history",
        )
        .await
    }

    async fn get_documents(
        &self,
        request: Request<GetDocumentsRequest>,
    ) -> Result<Response<GetDocumentsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_documents,
            "get_documents",
        )
        .await
    }

    async fn get_identity_by_public_key_hash(
        &self,
        request: Request<GetIdentityByPublicKeyHashRequest>,
    ) -> Result<Response<GetIdentityByPublicKeyHashResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_by_public_key_hash,
            "get_identity_by_public_key_hash",
        )
        .await
    }

    async fn get_identity_by_non_unique_public_key_hash(
        &self,
        request: Request<GetIdentityByNonUniquePublicKeyHashRequest>,
    ) -> Result<Response<GetIdentityByNonUniquePublicKeyHashResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_by_non_unique_public_key_hash,
            "get_identity_by_non_unique_public_key_hash",
        )
        .await
    }

    async fn wait_for_state_transition_result(
        &self,
        _request: Request<WaitForStateTransitionResultRequest>,
    ) -> Result<Response<WaitForStateTransitionResultResponse>, Status> {
        respond_with_unimplemented("wait_for_state_transition_result")
    }

    async fn get_recent_state_transition_status(
        &self,
        _request: Request<GetRecentStateTransitionStatusRequest>,
    ) -> Result<Response<GetRecentStateTransitionStatusResponse>, Status> {
        respond_with_unimplemented("get_recent_state_transition_status")
    }

    async fn get_owner_transactions_in_block(
        &self,
        _request: Request<GetOwnerTransactionsInBlockRequest>,
    ) -> Result<Response<GetOwnerTransactionsInBlockResponse>, Status> {
        respond_with_unimplemented("get_owner_transactions_in_block")
    }

    async fn get_blocks(
        &self,
        _request: Request<GetBlocksRequest>,
    ) -> Result<Response<GetBlocksResponse>, Status> {
        respond_with_unimplemented("get_blocks")
    }

    async fn get_consensus_params(
        &self,
        _request: Request<GetConsensusParamsRequest>,
    ) -> Result<Response<GetConsensusParamsResponse>, Status> {
        respond_with_unimplemented("get_consensus_params")
    }

    async fn get_protocol_version_upgrade_state(
        &self,
        request: Request<GetProtocolVersionUpgradeStateRequest>,
    ) -> Result<Response<GetProtocolVersionUpgradeStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_version_upgrade_state,
            "get_protocol_version_upgrade_state",
        )
        .await
    }

    async fn get_protocol_version_upgrade_vote_status(
        &self,
        request: Request<GetProtocolVersionUpgradeVoteStatusRequest>,
    ) -> Result<Response<GetProtocolVersionUpgradeVoteStatusResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_version_upgrade_vote_status,
            "get_protocol_version_upgrade_vote_status",
        )
        .await
    }

    async fn get_epochs_info(
        &self,
        request: Request<GetEpochsInfoRequest>,
    ) -> Result<Response<GetEpochsInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_epoch_infos,
            "get_epochs_info",
        )
        .await
    }

    async fn get_path_elements(
        &self,
        request: Request<GetPathElementsRequest>,
    ) -> Result<Response<GetPathElementsResponse>, Status> {
        validate_path_elements_request(request.get_ref())?;
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_path_elements,
            "get_path_elements",
        )
        .await
    }

    async fn get_contested_resources(
        &self,
        request: Request<GetContestedResourcesRequest>,
    ) -> Result<Response<GetContestedResourcesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contested_resources,
            "get_contested_resources",
        )
        .await
    }

    async fn get_contested_resource_vote_state(
        &self,
        request: Request<GetContestedResourceVoteStateRequest>,
    ) -> Result<Response<GetContestedResourceVoteStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contested_resource_vote_state,
            "get_contested_resource_vote_state",
        )
        .await
    }

    async fn get_contested_resource_voters_for_identity(
        &self,
        request: Request<GetContestedResourceVotersForIdentityRequest>,
    ) -> Result<Response<GetContestedResourceVotersForIdentityResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contested_resource_voters_for_identity,
            "get_contested_resource_voters_for_identity",
        )
        .await
    }

    async fn get_contested_resource_identity_votes(
        &self,
        request: Request<GetContestedResourceIdentityVotesRequest>,
    ) -> Result<Response<GetContestedResourceIdentityVotesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_contested_resource_identity_votes,
            "get_contested_resource_identity_votes",
        )
        .await
    }

    async fn get_vote_polls_by_end_date(
        &self,
        request: Request<GetVotePollsByEndDateRequest>,
    ) -> Result<Response<GetVotePollsByEndDateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_vote_polls_by_end_date_query,
            "get_vote_polls_by_end_date",
        )
        .await
    }

    async fn get_yes_no_vote_poll_state(
        &self,
        request: Request<GetYesNoVotePollStateRequest>,
    ) -> Result<Response<GetYesNoVotePollStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_yes_no_vote_poll_state,
            "get_yes_no_vote_poll_state",
        )
        .await
    }

    async fn get_masternode_yes_no_vote(
        &self,
        request: Request<GetMasternodeYesNoVoteRequest>,
    ) -> Result<Response<GetMasternodeYesNoVoteResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_masternode_yes_no_vote,
            "get_masternode_yes_no_vote",
        )
        .await
    }

    async fn get_emergency_switches(
        &self,
        request: Request<GetEmergencySwitchesRequest>,
    ) -> Result<Response<GetEmergencySwitchesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_emergency_switches,
            "get_emergency_switches",
        )
        .await
    }

    async fn get_emergency_switch_flips(
        &self,
        request: Request<GetEmergencySwitchFlipsRequest>,
    ) -> Result<Response<GetEmergencySwitchFlipsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_emergency_switch_flips,
            "get_emergency_switch_flips",
        )
        .await
    }

    async fn get_prefunded_specialized_balance(
        &self,
        request: Request<GetPrefundedSpecializedBalanceRequest>,
    ) -> Result<Response<GetPrefundedSpecializedBalanceResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_prefunded_specialized_balance,
            "get_prefunded_specialized_balance",
        )
        .await
    }

    async fn get_total_credits_in_platform(
        &self,
        request: Request<GetTotalCreditsInPlatformRequest>,
    ) -> Result<Response<GetTotalCreditsInPlatformResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_total_credits_in_platform,
            "get_total_credits_in_platform",
        )
        .await
    }

    async fn get_identities_balances(
        &self,
        request: Request<GetIdentitiesBalancesRequest>,
    ) -> Result<Response<GetIdentitiesBalancesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identities_balances,
            "get_identities_balances",
        )
        .await
    }

    async fn get_status(
        &self,
        request: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_partial_status,
            "query_partial_status",
        )
        .await
    }

    async fn get_evonodes_proposed_epoch_blocks_by_ids(
        &self,
        request: Request<GetEvonodesProposedEpochBlocksByIdsRequest>,
    ) -> Result<Response<GetEvonodesProposedEpochBlocksResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_proposed_block_counts_by_evonode_ids,
            "query_proposed_block_counts_by_evonode_ids",
        )
        .await
    }

    async fn get_evonodes_proposed_epoch_blocks_by_range(
        &self,
        request: Request<GetEvonodesProposedEpochBlocksByRangeRequest>,
    ) -> Result<Response<GetEvonodesProposedEpochBlocksResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_proposed_block_counts_by_range,
            "query_proposed_block_counts_by_range",
        )
        .await
    }

    async fn get_current_quorums_info(
        &self,
        request: Request<GetCurrentQuorumsInfoRequest>,
    ) -> Result<Response<GetCurrentQuorumsInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_current_quorums_info,
            "query_current_quorums_info",
        )
        .await
    }

    async fn get_identity_token_balances(
        &self,
        request: Request<GetIdentityTokenBalancesRequest>,
    ) -> Result<Response<GetIdentityTokenBalancesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_token_balances,
            "query_identity_token_balances",
        )
        .await
    }

    async fn get_identities_token_balances(
        &self,
        request: Request<GetIdentitiesTokenBalancesRequest>,
    ) -> Result<Response<GetIdentitiesTokenBalancesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identities_token_balances,
            "query_identities_token_balances",
        )
        .await
    }

    async fn get_identity_token_infos(
        &self,
        request: Request<GetIdentityTokenInfosRequest>,
    ) -> Result<Response<GetIdentityTokenInfosResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identity_token_infos,
            "query_identity_token_infos",
        )
        .await
    }

    async fn get_identities_token_infos(
        &self,
        request: Request<GetIdentitiesTokenInfosRequest>,
    ) -> Result<Response<GetIdentitiesTokenInfosResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_identities_token_infos,
            "query_identities_token_infos",
        )
        .await
    }

    async fn get_token_statuses(
        &self,
        request: Request<GetTokenStatusesRequest>,
    ) -> Result<Response<GetTokenStatusesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_statuses,
            "get_token_statuses",
        )
        .await
    }

    async fn get_token_pre_programmed_distributions(
        &self,
        request: Request<GetTokenPreProgrammedDistributionsRequest>,
    ) -> Result<Response<GetTokenPreProgrammedDistributionsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_pre_programmed_distributions,
            "get_token_pre_programmed_distributions",
        )
        .await
    }

    async fn get_token_total_supply(
        &self,
        request: Request<GetTokenTotalSupplyRequest>,
    ) -> Result<Response<GetTokenTotalSupplyResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_total_supply,
            "get_token_total_supply",
        )
        .await
    }

    async fn get_group_info(
        &self,
        request: Request<GetGroupInfoRequest>,
    ) -> Result<Response<GetGroupInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_group_info,
            "get_group_info",
        )
        .await
    }

    async fn get_group_infos(
        &self,
        request: Request<GetGroupInfosRequest>,
    ) -> Result<Response<GetGroupInfosResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_group_infos,
            "get_group_infos",
        )
        .await
    }

    async fn get_group_actions(
        &self,
        request: Request<GetGroupActionsRequest>,
    ) -> Result<Response<GetGroupActionsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_group_actions,
            "get_group_actions",
        )
        .await
    }

    async fn get_group_action_signers(
        &self,
        request: Request<GetGroupActionSignersRequest>,
    ) -> Result<Response<GetGroupActionSignersResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_group_action_signers,
            "get_group_action_signers",
        )
        .await
    }

    async fn get_token_direct_purchase_prices(
        &self,
        request: Request<GetTokenDirectPurchasePricesRequest>,
    ) -> Result<Response<GetTokenDirectPurchasePricesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_direct_purchase_prices,
            "get_token_direct_purchase_prices",
        )
        .await
    }

    async fn get_token_contract_info(
        &self,
        request: Request<GetTokenContractInfoRequest>,
    ) -> Result<Response<GetTokenContractInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_contract_info,
            "get_token_contract_info",
        )
        .await
    }

    async fn get_token_perpetual_distribution_last_claim(
        &self,
        request: Request<GetTokenPerpetualDistributionLastClaimRequest>,
    ) -> Result<Response<GetTokenPerpetualDistributionLastClaimResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_token_perpetual_distribution_last_claim,
            "get_token_perpetual_distribution_last_claim",
        )
        .await
    }

    async fn get_finalized_epoch_infos(
        &self,
        request: Request<GetFinalizedEpochInfosRequest>,
    ) -> Result<Response<GetFinalizedEpochInfosResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_finalized_epoch_infos,
            "get_finalized_epoch_infos",
        )
        .await
    }

    async fn get_address_info(
        &self,
        request: Request<GetAddressInfoRequest>,
    ) -> Result<Response<GetAddressInfoResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_address_info,
            "get_address_info",
        )
        .await
    }

    async fn get_addresses_infos(
        &self,
        request: Request<GetAddressesInfosRequest>,
    ) -> Result<Response<GetAddressesInfosResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_addresses_infos,
            "get_addresses_infos",
        )
        .await
    }

    async fn get_addresses_public_keys(
        &self,
        request: Request<GetAddressesPublicKeysRequest>,
    ) -> Result<Response<GetAddressesPublicKeysResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_addresses_public_keys,
            "get_addresses_public_keys",
        )
        .await
    }

    async fn get_addresses_trunk_state(
        &self,
        request: Request<GetAddressesTrunkStateRequest>,
    ) -> Result<Response<GetAddressesTrunkStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_addresses_trunk_state,
            "get_addresses_trunk_state",
        )
        .await
    }

    async fn get_addresses_branch_state(
        &self,
        request: Request<GetAddressesBranchStateRequest>,
    ) -> Result<Response<GetAddressesBranchStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_addresses_branch_state,
            "get_addresses_branch_state",
        )
        .await
    }

    async fn get_recent_address_balance_changes(
        &self,
        request: Request<GetRecentAddressBalanceChangesRequest>,
    ) -> Result<Response<GetRecentAddressBalanceChangesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_recent_address_balance_changes,
            "get_recent_address_balance_changes",
        )
        .await
    }

    async fn get_recent_compacted_address_balance_changes(
        &self,
        request: Request<GetRecentCompactedAddressBalanceChangesRequest>,
    ) -> Result<Response<GetRecentCompactedAddressBalanceChangesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_recent_compacted_address_balance_changes,
            "get_recent_compacted_address_balance_changes",
        )
        .await
    }

    async fn get_shielded_encrypted_notes(
        &self,
        request: Request<GetShieldedEncryptedNotesRequest>,
    ) -> Result<Response<GetShieldedEncryptedNotesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_shielded_encrypted_notes,
            "get_shielded_encrypted_notes",
        )
        .await
    }

    async fn get_shielded_anchors(
        &self,
        request: Request<GetShieldedAnchorsRequest>,
    ) -> Result<Response<GetShieldedAnchorsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_shielded_anchors,
            "get_shielded_anchors",
        )
        .await
    }

    async fn get_most_recent_shielded_anchor(
        &self,
        request: Request<GetMostRecentShieldedAnchorRequest>,
    ) -> Result<Response<GetMostRecentShieldedAnchorResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_most_recent_shielded_anchor,
            "get_most_recent_shielded_anchor",
        )
        .await
    }

    async fn get_shielded_pool_state(
        &self,
        request: Request<GetShieldedPoolStateRequest>,
    ) -> Result<Response<GetShieldedPoolStateResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_shielded_pool_state,
            "get_shielded_pool_state",
        )
        .await
    }

    async fn get_shielded_notes_count(
        &self,
        request: Request<GetShieldedNotesCountRequest>,
    ) -> Result<Response<GetShieldedNotesCountResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_shielded_notes_count,
            "get_shielded_notes_count",
        )
        .await
    }

    async fn get_shielded_nullifiers(
        &self,
        request: Request<GetShieldedNullifiersRequest>,
    ) -> Result<Response<GetShieldedNullifiersResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_shielded_nullifiers,
            "get_shielded_nullifiers",
        )
        .await
    }

    async fn get_private_document_entries(
        &self,
        request: Request<GetPrivateDocumentEntriesRequest>,
    ) -> Result<Response<GetPrivateDocumentEntriesResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_private_document_entries,
            "get_private_document_entries",
        )
        .await
    }
}

#[async_trait]
impl DriveInternal for QueryService {
    async fn get_proofs(
        &self,
        request: Request<GetProofsRequest>,
    ) -> Result<Response<GetProofsResponse>, Status> {
        self.handle_blocking_query(
            request,
            Platform::<DefaultCoreRPC>::query_proofs,
            "get_proofs",
        )
        .await
    }

    async fn register_state_transition_execution_proof(
        &self,
        request: Request<RegisterStateTransitionExecutionProofRequest>,
    ) -> Result<Response<RegisterStateTransitionExecutionProofResponse>, Status> {
        register_state_transition_execution_proof(
            &self.platform.state_transition_execution_proofs,
            request.get_ref(),
        )
        .map(Response::new)
    }

    async fn unregister_state_transition_execution_proof(
        &self,
        request: Request<UnregisterStateTransitionExecutionProofRequest>,
    ) -> Result<Response<UnregisterStateTransitionExecutionProofResponse>, Status> {
        unregister_state_transition_execution_proof(
            &self.platform.state_transition_execution_proofs,
            request.get_ref(),
        )
        .map(Response::new)
    }

    async fn get_state_transition_execution_proof(
        &self,
        request: Request<GetStateTransitionExecutionProofRequest>,
    ) -> Result<Response<GetStateTransitionExecutionProofResponse>, Status> {
        get_state_transition_execution_proof(
            &self.platform.state_transition_execution_proofs,
            request.get_ref(),
        )
        .map(Response::new)
    }
}

/// Registers a state transition for an execution proof. `RESOURCE_EXHAUSTED` when Drive holds
/// as many registrations as it keeps.
fn register_state_transition_execution_proof(
    proofs: &StateTransitionExecutionProofs,
    request: &RegisterStateTransitionExecutionProofRequest,
) -> Result<RegisterStateTransitionExecutionProofResponse, Status> {
    let hash = state_transition_hash(&request.state_transition_hash)?;
    let lease = registration_lease(&request.lease)?;

    proofs
        .register(hash, lease)
        .map_err(|refused| match refused {
            RegistrationRefused::TooManyRegistered => Status::resource_exhausted(
                "too many state transitions are registered for an execution proof",
            ),
            RegistrationRefused::LeaseReleased => Status::failed_precondition(
                "the registration lease was released already; register with a new lease",
            ),
        })?;

    Ok(RegisterStateTransitionExecutionProofResponse {})
}

/// Releases one registration of a state transition for an execution proof.
fn unregister_state_transition_execution_proof(
    proofs: &StateTransitionExecutionProofs,
    request: &UnregisterStateTransitionExecutionProofRequest,
) -> Result<UnregisterStateTransitionExecutionProofResponse, Status> {
    let hash = state_transition_hash(&request.state_transition_hash)?;
    let lease = registration_lease(&request.lease)?;

    proofs.unregister(&hash, &lease);

    Ok(UnregisterStateTransitionExecutionProofResponse {})
}

/// The execution proof Drive made for a state transition, both sides absent when it has none.
fn get_state_transition_execution_proof(
    proofs: &StateTransitionExecutionProofs,
    request: &GetStateTransitionExecutionProofRequest,
) -> Result<GetStateTransitionExecutionProofResponse, Status> {
    let hash = state_transition_hash(&request.state_transition_hash)?;

    let proof = proofs.get(&hash);
    let state_at_block = |state: &ProofOfStateAtBlock| StateAtBlock {
        proof: Some(state.proof.clone()),
        metadata: Some(state.metadata.clone()),
    };

    Ok(GetStateTransitionExecutionProofResponse {
        before: proof.as_deref().map(|proof| state_at_block(&proof.before)),
        after: proof.as_deref().map(|proof| state_at_block(&proof.after)),
    })
}

/// The hash a state transition is registered and fetched by, which is 32 bytes.
fn state_transition_hash(bytes: &[u8]) -> Result<StateTransitionHash, Status> {
    bytes.try_into().map_err(|_| {
        Status::invalid_argument(format!(
            "state_transition_hash must be 32 bytes, got {}",
            bytes.len()
        ))
    })
}

/// The lease a registration is held by, which is 16 bytes.
fn registration_lease(bytes: &[u8]) -> Result<RegistrationLease, Status> {
    bytes.try_into().map_err(|_| {
        Status::invalid_argument(format!("lease must be 16 bytes, got {}", bytes.len()))
    })
}

fn query_error_into_status(error: QueryError) -> Status {
    match error {
        QueryError::NotFound(message) => Status::not_found(bounded_message(message)),
        QueryError::InvalidArgument(message) => Status::invalid_argument(bounded_message(message)),
        QueryError::Query(error) | QueryError::Drive(DriveError::Query(error)) => {
            Status::invalid_argument(bounded_message(error.to_string()))
        }
        QueryError::TooManyElements(message) => Status::invalid_argument(bounded_message(message)),
        QueryError::ResourceExhausted(message) => {
            Status::resource_exhausted(bounded_message(message))
        }
        // A feature the current protocol version does not have yet. Whether it is active
        // depends only on the protocol version, which every node at this height shares, not on
        // this node's build, so the refusal is no fault of this node and must not get it banned.
        error @ QueryError::Drive(DriveError::Drive(DriveInternalError::VersionNotActive {
            ..
        })) => Status::invalid_argument(bounded_message(error.to_string())),
        // A request version below the ones the current protocol version serves was retired by
        // a protocol upgrade. The versions served depend only on the protocol version, which
        // every node at this height shares, so no other node serves it either: the refusal is
        // the request's to change, and must not get this node banned by a client older than
        // the network.
        error @ QueryError::UnsupportedQueryVersion(_, min_version, _, _, given)
            if given < min_version =>
        {
            Status::invalid_argument(bounded_message(error.to_string()))
        }
        // A request this node cannot decode, or a request version above the ones it serves,
        // may be one a newer node serves, so these stay retryable on another node.
        _ => {
            tracing::error!("unexpected query error: {:?}", error);

            Status::unknown(bounded_message(error.to_string()))
        }
    }
}

/// The response, or the status, the service answers for a query method's result.
pub(super) fn query_result_into_response<T: Clone>(
    result: Result<QueryValidationResult<T>, Error>,
) -> Result<T, Status> {
    let mut query_result = result.map_err(error_into_status)?;

    if query_result.is_valid() {
        query_result
            .into_data()
            .map_err(|error| error_into_status(error.into()))
    } else {
        let error = query_result.errors.swap_remove(0);

        Err(query_error_into_status(error))
    }
}

fn error_into_status(error: Error) -> Status {
    match error {
        // A query syntax error is the request's fault whichever layer finds it. As an internal
        // error, clients would retry it on every other node and stop using each one.
        Error::Drive(DriveError::Query(error)) => {
            Status::invalid_argument(bounded_message(error.to_string()))
        }
        // A feature the current protocol version does not have yet, refused alike by every node
        // at this height whatever its build.
        error @ (Error::Drive(DriveError::Drive(DriveInternalError::VersionNotActive {
            ..
        }))
        | Error::Execution(ExecutionError::VersionNotActive { .. })) => {
            Status::invalid_argument(bounded_message(format!("query: {}", error)))
        }
        error => Status::internal(bounded_message(format!("query: {}", error))),
    }
}

fn bounded_message(mut message: String) -> String {
    if message.len() <= MAX_STATUS_MESSAGE_BYTES {
        return message;
    }
    let end = message.floor_char_boundary(MAX_STATUS_MESSAGE_BYTES);
    let truncated = message.len() - end;
    message.truncate(end);
    message.push_str(&format!("... ({} bytes truncated)", truncated));
    message
}

fn validate_path_elements_request(request: &GetPathElementsRequest) -> Result<(), Status> {
    let v0 = match request.version.as_ref() {
        Some(get_path_elements_request::Version::V0(v0)) => v0,
        None => return Err(Status::invalid_argument("missing request version")),
    };
    let max_keys = PlatformVersion::latest()
        .drive_abci
        .query
        .max_returned_elements as usize;
    if v0.path.len() > MAX_PATH_COMPONENTS || v0.keys.len() > max_keys {
        return Err(Status::resource_exhausted(
            "too many path or key components",
        ));
    }

    let total_bytes = v0
        .path
        .iter()
        .chain(&v0.keys)
        .try_fold(0usize, |total, component| {
            if component.len() > MAX_GROVEDB_KEY_BYTES {
                return Err(Status::resource_exhausted(
                    "path or key component is too large",
                ));
            }
            total
                .checked_add(component.len())
                .ok_or_else(|| Status::resource_exhausted("path query size overflow"))
        })?;

    if total_bytes > MAX_PATH_QUERY_BYTES {
        return Err(Status::resource_exhausted(
            "aggregate path query bytes exceed limit",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_path_elements_request::GetPathElementsRequestV0;

    mod state_transition_execution_proofs {
        use super::*;
        use crate::platform_types::state_transition_execution_proofs::{
            StateTransitionExecutionProof, MAX_REGISTERED_STATE_TRANSITIONS,
        };
        use dapi_grpc::platform::v0::{Proof, ResponseMetadata};

        fn register(
            proofs: &StateTransitionExecutionProofs,
            hash: Vec<u8>,
            lease: Vec<u8>,
        ) -> Result<(), Status> {
            register_state_transition_execution_proof(
                proofs,
                &RegisterStateTransitionExecutionProofRequest {
                    state_transition_hash: hash,
                    lease,
                },
            )
            .map(|_| ())
        }

        fn unregister(
            proofs: &StateTransitionExecutionProofs,
            hash: Vec<u8>,
            lease: Vec<u8>,
        ) -> Result<(), Status> {
            unregister_state_transition_execution_proof(
                proofs,
                &UnregisterStateTransitionExecutionProofRequest {
                    state_transition_hash: hash,
                    lease,
                },
            )
            .map(|_| ())
        }

        fn get(
            proofs: &StateTransitionExecutionProofs,
            hash: Vec<u8>,
        ) -> Result<GetStateTransitionExecutionProofResponse, Status> {
            get_state_transition_execution_proof(
                proofs,
                &GetStateTransitionExecutionProofRequest {
                    state_transition_hash: hash,
                },
            )
        }

        fn side(height: u64) -> ProofOfStateAtBlock {
            ProofOfStateAtBlock {
                proof: Proof {
                    grovedb_proof: vec![height as u8],
                    ..Default::default()
                },
                metadata: ResponseMetadata {
                    height,
                    ..Default::default()
                },
            }
        }

        #[test]
        fn should_answer_a_full_registry_with_resource_exhausted_until_a_slot_is_freed() {
            let proofs = StateTransitionExecutionProofs::default();
            for index in 0..MAX_REGISTERED_STATE_TRANSITIONS {
                let mut hash = vec![0; 32];
                hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
                let mut lease = vec![0; 16];
                lease[..8].copy_from_slice(&(index as u64).to_be_bytes());
                register(&proofs, hash, lease).expect("expected to register");
            }

            let status = register(&proofs, vec![255; 32], vec![255; 16]).unwrap_err();
            assert_eq!(status.code(), Code::ResourceExhausted);

            unregister(&proofs, vec![0; 32], vec![0; 16]).expect("expected to unregister");
            register(&proofs, vec![255; 32], vec![255; 16]).expect("expected a freed slot");
        }

        #[test]
        fn should_answer_a_registration_after_its_release_with_failed_precondition() {
            let proofs = StateTransitionExecutionProofs::default();
            unregister(&proofs, vec![1; 32], vec![1; 16]).expect("expected to unregister");

            let status = register(&proofs, vec![1; 32], vec![1; 16]).unwrap_err();

            assert_eq!(status.code(), Code::FailedPrecondition);
            assert!(!proofs.has_registered());
        }

        #[test]
        fn should_answer_both_sides_of_a_proof_and_none_without_one() {
            let proofs = StateTransitionExecutionProofs::default();
            proofs.store(
                [1; 32],
                10,
                StateTransitionExecutionProof {
                    before: side(9),
                    after: side(10),
                },
            );

            let response = get(&proofs, vec![1; 32]).expect("expected an answer");
            let before = response.before.expect("expected the state before");
            let after = response.after.expect("expected the state after");
            assert_eq!(before.metadata.map(|metadata| metadata.height), Some(9));
            assert_eq!(before.proof.map(|proof| proof.grovedb_proof), Some(vec![9]));
            assert_eq!(after.metadata.map(|metadata| metadata.height), Some(10));
            assert_eq!(after.proof.map(|proof| proof.grovedb_proof), Some(vec![10]));

            let response = get(&proofs, vec![2; 32]).expect("expected an answer");
            assert_eq!(response.before, None);
            assert_eq!(response.after, None);
        }

        #[test]
        fn should_refuse_a_hash_that_is_not_32_bytes_or_a_lease_that_is_not_16() {
            let proofs = StateTransitionExecutionProofs::default();

            for status in [
                register(&proofs, vec![1; 31], vec![1; 16]).unwrap_err(),
                register(&proofs, vec![1; 32], vec![1; 15]).unwrap_err(),
                unregister(&proofs, vec![1; 33], vec![1; 16]).unwrap_err(),
                unregister(&proofs, vec![1; 32], vec![]).unwrap_err(),
                get(&proofs, vec![]).unwrap_err(),
            ] {
                assert_eq!(status.code(), Code::InvalidArgument);
            }
            assert!(!proofs.has_registered());
        }
    }

    mod committed_state_wait {
        use super::*;
        use crate::config::PlatformConfig;
        use crate::test::helpers::setup::TestPlatformBuilder;
        use dpp::block::block_info::BlockInfo;
        use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
        use std::future::Future;

        fn last_committed_block_height(
            _: &Platform<DefaultCoreRPC>,
            _: (),
            state: &PlatformState,
            _: &PlatformVersion,
        ) -> Result<QueryValidationResult<u64>, Error> {
            Ok(QueryValidationResult::new_with_data(
                state.last_committed_block_height(),
            ))
        }

        fn store_state_of_block(platform: &Platform<DefaultCoreRPC>, height: u64) {
            let mut state = platform.state.load().as_ref().clone();
            state.set_last_committed_block_info(Some(
                ExtendedBlockInfoV0 {
                    basic_info: BlockInfo {
                        height,
                        ..Default::default()
                    },
                    app_hash: [0; 32],
                    quorum_hash: [0; 32],
                    block_id_hash: [0; 32],
                    proposer_pro_tx_hash: [0; 32],
                    signature: [0; 96],
                    round: 0,
                }
                .into(),
            ));
            platform.state.store(Arc::new(state));
        }

        /// Queries a platform whose state is of block 0 and whose guard is of block 1, while
        /// `during_query` runs beside the query. A query that never ends fails the test instead
        /// of blocking it: the runtime does not wait for the query thread.
        fn query_with_guard_ahead_of_state<F: Future<Output = ()>>(
            during_query: impl FnOnce(Arc<Platform<DefaultCoreRPC>>) -> F,
        ) -> Result<u64, Status> {
            let mut config = PlatformConfig::default_testnet();
            // The query never calls Core
            config.core.consensus_rpc.host = "http://127.0.0.1".to_owned();
            config.core.consensus_rpc.port = 1;
            let temp_platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_default_rpc();
            let platform = Arc::new(temp_platform.platform);
            assert_eq!(platform.state.load().last_committed_block_height(), 0);
            platform
                .committed_block_height_guard
                .store(1, Ordering::Relaxed);
            let service = QueryService::new(Arc::clone(&platform));

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("expected a runtime");
            let answer = runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(30), async {
                    tokio::join!(
                        service.handle_blocking_query(
                            Request::new(()),
                            last_committed_block_height,
                            "test",
                        ),
                        during_query(platform),
                    )
                    .0
                })
                .await
            });
            runtime.shutdown_background();

            answer
                .expect("expected the query to end in bounded time")
                .map(Response::into_inner)
        }

        #[test]
        fn should_refuse_a_query_when_the_guard_never_matches_the_state() {
            let status = query_with_guard_ahead_of_state(|_| async {}).unwrap_err();

            assert_eq!(status.code(), Code::Unknown);
            assert!(
                status
                    .message()
                    .contains("platform is saturated (did not attempt query)"),
                "{status}"
            );
        }

        #[test]
        fn should_answer_from_the_reloaded_state_when_the_guard_is_ahead_of_the_first_one() {
            let height = query_with_guard_ahead_of_state(|platform| async move {
                // Long enough for the query to load the state of block 0 first
                tokio::time::sleep(Duration::from_millis(200)).await;
                store_state_of_block(&platform, 1);
            })
            .expect("expected an answer");

            assert_eq!(height, 1);
        }
    }

    #[test]
    fn should_take_a_state_transition_hash_of_32_bytes_only() {
        assert_eq!(state_transition_hash(&[7; 32]).unwrap(), [7; 32]);

        for length in [0, 31, 33] {
            let status = state_transition_hash(&vec![7; length]).unwrap_err();
            assert_eq!(status.code(), Code::InvalidArgument);
        }
    }

    #[test]
    fn path_elements_request_is_bounded_before_debug_formatting() {
        let request = GetPathElementsRequest {
            version: Some(get_path_elements_request::Version::V0(
                GetPathElementsRequestV0 {
                    path: vec![vec![]; MAX_PATH_COMPONENTS + 1],
                    keys: vec![],
                    prove: false,
                },
            )),
        };

        let status = validate_path_elements_request(&request)
            .expect_err("expected excessive path depth to be rejected");
        assert_eq!(status.code(), Code::ResourceExhausted);
    }
}

#[cfg(test)]
mod query_error_status_tests {
    use super::*;
    use crate::query::tests::{assert_invalid_argument_status, setup_platform};
    use dapi_grpc::platform::v0::get_documents_request;
    use dapi_grpc::platform::v0::get_documents_request::GetDocumentsRequestV0;
    use dpp::dashcore::Network;
    use dpp::identifier::Identifier;
    use dpp::identity::IDENTITY_MAX_KEYS;
    use dpp::system_data_contracts::dpns_contract;
    use drive::error::query::QuerySyntaxError;
    use rs_dapi_client::CanRetry;

    #[test]
    fn resource_exhausted_query_error_maps_to_retryable_grpc_status() {
        let status = query_error_into_status(QueryError::ResourceExhausted(
            "server-side retained state is over capacity".to_string(),
        ));

        assert_eq!(status.code(), Code::ResourceExhausted);
    }

    /// A query syntax error is the request's fault whether the handler or Drive found it.
    #[test]
    fn should_answer_a_query_syntax_error_from_drive_with_invalid_argument() {
        let syntax_error = || QuerySyntaxError::InvalidLimit("limit 0".to_string());

        let from_result = error_into_status(Error::Drive(DriveError::Query(syntax_error())));
        assert_eq!(from_result.code(), Code::InvalidArgument);
        assert!(from_result.message().contains("limit 0"));

        let from_validation =
            query_error_into_status(QueryError::Drive(DriveError::Query(syntax_error())));
        assert_eq!(from_validation.code(), Code::InvalidArgument);
    }

    /// The refusal of an identity too large for one answer reaches the client as Drive wrote it,
    /// without a prefix and not cut: the SDK recognizes it by its text and reads the identity in
    /// pages. Every node refuses it alike, so the status is not one that is retried.
    #[test]
    fn should_answer_an_identity_too_large_for_one_answer_with_drives_own_text() {
        let refusal = || QuerySyntaxError::IdentityTooLargeForOneAnswer {
            identity_id: Identifier::new([0xff; 32]),
            max_keys: IDENTITY_MAX_KEYS,
        };

        let status = error_into_status(Error::Drive(DriveError::Query(refusal())));
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(status.message(), refusal().to_string());
        assert!(status.message().starts_with("identity "));
        assert!(status.message().contains(" keys one answer holds: "));
    }

    /// What the request did not cause stays retryable on another node: a fault inside the node,
    /// or a request this node cannot decode, which a newer node may serve.
    #[test]
    fn should_keep_node_faults_and_undecodable_requests_retryable() {
        let internal = error_into_status(Error::Drive(DriveError::Drive(
            DriveInternalError::CorruptedCodeExecution("broken"),
        )));
        assert_eq!(internal.code(), Code::Internal);

        let undecodable = query_error_into_status(QueryError::DecodingError(
            "could not decode data contracts query".to_string(),
        ));
        assert_eq!(undecodable.code(), Code::Unknown);
    }

    /// A protocol upgrade can retire a request version, as protocol version 15 retires document
    /// history version 0. Every node at that height refuses it alike, so the refusal ends the
    /// request instead of sending a client older than the network to ban one node after another.
    /// A request version above the ones served stays retryable: a newer node may serve it.
    #[test]
    fn should_answer_a_retired_request_version_with_invalid_argument() {
        let retired = query_error_into_status(QueryError::UnsupportedQueryVersion(
            "document_history".to_string(),
            1,
            1,
            15,
            0,
        ));
        assert_eq!(retired.code(), Code::InvalidArgument);
        assert!(retired
            .message()
            .contains("unsupported version for query: document_history"));
        assert!(!retired.can_retry(), "{retired}");

        let not_served_yet = query_error_into_status(QueryError::UnsupportedQueryVersion(
            "document_history".to_string(),
            0,
            0,
            14,
            1,
        ));
        assert_eq!(not_served_yet.code(), Code::Unknown);
        assert!(not_served_yet.can_retry(), "{not_served_yet}");
    }

    /// Every node at a height runs the same protocol version, so a feature that version does not
    /// have yet is refused by all of them alike, whichever route reports it.
    #[test]
    fn should_answer_a_feature_not_active_yet_with_invalid_argument() {
        let not_active = || DriveInternalError::VersionNotActive {
            method: "prove_identity_keys_remaining_budgets".to_string(),
            known_versions: vec![0],
        };

        let from_validation =
            query_error_into_status(QueryError::Drive(DriveError::Drive(not_active())));
        assert_eq!(from_validation.code(), Code::InvalidArgument);
        assert!(from_validation
            .message()
            .contains("prove_identity_keys_remaining_budgets not active"));

        let from_drive = error_into_status(Error::Drive(DriveError::Drive(not_active())));
        assert_eq!(from_drive.code(), Code::InvalidArgument);

        let from_platform = error_into_status(Error::Execution(ExecutionError::VersionNotActive {
            method: "validate_identity_public_keys_limits".to_string(),
            known_versions: vec![0],
        }));
        assert_eq!(from_platform.code(), Code::InvalidArgument);

        for status in [from_validation, from_drive, from_platform] {
            assert!(!status.can_retry(), "{status}");
        }
    }

    /// A version the code does not know is a fault in this build, and a request version this
    /// node does not serve may be served by a newer node: both stay retryable on another node.
    #[test]
    fn should_keep_unknown_versions_and_unsupported_request_versions_retryable() {
        let unknown = || DriveInternalError::UnknownVersionMismatch {
            method: "prove_identity_keys_remaining_budgets".to_string(),
            known_versions: vec![0],
            received: 1,
        };

        let from_validation =
            query_error_into_status(QueryError::Drive(DriveError::Drive(unknown())));
        assert_eq!(from_validation.code(), Code::Unknown);

        let from_drive = error_into_status(Error::Drive(DriveError::Drive(unknown())));
        assert_eq!(from_drive.code(), Code::Internal);

        let from_platform =
            error_into_status(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "validate_identity_public_keys_limits".to_string(),
                known_versions: vec![0],
                received: 1,
            }));
        assert_eq!(from_platform.code(), Code::Internal);

        let unsupported = query_error_into_status(QueryError::UnsupportedQueryVersion(
            "identity_keys_remaining_budgets".to_string(),
            0,
            0,
            14,
            1,
        ));
        assert_eq!(unsupported.code(), Code::Unknown);

        for status in [from_validation, from_drive, from_platform, unsupported] {
            assert!(status.can_retry(), "{status}");
        }
    }

    #[test]
    fn should_bound_a_long_status_message_at_a_char_boundary() {
        // A two-byte character straddles the bound, so the cut falls one byte short of it.
        let message = format!(
            "{}{}",
            "a".repeat(MAX_STATUS_MESSAGE_BYTES - 1),
            "é".repeat(100)
        );

        let status = query_error_into_status(QueryError::InvalidArgument(message.clone()));

        assert_eq!(status.code(), Code::InvalidArgument);
        let kept = &message[..MAX_STATUS_MESSAGE_BYTES - 1];
        assert_eq!(
            status.message(),
            format!(
                "{}... ({} bytes truncated)",
                kept,
                message.len() - kept.len()
            )
        );

        let short = query_error_into_status(QueryError::NotFound("absent".to_string()));
        assert_eq!(short.message(), "absent");
    }

    /// An error echoing a 100 KB document type name used to go out whole in the
    /// `grpc-message` header, past what HTTP/2 peers accept.
    #[test]
    fn should_bound_an_error_that_echoes_an_oversized_document_type_name() {
        let (platform, state, version) = setup_platform(Some((1, 1)), Network::Testnet, None);

        let request = GetDocumentsRequest {
            version: Some(get_documents_request::Version::V0(GetDocumentsRequestV0 {
                data_contract_id: dpns_contract::ID.to_vec(),
                document_type: "x".repeat(100_000),
                r#where: vec![],
                order_by: vec![],
                limit: 0,
                start: None,
                prove: false,
            })),
        };

        let status =
            assert_invalid_argument_status(platform.query_documents(request, &state, version));
        assert!(
            status.message().len() < MAX_STATUS_MESSAGE_BYTES + 64,
            "message is {} bytes",
            status.message().len()
        );
    }
}
