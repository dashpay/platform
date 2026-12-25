use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::identity_based_queries::key_selection::{
    key_selection_from_request, IdentityWithKeysAnswer,
};
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identity_request::GetIdentityRequestV1;
use dapi_grpc::platform::v0::get_identity_response::{
    get_identity_response_v1, GetIdentityResponseV1,
};
use dpp::check_validation_result_with_data;
use dpp::identifier::Identifier;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::selection::IdentityLookup;

impl<C> Platform<C> {
    /// Answers a V1 request: the identity's balance and revision with the keys the request
    /// selects, where V0 answers with every key. Query-only, never reached from block
    /// execution.
    pub(super) fn query_identity_v1(
        &self,
        GetIdentityRequestV1 { id, prove, keys }: GetIdentityRequestV1,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentityResponseV1>, Error> {
        let identity_id: Identifier =
            check_validation_result_with_data!(id.try_into().map_err(|_| {
                QueryError::InvalidArgument(
                    "id must be a valid identifier (32 bytes long)".to_string(),
                )
            }));
        let selection =
            check_validation_result_with_data!(key_selection_from_request(keys, platform_version));

        let result = match self.answer_identity_with_keys(
            &IdentityLookup::Id(identity_id.into_buffer()),
            &selection,
            prove,
            platform_state,
            platform_version,
        )? {
            IdentityWithKeysAnswer::Proof(proof) => get_identity_response_v1::Result::Proof(proof),
            IdentityWithKeysAnswer::Identity(maybe_identity) => {
                get_identity_response_v1::Result::Identity(check_validation_result_with_data!(
                    maybe_identity.ok_or_else(|| {
                        QueryError::NotFound(format!("identity {} not found", identity_id))
                    })
                ))
            }
        };

        Ok(QueryValidationResult::new_with_data(
            GetIdentityResponseV1 {
                result: Some(result),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            },
        ))
    }
}
