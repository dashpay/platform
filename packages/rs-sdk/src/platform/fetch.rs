//! # Fetch Module
//!
//! This module provides an abstract way to fetch data from a platform using the `Fetch` trait.
//! It allows fetching of various types of data such as `Identity`, `DataContract`, and `Document`.
//!
//! ## Traits
//! - [Fetch]: An asynchronous trait that defines how to fetch data from Platform.
//!   It requires the implementing type to also implement [Debug] and [FromProof]
//!   traits. The associated [`Fetch::Query`] / [`Fetch::Request`] types split the
//!   user-facing query (what `FromProof` consumes) from the wire-encoded proto
//!   (what flows over the network); for non-versioned operations they alias to
//!   the same proto type, for versioned ones (today: documents) they differ.

use crate::mock::MockResponse;
use crate::sdk::ProofResponseMetadata;
use crate::sync::retry;
use crate::{error::Error, platform::query::Query, Sdk};
use dapi_grpc::mock::Mockable;
use dapi_grpc::platform::v0::{self as platform_proto, Proof, ResponseMetadata};
use dpp::identity::identities_contract_keys::IdentitiesContractKeys;
use dpp::version::PlatformVersion;
use dpp::voting::votes::Vote;
use dpp::{
    block::extended_epoch_info::ExtendedEpochInfo, document::Document, platform_value::Identifier,
    prelude::Identity,
};
use drive_proof_verifier::types::{IdentityKeysPage, IdentityWithKeys};
use drive_proof_verifier::FromProof;
use rs_dapi_client::{transport::TransportRequest, DapiRequest, RequestSettings};
use rs_dapi_client::{ExecutionError, ExecutionResponse, InnerInto, IntoInner};
use std::fmt::Debug;

use super::identities_contract_keys_query::asks_about_no_identity;
use super::system_data_contract::UnreadAnswer;
use super::types::identity::IdentityRequest;
use super::types::identity_with_keys::{
    fetch_whole_identity_with_proof, fetch_whole_identity_within, IdentityKeysPageQuery,
    IdentityWithKeysQuery, WHOLE_IDENTITY_MAX_KEYS,
};
use super::DocumentQuery;

/// Trait implemented by objects that can be fetched from Platform.
///
/// To fetch an object from Platform, you need to define some query (criteria that fetched object must match) and
/// use [Fetch::fetch()] for your object type.
///
/// Implementors of this trait must define the associated [`Fetch::Request`] type.
/// All methods have default implementations; override [fetch_with_metadata_and_proof()](Fetch::fetch_with_metadata_and_proof)
/// if custom fetch logic is needed, as other methods are convenience methods that call it.
///
/// ## Example
///
/// A common use case is to fetch an [Identity] object by its [Identifier]. As [Identifier] implements [Query] for
/// identity requests, you need to:
/// * create a [Query], which will be an [Identifier] instance that will be used to identify requested [Identity],
/// * call [Identity::fetch()] with the query and an instance of [Sdk].
///
/// ```rust
/// use dash_sdk::{Sdk, platform::{Query, Identifier, Fetch, Identity}};
///
/// # const SOME_IDENTIFIER : [u8; 32] = [0; 32];
/// let sdk = Sdk::new_mock();
/// let query = Identifier::new(SOME_IDENTIFIER);
///
/// let identity = Identity::fetch(&sdk, query);
/// ```
#[async_trait::async_trait]
pub trait Fetch
where
    Self: Sized
        + Debug
        + MockResponse
        + FromProof<
            <Self as Fetch>::Query,
            Request = <Self as Fetch>::Query,
            Response = <<Self as Fetch>::Request as DapiRequest>::Response,
        >,
{
    /// User-facing query type — the rich form that callers hand to
    /// the SDK and that [`FromProof`] binds to. For non-versioned
    /// operations this aliases to [`Self::Request`] (the wire proto);
    /// for versioned ones (e.g. documents) it stays the rich pre-wire
    /// form (e.g. [`DocumentQuery`]) so the proof verifier keeps its
    /// context (data contract, document type) without re-fetching.
    //
    // Associated-type defaults are nightly-only (RFC 2532); each impl
    // must spell out `type Query = Self::Request;` when the rich and
    // wire forms coincide.
    type Query: Query<<Self as Fetch>::Request> + Mockable + Clone + Debug + Send + Sync;

    /// Wire-encoded request that hits the network. Implements
    /// [`TransportRequest`]. For non-versioned operations
    /// `Self::Query = Self::Request`; for versioned ones the
    /// [`Query::query`] impl on [`Self::Query`] performs the
    /// protocol-version-aware wire encoding using `&Sdk`. Its response is
    /// `Clone` so that a proof whose quorum key had to be fetched can be
    /// verified again without asking the network a second time.
    type Request: TransportRequest<Response: Clone + ProofResponseMetadata>;

    /// Fetch single object from Platform.
    ///
    /// Fetch object from Platform that satisfies provided [Query].
    /// Most often, the Query is an [Identifier] of the object to be fetched.
    ///
    /// ## Parameters
    ///
    /// - `sdk`: An instance of [Sdk].
    /// - `query`: A query parameter implementing [`crate::platform::query::Query`] to specify the data to be fetched.
    ///
    /// ## Returns
    ///
    /// Returns:
    /// * `Ok(Some(Self))` when object is found
    /// * `Ok(None)` when object is not found
    /// * [`Err(Error)`](Error) when an error occurs
    ///
    /// ## Error Handling
    ///
    /// Any errors encountered during the execution are returned as [Error] instances.
    async fn fetch<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
    ) -> Result<Option<Self>, Error> {
        Self::fetch_with_settings(sdk, query, RequestSettings::default()).await
    }

    /// Fetch single object from Platform with metadata.
    ///
    /// Fetch object from Platform that satisfies provided [Query].
    /// Most often, the Query is an [Identifier] of the object to be fetched.
    ///
    /// ## Parameters
    ///
    /// - `sdk`: An instance of [Sdk].
    /// - `query`: A query parameter implementing [`crate::platform::query::Query`] to specify the data to be fetched.
    /// - `settings`: An optional `RequestSettings` to give greater flexibility on the request.
    ///
    /// ## Returns
    ///
    /// Returns a tuple of the fetched object and [ResponseMetadata]:
    /// * `Ok((Some(Self), ResponseMetadata))` when object is found
    /// * `Ok((None, ResponseMetadata))` when object is not found
    /// * [`Err(Error)`](Error) when an error occurs
    ///
    /// ## Error Handling
    ///
    /// Any errors encountered during the execution are returned as [Error] instances.
    async fn fetch_with_metadata<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata), Error> {
        Self::fetch_with_metadata_and_proof(sdk, query, settings)
            .await
            .map(|(object, metadata, _)| (object, metadata))
    }

    /// Fetch single object from Platform with metadata and underlying proof.
    ///
    /// Fetch object from Platform that satisfies provided [Query].
    /// Most often, the Query is an [Identifier] of the object to be fetched.
    ///
    /// This method is meant to give the library user a way to see the underlying proof
    /// for educational purposes. This method should most likely only be used for debugging.
    ///
    /// ## Parameters
    ///
    /// - `sdk`: An instance of [Sdk].
    /// - `query`: A query parameter implementing [`crate::platform::query::Query`] to specify the data to be fetched.
    /// - `settings`: An optional `RequestSettings` to give greater flexibility on the request.
    ///
    /// ## Returns
    ///
    /// Returns a tuple of the fetched object, [ResponseMetadata], and the underlying [Proof]:
    /// * `Ok((Some(Self), ResponseMetadata, Proof))` when object is found
    /// * `Ok((None, ResponseMetadata, Proof))` when object is not found
    /// * [`Err(Error)`](Error) when an error occurs
    ///
    /// ## Error Handling
    ///
    /// Any errors encountered during the execution are returned as [Error] instances.
    async fn fetch_with_metadata_and_proof<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        request_settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error> {
        fetch_proved::<Self, Q>(sdk, query, request_settings).await
    }

    /// Fetch single object from Platform.
    ///
    /// Fetch object from Platform that satisfies provided [Query].
    /// Most often, the Query is an [Identifier] of the object to be fetched.
    ///
    /// ## Parameters
    ///
    /// - `sdk`: An instance of [Sdk].
    /// - `query`: A query parameter implementing [`crate::platform::query::Query`] to specify the data to be fetched.
    /// - `settings`: Request settings for the connection to Platform.
    ///
    /// ## Returns
    ///
    /// Returns:
    /// * `Ok(Some(Self))` when object is found
    /// * `Ok(None)` when object is not found
    /// * [`Err(Error)`](Error) when an error occurs
    ///
    /// ## Error Handling
    ///
    /// Any errors encountered during the execution are returned as [Error] instances.
    async fn fetch_with_settings<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        settings: RequestSettings,
    ) -> Result<Option<Self>, Error> {
        let (object, _) = Self::fetch_with_metadata(sdk, query, Some(settings)).await?;
        Ok(object)
    }

    /// Fetch single object from Platform by identifier.
    ///
    /// Convenience method that allows fetching objects by identifier for types that implement [Query] for [Identifier].
    ///
    /// See [`Fetch::fetch()`] for more details.
    ///
    /// ## Parameters
    ///
    /// - `sdk`: An instance of [Sdk].
    /// - `id`: An [Identifier] of the object to be fetched.
    async fn fetch_by_identifier(sdk: &Sdk, id: Identifier) -> Result<Option<Self>, Error>
    where
        Identifier: Query<<Self as Fetch>::Query>,
    {
        Self::fetch(sdk, id).await
    }
}

/// The default [`Fetch::fetch_with_metadata_and_proof`], for an implementation that overrides
/// it to prepare its query first.
pub(super) async fn fetch_proved<T: Fetch + Send, Q: Query<<T as Fetch>::Query>>(
    sdk: &Sdk,
    query: Q,
    request_settings: Option<RequestSettings>,
) -> Result<(Option<T>, ResponseMetadata, Proof), Error> {
    let mut settings = sdk.query_settings();
    let mut owned_rich: <T as Fetch>::Query = query.query(&settings)?;
    ensure_asks_for_proof::<_, <T as Fetch>::Request, T>(&owned_rich, settings.protocol_version)?;
    // INTENTIONAL(#3711): For the common case `T::Query = T::Request`,
    // the blanket `Query<T> for T` impl turns the `query.query(settings)` step into a
    // pure clone of the same owned request. Real but micro-cost (~63 impls hit
    // this path). Specializing via a `fn encode_request_owned()` default method on
    // `Fetch` would eliminate the clone — deferred as future-perf work; trait shape
    // is intentionally uniform for now.
    let requirement = owned_rich.protocol_requirement(&settings)?;
    if requirement.is_some() {
        sdk.ensure_network_serves(requirement, request_settings)
            .await?;
        // Asking the network for its version may have raised the version requests are
        // encoded with: encode the request again at it.
        settings = sdk.query_settings();
        owned_rich = query.query(&settings)?;
    }
    let required_protocol_version = requirement.map(|requirement| requirement.protocol_version);
    let owned_wire: <T as Fetch>::Request = owned_rich.query(&settings)?;
    check_before_sending::<<T as Fetch>::Query, T>(&owned_rich, settings.protocol_version)?;
    let rich = &owned_rich;
    let wire = &owned_wire;

    let unread = &UnreadAnswer::new();
    let fut = |settings: RequestSettings| async move {
        let ask = async {
            wire.clone()
                .execute(sdk, settings)
                .await
                .map_err(|error| error.inner_into())
        };
        let (
            ExecutionResponse {
                address,
                retries,
                inner: response,
            },
            arrival,
        ) = unread.take_or_ask(sdk, ask).await?;

        let object_type = std::any::type_name::<T>().to_string();
        tracing::trace!(request = ?wire, response = ?response, ?address, retries, object_type, "fetched object from platform");

        let (object, response_metadata, proof): (Option<T>, ResponseMetadata, Proof) = sdk
            .parse_proof_with_metadata_and_proof::<<T as Fetch>::Query, T>(
                rich.clone(),
                response.clone(),
                wire.method_name(),
                arrival,
            )
            .await
            .inspect_err(|error| unread.keep_if_unread(error, &address, &response, arrival))
            .and_then(|parsed| {
                sdk.ensure_answer_serves(required_protocol_version, &parsed.1)?;
                Ok(parsed)
            })
            .map_err(|e| ExecutionError {
                possibly_accepted: false,
                inner: e,
                address: Some(address.clone()),
                retries,
            })?;

        match object {
            Some(item) => Ok((item.into(), response_metadata, proof)),
            None => Ok((None, response_metadata, proof)),
        }
        .map(|x| ExecutionResponse {
            inner: x,
            address,
            retries,
        })
    };

    let retry_settings = sdk
        .dapi_client_settings
        .override_by(request_settings.unwrap_or_default());

    // An answer verified with a data contract the context provider does not hold is verified
    // once the provider was given the contract.
    sdk.with_data_contracts_held(request_settings, || async {
        retry(sdk.address_list(), retry_settings, fut)
            .await
            .into_inner()
    })
    .await
}

/// Refuse, before anything is sent, a query that asks for no proof, which `O` is read from
/// ([`Query::asks_for_no_proof`]): the caller turned proofs off, or built the request so.
///
/// A verifier that refuses such a request itself ([`FromProof::check_request`]) says what the
/// read needs, so its refusal goes first.
pub(super) fn ensure_asks_for_proof<R, T: Mockable, O: FromProof<R>>(
    request: &O::Request,
    platform_version: &PlatformVersion,
) -> Result<(), Error>
where
    O::Request: Query<T>,
{
    if request.asks_for_no_proof() {
        check_before_sending::<R, O>(request, platform_version)?;
        return Err(Error::Config(
            "unproved queries are not supported for this query; enable proofs".to_string(),
        ));
    }
    Ok(())
}

/// Refuse, before it is sent, a request that no node serves, or that `O` cannot be
/// verified from ([`FromProof::check_request`]), at the `platform_version` it was encoded
/// with.
///
/// The refusal is the caller's mistake, not a node's, so it is a non-retryable
/// [`Error::InvalidRequest`] rather than the retried [`Error::Proof`] the verifier
/// would return for the same request once a node had answered it.
pub(super) fn check_before_sending<R, O: FromProof<R>>(
    request: &O::Request,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    O::check_request(request, platform_version).map_err(|error| match error {
        drive_proof_verifier::Error::RequestError { error } => Error::InvalidRequest(error),
        error => Error::InvalidRequest(error.to_string()),
    })
}

/// Fetch a whole identity.
///
/// On a network that runs protocol version 16 the identity is read page by page and put
/// together here, so that an identity whose keys do not fit one answer can be read, up to
/// [`WHOLE_IDENTITY_MAX_KEYS`] keys; see [`fetch_whole_identity_within`]. To read some of an
/// identity's keys only, fetch an [`IdentityWithKeys`].
#[async_trait::async_trait]
impl Fetch for Identity {
    type Query = IdentityRequest;
    type Request = IdentityRequest;

    // `fetch` and `fetch_with_settings` land here.
    async fn fetch_with_metadata<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata), Error> {
        fetch_whole_identity_within(sdk, query, WHOLE_IDENTITY_MAX_KEYS, settings).await
    }

    /// One proof holds a whole identity only when one answer holds every key, so this reads
    /// the identity in one answer on every network; see [`fetch_whole_identity_with_proof`].
    async fn fetch_with_metadata_and_proof<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        request_settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error> {
        fetch_whole_identity_with_proof(sdk, query, request_settings).await
    }
}

/// Fetch an identity's balance and revision with the keys an [`IdentityWithKeysQuery`]
/// selects.
#[async_trait::async_trait]
impl Fetch for IdentityWithKeys {
    type Query = IdentityRequest;
    type Request = IdentityRequest;

    /// The identity with the keys a query asks for when its caller names none
    /// ([`IdentityWithKeysQuery::default_keys`]). An identifier alone encodes the request for
    /// a whole identity, which this type is not read from.
    async fn fetch_by_identifier(sdk: &Sdk, id: Identifier) -> Result<Option<Self>, Error>
    where
        Identifier: Query<<Self as Fetch>::Query>,
    {
        Self::fetch(sdk, IdentityWithKeysQuery::by_id(id)).await
    }
}

/// Fetch one page of all keys of an identity with an [`IdentityKeysPageQuery`].
#[async_trait::async_trait]
impl Fetch for IdentityKeysPage {
    type Query = platform_proto::GetIdentityKeysRequest;
    type Request = platform_proto::GetIdentityKeysRequest;

    /// The first page of the identity's keys. An identifier alone encodes the request for
    /// every key in one answer, which this type is not read from.
    async fn fetch_by_identifier(sdk: &Sdk, id: Identifier) -> Result<Option<Self>, Error>
    where
        Identifier: Query<<Self as Fetch>::Query>,
    {
        Self::fetch(
            sdk,
            IdentityKeysPageQuery {
                identity_id: id,
                start_after: None,
            },
        )
        .await
    }
}

impl Fetch for dpp::prelude::DataContract {
    type Query = platform_proto::GetDataContractRequest;
    type Request = platform_proto::GetDataContractRequest;
}

impl Fetch for (dpp::prelude::DataContract, Vec<u8>) {
    type Query = platform_proto::GetDataContractRequest;
    type Request = platform_proto::GetDataContractRequest;
}

impl Fetch for Document {
    type Query = DocumentQuery;
    type Request = platform_proto::GetDocumentsRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityBalance {
    type Query = platform_proto::GetIdentityBalanceRequest;
    type Request = platform_proto::GetIdentityBalanceRequest;
}

impl Fetch for drive_proof_verifier::types::AddressInfo {
    type Query = platform_proto::GetAddressInfoRequest;
    type Request = platform_proto::GetAddressInfoRequest;
}

impl Fetch for drive_proof_verifier::types::TotalCreditsInPlatform {
    type Query = platform_proto::GetTotalCreditsInPlatformRequest;
    type Request = platform_proto::GetTotalCreditsInPlatformRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityNonceFetcher {
    type Query = platform_proto::GetIdentityNonceRequest;
    type Request = platform_proto::GetIdentityNonceRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityContractNonceFetcher {
    type Query = platform_proto::GetIdentityContractNonceRequest;
    type Request = platform_proto::GetIdentityContractNonceRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityBalanceAndRevision {
    type Query = platform_proto::GetIdentityBalanceAndRevisionRequest;
    type Request = platform_proto::GetIdentityBalanceAndRevisionRequest;
}

impl Fetch for drive_proof_verifier::types::DataContractHistory {
    type Query = platform_proto::GetDataContractHistoryRequest;
    type Request = platform_proto::GetDataContractHistoryRequest;
}

impl Fetch for ExtendedEpochInfo {
    type Query = platform_proto::GetEpochsInfoRequest;
    type Request = platform_proto::GetEpochsInfoRequest;
}

impl Fetch for drive_proof_verifier::types::PrefundedSpecializedBalance {
    type Query = platform_proto::GetPrefundedSpecializedBalanceRequest;
    type Request = platform_proto::GetPrefundedSpecializedBalanceRequest;
}

impl Fetch for Vote {
    type Query = platform_proto::GetContestedResourceIdentityVotesRequest;
    type Request = platform_proto::GetContestedResourceIdentityVotesRequest;
}

/// Fetch contract-scoped keys for multiple identities.
///
/// A query for no identities is answered with an empty map and not sent; see
/// [`IdentitiesContractKeysQuery`].
///
/// [`IdentitiesContractKeysQuery`]: super::identities_contract_keys_query::IdentitiesContractKeysQuery
#[async_trait::async_trait]
impl Fetch for IdentitiesContractKeys {
    type Query = platform_proto::GetIdentitiesContractKeysRequest;
    type Request = platform_proto::GetIdentitiesContractKeysRequest;

    // `fetch` lands here. The metadata and proof variants keep the default: with nothing sent,
    // there would be no metadata or proof to return.
    async fn fetch_with_settings<Q: Query<<Self as Fetch>::Query>>(
        sdk: &Sdk,
        query: Q,
        settings: RequestSettings,
    ) -> Result<Option<Self>, Error> {
        let request: <Self as Fetch>::Query = query.query(&sdk.query_settings())?;
        if asks_about_no_identity(&request) {
            return Ok(Some(IdentitiesContractKeys::new()));
        }
        let (object, _) = Self::fetch_with_metadata(sdk, request, Some(settings)).await?;
        Ok(object)
    }
}

impl Fetch for dpp::tokens::contract_info::TokenContractInfo {
    type Query = platform_proto::GetTokenContractInfoRequest;
    type Request = platform_proto::GetTokenContractInfoRequest;
}

impl Fetch for dpp::asset_lock::StoredAssetLockInfo {
    type Query = platform_proto::GetAssetLockOutpointInfoRequest;
    type Request = platform_proto::GetAssetLockOutpointInfoRequest;
}

impl Fetch for drive_proof_verifier::types::RecentAddressBalanceChanges {
    type Query = platform_proto::GetRecentAddressBalanceChangesRequest;
    type Request = platform_proto::GetRecentAddressBalanceChangesRequest;
}

impl Fetch for drive_proof_verifier::types::RecentCompactedAddressBalanceChanges {
    type Query = platform_proto::GetRecentCompactedAddressBalanceChangesRequest;
    type Request = platform_proto::GetRecentCompactedAddressBalanceChangesRequest;
}

impl Fetch for drive_proof_verifier::types::PlatformAddressTrunkState {
    type Query = platform_proto::GetAddressesTrunkStateRequest;
    type Request = platform_proto::GetAddressesTrunkStateRequest;
}

impl Fetch for drive_proof_verifier::types::ShieldedPoolState {
    type Query = platform_proto::GetShieldedPoolStateRequest;
    type Request = platform_proto::GetShieldedPoolStateRequest;
}

impl Fetch for drive_proof_verifier::types::ShieldedNotesCount {
    type Query = platform_proto::GetShieldedNotesCountRequest;
    type Request = platform_proto::GetShieldedNotesCountRequest;
}

impl Fetch for drive_proof_verifier::types::ShieldedAnchors {
    type Query = platform_proto::GetShieldedAnchorsRequest;
    type Request = platform_proto::GetShieldedAnchorsRequest;
}

impl Fetch for drive_proof_verifier::types::MostRecentShieldedAnchor {
    type Query = platform_proto::GetMostRecentShieldedAnchorRequest;
    type Request = platform_proto::GetMostRecentShieldedAnchorRequest;
}

impl Fetch for drive_proof_verifier::types::ShieldedEncryptedNotes {
    type Query = platform_proto::GetShieldedEncryptedNotesRequest;
    type Request = platform_proto::GetShieldedEncryptedNotesRequest;
}

impl Fetch for drive_proof_verifier::types::ShieldedNullifierStatuses {
    type Query = platform_proto::GetShieldedNullifiersRequest;
    type Request = platform_proto::GetShieldedNullifiersRequest;
}

#[cfg(test)]
mod tests {
    use super::check_before_sending;
    use crate::Error;
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_context_provider::ContextProvider;
    use dpp::dashcore::Network;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::FromProof;

    /// A result type whose check refuses every request with another verifier error than a
    /// request error.
    struct RefusesEveryRequest;

    impl FromProof<()> for RefusesEveryRequest {
        type Request = ();
        type Response = ();

        fn check_request(
            _: &Self::Request,
            _: &PlatformVersion,
        ) -> Result<(), drive_proof_verifier::Error> {
            Err(drive_proof_verifier::Error::ResultEncodingError {
                error: "no answer encodes as this result".to_string(),
            })
        }

        fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
            _: I,
            _: O,
            _: Network,
            _: &PlatformVersion,
            _: &'a dyn ContextProvider,
        ) -> Result<(Option<Self>, ResponseMetadata, Proof), drive_proof_verifier::Error>
        where
            Self: Sized + 'a,
        {
            unreachable!("the request is refused before it is sent")
        }
    }

    /// Whatever error a result type's check reports, the request is the caller's to change:
    /// it is refused without being sent or retried.
    #[test]
    fn should_refuse_before_sending_whatever_error_the_check_reports() {
        let error = check_before_sending::<(), RefusesEveryRequest>(&(), PlatformVersion::latest())
            .expect_err("the check refuses");
        assert!(
            matches!(&error, Error::InvalidRequest(reason) if reason.contains("no answer encodes")),
            "{error:?}"
        );
    }
}
