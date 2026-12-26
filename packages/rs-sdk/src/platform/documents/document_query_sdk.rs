//! Sdk-bound surface of [`DocumentQuery`].
//!
//! [`DocumentQuery`] itself is transport-free and lives in
//! `dash-platform-queries`; this module holds the pieces that need an
//! [`Sdk`]: the contract-fetching constructor and the rich→wire
//! [`Query`](crate::platform::Query) encoding step.

use crate::platform::documents::document_query::DocumentQuery;
use crate::platform::{Fetch, ProtocolRequirement};
use crate::{error::Error, sdk::Sdk};
use dapi_grpc::platform::v0 as platform_proto;
use dapi_grpc::platform::v0::GetDocumentsRequest;
use dash_platform_queries::documents::requirement::RequiredProtocolVersion;
use dpp::prelude::{DataContract, Identifier};
use dpp::version::TryFromPlatformVersioned;
use rs_dapi_client::transport::TransportRequest;
use std::future::Future;

/// Sdk-bound extension methods for [`DocumentQuery`].
///
/// Kept as an extension trait because [`DocumentQuery`] is defined in the
/// transport-free `dash-platform-queries` crate, so its Sdk-dependent
/// constructor cannot be an inherent method there. Bring this trait into
/// scope to keep calling `DocumentQuery::new_with_data_contract_id(...)`.
pub trait DocumentQuerySdk: Sized {
    /// Create a new document query for the given document type name and
    /// data contract ID, fetching the data contract from Platform first.
    fn new_with_data_contract_id(
        api: &Sdk,
        data_contract_id: Identifier,
        document_type_name: &str,
    ) -> impl Future<Output = Result<Self, Error>> + Send;
}

impl DocumentQuerySdk for DocumentQuery {
    async fn new_with_data_contract_id(
        api: &Sdk,
        data_contract_id: Identifier,
        document_type_name: &str,
    ) -> Result<Self, Error> {
        let data_contract =
            DataContract::fetch(api, data_contract_id)
                .await?
                .ok_or(Error::MissingDependency(
                    "DataContract".to_string(),
                    format!("data contract {} not found", data_contract_id),
                ))?;

        Self::new(data_contract, document_type_name).map_err(Error::from)
    }
}

/// Encode a [`DocumentQuery`] onto the wire using the SDK's
/// currently-known [`dpp::version::PlatformVersion`] for V0 vs V1 dispatch.
///
/// The [`Fetch`] / [`FetchMany`](crate::platform::FetchMany) trampolines for
/// [`dpp::document::Document`], the document aggregate views, and
/// [`drive_proof_verifier::CompositeDocuments`] split
/// `Fetch::Query = DocumentQuery` (rich, what `FromProof` binds to) from
/// `Fetch::Request = GetDocumentsRequest` (wire); this impl is the
/// rich→wire step the trampoline invokes via
/// `Query::query(&rich, &sdk.query_settings())`.
impl crate::platform::Query<platform_proto::GetDocumentsRequest> for DocumentQuery {
    fn query(
        &self,
        settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<platform_proto::GetDocumentsRequest, Error> {
        GetDocumentsRequest::try_from_platform_versioned(self.clone(), settings.protocol_version)
            .map_err(Error::from)
    }

    /// What the query's features need ([`DocumentQuery::required_protocol_version`]),
    /// whatever version it is encoded with.
    fn protocol_requirement(
        &self,
        _settings: &crate::platform::QuerySettings<'_>,
    ) -> Result<Option<ProtocolRequirement>, Error> {
        Ok(document_requirement(self.required_protocol_version()))
    }
}

/// A document query's requirement, on the method every document query is sent with.
pub(crate) fn document_requirement(
    requirement: Option<RequiredProtocolVersion>,
) -> Option<ProtocolRequirement> {
    requirement.map(|requirement| ProtocolRequirement {
        protocol_version: requirement.protocol_version,
        method: GetDocumentsRequest::default().method_name(),
        feature: Some(requirement.feature),
    })
}
