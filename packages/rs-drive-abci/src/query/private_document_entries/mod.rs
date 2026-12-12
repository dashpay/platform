use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_private_document_entries_request::Version as RequestVersion;
use dapi_grpc::platform::v0::get_private_document_entries_response::Version as ResponseVersion;
use dapi_grpc::platform::v0::{
    GetPrivateDocumentEntriesRequest, GetPrivateDocumentEntriesResponse,
};
use dpp::version::PlatformVersion;

mod v0;

impl<C> Platform<C> {
    /// Querying of a page of the entries of a private document type's store.
    pub fn query_private_document_entries(
        &self,
        GetPrivateDocumentEntriesRequest { version }: GetPrivateDocumentEntriesRequest,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetPrivateDocumentEntriesResponse>, Error> {
        let Some(version) = version else {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::DecodingError(
                    "could not decode private document entries query".to_string(),
                ),
            ));
        };

        let feature_version_bounds = &platform_version.drive_abci.query.private_document_entries;

        let feature_version = match &version {
            RequestVersion::V0(_) => 0,
            RequestVersion::V1(_) => 1,
        };
        if !feature_version_bounds.check_version(feature_version) {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::UnsupportedQueryVersion(
                    "private_document_entries".to_string(),
                    feature_version_bounds.min_version,
                    feature_version_bounds.max_version,
                    platform_version.protocol_version,
                    feature_version,
                ),
            ));
        }

        match version {
            RequestVersion::V0(request_v0) => {
                let result = self.query_private_document_entries_v0(
                    request_v0,
                    platform_state,
                    platform_version,
                )?;

                Ok(result.map(|response_v0| GetPrivateDocumentEntriesResponse {
                    version: Some(ResponseVersion::V0(response_v0)),
                }))
            }
            // A page of a named bucket, answered as V0 answers a page of bucket 0
            RequestVersion::V1(request_v1) => {
                let result = self.query_private_document_entries_v1(
                    request_v1,
                    platform_state,
                    platform_version,
                )?;
                Ok(result.map(|response_v0| GetPrivateDocumentEntriesResponse {
                    version: Some(ResponseVersion::V0(response_v0)),
                }))
            }
        }
    }
}
