use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::identity_based_queries::key_selection::{
    key_selection_from_request, IdentityWithKeysAnswer,
};
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::GetIdentityByPublicKeyHashRequestV1;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_response::{
    get_identity_by_public_key_hash_response_v1, GetIdentityByPublicKeyHashResponseV1,
};
use dpp::check_validation_result_with_data;
use dpp::platform_value::Bytes20;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::selection::IdentityLookup;

impl<C> Platform<C> {
    /// Answers a V1 request: the balance and revision of the identity holding the unique key,
    /// with the keys the request selects, where V0 answers with every key. Query-only, never
    /// reached from block execution.
    pub(super) fn query_identity_by_unique_public_key_hash_v1(
        &self,
        GetIdentityByPublicKeyHashRequestV1 {
            public_key_hash,
            prove,
            keys,
        }: GetIdentityByPublicKeyHashRequestV1,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentityByPublicKeyHashResponseV1>, Error> {
        let public_key_hash =
            check_validation_result_with_data!(Bytes20::from_vec(public_key_hash)
                .map(|bytes| bytes.0)
                .map_err(|_| QueryError::InvalidArgument(
                    "public key hash must be 20 bytes long".to_string()
                )));
        let selection =
            check_validation_result_with_data!(key_selection_from_request(keys, platform_version));

        let result = match self.answer_identity_with_keys(
            &IdentityLookup::UniquePublicKeyHash(public_key_hash),
            &selection,
            prove,
            platform_state,
            platform_version,
        )? {
            IdentityWithKeysAnswer::Proof(proof) => {
                get_identity_by_public_key_hash_response_v1::Result::Proof(proof)
            }
            IdentityWithKeysAnswer::Identity(maybe_identity) => {
                get_identity_by_public_key_hash_response_v1::Result::Identity(
                    check_validation_result_with_data!(maybe_identity.ok_or_else(|| {
                        QueryError::NotFound(format!(
                            "identity for public key hash {} not found",
                            hex::encode(public_key_hash)
                        ))
                    })),
                )
            }
        };

        Ok(QueryValidationResult::new_with_data(
            GetIdentityByPublicKeyHashResponseV1 {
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
