//! Listing of gRPC requests used in DAPI.

use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use super::proxy::is_proxy_failure;
use super::{create_channel, new_core_client, new_platform_client};
use super::{AttemptDeadlineExceeded, CanRetry, TransportClient, TransportError, TransportRequest};
use super::{CoreGrpcClient, PlatformGrpcClient};
use crate::connection_pool::{ConnectionPool, PoolPrefix};
use crate::{request_settings::AppliedRequestSettings, RequestSettings, Uri};
use dapi_grpc::core::v0::{self as core_proto};
use dapi_grpc::platform::v0::{self as platform_proto};
#[cfg(not(target_arch = "wasm32"))]
use dapi_grpc::tonic::{ConnectError, TimeoutExpired};
use dapi_grpc::tonic::{IntoRequest, Streaming};
use dapi_grpc::MAX_DAPI_RESPONSE_BYTES;
use futures::{future::BoxFuture, FutureExt, TryFutureExt};

impl TransportClient for PlatformGrpcClient {
    /// Ignores any proxy the [DapiClient](crate::DapiClient) has: without
    /// settings the channel connects directly. Use
    /// [with_uri_and_settings](TransportClient::with_uri_and_settings) with
    /// the client's settings to connect through its proxy.
    fn with_uri(uri: Uri, pool: &ConnectionPool) -> Result<Self, TransportError> {
        Ok(pool
            .get_or_create(PoolPrefix::Platform, &uri, None, || {
                match create_channel(uri.clone(), None) {
                    Ok(channel) => Ok(new_platform_client(channel).into()),
                    Err(e) => Err(dapi_grpc::tonic::Status::invalid_argument(format!(
                        "channel creation failed: {}",
                        e
                    ))),
                }
            })?
            .into())
    }

    fn with_uri_and_settings(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<Self, TransportError> {
        Self::with_uri_and_settings_and_generation(uri, settings, pool).map(|(client, _)| client)
    }

    fn with_uri_and_settings_and_generation(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<(Self, u64), TransportError> {
        let (item, generation) =
            pool.get_or_create_with_generation(PoolPrefix::Platform, &uri, Some(settings), || {
                match create_channel(uri.clone(), Some(settings)) {
                    Ok(channel) => {
                        let mut client = new_platform_client(channel);
                        if let Some(max_size) = settings.max_decoding_message_size {
                            client = client.max_decoding_message_size(max_size);
                        }
                        Ok(client.into())
                    }
                    Err(e) => Err(dapi_grpc::tonic::Status::invalid_argument(format!(
                        "Channel creation failed: {}",
                        e
                    ))),
                }
            })?;
        Ok((item.into(), generation))
    }
}

impl TransportClient for CoreGrpcClient {
    /// Ignores any proxy the [DapiClient](crate::DapiClient) has: without
    /// settings the channel connects directly. Use
    /// [with_uri_and_settings](TransportClient::with_uri_and_settings) with
    /// the client's settings to connect through its proxy.
    fn with_uri(uri: Uri, pool: &ConnectionPool) -> Result<Self, TransportError> {
        Ok(pool
            .get_or_create(PoolPrefix::Core, &uri, None, || {
                match create_channel(uri.clone(), None) {
                    Ok(channel) => Ok(new_core_client(channel).into()),
                    Err(e) => Err(dapi_grpc::tonic::Status::invalid_argument(format!(
                        "Channel creation failed: {}",
                        e
                    ))),
                }
            })?
            .into())
    }

    fn with_uri_and_settings(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<Self, TransportError> {
        Self::with_uri_and_settings_and_generation(uri, settings, pool).map(|(client, _)| client)
    }

    fn with_uri_and_settings_and_generation(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<(Self, u64), TransportError> {
        let (item, generation) =
            pool.get_or_create_with_generation(PoolPrefix::Core, &uri, Some(settings), || {
                match create_channel(uri.clone(), Some(settings)) {
                    Ok(channel) => {
                        let mut client = new_core_client(channel);
                        if let Some(max_size) = settings.max_decoding_message_size {
                            client = client.max_decoding_message_size(max_size);
                        }
                        Ok(client.into())
                    }
                    Err(e) => Err(dapi_grpc::tonic::Status::invalid_argument(format!(
                        "Channel creation failed: {}",
                        e
                    ))),
                }
            })?;
        Ok((item.into(), generation))
    }
}

/// Text a node released before request errors were answered with INVALID_ARGUMENT puts in an
/// UNKNOWN or INTERNAL status when the request itself is wrong. Every node refuses such a
/// request the same way, so sending it to the next node only gets that one banned too.
const OLDER_NODE_REQUEST_REFUSALS: [&str; 3] = [
    // A Drive query syntax error the handler returned as an error: INTERNAL.
    "storage: query: ",
    // A Drive query syntax error the handler reported: UNKNOWN.
    "drive error: query: ",
    // GroveDB declining to prove a query that asks for nothing, such as a limit of 0.
    "proved path queries can not be for limit 0",
];

/// A node's refusal of a query version older than the ones it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OlderQueryVersionRefusal<'a> {
    /// The query's name, as Drive names it: `document_history`.
    pub query: &'a str,
    /// The request version the node refused.
    pub given: u32,
}

/// Read `status` as a node refusing a query version older than the ones it serves (Drive's
/// `QueryError::UnsupportedQueryVersion`): an UNKNOWN status whose whole message is
/// "unsupported version for query: {name}, currently supporting versions {min} to {max} on
/// platform protocol {n}, given {given}", with `min` to `max` in order and `given` below
/// `min`. A message that only resembles it is not read as one.
///
/// The network has moved past that request version, so every node in step with it refuses
/// the request the same way: the node is not at fault, and the caller must choose a newer
/// version. Such a status is not retryable ([`CanRetry`]), so the node is neither banned nor
/// passed over. A version above `max` is the opposite case, a node behind the network: it
/// is `None` here and stays retryable on another node.
pub fn older_query_version_refusal(
    status: &dapi_grpc::tonic::Status,
) -> Option<OlderQueryVersionRefusal<'_>> {
    if status.code() != dapi_grpc::tonic::Code::Unknown {
        return None;
    }
    let rest = status
        .message()
        .strip_prefix("unsupported version for query: ")?;
    let (query, rest) = rest.split_once(", currently supporting versions ")?;
    let (min, rest) = rest.split_once(" to ")?;
    let (max, rest) = rest.split_once(" on platform protocol ")?;
    let (protocol, given) = rest.split_once(", given ")?;
    let number = |text: &str| text.parse::<u32>().ok();
    let (min, max, given) = (number(min)?, number(max)?, number(given)?);
    number(protocol)?;
    (!query.is_empty() && min <= max && given < min)
        .then_some(OlderQueryVersionRefusal { query, given })
}

/// Start of the status tonic returns when a compressed response decompresses past the
/// client's `max_decoding_message_size`. The limit is the client's own, so every node
/// would fail the same way: this must not ban nodes like other `ResourceExhausted`
/// statuses (an uncompressed oversized response is `OutOfRange`, also not retried).
/// The text comes from tonic 0.14's `codec::decode`; re-check it on tonic upgrades.
const DECOMPRESS_LIMIT_ERROR: &str = "Error decompressing: size limit";

/// Start of the status tonic returns when an uncompressed message is longer than the
/// `max_decoding_message_size` of whoever decodes it. The text comes from tonic 0.14's
/// `codec::decode`; re-check it on tonic upgrades.
const DECODE_LIMIT_ERROR: &str = "Error, decoded message length too large";

/// Whether `status` is tonic's refusal of a message over a size limit, met while decoding or
/// decompressing it.
///
/// The status does not say who decoded: this client reading the response, or an endpoint on
/// the way reading the request or a response from further up, whose status is passed on as
/// it is. So a larger limit on this client does not always get an answer. A request with a
/// smaller answer does, wherever the response was too large.
pub fn exceeds_message_size_limit(status: &dapi_grpc::tonic::Status) -> bool {
    use dapi_grpc::tonic::Code::{OutOfRange, ResourceExhausted};
    match status.code() {
        OutOfRange => status.message().starts_with(DECODE_LIMIT_ERROR),
        ResourceExhausted => status.message().starts_with(DECOMPRESS_LIMIT_ERROR),
        _ => false,
    }
}

impl CanRetry for dapi_grpc::tonic::Status {
    fn can_retry(&self) -> bool {
        // A failing SOCKS5 proxy fails every node alike: retrying elsewhere
        // cannot help, and the node must not be banned for it.
        #[cfg(not(target_arch = "wasm32"))]
        if is_proxy_failure(self) {
            return false;
        }

        let code = self.code();

        use dapi_grpc::tonic::Code::*;

        if code == ResourceExhausted && self.message().starts_with(DECOMPRESS_LIMIT_ERROR) {
            return false;
        }

        if matches!(code, Unknown | Internal)
            && OLDER_NODE_REQUEST_REFUSALS
                .iter()
                .any(|refusal| self.message().contains(refusal))
        {
            return false;
        }
        if older_query_version_refusal(self).is_some() {
            return false;
        }

        matches!(
            code,
            Ok | DataLoss
                | Cancelled
                | Unknown
                | DeadlineExceeded
                | ResourceExhausted
                | Aborted
                | Internal
                | Unavailable
                // During a mixed-version network rollout, Unimplemented means this
                // particular node runs an older build that doesn't expose the method
                // yet; another node may serve it. Marking it retryable makes the
                // executor ban the node (see `update_address_ban_status`) and retry
                // elsewhere.
                //
                // When NO node implements the method, how the failure surfaces depends
                // on which of `DapiClient::execute`'s two caps trips first:
                //   * `live_addresses <= settings.retries` — the address list is
                //     exhausted before the retry budget, so the error surfaces as the
                //     non-retryable `NoAvailableAddressesToRetry`.
                //   * `live_addresses > settings.retries` — the per-call retry budget
                //     trips first, banning `settings.retries + 1` nodes and surfacing
                //     the raw (still-retryable) `Unimplemented`. A caller that honors
                //     `CanRetry` then re-enters and bans more nodes each round,
                //     converging on the exhausted-addresses case above; rs-sdk also
                //     bounds this via its own `total_retries` cap (see
                //     `rs-sdk/src/sync.rs`). Either way the loop is bounded — it never
                //     retries the same node forever.
                //
                // Caveat: bans are address-scoped, not (address, method)-scoped, and
                // Unimplemented is also returned deliberately for genuinely unsupported
                // / feature-gated endpoints (e.g. rs-drive-abci's
                // broadcast_state_transition / wait_for_state_transition_result /
                // get_consensus_params, and any rs-dapi `MethodNotFound`). Calling such
                // an endpoint bans an otherwise-healthy node across ALL methods for the
                // ban window. Acceptable for the targeted rollout case; per-method ban
                // granularity is left as a follow-up so optional endpoints can't poison
                // the shared address list. TODO(per-method-ban).
                | Unimplemented
        )
    }

    /// Returns the Envoy-advertised ban duration for a `ResourceExhausted`
    /// response, or `None` if this is not a rate-limit or carries no usable
    /// `RateLimit-Reset` header.
    ///
    /// Envoy's global rate-limit filter emits `RateLimit-Reset: <seconds>` when
    /// `LIMIT_RESPONSE_HEADERS_ENABLED=true` is set on the Lyft RLS container
    /// (see `packages/dashmate/docker-compose.rate_limiter.yml`).  The value is
    /// the whole-second count until the per-IP window resets.
    ///
    /// Parse rules (adversarial-input safe):
    /// * Non-`ResourceExhausted` code → `None`.
    /// * Header absent, non-numeric, or `0` → `None` (caller uses normal ban
    ///   ladder).
    /// * Valid positive integer → clamped to
    ///   [`[MIN_RATE_LIMIT_BAN_SECS, MAX_RATE_LIMIT_BAN_SECS]`]
    ///   (`dapi_client.rs`) and returned as `Some(Duration)`.
    fn rate_limit_ban_duration(&self) -> Option<std::time::Duration> {
        use crate::dapi_client::{MAX_RATE_LIMIT_BAN_SECS, MIN_RATE_LIMIT_BAN_SECS};
        use dapi_grpc::tonic::Code;
        if self.code() != Code::ResourceExhausted {
            return None;
        }
        let secs = self
            .metadata()
            .get("ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&s| s > 0)?;
        Some(std::time::Duration::from_secs(
            secs.clamp(MIN_RATE_LIMIT_BAN_SECS, MAX_RATE_LIMIT_BAN_SECS),
        ))
    }

    fn is_node_busy(&self) -> bool {
        use dapi_grpc::tonic::Code;

        match self.code() {
            Code::ResourceExhausted => true,
            // A node that asks to be tried again later is working: what was asked is not
            // ready yet, such as the results of a block rs-dapi's node has just stored.
            // A node that is down, or a proxy in front of one, sends no such header.
            Code::Unavailable => self.metadata().contains_key("retry-after"),
            _ => false,
        }
    }

    /// A status a node sent is read from its response and has no source. A status the client
    /// built from a failure of its own keeps that failure as its source, and only the
    /// failures [shows_no_answer] names count. A source of any other kind leaves the status
    /// an answer, and so does a response that arrived and could not be read
    /// ([is_unreadable_response]).
    fn is_unanswered(&self) -> bool {
        let mut no_answer = false;
        let mut source = std::error::Error::source(self);
        while let Some(error) = source {
            if is_unreadable_response(error) {
                return false;
            }
            no_answer |= shows_no_answer(error);
            source = error.source();
        }
        no_answer
    }
}

/// Whether `error`, in the source chain of a status, shows that the attempt got no answer
/// from the node: this crate's attempt deadline, tonic's own timeout, a connection tonic
/// could not make or a request it could not send, an I/O error, or a connection hyper lost
/// or gave up on while the response arrived.
#[cfg(not(target_arch = "wasm32"))]
fn shows_no_answer(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<AttemptDeadlineExceeded>()
        || error.is::<TimeoutExpired>()
        || error.is::<ConnectError>()
        || error.is::<dapi_grpc::tonic::transport::Error>()
        || error.is::<std::io::Error>()
        || error.is::<hyper::Error>()
}

/// Whether `error`, in the source chain of a status, is a response that arrived and that
/// hyper could not parse: the node, or its gateway, answered.
#[cfg(not(target_arch = "wasm32"))]
fn is_unreadable_response(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_parse)
}

/// Whether `error`, in the source chain of a status, shows that the attempt got no answer
/// from the node: the request's timeout, or a failure of the browser's fetch, before the
/// response or while its body arrived.
#[cfg(target_arch = "wasm32")]
fn shows_no_answer(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<AttemptDeadlineExceeded>()
        || matches!(
            error.downcast_ref::<tonic_web_wasm_client::Error>(),
            Some(tonic_web_wasm_client::Error::JsError(_))
        )
}

/// Whether `error`, in the source chain of a status, is a response that arrived and cannot
/// be read as gRPC-Web: the node, or its gateway, answered.
#[cfg(target_arch = "wasm32")]
fn is_unreadable_response(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<tonic_web_wasm_client::Error>()
        .is_some_and(|error| !matches!(error, tonic_web_wasm_client::Error::JsError(_)))
}

/// Macro to implement the `TransportRequest` trait for a given request type, response type, client type, and settings.
///
/// # Parameters
///
/// - `$request:ty`: The request type for which the `TransportRequest` trait will be implemented.
/// - `$response:ty`: The response type returned by the transport request.
/// - `$client:ty`: The client type used to execute the transport request (eg. generated by `tonic` crate).
/// - `$settings:expr`: The settings to be used for the transport request; these settings will override client's
///   default settings, but can still be overridden by arguments to
///   the [`DapiRequestExecutor::execute`](crate::DapiRequestExecutor::execute) method.
/// - `$($method:tt)+`: The method of `$client` to be called to execute the request.
///
/// # Example
///
/// ```compile_fail
/// impl_transport_request_grpc!(
///     MyRequestType,
///     MyResponseType,
///     MyClientType,
///     my_settings,
///     my_method
/// );
/// ```
///
/// This will generate an implementation of the `TransportRequest` trait for `MyRequestType`
/// that uses `MyClientType` to execute the `my_method` method, with the specified `my_settings`.
///
/// A request type must have a `version` field, which the generated `lacks_version` reads, unless
/// the invocation starts with `sent_without_version;`.
///
/// The generated implementation will:
/// - Define the associated types `Client` and `Response`.
/// - Set the `SETTINGS_OVERRIDES` constant to the provided settings.
/// - Implement the `method_name` function to return the name of the method as a string.
/// - Implement the `execute_transport` function to execute the transport request using the provided client and settings.
macro_rules! impl_transport_request_grpc {
    // `names_nothing: |request| ...;` gives the request's `TransportRequest::names_nothing`.
    (names_nothing: $names_nothing:expr; $request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl_transport_request_grpc!(@impl |request| request.version.is_none(); $names_nothing; |_| None; $request, $response, $client, $settings, $($method)+);
    };
    // `needs_protocol_version: |request| ...;` gives the request's
    // `TransportRequest::needs_protocol_version`.
    (needs_protocol_version: $needs_protocol_version:expr; $request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl_transport_request_grpc!(@impl |request| request.version.is_none(); |_| None; $needs_protocol_version; $request, $response, $client, $settings, $($method)+);
    };
    // Both, in this order.
    (names_nothing: $names_nothing:expr; needs_protocol_version: $needs_protocol_version:expr; $request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl_transport_request_grpc!(@impl |request| request.version.is_none(); $names_nothing; $needs_protocol_version; $request, $response, $client, $settings, $($method)+);
    };
    // `sent_without_version;` marks a request that is sent as it is when it carries no
    // version: its message declares none, or nodes serve it without one. Every other request
    // must have a `version` field, and is refused without it
    // (`TransportRequest::lacks_version`).
    (sent_without_version; $request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl_transport_request_grpc!(@impl |_| false; |_| None; |_| None; $request, $response, $client, $settings, $($method)+);
    };
    ($request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl_transport_request_grpc!(@impl |request| request.version.is_none(); |_| None; |_| None; $request, $response, $client, $settings, $($method)+);
    };
    (@impl $lacks_version:expr; $names_nothing:expr; $needs_protocol_version:expr; $request:ty, $response:ty, $client:ty, $settings:expr, $($method:tt)+) => {
        impl TransportRequest for $request {
            type Client = $client;

            type Response = $response;

            const SETTINGS_OVERRIDES: RequestSettings = $settings;

            fn method_name(&self) -> &'static str {
                stringify!($($method)+)
            }

            fn lacks_version(&self) -> bool {
                let lacks_version: fn(&$request) -> bool = $lacks_version;
                lacks_version(self)
            }

            fn names_nothing(&self) -> Option<&'static str> {
                let names_nothing: fn(&$request) -> Option<&'static str> = $names_nothing;
                names_nothing(self)
            }

            fn needs_protocol_version(&self) -> Option<u32> {
                let needs_protocol_version: fn(&$request) -> Option<u32> = $needs_protocol_version;
                needs_protocol_version(self)
            }

            fn execute_transport<'c>(
                self,
                client: &'c mut Self::Client,
                settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>>
            {
                let mut grpc_request = self.into_request();

                if !settings.timeout.is_zero() {
                    grpc_request.set_timeout(settings.timeout);
                }

                client
                    .$($method)+(grpc_request)
                    .map_err(TransportError::Grpc)
                    .map_ok(|response| response.into_inner())
                    .boxed()
            }
        }
    };
}

/// The first protocol version no 4.x stable release can sign: every node that answers at it
/// runs 5.0 or newer, and serves the methods and request fields 5.0 added.
const PROTOCOL_VERSION_OF_5_0: u32 = 14;

/// The first protocol version no 5.0 release can sign: every node that answers at it runs 5.1
/// or newer, and serves the methods and request fields 5.1 added.
const PROTOCOL_VERSION_OF_5_1: u32 = 15;

/// The first protocol version no 5.1 release can sign: every node that answers at it runs 5.2
/// or newer, and serves the methods and request fields 5.2 added.
const PROTOCOL_VERSION_OF_5_2: u32 = 16;

/// The first protocol version no 5.2 release can sign: every node that answers at it runs 5.3
/// or newer, and serves the methods and request fields 5.3 added.
const PROTOCOL_VERSION_OF_5_3: u32 = 17;

/// A shielded pool request names a token's pool with `token_id`; a 4.x node drops it and
/// answers for the credit pool instead.
fn token_pool(token_id: &Option<Vec<u8>>) -> Option<u32> {
    token_id.as_ref().map(|_| PROTOCOL_VERSION_OF_5_0)
}

// Link to each platform gRPC request what client and method to use:

const STREAMING_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Attempt timeout for unary requests whose responses run to megabytes.
///
/// The timeout bounds the whole attempt including the response body (see
/// `RequestSettings::timeout`), so the 10 s default would fail these responses
/// on a slow link every time and ban the node that was sending them. Dead
/// connections are still caught early by the channel's HTTP/2 keepalive.
const LARGE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A node before protocol 16 refuses V1, which gets it banned. V1 is answered with
        // the keys the request selects, at most 100, where V0 is answered with every key:
        // an answer to V0 can pass tonic's default of 4 MiB, which refuses it.
        Some(platform_proto::get_identity_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_2),
        Some(platform_proto::get_identity_request::Version::V0(_)) | None => None,
    };
    platform_proto::GetIdentityRequest,
    platform_proto::GetIdentityResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity
);

// Which networks serve a document request depends on the query it was encoded from, so the
// SDK decides it before encoding (`DocumentQuery::required_protocol_version` in
// `dash-platform-queries`), and the wire request declares nothing.
impl_transport_request_grpc!(
    platform_proto::GetDocumentsRequest,
    platform_proto::GetDocumentsResponse,
    PlatformGrpcClient,
    RequestSettings {
        // A page holds up to 100 documents, and from protocol version 16 one document can
        // take more than the 65,535 bytes of the transition that wrote it (a moderator's field
        // change adds to what its owner wrote), so a page can pass tonic's default of 4 MiB.
        // DAPI answers with at most `MAX_DAPI_RESPONSE_BYTES` (32 MiB), and so much takes the
        // timeout of a large response on a slow link.
        max_decoding_message_size: Some(MAX_DAPI_RESPONSE_BYTES),
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        ..RequestSettings::default()
    },
    get_documents
);

impl_transport_request_grpc!(
    platform_proto::GetDataContractRequest,
    platform_proto::GetDataContractResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_data_contract
);

// rpc getDataContractsByRange(GetDataContractsByRangeRequest) returns (GetDataContractsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetDataContractsByRangeRequest,
    platform_proto::GetDataContractsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_data_contracts_by_range
);

// rpc getDataContractsLatestVersions(GetDataContractsLatestVersionsRequest) returns (GetDataContractsLatestVersionsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetDataContractsLatestVersionsRequest,
    platform_proto::GetDataContractsLatestVersionsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_data_contracts_latest_versions
);

impl_transport_request_grpc!(
    // Protocol 15 nodes do not uniformly implement this RPC; require the first protocol
    // version guaranteed to carry it.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetAssetLockOutpointInfoRequest,
    platform_proto::GetAssetLockOutpointInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_asset_lock_outpoint_info
);

// rpc getContractGroupInfo(GetContractGroupInfoRequest) returns (GetContractGroupInfoResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractGroupInfoRequest,
    platform_proto::GetContractGroupInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_group_info
);

// rpc getContractModerationStatus(GetContractModerationStatusRequest) returns (GetContractModerationStatusResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractModerationStatusRequest,
    platform_proto::GetContractModerationStatusResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_moderation_status
);

// rpc getContractModerationEntries(GetContractModerationEntriesRequest) returns (GetContractModerationEntriesResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractModerationEntriesRequest,
    platform_proto::GetContractModerationEntriesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_moderation_entries
);

// rpc getContractDocumentRemovals(GetContractDocumentRemovalsRequest) returns (GetContractDocumentRemovalsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractDocumentRemovalsRequest,
    platform_proto::GetContractDocumentRemovalsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_document_removals
);

// rpc getContractTeamActions(GetContractTeamActionsRequest) returns (GetContractTeamActionsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractTeamActionsRequest,
    platform_proto::GetContractTeamActionsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_team_actions
);

// rpc getContractTeamActionSigners(GetContractTeamActionSignersRequest) returns (GetContractTeamActionSignersResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractTeamActionSignersRequest,
    platform_proto::GetContractTeamActionSignersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_team_action_signers
);

// rpc getContractModerationActionCounts(GetContractModerationActionCountsRequest) returns (GetContractModerationActionCountsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractModerationActionCountsRequest,
    platform_proto::GetContractModerationActionCountsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_moderation_action_counts
);

// rpc getContractFeePots(GetContractFeePotsRequest) returns (GetContractFeePotsResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractFeePotsRequest,
    platform_proto::GetContractFeePotsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_fee_pots
);

// rpc getContractFeeShareHolding(GetContractFeeShareHoldingRequest) returns (GetContractFeeShareHoldingResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetContractFeeShareHoldingRequest,
    platform_proto::GetContractFeeShareHoldingResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_fee_share_holding
);

// rpc getContractFeeShareHolders(GetContractFeeShareHoldersRequest) returns (GetContractFeeShareHoldersResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetContractFeeShareHoldersRequest,
    platform_proto::GetContractFeeShareHoldersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_fee_share_holders
);

// rpc getContractFeeShareOffers(GetContractFeeShareOffersRequest) returns (GetContractFeeShareOffersResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetContractFeeShareOffersRequest,
    platform_proto::GetContractFeeShareOffersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_fee_share_offers
);

// rpc getContractGroupMembers(GetContractGroupMembersRequest) returns (GetContractGroupMembersResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractGroupMembersRequest,
    platform_proto::GetContractGroupMembersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_group_members
);

// rpc getContractGroupsForContract(GetContractGroupsForContractRequest) returns (GetContractGroupsForContractResponse);
impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetContractGroupsForContractRequest,
    platform_proto::GetContractGroupsForContractResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_groups_for_contract
);

impl_transport_request_grpc!(
    platform_proto::GetConsensusParamsRequest,
    platform_proto::GetConsensusParamsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_consensus_params
);

impl_transport_request_grpc!(
    platform_proto::GetDataContractHistoryRequest,
    platform_proto::GetDataContractHistoryResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_data_contract_history
);

impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A 5.0 node does not know V1, and every node before protocol 15 refuses it.
        Some(platform_proto::get_document_history_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_1),
        Some(platform_proto::get_document_history_request::Version::V0(_)) | None => None,
    };
    platform_proto::GetDocumentHistoryRequest,
    platform_proto::GetDocumentHistoryResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_document_history
);

impl TransportRequest for platform_proto::BroadcastStateTransitionRequest {
    type Client = PlatformGrpcClient;
    type Response = platform_proto::BroadcastStateTransitionResponse;
    const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();
    fn method_name(&self) -> &'static str {
        "broadcast_state_transition"
    }
    fn needs_protocol_version(&self) -> Option<u32> {
        // This is when every gateway understands field 2. Tenderdash separately
        // decides whether witnesses are active on the network.
        (!self.witness.is_empty()).then_some(PROTOCOL_VERSION_OF_5_2)
    }
    fn classify_error(&self, error: &TransportError) -> super::RequestErrorClassification {
        broadcast::classify_error(error)
    }
    fn execute_transport<'c>(
        self,
        client: &'c mut Self::Client,
        settings: &AppliedRequestSettings,
    ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
        let mut request = self.into_request();
        if !settings.timeout.is_zero() {
            request.set_timeout(settings.timeout);
        }
        client
            .broadcast_state_transition(request)
            .map_err(TransportError::Grpc)
            .map_ok(|response| response.into_inner())
            .boxed()
    }
}

mod broadcast;

impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A node before protocol 16 refuses V1, which gets it banned.
        Some(platform_proto::wait_for_state_transition_result_request::Version::V1(_)) => {
            Some(PROTOCOL_VERSION_OF_5_2)
        }
        Some(platform_proto::wait_for_state_transition_result_request::Version::V0(_)) | None => {
            None
        }
    };
    platform_proto::WaitForStateTransitionResultRequest,
    platform_proto::WaitForStateTransitionResultResponse,
    PlatformGrpcClient,
    RequestSettings {
        timeout: Some(Duration::from_secs(30)),
        retries: Some(3),
        ban_failed_address: None,
        ban_busy_address: None,
        connect_timeout: None,
        // Merged multi-item batch proofs can exceed tonic's 4 MiB default up to DAPI's response budget.
        max_decoding_message_size: Some(MAX_DAPI_RESPONSE_BYTES),
        outside_active_set: None,
    },
    wait_for_state_transition_result
);

// rpc getRecentStateTransitionStatus(GetRecentStateTransitionStatusRequest) returns (GetRecentStateTransitionStatusResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_1);
    platform_proto::GetRecentStateTransitionStatusRequest,
    platform_proto::GetRecentStateTransitionStatusResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_recent_state_transition_status
);

impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A node before protocol 16 refuses V1, which gets it banned.
        Some(platform_proto::get_identity_by_public_key_hash_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_2),
        Some(platform_proto::get_identity_by_public_key_hash_request::Version::V0(_)) | None => None,
    };
    platform_proto::GetIdentityByPublicKeyHashRequest,
    platform_proto::GetIdentityByPublicKeyHashResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_by_public_key_hash
);

impl_transport_request_grpc!(
    platform_proto::GetIdentityBalanceRequest,
    platform_proto::GetIdentityBalanceResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_balance
);

impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identities_balances_request::Version::V0(v0)) if v0.prove && v0.ids.is_empty() => Some(
            "ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetIdentitiesBalancesRequest,
    platform_proto::GetIdentitiesBalancesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identities_balances
);

impl_transport_request_grpc!(
    platform_proto::GetIdentityNonceRequest,
    platform_proto::GetIdentityNonceResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_nonce
);

impl_transport_request_grpc!(
    platform_proto::GetIdentityContractNonceRequest,
    platform_proto::GetIdentityContractNonceResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_contract_nonce
);

impl_transport_request_grpc!(
    // A 4.x node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_0);
    platform_proto::GetIdentityKeysRemainingBudgetsRequest,
    platform_proto::GetIdentityKeysRemainingBudgetsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_keys_remaining_budgets
);

impl_transport_request_grpc!(
    platform_proto::GetIdentityBalanceAndRevisionRequest,
    platform_proto::GetIdentityBalanceAndRevisionResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_balance_and_revision
);

impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identities_contract_keys_request::Version::V0(v0)) if v0.prove => {
            if v0.identities_ids.is_empty() {
                Some("identities_ids must contain at least one identifier when requesting a proof")
            } else if v0.purposes.is_empty() {
                Some("purposes must contain at least one purpose when requesting a proof")
            } else {
                None
            }
        }
        _ => None,
    };
    platform_proto::GetIdentitiesContractKeysRequest,
    platform_proto::GetIdentitiesContractKeysResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identities_contract_keys
);

impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A node before protocol 16 refuses V1, which gets it banned.
        Some(platform_proto::get_identity_keys_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_2),
        Some(platform_proto::get_identity_keys_request::Version::V0(_)) | None => None,
    };
    platform_proto::GetIdentityKeysRequest,
    platform_proto::GetIdentityKeysResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_keys
);

impl_transport_request_grpc!(
    platform_proto::GetEpochsInfoRequest,
    platform_proto::GetEpochsInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_epochs_info
);

impl_transport_request_grpc!(
    platform_proto::GetFinalizedEpochInfosRequest,
    platform_proto::GetFinalizedEpochInfosResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_finalized_epoch_infos
);

impl_transport_request_grpc!(
    platform_proto::GetProtocolVersionUpgradeStateRequest,
    platform_proto::GetProtocolVersionUpgradeStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_protocol_version_upgrade_state
);

impl_transport_request_grpc!(
    platform_proto::GetProtocolVersionUpgradeVoteStatusRequest,
    platform_proto::GetProtocolVersionUpgradeVoteStatusResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_protocol_version_upgrade_vote_status
);

impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_data_contracts_request::Version::V0(v0)) if v0.prove && v0.ids.is_empty() => Some(
            "ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetDataContractsRequest,
    platform_proto::GetDataContractsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_data_contracts
);

// rpc getContestedResources(GetContestedResourcesRequest) returns (GetContestedResourcesResponse);
impl_transport_request_grpc!(
    platform_proto::GetContestedResourcesRequest,
    platform_proto::GetContestedResourcesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contested_resources
);

//  rpc getContestedResourceVoteState(GetContestedResourceVoteStateRequest) returns (GetContestedResourceVoteStateResponse);
impl_transport_request_grpc!(
    platform_proto::GetContestedResourceVoteStateRequest,
    platform_proto::GetContestedResourceVoteStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contested_resource_vote_state
);

// rpc getContestedResourceVotersForIdentity(GetContestedResourceVotersForIdentityRequest) returns (GetContestedResourceVotersForIdentityResponse);
impl_transport_request_grpc!(
    platform_proto::GetContestedResourceVotersForIdentityRequest,
    platform_proto::GetContestedResourceVotersForIdentityResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contested_resource_voters_for_identity
);
// rpc getContestedResourceIdentityVoteStatus(GetContestedResourceIdentityVoteStatusRequest) returns (GetContestedResourceIdentityVoteStatusResponse);
impl_transport_request_grpc!(
    platform_proto::GetContestedResourceIdentityVotesRequest,
    platform_proto::GetContestedResourceIdentityVotesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contested_resource_identity_votes
);
// rpc GetVotePollsByEndDateRequest(GetVotePollsByEndDateRequest) returns (GetVotePollsByEndDateResponse);
impl_transport_request_grpc!(
    platform_proto::GetVotePollsByEndDateRequest,
    platform_proto::GetVotePollsByEndDateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_vote_polls_by_end_date
);

// rpc getYesNoVotePollState(GetYesNoVotePollStateRequest) returns (GetYesNoVotePollStateResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_1);
    platform_proto::GetYesNoVotePollStateRequest,
    platform_proto::GetYesNoVotePollStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_yes_no_vote_poll_state
);

// rpc getMasternodeYesNoVote(GetMasternodeYesNoVoteRequest) returns (GetMasternodeYesNoVoteResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_1);
    platform_proto::GetMasternodeYesNoVoteRequest,
    platform_proto::GetMasternodeYesNoVoteResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_masternode_yes_no_vote
);

// rpc getEmergencySwitches(GetEmergencySwitchesRequest) returns (GetEmergencySwitchesResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetEmergencySwitchesRequest,
    platform_proto::GetEmergencySwitchesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_emergency_switches
);

// rpc getEmergencySwitchFlips(GetEmergencySwitchFlipsRequest) returns (GetEmergencySwitchFlipsResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetEmergencySwitchFlipsRequest,
    platform_proto::GetEmergencySwitchFlipsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_emergency_switch_flips
);

// rpc getContractExecution(GetContractExecutionRequest) returns (GetContractExecutionResponse);
impl_transport_request_grpc!(
    // A 5.2 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_3);
    platform_proto::GetContractExecutionRequest,
    platform_proto::GetContractExecutionResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_contract_execution
);

// rpc getPrivateDocumentEntries(GetPrivateDocumentEntriesRequest) returns (GetPrivateDocumentEntriesResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method, and request V1, which names a bucket, exists from
    // protocol version 16: a node before it refuses V1 as a version it does not take.
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_private_document_entries_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_2),
        Some(platform_proto::get_private_document_entries_request::Version::V0(_)) | None => Some(PROTOCOL_VERSION_OF_5_1),
    };
    platform_proto::GetPrivateDocumentEntriesRequest,
    platform_proto::GetPrivateDocumentEntriesResponse,
    PlatformGrpcClient,
    // A page reads at most a chunk of the store, about 512 KiB; its proof can carry the store's
    // first chunk too, as the anchor of its chunks, so up to about 1 MiB.
    RequestSettings {
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        ..RequestSettings::default()
    },
    get_private_document_entries
);

// rpc getOwnerTransactionsInBlock(GetOwnerTransactionsInBlockRequest) returns (GetOwnerTransactionsInBlockResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_1);
    platform_proto::GetOwnerTransactionsInBlockRequest,
    platform_proto::GetOwnerTransactionsInBlockResponse,
    PlatformGrpcClient,
    RequestSettings {
        // A block can hold 2 MiB, and every transition in it can belong to the one owner.
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        // rs-dapi refuses this method when too many are in progress. A busy node is not a
        // failed one, and a ban would take it away from the client's other requests too.
        // A node that fails in any other way is still banned.
        ban_busy_address: Some(false),
        ..RequestSettings::default()
    },
    get_owner_transactions_in_block
);

// rpc getBlocks(GetBlocksRequest) returns (GetBlocksResponse);
impl_transport_request_grpc!(
    // A 5.0 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_1);
    platform_proto::GetBlocksRequest,
    platform_proto::GetBlocksResponse,
    PlatformGrpcClient,
    RequestSettings {
        // A response can reach about 4 MB.
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        // The gateway limits this method far below every other one. A ban lasts until the
        // limit resets and would take the node away from the client's other requests too.
        // A node that fails in any other way is still banned.
        ban_busy_address: Some(false),
        ..RequestSettings::default()
    },
    get_blocks
);

// rpc GetEvonodesProposedEpochBlocksByIdsRequest(GetEvonodesProposedEpochBlocksByIdsRequest) returns (GetEvonodesProposedEpochBlocksResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_evonodes_proposed_epoch_blocks_by_ids_request::Version::V0(v0)) if v0.prove && v0.ids.is_empty() => Some(
            "ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetEvonodesProposedEpochBlocksByIdsRequest,
    platform_proto::GetEvonodesProposedEpochBlocksResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_evonodes_proposed_epoch_blocks_by_ids
);

// rpc GetEvonodesProposedEpochBlocksByRangeRequest(GetEvonodesProposedEpochBlocksByRangeRequest) returns (GetEvonodesProposedEpochBlocksResponse);
impl_transport_request_grpc!(
    platform_proto::GetEvonodesProposedEpochBlocksByRangeRequest,
    platform_proto::GetEvonodesProposedEpochBlocksResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_evonodes_proposed_epoch_blocks_by_range
);

// rpc getPrefundedSpecializedBalance(GetPrefundedSpecializedBalanceRequest) returns (GetPrefundedSpecializedBalanceResponse);
impl_transport_request_grpc!(
    platform_proto::GetPrefundedSpecializedBalanceRequest,
    platform_proto::GetPrefundedSpecializedBalanceResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_prefunded_specialized_balance
);

// rpc getPathElements(GetPathElementsRequest) returns (GetPathElementsResponse);
impl_transport_request_grpc!(
    platform_proto::GetPathElementsRequest,
    platform_proto::GetPathElementsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_path_elements
);

// rpc getTotalCreditsInPlatform(GetTotalCreditsInPlatformRequest) returns (GetTotalCreditsInPlatformResponse);
impl_transport_request_grpc!(
    platform_proto::GetTotalCreditsInPlatformRequest,
    platform_proto::GetTotalCreditsInPlatformResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_total_credits_in_platform
);

// rpc getCurrentQuorumsInfo(GetCurrentQuorumsInfoRequest) returns (GetCurrentQuorumsInfoResponse);
impl_transport_request_grpc!(
    platform_proto::GetCurrentQuorumsInfoRequest,
    platform_proto::GetCurrentQuorumsInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_current_quorums_info
);

// rpc getShieldedEncryptedNotes(GetShieldedEncryptedNotesRequest) returns (GetShieldedEncryptedNotesResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_shielded_encrypted_notes_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetShieldedEncryptedNotesRequest,
    platform_proto::GetShieldedEncryptedNotesResponse,
    PlatformGrpcClient,
    RequestSettings {
        // A full chunk carries thousands of encrypted notes (megabytes), and
        // the notes sync fetches several chunks in parallel over one link.
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        ..RequestSettings::default()
    },
    get_shielded_encrypted_notes
);

// rpc getShieldedAnchors(GetShieldedAnchorsRequest) returns (GetShieldedAnchorsResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_shielded_anchors_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetShieldedAnchorsRequest,
    platform_proto::GetShieldedAnchorsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_shielded_anchors
);

// rpc getMostRecentShieldedAnchor(GetMostRecentShieldedAnchorRequest) returns (GetMostRecentShieldedAnchorResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_most_recent_shielded_anchor_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetMostRecentShieldedAnchorRequest,
    platform_proto::GetMostRecentShieldedAnchorResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_most_recent_shielded_anchor
);

// rpc getShieldedPoolState(GetShieldedPoolStateRequest) returns (GetShieldedPoolStateResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_shielded_pool_state_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetShieldedPoolStateRequest,
    platform_proto::GetShieldedPoolStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_shielded_pool_state
);

// rpc getShieldedNotesCount(GetShieldedNotesCountRequest) returns (GetShieldedNotesCountResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_shielded_notes_count_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetShieldedNotesCountRequest,
    platform_proto::GetShieldedNotesCountResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_shielded_notes_count
);

// rpc getShieldedNullifiers(GetShieldedNullifiersRequest) returns (GetShieldedNullifiersResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        Some(platform_proto::get_shielded_nullifiers_request::Version::V0(v0)) => token_pool(&v0.token_id),
        None => None,
    };
    platform_proto::GetShieldedNullifiersRequest,
    platform_proto::GetShieldedNullifiersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_shielded_nullifiers
);

// rpc subscribeToEvents(SubscribeToEventsRequest) returns (stream SubscribeToEventsResponse);
impl_transport_request_grpc!(
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::SubscribeToEventsRequest,
    Streaming<platform_proto::SubscribeToEventsResponse>,
    PlatformGrpcClient,
    RequestSettings {
        timeout: Some(STREAMING_TIMEOUT),
        // A node admits a bounded number of streams, in all and from one source. One that has
        // no room for another still serves every other request, so it is not banned for it.
        // A node that fails in any other way is still banned.
        ban_busy_address: Some(false),
        ..RequestSettings::default()
    },
    subscribe_to_events
);

// Link to each core gRPC request what client and method to use:

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::GetTransactionRequest,
    core_proto::GetTransactionResponse,
    CoreGrpcClient,
    RequestSettings::default(),
    get_transaction
);

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::GetBlockRequest,
    core_proto::GetBlockResponse,
    CoreGrpcClient,
    RequestSettings::default(),
    get_block
);

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::GetBlockchainStatusRequest,
    core_proto::GetBlockchainStatusResponse,
    CoreGrpcClient,
    RequestSettings::default(),
    get_blockchain_status
);

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::BroadcastTransactionRequest,
    core_proto::BroadcastTransactionResponse,
    CoreGrpcClient,
    RequestSettings::default(),
    broadcast_transaction
);

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::TransactionsWithProofsRequest,
    Streaming<core_proto::TransactionsWithProofsResponse>,
    CoreGrpcClient,
    RequestSettings {
        timeout: Some(STREAMING_TIMEOUT),
        ban_failed_address: None,
        ban_busy_address: None,
        connect_timeout: None,
        retries: None,
        max_decoding_message_size: None,
        outside_active_set: None,
    },
    subscribe_to_transactions_with_proofs
);

impl_transport_request_grpc!(
    // A Core request's message declares no version.
    sent_without_version;
    core_proto::MasternodeListRequest,
    Streaming<core_proto::MasternodeListResponse>,
    CoreGrpcClient,
    RequestSettings {
        timeout: Some(STREAMING_TIMEOUT),
        ..RequestSettings::default()
    },
    subscribe_to_masternode_list
);

// rpc getStatus(GetStatusRequest) returns (GetStatusResponse);
impl_transport_request_grpc!(
    // Version 0 of a status request has no fields, and nodes answer the request with or
    // without it.
    sent_without_version;
    platform_proto::GetStatusRequest,
    platform_proto::GetStatusResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_status
);

//   rpc getIdentityByNonUniquePublicKeyHash(GetIdentityByNonUniquePublicKeyHashRequest) returns (GetIdentityByNonUniquePublicKeyHashResponse);
impl_transport_request_grpc!(
    needs_protocol_version: |request| match &request.version {
        // A node before protocol 14 refuses V1 with UNKNOWN, which gets it banned.
        Some(platform_proto::get_identity_by_non_unique_public_key_hash_request::Version::V1(_)) => Some(PROTOCOL_VERSION_OF_5_0),
        // A node before protocol 16 refuses V2 the same way.
        Some(platform_proto::get_identity_by_non_unique_public_key_hash_request::Version::V2(_)) => Some(PROTOCOL_VERSION_OF_5_2),
        Some(platform_proto::get_identity_by_non_unique_public_key_hash_request::Version::V0(_)) | None => None,
    };
    platform_proto::GetIdentityByNonUniquePublicKeyHashRequest,
    platform_proto::GetIdentityByNonUniquePublicKeyHashResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_by_non_unique_public_key_hash
);

// rpc getIdentityTokenBalances(GetIdentityTokenBalancesRequest) returns (GetIdentityTokenBalancesResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identity_token_balances_request::Version::V0(v0)) if v0.prove && v0.token_ids.is_empty() => Some(
            "token_ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetIdentityTokenBalancesRequest,
    platform_proto::GetIdentityTokenBalancesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_token_balances
);

// rpc getIdentitiesTokenBalances(GetIdentitiesTokenBalancesRequest) returns (GetIdentitiesTokenBalancesResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identities_token_balances_request::Version::V0(v0)) if v0.prove && v0.identity_ids.is_empty() => Some(
            "identity_ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetIdentitiesTokenBalancesRequest,
    platform_proto::GetIdentitiesTokenBalancesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identities_token_balances
);

// rpc getIdentityTokenInfos(GetIdentityTokenInfosRequest) returns (GetIdentityTokenInfosResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identity_token_infos_request::Version::V0(v0)) if v0.prove && v0.token_ids.is_empty() => Some(
            "token_ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetIdentityTokenInfosRequest,
    platform_proto::GetIdentityTokenInfosResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identity_token_infos
);

// rpc getIdentitiesTokenInfos(GetIdentitiesTokenInfosRequest) returns (GetIdentitiesTokenInfosResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_identities_token_infos_request::Version::V0(v0)) if v0.prove && v0.identity_ids.is_empty() => Some(
            "identity_ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetIdentitiesTokenInfosRequest,
    platform_proto::GetIdentitiesTokenInfosResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_identities_token_infos
);

// rpc getTokenStatuses(GetTokenStatusesRequest) returns (GetTokenStatusesResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_token_statuses_request::Version::V0(v0)) if v0.prove && v0.token_ids.is_empty() => Some(
            "token_ids must contain at least one identifier when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetTokenStatusesRequest,
    platform_proto::GetTokenStatusesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_statuses
);

// rpc getTokenPreProgrammedDistributions(GetTokenPreProgrammedDistributionsRequest) returns (GetTokenPreProgrammedDistributionsResponse);
impl_transport_request_grpc!(
    platform_proto::GetTokenPreProgrammedDistributionsRequest,
    platform_proto::GetTokenPreProgrammedDistributionsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_pre_programmed_distributions
);

// rpc getTokenTotalSupply(GetTokenTotalSupplyRequest) returns (GetTokenTotalSupplyResponse);
impl_transport_request_grpc!(
    platform_proto::GetTokenTotalSupplyRequest,
    platform_proto::GetTokenTotalSupplyResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_total_supply
);

// rpc getGroupInfo(GetGroupInfoRequest) returns (GetGroupInfoResponse);
impl_transport_request_grpc!(
    platform_proto::GetGroupInfoRequest,
    platform_proto::GetGroupInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_group_info
);

// rpc getGroupInfos(GetGroupInfosRequest) returns (GetGroupInfosResponse);
impl_transport_request_grpc!(
    platform_proto::GetGroupInfosRequest,
    platform_proto::GetGroupInfosResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_group_infos
);

// rpc getGroupActions(GetGroupActionsRequest) returns (GetGroupActionsResponse);
impl_transport_request_grpc!(
    platform_proto::GetGroupActionsRequest,
    platform_proto::GetGroupActionsResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_group_actions
);

// rpc getGroupActionSigners(GetGroupActionSignersRequest) returns (GetGroupActionSignersResponse);
impl_transport_request_grpc!(
    platform_proto::GetGroupActionSignersRequest,
    platform_proto::GetGroupActionSignersResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_group_action_signers
);

// rpc getTokenDirectPurchasePrices(GetTokenDirectPurchasePricesRequest) returns (GetTokenDirectPurchasePricesResponse);
impl_transport_request_grpc!(
    platform_proto::GetTokenDirectPurchasePricesRequest,
    platform_proto::GetTokenDirectPurchasePricesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_direct_purchase_prices
);

// rpc getTokenContractInfo(GetTokenContractInfoRequest) returns (GetTokenContractInfoResponse);
impl_transport_request_grpc!(
    platform_proto::GetTokenContractInfoRequest,
    platform_proto::GetTokenContractInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_contract_info
);

// rpc getTokenPerpetualDistributionLastClaimRequest(GetTokenPerpetualDistributionLastClaimRequest) returns (GetTokenPerpetualDistributionLastClaimResponse);
impl_transport_request_grpc!(
    platform_proto::GetTokenPerpetualDistributionLastClaimRequest,
    platform_proto::GetTokenPerpetualDistributionLastClaimResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_token_perpetual_distribution_last_claim
);

// rpc getAddressInfo(GetAddressInfoRequest) returns (GetAddressInfoResponse);
impl_transport_request_grpc!(
    platform_proto::GetAddressInfoRequest,
    platform_proto::GetAddressInfoResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_address_info
);

// rpc getAddressesInfos(GetAddressesInfosRequest) returns (GetAddressesInfosResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_addresses_infos_request::Version::V0(v0)) if v0.prove && v0.addresses.is_empty() => Some(
            "addresses must contain at least one address when requesting a proof",
        ),
        _ => None,
    };
    platform_proto::GetAddressesInfosRequest,
    platform_proto::GetAddressesInfosResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_addresses_infos
);

// rpc getAddressesPublicKeys(GetAddressesPublicKeysRequest) returns (GetAddressesPublicKeysResponse);
impl_transport_request_grpc!(
    names_nothing: |request| match &request.version {
        Some(platform_proto::get_addresses_public_keys_request::Version::V0(v0)) if v0.prove && v0.addresses.is_empty() => Some(
            "addresses must contain at least one address when requesting a proof",
        ),
        _ => None,
    };
    // A 5.1 node does not know the method.
    needs_protocol_version: |_| Some(PROTOCOL_VERSION_OF_5_2);
    platform_proto::GetAddressesPublicKeysRequest,
    platform_proto::GetAddressesPublicKeysResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_addresses_public_keys
);

// rpc getAddressesTrunkState(GetAddressesTrunkStateRequest) returns (GetAddressesTrunkStateResponse);
impl_transport_request_grpc!(
    platform_proto::GetAddressesTrunkStateRequest,
    platform_proto::GetAddressesTrunkStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_addresses_trunk_state
);

// rpc getAddressesBranchState(GetAddressesBranchStateRequest) returns (GetAddressesBranchStateResponse);
impl_transport_request_grpc!(
    platform_proto::GetAddressesBranchStateRequest,
    platform_proto::GetAddressesBranchStateResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_addresses_branch_state
);

// rpc getRecentAddressBalanceChanges(GetRecentAddressBalanceChangesRequest) returns (GetRecentAddressBalanceChangesResponse);
impl_transport_request_grpc!(
    platform_proto::GetRecentAddressBalanceChangesRequest,
    platform_proto::GetRecentAddressBalanceChangesResponse,
    PlatformGrpcClient,
    RequestSettings::default(),
    get_recent_address_balance_changes
);

// rpc getRecentCompactedAddressBalanceChanges(GetRecentCompactedAddressBalanceChangesRequest) returns (GetRecentCompactedAddressBalanceChangesResponse);
impl_transport_request_grpc!(
    platform_proto::GetRecentCompactedAddressBalanceChangesRequest,
    platform_proto::GetRecentCompactedAddressBalanceChangesResponse,
    PlatformGrpcClient,
    RequestSettings {
        // GetRecentCompactedAddressBalanceChangesResponse can have 100 values * 2048 addresses * ~44  bytes each = ~9MB
        // We set it to 16MB to be safe
        max_decoding_message_size: Some(16 * 1024 * 1024),
        timeout: Some(LARGE_RESPONSE_TIMEOUT),
        ..RequestSettings::default()
    },
    get_recent_compacted_address_balance_changes
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_allow_dapi_response_budget_for_wait_for_state_transition_result() {
        assert_eq!(
            platform_proto::WaitForStateTransitionResultRequest::SETTINGS_OVERRIDES
                .max_decoding_message_size,
            Some(MAX_DAPI_RESPONSE_BYTES),
        );
    }
}
