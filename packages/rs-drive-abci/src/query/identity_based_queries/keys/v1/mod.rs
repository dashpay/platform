use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::identity_based_queries::key_selection::serialized_keys_in_storage_order;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identity_keys_request::{
    GetIdentityKeysRequestV0, GetIdentityKeysRequestV1,
};
use dapi_grpc::platform::v0::get_identity_keys_response::{
    get_identity_keys_response_v0, get_identity_keys_response_v1, GetIdentityKeysResponseV1,
};
use dapi_grpc::platform::v0::key_request_type::Request;
use dapi_grpc::platform::v0::{KeyRequestType, SearchKey};
use dpp::check_validation_result_with_data;
use dpp::identifier::Identifier;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{IdentityKeysRequest, SerializedKeyVec};
use drive::drive::identity::key::selection::{IdentityKeySelection, IdentityLookup};
use drive::error::query::QuerySyntaxError;
use drive::error::Error as DriveError;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    /// Answers a V1 request. A request for all keys is answered with one page of them, after
    /// the key it names when it names one, and with the identity's revision; a proof holds
    /// both. A search is answered from the identity's key index. A request for specific keys is
    /// answered as V0 answers it. Query-only, never reached from block execution.
    pub(super) fn query_keys_v1(
        &self,
        GetIdentityKeysRequestV1 {
            identity_id,
            request_type,
            limit,
            offset,
            prove,
            start_after_key_id,
        }: GetIdentityKeysRequestV1,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentityKeysResponseV1>, Error> {
        let asks_for_all_keys = matches!(
            request_type,
            Some(KeyRequestType {
                request: Some(Request::AllKeys(_))
            })
        );
        if !asks_for_all_keys {
            if start_after_key_id.is_some() {
                return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                    QuerySyntaxError::InvalidParameter(
                        "only a request for all keys can name a key to start after".to_string(),
                    ),
                )));
            }
            if let Some(KeyRequestType {
                request: Some(Request::SearchKey(search)),
            }) = request_type
            {
                return self.search_keys_v1(
                    identity_id,
                    search,
                    limit,
                    offset,
                    prove,
                    platform_state,
                    platform_version,
                );
            }
            let answered_as_v0 = self.query_keys_v0(
                GetIdentityKeysRequestV0 {
                    identity_id,
                    request_type,
                    limit,
                    offset,
                    prove,
                },
                platform_state,
                platform_version,
            )?;
            return Ok(answered_as_v0.map(|response| GetIdentityKeysResponseV1 {
                result: response.result.map(|result| match result {
                    get_identity_keys_response_v0::Result::Keys(keys) => {
                        get_identity_keys_response_v1::Result::Keys(
                            get_identity_keys_response_v1::Keys {
                                keys_bytes: keys.keys_bytes,
                                next_start_after_key_id: None,
                                identity_revision: None,
                            },
                        )
                    }
                    get_identity_keys_response_v0::Result::Proof(proof) => {
                        get_identity_keys_response_v1::Result::Proof(proof)
                    }
                }),
                metadata: response.metadata,
            }));
        }

        let identity_id: Identifier = check_validation_result_with_data!(identity_id
            .try_into()
            .map_err(|_| QueryError::InvalidArgument(
                "id must be a valid identifier (32 bytes long)".to_string()
            )));
        // The size of a page is the protocol's, so that a client can verify a proof of one
        // without being told how many keys the node chose to answer with.
        if limit.is_some() || offset.is_some() {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidParameter(format!(
                    "a request for all keys is answered with a page of {} keys and sets no limit or offset: it names the key to start after",
                    platform_version.drive_abci.query.max_returned_elements
                )),
            )));
        }
        let lookup = IdentityLookup::Id(identity_id.into_buffer());
        let selection = IdentityKeySelection::AllKeys {
            start_after: start_after_key_id,
        };

        let result = if prove {
            let proof = self.drive.prove_identity_with_keys(
                &lookup,
                &selection,
                false,
                None,
                platform_version,
            )?;
            get_identity_keys_response_v1::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let maybe_identity = self.drive.fetch_identity_with_keys(
                &lookup,
                &selection,
                false,
                None,
                platform_version,
            )?;
            // An identity that does not exist has no keys, as in V0.
            get_identity_keys_response_v1::Result::Keys(match maybe_identity {
                Some(identity) => get_identity_keys_response_v1::Keys {
                    keys_bytes: serialized_keys_in_storage_order(&identity)?,
                    next_start_after_key_id: identity.next_start_after,
                    identity_revision: Some(identity.revision),
                },
                None => get_identity_keys_response_v1::Keys {
                    keys_bytes: vec![],
                    next_start_after_key_id: None,
                    identity_revision: None,
                },
            })
        };

        Ok(QueryValidationResult::new_with_data(
            GetIdentityKeysResponseV1 {
                result: Some(result),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            },
        ))
    }

    /// Answers a search by purpose and security level from the identity's key index.
    #[allow(clippy::too_many_arguments)]
    fn search_keys_v1(
        &self,
        identity_id: Vec<u8>,
        search: SearchKey,
        limit: Option<u32>,
        offset: Option<u32>,
        prove: bool,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentityKeysResponseV1>, Error> {
        let identity_id: Identifier = check_validation_result_with_data!(identity_id
            .try_into()
            .map_err(|_| QueryError::InvalidArgument(
                "id must be a valid identifier (32 bytes long)".to_string()
            )));
        let entries = search
            .purpose_map
            .into_iter()
            .flat_map(|(purpose, levels)| {
                levels
                    .security_level_map
                    .into_iter()
                    .map(move |(level, kind)| (purpose, level, kind))
            });
        let request = match IdentityKeysRequest::keys_of_kinds_from_request_entries(
            identity_id.into_buffer(),
            entries,
            limit,
            offset,
            platform_version,
        ) {
            Ok(request) => request,
            // Drive refuses the search itself, which is the requester's mistake.
            Err(DriveError::Query(error)) => {
                return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                    error,
                )))
            }
            Err(error) => return Err(error.into()),
        };

        let result = if prove {
            let proof = self
                .drive
                .prove_identity_keys(request, None, platform_version)?;
            get_identity_keys_response_v1::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let keys_bytes: SerializedKeyVec =
                self.drive
                    .fetch_identity_keys(request, None, platform_version)?;
            get_identity_keys_response_v1::Result::Keys(get_identity_keys_response_v1::Keys {
                keys_bytes,
                next_start_after_key_id: None,
                identity_revision: None,
            })
        };

        Ok(QueryValidationResult::new_with_data(
            GetIdentityKeysResponseV1 {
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
