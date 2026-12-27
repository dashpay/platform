use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::identity_based_queries::key_selection::{
    key_selection_from_request, IdentityWithKeysAnswer,
};
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::GetIdentityByNonUniquePublicKeyHashRequestV2;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::get_identity_by_non_unique_public_key_hash_response_v2::IdentityResponse;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::{
    get_identity_by_non_unique_public_key_hash_response_v2,
    GetIdentityByNonUniquePublicKeyHashResponseV2,
};
use dpp::check_validation_result_with_data;
use dpp::platform_value::{Bytes20, Bytes32};
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::selection::IdentityLookup;

impl<C> Platform<C> {
    /// Answers a V2 request: the balance and revision of the first identity holding the key,
    /// with the keys the request selects, where V1 answers with every key. A proved answer is
    /// one proof, as in V1. Query-only, never reached from block execution.
    pub(super) fn query_identity_by_non_unique_public_key_hash_v2(
        &self,
        GetIdentityByNonUniquePublicKeyHashRequestV2 {
            public_key_hash,
            start_after,
            prove,
            keys,
        }: GetIdentityByNonUniquePublicKeyHashRequestV2,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentityByNonUniquePublicKeyHashResponseV2>, Error> {
        let public_key_hash =
            check_validation_result_with_data!(Bytes20::from_vec(public_key_hash)
                .map(|bytes| bytes.0)
                .map_err(|_| QueryError::InvalidArgument(
                    "public key hash must be 20 bytes long".to_string()
                )));

        let after = if let Some(start_after) = start_after {
            Some(check_validation_result_with_data!(Bytes32::from_vec(
                start_after
            )
            .map(|bytes| bytes.0)
            .map_err(|_| QueryError::InvalidArgument(
                "start_after must be 32 bytes long identity ID".to_string()
            ))))
        } else {
            None
        };
        let selection =
            check_validation_result_with_data!(key_selection_from_request(keys, platform_version));

        let result = match self.answer_identity_with_keys(
            &IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash,
                after,
            },
            &selection,
            prove,
            platform_state,
            platform_version,
        )? {
            IdentityWithKeysAnswer::Proof(proof) => {
                get_identity_by_non_unique_public_key_hash_response_v2::Result::Proof(proof)
            }
            // No identity is an answer here, as in V0 and V1: it ends a walk over the
            // identities holding the key.
            IdentityWithKeysAnswer::Identity(identity) => {
                get_identity_by_non_unique_public_key_hash_response_v2::Result::Identity(
                    IdentityResponse { identity },
                )
            }
        };

        Ok(QueryValidationResult::new_with_data(
            GetIdentityByNonUniquePublicKeyHashResponseV2 {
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
