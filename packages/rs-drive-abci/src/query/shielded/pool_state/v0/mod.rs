use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::shielded::ShieldedPoolSelector;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_shielded_pool_state_request::GetShieldedPoolStateRequestV0;
use dapi_grpc::platform::v0::get_shielded_pool_state_response::{
    get_shielded_pool_state_response_v0, GetShieldedPoolStateResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::{DirectQueryType, GroveDBToUse};

impl<C> Platform<C> {
    pub(super) fn query_shielded_pool_state_v0(
        &self,
        GetShieldedPoolStateRequestV0 { prove, token_id }: GetShieldedPoolStateRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetShieldedPoolStateResponseV0>, Error> {
        // Protocol versions 1 through 13 select this generation as well, and the selector
        // leaves a request any of them can make untouched: `token_id` is absent there,
        // `from_request` maps that to the credit pool without consulting the version, the credit
        // pool's path is the same one this handler used to build inline, and
        // `validate_pool_exists` is a no-op for it. The query, the proof and the response
        // therefore all stay as they were. A `token_id` is refused outright below the version
        // that admits token pools.
        let pool = match ShieldedPoolSelector::from_request(token_id, platform_version) {
            Ok(pool) => pool,
            Err(error) => return Ok(QueryValidationResult::new_with_error(error)),
        };
        let response = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .prove_shielded_pool_state(pool.pool_path_vec(), platform_version));

            let (grovedb_used, proof) = self.response_proof(
                platform_state,
                proof,
                GroveDBToUse::Current,
                platform_version,
            )?;

            GetShieldedPoolStateResponseV0 {
                result: Some(get_shielded_pool_state_response_v0::Result::Proof(proof)),
                metadata: Some(self.response_metadata(
                    platform_state,
                    grovedb_used,
                    platform_version,
                )?),
            }
        } else {
            check_validation_result_with_data!(
                pool.validate_pool_exists(&self.drive, platform_version)?
            );

            let total_balance = match pool {
                ShieldedPoolSelector::Credit => self.drive.read_shielded_pool_total_balance(
                    None,
                    &mut vec![],
                    platform_version,
                )?,
                ShieldedPoolSelector::Token(token_id) => {
                    self.drive.read_token_shielded_pool_total_balance(
                        &token_id,
                        DirectQueryType::StatefulDirectQuery,
                        None,
                        &mut vec![],
                        platform_version,
                    )?
                }
            };

            GetShieldedPoolStateResponseV0 {
                result: Some(get_shielded_pool_state_response_v0::Result::TotalBalance(
                    total_balance,
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        };

        Ok(QueryValidationResult::new_with_data(response))
    }
}
