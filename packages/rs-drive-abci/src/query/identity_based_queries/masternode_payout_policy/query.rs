use crate::error::{execution::ExecutionError, query::QueryError, Error};
use crate::platform_types::{platform::Platform, platform_state::PlatformState};
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_masternode_payout_policy_request::Version as RequestVersion;
use dapi_grpc::platform::v0::get_masternode_payout_policy_response::Version as ResponseVersion;
use dapi_grpc::platform::v0::{
    GetMasternodePayoutPolicyRequest, GetMasternodePayoutPolicyResponse,
};
use dpp::version::PlatformVersion;

impl<C> Platform<C> {
    /// Returns the registered policy or a proof of enrollment status.
    pub fn query_masternode_payout_policy(
        &self,
        request: GetMasternodePayoutPolicyRequest,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetMasternodePayoutPolicyResponse>, Error> {
        let Some(request) = request.version else {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::DecodingError(
                    "missing masternode payout policy request version".to_string(),
                ),
            ));
        };
        let Some(bounds) = &platform_version
            .drive_abci
            .query
            .identity_based_queries
            .masternode_payout_policy
        else {
            return Err(ExecutionError::VersionNotActive {
                method: "masternode_payout_policy".to_string(),
                known_versions: vec![0],
            }
            .into());
        };
        let version = match &request {
            RequestVersion::V0(_) => 0,
        };
        if !bounds.check_version(version) {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::UnsupportedQueryVersion(
                    "masternode_payout_policy".to_string(),
                    bounds.min_version,
                    bounds.max_version,
                    platform_version.protocol_version,
                    version,
                ),
            ));
        }
        match request {
            RequestVersion::V0(request) => Ok(self
                .query_masternode_payout_policy_v0(request, platform_state, platform_version)?
                .map(|response| GetMasternodePayoutPolicyResponse {
                    version: Some(ResponseVersion::V0(response)),
                })),
        }
    }
}
