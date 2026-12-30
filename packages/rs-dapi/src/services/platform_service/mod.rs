// Platform service modular implementation
// This file contains the core PlatformServiceImpl struct and delegates to individual modules

mod block_proof;
mod broadcast_state_transition;
mod error_mapping;
mod get_block_seed;
mod get_blocks;
mod get_owner_transactions_in_block;
mod get_recent_state_transition_status;
mod get_status;
mod shielded_proof_failure_budget;
mod subscribe_to_events;
mod wait_for_state_transition_result;

#[cfg(test)]
mod protobuf_request_errors;

use dapi_grpc::platform::v0::get_path_elements_request;
use dapi_grpc::platform::v0::platform_server::Platform;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, GetBlockSeedRequest,
    GetBlockSeedResponse, GetBlocksRequest, GetBlocksResponse, GetOwnerTransactionsInBlockRequest,
    GetOwnerTransactionsInBlockResponse, GetPathElementsRequest, GetPathElementsResponse,
    GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse,
    GetStatusRequest, GetStatusResponse, SubscribeToEventsRequest,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::{Request, Response, Status};
use dpp::version::PlatformVersion;
use futures::FutureExt;
use std::any::type_name_of_val;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::sleep;
use tracing::{debug, info, trace, warn};

pub use error_mapping::TenderdashStatus;
pub use shielded_proof_failure_budget::ShieldedProofFailureBudget;
use subscribe_to_events::{
    BlockSource, SubscriptionLimits, SubscriptionService, TenderdashBlocks, Tip,
};

const MAX_PENDING_STATE_TRANSITION_WAITS: usize = 1_024;

/// Registrations of state transitions for an execution proof that this process holds with
/// Drive at once, counting the ones whose release is still on its way: a release runs on after
/// its wait ends and frees its wait permit. As many as Drive keeps.
const MAX_EXECUTION_PROOF_REGISTRATIONS: usize = 1_024;

/// `getBlocks` requests reading from Tenderdash at once. Ten full blocks hold about 60 MiB
/// while in flight, so this keeps the memory of the query bounded on a small node.
const MAX_CONCURRENT_GET_BLOCKS: usize = 4;

/// `getOwnerTransactionsInBlock` requests reading and decoding blocks at once. Cheaper than
/// `getBlocks`, since each reads one block, but no response cache can absorb them: the
/// answer differs per owner.
const MAX_CONCURRENT_GET_OWNER_TRANSACTIONS: usize = 16;

/// A receipt reads one full block. Keep a separate limit so waits cannot
/// exhaust the slots reserved for owner queries.
const MAX_CONCURRENT_WAIT_RECEIPTS: usize = MAX_CONCURRENT_GET_OWNER_TRANSACTIONS;

/// Run backend work in a task of its own, which keeps `permit` until the work ends.
///
/// A handler is dropped when its caller goes away or its deadline passes, while the request
/// it sent to Tenderdash carries on there. Work run here is not dropped with its handler,
/// and what a block query asks of Tenderdash has no deadline of its own, so it counts
/// against its limit for as long as the backend is busy with it, and what it read can still
/// be cached.
async fn run_holding_permit<T, F>(permit: OwnedSemaphorePermit, work: F) -> DAPIResult<T>
where
    T: Send + 'static,
    F: Future<Output = DAPIResult<T>> + Send + 'static,
{
    tokio::spawn(async move {
        let _permit = permit;
        work.await
    })
    .await?
}

const MAX_PATH_COMPONENTS: usize = 256;
const MAX_GROVEDB_KEY_BYTES: usize = 255;
const MAX_PATH_QUERY_BYTES: usize = 64 * 1024;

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

/// Macro to generate Platform trait method implementations that delegate to DriveClient
///
/// Usage: `drive_method!(method_name, RequestType, ResponseType);`
///
/// This generates a non-async method that returns impl Future, which:
/// 1. Gets the gRPC client from drive_client
/// 2. Calls the corresponding method on the client
/// 3. Returns the response directly (since gRPC client already returns Response<T>)
macro_rules! drive_method {
    ($method_name:ident, $request_type:ty, $response_type:ty) => {
        fn $method_name<'life0, 'async_trait>(
            &'life0 self,
            request: Request<$request_type>,
        ) -> Pin<
            Box<
                dyn Future<Output = Result<Response<$response_type>, Status>> + Send + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            use crate::cache::make_cache_key;
            let mut client = self.drive_client.get_client();
            let cache = self.platform_cache.clone();
            let method = type_name_of_val(request.get_ref());
            async move {
                let result_with_meta: Result<(Response<$response_type>, bool), Status> = async {
                // Build cache key from method + request bytes
                    let key = make_cache_key(method, request.get_ref());

                    // Try cache
                    if let Some(decoded) = cache.get(&key) {
                        return Ok((Response::new(decoded), true));
                    }

                    // Fetch from Drive, noting the cache's generation first: a block clearing
                    // the cache while the call is in flight leaves this answer stale
                    let generation = cache.generation();
                    trace!(method, "Calling Drive method");
                    let drive_call = client.$method_name(request);
                    let resp = drive_call.await?;
                    // Store in cache using inner message
                    trace!(method, "Caching response");
                    cache.put_from_generation(
                        key,
                        resp.get_ref(),
                        dapi_grpc::Message::encoded_len(resp.get_ref()),
                        generation,
                    );
                    trace!(method, "Response cached");

                    Ok((resp, false))
                }
                .await;

                match &result_with_meta {
                    Ok((_, cache_hit)) => info!(method, cache_hit = *cache_hit, "request succeeded"),
                    Err(status) => warn!(method, error = %status, "request failed"),
                }

                result_with_meta.map(|(resp, _)| resp)
            }
            .boxed()
        }
    };
}
use crate::DapiError;
use crate::clients::tenderdash_client::TenderdashClient;
use crate::clients::tenderdash_websocket::TenderdashWebSocketClient;
use crate::config::Config;
use crate::error::DAPIResult;
use crate::services::streaming_service::FilterType;
use crate::sync::Workers;

/// Platform service implementation with modular method delegation
#[derive(Clone)]
pub struct PlatformServiceImpl {
    pub drive_client: crate::clients::drive_client::DriveClient,
    pub tenderdash_client: Arc<TenderdashClient>,
    pub websocket_client: Arc<TenderdashWebSocketClient>,
    pub config: Arc<Config>,
    pub platform_cache: crate::cache::LruResponseCache,
    pub subscriber_manager: Arc<crate::services::streaming_service::SubscriberManager>,
    pub state_transition_wait_permits: Arc<Semaphore>,
    wait_receipt_permits: Arc<Semaphore>,
    /// One per registration for an execution proof, held until its release with Drive ends.
    pub execution_proof_registration_permits: Arc<Semaphore>,
    pub get_blocks_permits: Arc<Semaphore>,
    pub get_owner_transactions_permits: Arc<Semaphore>,
    pub shielded_proof_failure_budget: Arc<ShieldedProofFailureBudget>,
    pub subscriptions: Arc<SubscriptionService>,
    #[allow(dead_code)]
    // workers - dropping will cancel all spawned tasks
    workers: Workers,
}

impl PlatformServiceImpl {
    /// Assemble the Platform service, wiring clients, caches, subscriptions, and workers.
    /// Spawns background tasks for WebSocket streaming and platform event ingestion.
    pub async fn new(
        drive_client: crate::clients::drive_client::DriveClient,
        tenderdash_client: Arc<TenderdashClient>,
        config: Arc<Config>,
        subscriber_manager: Arc<crate::services::streaming_service::SubscriberManager>,
    ) -> Self {
        let workers = Workers::new();
        // Reuse Tenderdash client's WebSocket stream so that subscribers and forwarders share the same source.
        let websocket_client = tenderdash_client.websocket_client();

        let ws: Arc<TenderdashWebSocketClient> = websocket_client.clone();
        // Start listening for WebSocket events with automatic retries.
        workers.spawn(async move {
            loop {
                match ws.connect_and_listen().await {
                    Ok(_) => {
                        info!("Tenderdash WebSocket listener exited; reconnecting in 10 seconds");
                    }
                    Err(e) => {
                        tracing::error!(
                            error = %e,
                            retry_in_secs = 10,
                            "Tenderdash WebSocket listener error"
                        );
                    }
                }

                sleep(Duration::from_secs(10)).await;
            }
            #[allow(unreachable_code)]
            Ok::<(), DapiError>(())
        });

        // Cache dropped on each new block
        let invalidation_subscription = subscriber_manager
            .add_subscription(FilterType::PlatformAllBlocks)
            .await;

        let platform_cache_bytes = config.dapi.platform_cache_bytes;

        // State transition subscriptions read committed blocks from Tenderdash; new-block
        // events only make the tip tracker look sooner.
        let blocks = Arc::new(BlockSource::new(
            tenderdash_client.clone() as Arc<dyn TenderdashBlocks>
        ));
        let (tip_sender, tip_receiver) = tokio::sync::watch::channel(Tip::default());
        let subscriptions = Arc::new(SubscriptionService::new(
            blocks.clone(),
            tip_receiver,
            SubscriptionLimits::default(),
        ));
        let new_blocks = tenderdash_client.subscribe_to_blocks();
        workers.spawn(async move {
            SubscriptionService::track_tip(blocks, tip_sender, new_blocks).await;
            Ok::<(), DapiError>(())
        });

        Self {
            drive_client,
            tenderdash_client,
            websocket_client,
            config,
            platform_cache: crate::cache::LruResponseCache::new(
                "platform_service",
                platform_cache_bytes,
                invalidation_subscription,
            ),
            subscriber_manager,
            wait_receipt_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_WAIT_RECEIPTS)),
            state_transition_wait_permits: Arc::new(Semaphore::new(
                MAX_PENDING_STATE_TRANSITION_WAITS,
            )),
            execution_proof_registration_permits: Arc::new(Semaphore::new(
                MAX_EXECUTION_PROOF_REGISTRATIONS,
            )),
            get_blocks_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_GET_BLOCKS)),
            get_owner_transactions_permits: Arc::new(Semaphore::new(
                MAX_CONCURRENT_GET_OWNER_TRANSACTIONS,
            )),
            shielded_proof_failure_budget: Arc::new(ShieldedProofFailureBudget::default()),
            subscriptions,
            workers,
        }
    }
}

#[async_trait::async_trait]
impl Platform for PlatformServiceImpl {
    // Manually implemented methods

    type subscribeToEventsStream = subscribe_to_events::SubscriptionStream;

    /// Stream committed state transitions matching the request's filters.
    ///
    /// See [`PlatformServiceImpl::subscribe_to_events_impl`] for the details.
    async fn subscribe_to_events(
        &self,
        request: Request<SubscribeToEventsRequest>,
    ) -> Result<Response<Self::subscribeToEventsStream>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received subscribe_to_events request");
        match self.subscribe_to_events_impl(request).await {
            Ok(stream) => {
                info!(method, "subscription started");
                Ok(Response::new(stream))
            }
            Err(status) => {
                warn!(method, error = %status, "subscription refused");
                Err(status)
            }
        }
    }

    /// Get the status of the whole system
    ///
    /// This method retrieves the current status of Drive, Tenderdash, and other components.
    ///
    /// See [`PlatformServiceImpl::get_status_impl`] for the implementation details.
    async fn get_status(
        &self,
        request: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received get_status request");
        let result = self.get_status_impl(request).await;

        match &result {
            Ok(_) => info!(method, "request succeeded"),
            Err(status) => warn!(method, error = %status, "request failed"),
        }

        result
    }

    /// Get up to ten consecutive Tenderdash blocks
    ///
    /// See [`PlatformServiceImpl::get_blocks_impl`] for implementation details.
    async fn get_blocks(
        &self,
        request: Request<GetBlocksRequest>,
    ) -> Result<Response<GetBlocksResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received get_blocks request");
        let result = self
            .get_blocks_impl(request)
            .await
            .map_err(|error| error.to_status());

        match &result {
            Ok(_) => info!(method, "request succeeded"),
            Err(status) => warn!(method, error = %status, "request failed"),
        }

        result
    }

    /// Get the seed of the Tenderdash block at a height
    ///
    /// See [`PlatformServiceImpl::get_block_seed_impl`] for implementation details.
    async fn get_block_seed(
        &self,
        request: Request<GetBlockSeedRequest>,
    ) -> Result<Response<GetBlockSeedResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received get_block_seed request");
        let result = self
            .get_block_seed_impl(request)
            .await
            .map_err(|error| error.to_status());

        match &result {
            Ok(_) => info!(method, "request succeeded"),
            Err(status) => debug!(method, error = %status, "request failed"),
        }

        result
    }

    /// Get the state transitions one owner has in the Tenderdash block at a height
    ///
    /// See [`PlatformServiceImpl::get_owner_transactions_in_block_impl`] for implementation details.
    async fn get_owner_transactions_in_block(
        &self,
        request: Request<GetOwnerTransactionsInBlockRequest>,
    ) -> Result<Response<GetOwnerTransactionsInBlockResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received get_owner_transactions_in_block request");
        let result = self
            .get_owner_transactions_in_block_impl(request)
            .await
            .map_err(|error| error.to_status());

        match &result {
            Ok(_) => info!(method, "request succeeded"),
            Err(status) => warn!(method, error = %status, "request failed"),
        }

        result
    }

    // State transition methods
    /// Broadcast a state transition to the Dash Platform
    ///
    /// This method handles the complete broadcast flow including:
    /// - State transition validation
    /// - Broadcasting to Tenderdash
    /// - Complex error handling and duplicate detection
    ///
    /// See [`PlatformServiceImpl::broadcast_state_transition_impl`] for implementation details.
    async fn broadcast_state_transition(
        &self,
        request: Request<BroadcastStateTransitionRequest>,
    ) -> Result<Response<BroadcastStateTransitionResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(method, "Received broadcast_state_transition request");
        let result = self.broadcast_state_transition_impl(request).await;

        match result {
            Ok(response) => {
                info!(method, "request succeeded");
                Ok(response.into())
            }

            Err(e) => {
                let status = e.to_status();
                let metadata = status.metadata();
                warn!(method, error = %status, source = %e, ?metadata, "broadcast state transition request failed");
                Err(status)
            }
        }
    }

    /// Implementation of waitForStateTransitionResult
    ///
    /// This method waits for a state transition to be processed and returns the result.
    /// See [`PlatformServiceImpl::wait_for_state_transition_result_impl`] for implementation details.
    async fn wait_for_state_transition_result(
        &self,
        request: Request<WaitForStateTransitionResultRequest>,
    ) -> Result<Response<WaitForStateTransitionResultResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        let response_version =
            wait_for_state_transition_result::wait_response_version(request.get_ref());
        trace!(method, "Received wait_for_state_transition_result request");
        match self.wait_for_state_transition_result_impl(request).await {
            Ok(response) => {
                info!(method, "request succeeded");
                Ok(response)
            }
            Err(DapiError::Status(status)) => {
                warn!(
                    method,
                    %status,
                    "wait for state transition result request failed with transport status"
                );
                Err(status)
            }
            Err(error) => {
                warn!(method, error = %error, "wait for state transition result request failed");
                let response =
                    wait_for_state_transition_result::build_wait_for_state_transition_error_response(
                        &error,
                        response_version,
                    );

                Ok(response)
            }
        }
    }

    /// Implementation of getRecentStateTransitionStatus
    ///
    /// This node's unproved view of a state transition by hash: committed, pending or unknown.
    /// See [`PlatformServiceImpl::get_recent_state_transition_status_impl`].
    async fn get_recent_state_transition_status(
        &self,
        request: Request<GetRecentStateTransitionStatusRequest>,
    ) -> Result<Response<GetRecentStateTransitionStatusResponse>, Status> {
        let method = type_name_of_val(request.get_ref());
        trace!(
            method,
            "Received get_recent_state_transition_status request"
        );
        match self.get_recent_state_transition_status_impl(request).await {
            Ok(response) => {
                info!(method, "request succeeded");
                Ok(Response::new(response))
            }
            Err(error) => {
                let status = error.to_status();
                warn!(method, error = %status, source = %error, "get recent state transition status request failed");
                Err(status)
            }
        }
    }

    // Identity-related methods
    drive_method!(
        get_identity,
        dapi_grpc::platform::v0::GetIdentityRequest,
        dapi_grpc::platform::v0::GetIdentityResponse
    );
    drive_method!(
        get_identity_keys,
        dapi_grpc::platform::v0::GetIdentityKeysRequest,
        dapi_grpc::platform::v0::GetIdentityKeysResponse
    );
    drive_method!(
        get_identities_contract_keys,
        dapi_grpc::platform::v0::GetIdentitiesContractKeysRequest,
        dapi_grpc::platform::v0::GetIdentitiesContractKeysResponse
    );
    drive_method!(
        get_identity_nonce,
        dapi_grpc::platform::v0::GetIdentityNonceRequest,
        dapi_grpc::platform::v0::GetIdentityNonceResponse
    );

    drive_method!(
        get_identity_contract_nonce,
        dapi_grpc::platform::v0::GetIdentityContractNonceRequest,
        dapi_grpc::platform::v0::GetIdentityContractNonceResponse
    );

    drive_method!(
        get_identity_keys_remaining_budgets,
        dapi_grpc::platform::v0::GetIdentityKeysRemainingBudgetsRequest,
        dapi_grpc::platform::v0::GetIdentityKeysRemainingBudgetsResponse
    );

    drive_method!(
        get_identity_balance,
        dapi_grpc::platform::v0::GetIdentityBalanceRequest,
        dapi_grpc::platform::v0::GetIdentityBalanceResponse
    );

    drive_method!(
        get_identities_balances,
        dapi_grpc::platform::v0::GetIdentitiesBalancesRequest,
        dapi_grpc::platform::v0::GetIdentitiesBalancesResponse
    );

    drive_method!(
        get_identity_balance_and_revision,
        dapi_grpc::platform::v0::GetIdentityBalanceAndRevisionRequest,
        dapi_grpc::platform::v0::GetIdentityBalanceAndRevisionResponse
    );

    drive_method!(
        get_identity_by_public_key_hash,
        dapi_grpc::platform::v0::GetIdentityByPublicKeyHashRequest,
        dapi_grpc::platform::v0::GetIdentityByPublicKeyHashResponse
    );

    drive_method!(
        get_identity_by_non_unique_public_key_hash,
        dapi_grpc::platform::v0::GetIdentityByNonUniquePublicKeyHashRequest,
        dapi_grpc::platform::v0::GetIdentityByNonUniquePublicKeyHashResponse
    );

    // Evonodes methods
    drive_method!(
        get_evonodes_proposed_epoch_blocks_by_ids,
        dapi_grpc::platform::v0::GetEvonodesProposedEpochBlocksByIdsRequest,
        dapi_grpc::platform::v0::GetEvonodesProposedEpochBlocksResponse
    );

    drive_method!(
        get_evonodes_proposed_epoch_blocks_by_range,
        dapi_grpc::platform::v0::GetEvonodesProposedEpochBlocksByRangeRequest,
        dapi_grpc::platform::v0::GetEvonodesProposedEpochBlocksResponse
    );

    // Data contract methods
    drive_method!(
        get_data_contract,
        dapi_grpc::platform::v0::GetDataContractRequest,
        dapi_grpc::platform::v0::GetDataContractResponse
    );

    drive_method!(
        get_data_contract_history,
        dapi_grpc::platform::v0::GetDataContractHistoryRequest,
        dapi_grpc::platform::v0::GetDataContractHistoryResponse
    );

    drive_method!(
        get_data_contracts,
        dapi_grpc::platform::v0::GetDataContractsRequest,
        dapi_grpc::platform::v0::GetDataContractsResponse
    );

    drive_method!(
        get_data_contracts_by_range,
        dapi_grpc::platform::v0::GetDataContractsByRangeRequest,
        dapi_grpc::platform::v0::GetDataContractsResponse
    );

    drive_method!(
        get_data_contracts_latest_versions,
        dapi_grpc::platform::v0::GetDataContractsLatestVersionsRequest,
        dapi_grpc::platform::v0::GetDataContractsLatestVersionsResponse
    );

    drive_method!(
        get_asset_lock_outpoint_info,
        dapi_grpc::platform::v0::GetAssetLockOutpointInfoRequest,
        dapi_grpc::platform::v0::GetAssetLockOutpointInfoResponse
    );

    // Contract group methods
    drive_method!(
        get_contract_group_info,
        dapi_grpc::platform::v0::GetContractGroupInfoRequest,
        dapi_grpc::platform::v0::GetContractGroupInfoResponse
    );

    // Contract moderation methods
    drive_method!(
        get_contract_moderation_status,
        dapi_grpc::platform::v0::GetContractModerationStatusRequest,
        dapi_grpc::platform::v0::GetContractModerationStatusResponse
    );

    drive_method!(
        get_contract_moderation_entries,
        dapi_grpc::platform::v0::GetContractModerationEntriesRequest,
        dapi_grpc::platform::v0::GetContractModerationEntriesResponse
    );

    drive_method!(
        get_contract_document_removals,
        dapi_grpc::platform::v0::GetContractDocumentRemovalsRequest,
        dapi_grpc::platform::v0::GetContractDocumentRemovalsResponse
    );

    drive_method!(
        get_contract_team_actions,
        dapi_grpc::platform::v0::GetContractTeamActionsRequest,
        dapi_grpc::platform::v0::GetContractTeamActionsResponse
    );

    drive_method!(
        get_contract_team_action_signers,
        dapi_grpc::platform::v0::GetContractTeamActionSignersRequest,
        dapi_grpc::platform::v0::GetContractTeamActionSignersResponse
    );

    drive_method!(
        get_contract_moderation_action_counts,
        dapi_grpc::platform::v0::GetContractModerationActionCountsRequest,
        dapi_grpc::platform::v0::GetContractModerationActionCountsResponse
    );

    drive_method!(
        get_contract_fee_pots,
        dapi_grpc::platform::v0::GetContractFeePotsRequest,
        dapi_grpc::platform::v0::GetContractFeePotsResponse
    );

    drive_method!(
        get_contract_fee_share_holding,
        dapi_grpc::platform::v0::GetContractFeeShareHoldingRequest,
        dapi_grpc::platform::v0::GetContractFeeShareHoldingResponse
    );

    drive_method!(
        get_contract_fee_share_holders,
        dapi_grpc::platform::v0::GetContractFeeShareHoldersRequest,
        dapi_grpc::platform::v0::GetContractFeeShareHoldersResponse
    );

    drive_method!(
        get_contract_group_members,
        dapi_grpc::platform::v0::GetContractGroupMembersRequest,
        dapi_grpc::platform::v0::GetContractGroupMembersResponse
    );

    drive_method!(
        get_contract_groups_for_contract,
        dapi_grpc::platform::v0::GetContractGroupsForContractRequest,
        dapi_grpc::platform::v0::GetContractGroupsForContractResponse
    );

    // Document methods
    drive_method!(
        get_documents,
        dapi_grpc::platform::v0::GetDocumentsRequest,
        dapi_grpc::platform::v0::GetDocumentsResponse
    );

    drive_method!(
        get_document_history,
        dapi_grpc::platform::v0::GetDocumentHistoryRequest,
        dapi_grpc::platform::v0::GetDocumentHistoryResponse
    );

    // System methods
    drive_method!(
        get_consensus_params,
        dapi_grpc::platform::v0::GetConsensusParamsRequest,
        dapi_grpc::platform::v0::GetConsensusParamsResponse
    );

    drive_method!(
        get_protocol_version_upgrade_state,
        dapi_grpc::platform::v0::GetProtocolVersionUpgradeStateRequest,
        dapi_grpc::platform::v0::GetProtocolVersionUpgradeStateResponse
    );

    drive_method!(
        get_protocol_version_upgrade_vote_status,
        dapi_grpc::platform::v0::GetProtocolVersionUpgradeVoteStatusRequest,
        dapi_grpc::platform::v0::GetProtocolVersionUpgradeVoteStatusResponse
    );

    drive_method!(
        get_epochs_info,
        dapi_grpc::platform::v0::GetEpochsInfoRequest,
        dapi_grpc::platform::v0::GetEpochsInfoResponse
    );

    drive_method!(
        get_finalized_epoch_infos,
        dapi_grpc::platform::v0::GetFinalizedEpochInfosRequest,
        dapi_grpc::platform::v0::GetFinalizedEpochInfosResponse
    );

    async fn get_path_elements(
        &self,
        request: Request<GetPathElementsRequest>,
    ) -> Result<Response<GetPathElementsResponse>, Status> {
        use crate::cache::make_cache_key;

        let method = type_name_of_val(request.get_ref());
        validate_path_elements_request(request.get_ref())?;

        let mut client = self.drive_client.get_client();
        let cache = self.platform_cache.clone();
        let result_with_meta: Result<(Response<GetPathElementsResponse>, bool), Status> = async {
            let key = make_cache_key(method, request.get_ref());
            if let Some(decoded) = cache.get(&key) {
                return Ok((Response::new(decoded), true));
            }

            let generation = cache.generation();
            trace!(method, "Calling Drive method");
            let response = client.get_path_elements(request).await?;
            trace!(method, "Caching response");
            cache.put_from_generation(
                key,
                response.get_ref(),
                dapi_grpc::Message::encoded_len(response.get_ref()),
                generation,
            );
            Ok((response, false))
        }
        .await;

        match &result_with_meta {
            Ok((_, cache_hit)) => info!(method, cache_hit = *cache_hit, "request succeeded"),
            Err(status) => warn!(method, error = %status, "request failed"),
        }

        result_with_meta.map(|(response, _)| response)
    }

    drive_method!(
        get_total_credits_in_platform,
        dapi_grpc::platform::v0::GetTotalCreditsInPlatformRequest,
        dapi_grpc::platform::v0::GetTotalCreditsInPlatformResponse
    );

    // Quorum methods
    drive_method!(
        get_current_quorums_info,
        dapi_grpc::platform::v0::GetCurrentQuorumsInfoRequest,
        dapi_grpc::platform::v0::GetCurrentQuorumsInfoResponse
    );

    // Contested resource methods
    drive_method!(
        get_contested_resources,
        dapi_grpc::platform::v0::GetContestedResourcesRequest,
        dapi_grpc::platform::v0::GetContestedResourcesResponse
    );

    drive_method!(
        get_prefunded_specialized_balance,
        dapi_grpc::platform::v0::GetPrefundedSpecializedBalanceRequest,
        dapi_grpc::platform::v0::GetPrefundedSpecializedBalanceResponse
    );

    drive_method!(
        get_contested_resource_vote_state,
        dapi_grpc::platform::v0::GetContestedResourceVoteStateRequest,
        dapi_grpc::platform::v0::GetContestedResourceVoteStateResponse
    );

    drive_method!(
        get_contested_resource_voters_for_identity,
        dapi_grpc::platform::v0::GetContestedResourceVotersForIdentityRequest,
        dapi_grpc::platform::v0::GetContestedResourceVotersForIdentityResponse
    );

    drive_method!(
        get_contested_resource_identity_votes,
        dapi_grpc::platform::v0::GetContestedResourceIdentityVotesRequest,
        dapi_grpc::platform::v0::GetContestedResourceIdentityVotesResponse
    );

    drive_method!(
        get_vote_polls_by_end_date,
        dapi_grpc::platform::v0::GetVotePollsByEndDateRequest,
        dapi_grpc::platform::v0::GetVotePollsByEndDateResponse
    );

    drive_method!(
        get_yes_no_vote_poll_state,
        dapi_grpc::platform::v0::GetYesNoVotePollStateRequest,
        dapi_grpc::platform::v0::GetYesNoVotePollStateResponse
    );

    drive_method!(
        get_masternode_yes_no_vote,
        dapi_grpc::platform::v0::GetMasternodeYesNoVoteRequest,
        dapi_grpc::platform::v0::GetMasternodeYesNoVoteResponse
    );

    drive_method!(
        get_emergency_switches,
        dapi_grpc::platform::v0::GetEmergencySwitchesRequest,
        dapi_grpc::platform::v0::GetEmergencySwitchesResponse
    );

    drive_method!(
        get_emergency_switch_flips,
        dapi_grpc::platform::v0::GetEmergencySwitchFlipsRequest,
        dapi_grpc::platform::v0::GetEmergencySwitchFlipsResponse
    );

    // Token balance methods
    drive_method!(
        get_identity_token_balances,
        dapi_grpc::platform::v0::GetIdentityTokenBalancesRequest,
        dapi_grpc::platform::v0::GetIdentityTokenBalancesResponse
    );

    drive_method!(
        get_identities_token_balances,
        dapi_grpc::platform::v0::GetIdentitiesTokenBalancesRequest,
        dapi_grpc::platform::v0::GetIdentitiesTokenBalancesResponse
    );

    // Token info methods
    drive_method!(
        get_identity_token_infos,
        dapi_grpc::platform::v0::GetIdentityTokenInfosRequest,
        dapi_grpc::platform::v0::GetIdentityTokenInfosResponse
    );

    drive_method!(
        get_identities_token_infos,
        dapi_grpc::platform::v0::GetIdentitiesTokenInfosRequest,
        dapi_grpc::platform::v0::GetIdentitiesTokenInfosResponse
    );

    // Token status and pricing methods
    drive_method!(
        get_token_statuses,
        dapi_grpc::platform::v0::GetTokenStatusesRequest,
        dapi_grpc::platform::v0::GetTokenStatusesResponse
    );

    drive_method!(
        get_token_direct_purchase_prices,
        dapi_grpc::platform::v0::GetTokenDirectPurchasePricesRequest,
        dapi_grpc::platform::v0::GetTokenDirectPurchasePricesResponse
    );

    drive_method!(
        get_token_contract_info,
        dapi_grpc::platform::v0::GetTokenContractInfoRequest,
        dapi_grpc::platform::v0::GetTokenContractInfoResponse
    );

    // Token distribution methods
    drive_method!(
        get_token_pre_programmed_distributions,
        dapi_grpc::platform::v0::GetTokenPreProgrammedDistributionsRequest,
        dapi_grpc::platform::v0::GetTokenPreProgrammedDistributionsResponse
    );

    drive_method!(
        get_token_perpetual_distribution_last_claim,
        dapi_grpc::platform::v0::GetTokenPerpetualDistributionLastClaimRequest,
        dapi_grpc::platform::v0::GetTokenPerpetualDistributionLastClaimResponse
    );

    drive_method!(
        get_token_total_supply,
        dapi_grpc::platform::v0::GetTokenTotalSupplyRequest,
        dapi_grpc::platform::v0::GetTokenTotalSupplyResponse
    );

    // Group methods
    drive_method!(
        get_group_info,
        dapi_grpc::platform::v0::GetGroupInfoRequest,
        dapi_grpc::platform::v0::GetGroupInfoResponse
    );

    drive_method!(
        get_group_infos,
        dapi_grpc::platform::v0::GetGroupInfosRequest,
        dapi_grpc::platform::v0::GetGroupInfosResponse
    );

    drive_method!(
        get_group_actions,
        dapi_grpc::platform::v0::GetGroupActionsRequest,
        dapi_grpc::platform::v0::GetGroupActionsResponse
    );

    drive_method!(
        get_group_action_signers,
        dapi_grpc::platform::v0::GetGroupActionSignersRequest,
        dapi_grpc::platform::v0::GetGroupActionSignersResponse
    );

    drive_method!(
        get_address_info,
        dapi_grpc::platform::v0::GetAddressInfoRequest,
        dapi_grpc::platform::v0::GetAddressInfoResponse
    );

    drive_method!(
        get_addresses_infos,
        dapi_grpc::platform::v0::GetAddressesInfosRequest,
        dapi_grpc::platform::v0::GetAddressesInfosResponse
    );

    drive_method!(
        get_addresses_public_keys,
        dapi_grpc::platform::v0::GetAddressesPublicKeysRequest,
        dapi_grpc::platform::v0::GetAddressesPublicKeysResponse
    );

    drive_method!(
        get_addresses_trunk_state,
        dapi_grpc::platform::v0::GetAddressesTrunkStateRequest,
        dapi_grpc::platform::v0::GetAddressesTrunkStateResponse
    );

    drive_method!(
        get_addresses_branch_state,
        dapi_grpc::platform::v0::GetAddressesBranchStateRequest,
        dapi_grpc::platform::v0::GetAddressesBranchStateResponse
    );

    drive_method!(
        get_recent_address_balance_changes,
        dapi_grpc::platform::v0::GetRecentAddressBalanceChangesRequest,
        dapi_grpc::platform::v0::GetRecentAddressBalanceChangesResponse
    );

    drive_method!(
        get_recent_compacted_address_balance_changes,
        dapi_grpc::platform::v0::GetRecentCompactedAddressBalanceChangesRequest,
        dapi_grpc::platform::v0::GetRecentCompactedAddressBalanceChangesResponse
    );

    // Shielded pool methods
    drive_method!(
        get_shielded_encrypted_notes,
        dapi_grpc::platform::v0::GetShieldedEncryptedNotesRequest,
        dapi_grpc::platform::v0::GetShieldedEncryptedNotesResponse
    );

    drive_method!(
        get_shielded_anchors,
        dapi_grpc::platform::v0::GetShieldedAnchorsRequest,
        dapi_grpc::platform::v0::GetShieldedAnchorsResponse
    );

    drive_method!(
        get_most_recent_shielded_anchor,
        dapi_grpc::platform::v0::GetMostRecentShieldedAnchorRequest,
        dapi_grpc::platform::v0::GetMostRecentShieldedAnchorResponse
    );

    drive_method!(
        get_shielded_pool_state,
        dapi_grpc::platform::v0::GetShieldedPoolStateRequest,
        dapi_grpc::platform::v0::GetShieldedPoolStateResponse
    );

    drive_method!(
        get_shielded_notes_count,
        dapi_grpc::platform::v0::GetShieldedNotesCountRequest,
        dapi_grpc::platform::v0::GetShieldedNotesCountResponse
    );

    drive_method!(
        get_shielded_nullifiers,
        dapi_grpc::platform::v0::GetShieldedNullifiersRequest,
        dapi_grpc::platform::v0::GetShieldedNullifiersResponse
    );

    drive_method!(
        get_private_document_entries,
        dapi_grpc::platform::v0::GetPrivateDocumentEntriesRequest,
        dapi_grpc::platform::v0::GetPrivateDocumentEntriesResponse
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_path_elements_request::GetPathElementsRequestV0;

    fn request(path: Vec<Vec<u8>>, keys: Vec<Vec<u8>>) -> GetPathElementsRequest {
        GetPathElementsRequest {
            version: Some(get_path_elements_request::Version::V0(
                GetPathElementsRequestV0 {
                    path,
                    keys,
                    prove: false,
                },
            )),
        }
    }

    #[test]
    fn path_elements_request_enforces_count_and_byte_budgets() {
        let max_keys = PlatformVersion::latest()
            .drive_abci
            .query
            .max_returned_elements as usize;

        assert!(validate_path_elements_request(&request(vec![], vec![vec![0]; max_keys])).is_ok());
        assert!(
            validate_path_elements_request(&request(vec![], vec![vec![]; max_keys + 1])).is_err()
        );
        assert!(
            validate_path_elements_request(&request(vec![vec![]; MAX_PATH_COMPONENTS + 1], vec![]))
                .is_err()
        );
        assert!(
            validate_path_elements_request(&request(
                vec![vec![0; MAX_GROVEDB_KEY_BYTES + 1]],
                vec![]
            ))
            .is_err()
        );

        let path = vec![vec![0; MAX_GROVEDB_KEY_BYTES]; MAX_PATH_COMPONENTS];
        assert!(validate_path_elements_request(&request(path.clone(), vec![vec![0; 255]])).is_ok());
        assert!(
            validate_path_elements_request(&request(path, vec![vec![0; 255], vec![1; 255]]))
                .is_err()
        );
    }
}
