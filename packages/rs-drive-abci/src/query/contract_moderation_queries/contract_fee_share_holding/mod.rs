use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::Version as RequestVersion;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_response::Version as ResponseVersion;
use dapi_grpc::platform::v0::{
    GetContractFeeShareHoldingRequest, GetContractFeeShareHoldingResponse,
};
use dpp::version::PlatformVersion;

mod v0;

impl<C> Platform<C> {
    /// Querying of one identity's holding of a contract's fee shares, with the owner fee pot and
    /// what was paid out of it.
    pub fn query_contract_fee_share_holding(
        &self,
        GetContractFeeShareHoldingRequest { version }: GetContractFeeShareHoldingRequest,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetContractFeeShareHoldingResponse>, Error> {
        let Some(version) = version else {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::DecodingError(
                    "could not decode contract fee share holding query".to_string(),
                ),
            ));
        };

        let feature_version_bounds = &platform_version
            .drive_abci
            .query
            .contract_moderation_queries
            .contract_fee_share_holding;

        let feature_version = match &version {
            RequestVersion::V0(_) => 0,
        };
        if !feature_version_bounds.check_version(feature_version) {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::UnsupportedQueryVersion(
                    "contract_fee_share_holding".to_string(),
                    feature_version_bounds.min_version,
                    feature_version_bounds.max_version,
                    platform_version.protocol_version,
                    feature_version,
                ),
            ));
        }
        match version {
            RequestVersion::V0(request_v0) => {
                let result = self.query_contract_fee_share_holding_v0(
                    request_v0,
                    platform_state,
                    platform_version,
                )?;

                Ok(
                    result.map(|response_v0| GetContractFeeShareHoldingResponse {
                        version: Some(ResponseVersion::V0(response_v0)),
                    }),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::tests::setup_platform;
    use dpp::dashcore::Network;

    #[test]
    fn should_refuse_a_request_without_a_version() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let result = platform
            .query_contract_fee_share_holding(
                GetContractFeeShareHoldingRequest { version: None },
                &state,
                version,
            )
            .expect("expected query to succeed");
        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::DecodingError(_)]
        ));
    }

    #[test]
    fn should_refuse_a_request_version_the_protocol_version_does_not_take() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        // As a later protocol version that dropped request version 0 would have it.
        let mut later = version.clone();
        let bounds = &mut later
            .drive_abci
            .query
            .contract_moderation_queries
            .contract_fee_share_holding;
        bounds.min_version = 1;
        bounds.max_version = 1;
        let request = || GetContractFeeShareHoldingRequest {
            version: Some(RequestVersion::V0(Default::default())),
        };
        let result = platform
            .query_contract_fee_share_holding(request(), &state, &later)
            .expect("expected query to succeed");
        assert!(
            matches!(
                result.errors.as_slice(),
                [QueryError::UnsupportedQueryVersion(name, 1, 1, _, 0)] if name == "contract_fee_share_holding"
            ),
            "{:?}",
            result.errors
        );

        // Version 0 is taken today: the empty request is refused by its handler.
        let result = platform
            .query_contract_fee_share_holding(request(), &state, version)
            .expect("expected query to succeed");
        assert!(
            matches!(result.errors.as_slice(), [QueryError::InvalidArgument(_)]),
            "{:?}",
            result.errors
        );
    }
}
