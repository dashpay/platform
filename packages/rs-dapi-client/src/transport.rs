//! Transport options that DAPI requests use under the hood.

pub(crate) mod grpc;
#[cfg(not(target_arch = "wasm32"))]
mod proxy;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod tonic_channel;
#[cfg(target_arch = "wasm32")]
pub(crate) mod wasm_channel;

use crate::connection_pool::ConnectionPool;
pub use crate::request_settings::AppliedRequestSettings;
use crate::{CanRetry, RequestSettings, Uri};
use dapi_grpc::mock::Mockable;
pub use futures::future::BoxFuture;
pub use grpc::{exceeds_message_size_limit, older_query_version_refusal, OlderQueryVersionRefusal};
use std::any;
use std::fmt::Debug;
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use proxy::PROXY_CONNECT_TIMEOUT;
#[cfg(not(target_arch = "wasm32"))]
pub use proxy::{ProxyEndpoint, ProxyError, Socks5Auth, Socks5Proxy};
#[cfg(not(target_arch = "wasm32"))]
pub use tonic_channel::{
    create_channel, new_core_client, new_platform_client, CoreGrpcClient, PlatformGrpcClient,
    TokioBackonSleeper as BackonSleeper,
};
#[cfg(target_arch = "wasm32")]
pub use wasm_channel::{
    create_channel, new_core_client, new_platform_client, CoreGrpcClient, PlatformGrpcClient,
    WasmBackonSleeper as BackonSleeper,
};

/// Sleep for the given duration.
#[cfg(not(target_arch = "wasm32"))]
pub async fn sleep(duration: Duration) {
    tokio::time::sleep(duration).await;
}

/// Sleep for the given duration.
#[cfg(target_arch = "wasm32")]
pub async fn sleep(duration: Duration) {
    wasm_channel::into_send_sleep(duration).await;
}

/// Base URL for the gRPC-Web client, without a trailing slash.
///
/// `tonic-web-wasm-client` appends the request path (`/org.dash.platform.dapi.v0.Platform/getStatus`)
/// to the base URL as-is, and [Uri]'s string form of `https://host:1443` is `https://host:1443/`.
/// Without trimming, requests go to `https://host:1443//org.dash...`, which only gateways that
/// merge slashes route; others answer `Unimplemented` or 404.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn grpc_web_base_url(uri: &str) -> &str {
    uri.trim_end_matches('/')
}

/// The source of the status an attempt fails with when it got no complete response within its
/// deadline ([AppliedRequestSettings::attempt_deadline]). The client raises that status
/// itself, and the source marks it as one no node answered ([CanRetry::is_unanswered]).
#[derive(Debug, thiserror::Error)]
#[error("the attempt's deadline passed without a complete response")]
pub(crate) struct AttemptDeadlineExceeded;

/// Request-specific disposition of a failed dispatched attempt.
#[derive(Debug, Clone, Copy)]
pub struct RequestErrorClassification {
    /// Delivery may have happened; this is not an execution verdict.
    pub possibly_accepted: bool,
    /// Whether another transport attempt is eligible within the existing budget.
    pub retry: bool,
}

/// Generic transport layer request.
/// Requires [Clone] as could be retried and a client in general consumes a request.
pub trait TransportRequest: Clone + Send + Sync + Debug + Mockable {
    /// A client specific to this type of transport.
    type Client: TransportClient;

    /// Transport layer response.
    type Response: Mockable + Send + Debug;

    /// Settings that will override [DapiClient](crate::DapiClient)'s ones each time the request is executed.
    const SETTINGS_OVERRIDES: RequestSettings;

    /// gRPC request name
    fn request_name(&self) -> &'static str {
        any::type_name::<Self>()
    }

    /// gRPC response name
    fn response_name(&self) -> &'static str {
        any::type_name::<Self::Response>()
    }

    /// gRPC method name
    fn method_name(&self) -> &'static str;

    /// Whether the request's message declares a version and the request carries none, as a
    /// default-constructed one does. Every node refuses such a request, and the node that
    /// serves queries does so with a status that reads as its own fault: the node is banned
    /// and the request sent to the next. [DapiClient](crate::DapiClient) refuses it with
    /// INVALID_ARGUMENT instead, without sending it.
    ///
    /// `false` for a request whose message declares no version, and for one nodes serve
    /// without a version.
    fn lacks_version(&self) -> bool {
        false
    }

    /// When the request asks a proof of nothing (an empty id list), the INVALID_ARGUMENT
    /// message every node refuses it with. [DapiClient](crate::DapiClient) then refuses it
    /// the same way without sending it: a node released before that refusal answers with an
    /// internal error, or with a proof of nothing the client cannot verify, and either one
    /// gets the node banned and the request sent to the next. Without a proof, nodes answer
    /// an empty list with an empty result, so the request is sent.
    fn names_nothing(&self) -> Option<&'static str> {
        None
    }

    /// The lowest protocol version at which every node of a network serves this request as
    /// asked. Below it some nodes run a release that does not know the request's method or
    /// one of its fields: they answer UNIMPLEMENTED, or drop the field and answer a different
    /// question, and either gets them banned. `None` when nodes of every version serve it.
    ///
    /// The SDK's fetch paths refuse such a request until the network has proven that
    /// version; a caller that executes the request directly owns the check.
    ///
    /// A `GetDocumentsRequest` declares nothing: which networks serve it depends on the
    /// features of the query it was encoded from, which `DocumentQuery::required_protocol_version`
    /// (in `dash-platform-queries`) reads from the version tables before the query is encoded.
    fn needs_protocol_version(&self) -> Option<u32> {
        None
    }

    /// Classify a dispatched failure. Reads retain their existing retry behavior.
    fn classify_error(&self, error: &TransportError) -> RequestErrorClassification {
        RequestErrorClassification {
            possibly_accepted: false,
            retry: error.can_retry(),
        }
    }

    /// Perform transport request asynchronously.
    fn execute_transport<'c>(
        self,
        client: &'c mut Self::Client,
        settings: &AppliedRequestSettings,
    ) -> BoxFuture<'c, Result<Self::Response, TransportError>>;
}

/// Transport error type.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub enum TransportError {
    /// gRPC error
    #[error("grpc error: {0}")]
    Grpc(
        #[from]
        #[cfg_attr(feature = "mocks", serde(with = "dapi_grpc::mock::serde_mockable"))]
        dapi_grpc::tonic::Status,
    ),
}

impl Clone for TransportError {
    fn clone(&self) -> Self {
        match self {
            // Keeps the error source, which carries a [ProxyError].
            TransportError::Grpc(status) => TransportError::Grpc(status.clone()),
        }
    }
}

impl TransportError {
    /// Whether the request failed because the SOCKS5 proxy failed rather
    /// than the node (a [ProxyError] is in the error's source chain). Such
    /// a failure says nothing about the node, so it is neither retried nor
    /// held against it.
    pub fn is_proxy_failure(&self) -> bool {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            TransportError::Grpc(status) => proxy::is_proxy_failure(status),
            #[cfg(target_arch = "wasm32")]
            TransportError::Grpc(_) => false,
        }
    }
}

impl CanRetry for TransportError {
    fn can_retry(&self) -> bool {
        match self {
            TransportError::Grpc(status) => status.can_retry(),
        }
    }

    fn rate_limit_ban_duration(&self) -> Option<std::time::Duration> {
        match self {
            TransportError::Grpc(status) => status.rate_limit_ban_duration(),
        }
    }

    fn is_node_busy(&self) -> bool {
        match self {
            TransportError::Grpc(status) => status.is_node_busy(),
        }
    }

    fn is_unanswered(&self) -> bool {
        match self {
            TransportError::Grpc(status) => status.is_unanswered(),
        }
    }
}

/// Serialization of [TransportError].
///
/// We need to do manual serialization because of the generic type parameter which doesn't support serde derive.
impl Mockable for TransportError {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        Some(serde_json::to_vec(self).expect("serialize Transport error"))
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        Some(serde_json::from_slice(data).expect("deserialize Transport error"))
    }
}

/// Serialization of boxed [TransportError].
impl Mockable for Box<TransportError> {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        self.as_ref().mock_serialize()
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        TransportError::mock_deserialize(data).map(Box::new)
    }
}

/// Generic way to create a transport client from provided [Uri].
pub trait TransportClient: Send + Sized {
    /// Build client using node's url.
    fn with_uri(uri: Uri, pool: &ConnectionPool) -> Result<Self, TransportError>;

    /// Build client using node's url and [AppliedRequestSettings].
    fn with_uri_and_settings(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<Self, TransportError>;

    /// Build client using node's url and [AppliedRequestSettings], together
    /// with the pool generation of the connection it took (see
    /// [ConnectionPool::generation]). When an attempt misses its deadline,
    /// the executor evicts the node's connections up to that generation.
    ///
    /// The default reads the pool's generation after building the client, so
    /// it can also cover a connection another thread pooled in between.
    /// Clients that take their connection from `pool` override it with the
    /// generation [ConnectionPool::get_or_create_with_generation] returns.
    fn with_uri_and_settings_and_generation(
        uri: Uri,
        settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<(Self, u64), TransportError> {
        let client = Self::with_uri_and_settings(uri, settings, pool)?;
        Ok((client, pool.generation()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::tonic::{Code, Status};

    #[test]
    fn test_grpc_web_base_url_joins_request_path_with_one_slash() {
        let path = "/org.dash.platform.dapi.v0.Platform/getStatus";
        let cases = [
            // `Uri` renders an authority-only address with a trailing slash.
            (
                Uri::from_static("https://127.0.0.1:1443").to_string(),
                "https://127.0.0.1:1443",
            ),
            (
                "https://127.0.0.1:1443/".to_string(),
                "https://127.0.0.1:1443",
            ),
            (
                "https://127.0.0.1:1443".to_string(),
                "https://127.0.0.1:1443",
            ),
            // A path prefix (node behind a proxy) is kept.
            (
                "https://example.org/dapi/".to_string(),
                "https://example.org/dapi",
            ),
        ];

        for (address, expected) in cases {
            let base = grpc_web_base_url(&address);
            assert_eq!(base, expected, "base URL for {address}");
            assert!(
                !format!("{base}{path}").contains("//org."),
                "request URL for {address} has a double slash"
            );
        }
    }

    #[test]
    fn test_tonic_status_can_retry_retryable_codes() {
        let retryable_codes = vec![
            Code::Ok,
            Code::DataLoss,
            Code::Cancelled,
            Code::Unknown,
            Code::DeadlineExceeded,
            Code::ResourceExhausted,
            Code::Aborted,
            Code::Internal,
            Code::Unavailable,
            // Retryable on another node: an old build in a mixed-version network
            // returns Unimplemented for methods newer nodes already serve.
            Code::Unimplemented,
        ];

        for code in retryable_codes {
            let status = dapi_grpc::tonic::Status::new(code, "test");
            assert!(
                status.can_retry(),
                "Expected code {:?} to be retryable",
                code
            );
        }
    }

    #[test]
    fn should_tell_a_message_over_a_size_limit_from_other_statuses() {
        use dapi_grpc::tonic::Status;
        let over = [
            Status::out_of_range(
                "Error, decoded message length too large: found 5000000 bytes, the limit is: 4194304 bytes",
            ),
            Status::resource_exhausted(
                "Error decompressing: size limit, of 4194304 bytes, exceeded while decompressing message",
            ),
        ];
        for status in over {
            assert!(exceeds_message_size_limit(&status), "{status:?}");
            assert!(!status.can_retry(), "{status:?}");
        }
        let other = [
            Status::out_of_range("offset out of range"),
            Status::resource_exhausted("429"),
            Status::internal("Error, decoded message length too large"),
        ];
        for status in other {
            assert!(!exceeds_message_size_limit(&status), "{status:?}");
        }
    }

    #[test]
    fn test_tonic_status_can_retry_non_retryable_codes() {
        let non_retryable_codes = vec![
            Code::InvalidArgument,
            Code::NotFound,
            Code::AlreadyExists,
            Code::PermissionDenied,
            Code::FailedPrecondition,
            Code::OutOfRange,
            Code::Unauthenticated,
        ];

        for code in non_retryable_codes {
            let status = dapi_grpc::tonic::Status::new(code, "test");
            assert!(
                !status.can_retry(),
                "Expected code {:?} to be non-retryable",
                code
            );
        }
    }

    #[test]
    fn test_transport_error_can_retry() {
        let retryable = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        assert!(retryable.can_retry());

        let non_retryable = TransportError::Grpc(dapi_grpc::tonic::Status::not_found("permanent"));
        assert!(!non_retryable.can_retry());
    }

    /// `rate_limit_ban_duration` returns `Some` only for `ResourceExhausted` with
    /// a parseable positive `ratelimit-reset` header.  Every other code returns
    /// `None` regardless of headers.
    #[test]
    fn test_tonic_status_rate_limit_ban_duration() {
        use dapi_grpc::tonic::metadata::MetadataValue;

        // ResourceExhausted + valid header → Some.
        let mut status = dapi_grpc::tonic::Status::new(Code::ResourceExhausted, "429");
        status
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("30").unwrap());
        assert_eq!(
            status.rate_limit_ban_duration(),
            Some(std::time::Duration::from_secs(30))
        );

        // ResourceExhausted without header → None.
        let no_header = dapi_grpc::tonic::Status::new(Code::ResourceExhausted, "429");
        assert!(no_header.rate_limit_ban_duration().is_none());

        // Non-ResourceExhausted codes → None regardless.
        for code in [
            Code::Ok,
            Code::Unavailable,
            Code::Internal,
            Code::DeadlineExceeded,
        ] {
            let mut s = dapi_grpc::tonic::Status::new(code, "x");
            s.metadata_mut()
                .insert("ratelimit-reset", MetadataValue::try_from("30").unwrap());
            assert!(
                s.rate_limit_ban_duration().is_none(),
                "code {code:?} must return None"
            );
        }
    }

    #[test]
    fn test_transport_error_rate_limit_ban_duration_delegates() {
        use dapi_grpc::tonic::metadata::MetadataValue;

        let mut status = dapi_grpc::tonic::Status::new(Code::ResourceExhausted, "429");
        status
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("45").unwrap());
        let rate_limited = TransportError::Grpc(status);
        assert_eq!(
            rate_limited.rate_limit_ban_duration(),
            Some(std::time::Duration::from_secs(45))
        );
        // Still retryable — rate-limit ban duration doesn't affect can_retry.
        assert!(rate_limited.can_retry());

        let unavailable = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("down"));
        assert!(unavailable.rate_limit_ban_duration().is_none());
        assert!(unavailable.can_retry());
    }

    /// A status read from a node's response has no source. One the client built from a
    /// failure of its own keeps the failure as its source, and only a failure that shows the
    /// node did not answer makes the status unanswered.
    #[test]
    fn should_tell_an_unanswered_attempt_from_a_status_a_node_sent() {
        #[derive(Debug, thiserror::Error)]
        #[error("cannot decode the response")]
        struct Undecodable;

        let mut undecodable = Status::internal("cannot decode the response");
        undecodable.set_source(std::sync::Arc::new(Undecodable));
        let answered = [
            Status::unavailable("no healthy upstream"),
            Status::deadline_exceeded("the node gave up"),
            Status::internal("failed"),
            Status::not_found("absent"),
            // A source of another kind does not make an answer unanswered.
            undecodable,
            Status::from_error(Box::new(Undecodable)),
        ];
        for status in answered {
            assert!(!status.is_unanswered(), "{status:?}");
            assert!(!TransportError::Grpc(status).is_unanswered());
        }

        let io_error = || {
            std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "connection reset by peer",
            )
        };
        #[derive(Debug, thiserror::Error)]
        #[error("request failed")]
        struct Wrapper(#[source] std::io::Error);
        let mut deadline = Status::deadline_exceeded("no complete response within 10s");
        deadline.set_source(std::sync::Arc::new(AttemptDeadlineExceeded));
        let unanswered = [
            Status::from_error(Box::new(io_error())),
            // The failure is found anywhere in the source chain.
            Status::from_error(Box::new(Wrapper(io_error()))),
            Status::from_error(Box::new(dapi_grpc::tonic::TimeoutExpired(()))),
            deadline,
        ];
        for status in unanswered {
            assert!(status.is_unanswered(), "{status:?}");
            let error = TransportError::Grpc(status);
            assert!(error.is_unanswered());
            assert!(error.clone().is_unanswered(), "a clone keeps the source");
        }
    }

    #[test]
    fn test_transport_error_clone() {
        let original = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("test message"));

        let cloned = original.clone();

        match (&original, &cloned) {
            (TransportError::Grpc(orig), TransportError::Grpc(clone)) => {
                assert_eq!(orig.code(), clone.code());
                assert_eq!(orig.message(), clone.message());
            }
        }
    }

    #[test]
    fn test_transport_error_display() {
        let err = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("service down"));
        let display = format!("{}", err);
        assert!(display.contains("service down"));
    }

    #[cfg(feature = "mocks")]
    #[test]
    fn test_transport_error_mock_roundtrip() {
        let original =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("test roundtrip"));
        let serialized = original.mock_serialize().expect("should serialize");
        let deserialized =
            TransportError::mock_deserialize(&serialized).expect("should deserialize");

        match deserialized {
            TransportError::Grpc(status) => {
                assert_eq!(status.code(), Code::Unavailable);
            }
        }
    }

    #[cfg(feature = "mocks")]
    #[test]
    fn test_boxed_transport_error_mock_roundtrip() {
        let original = Box::new(TransportError::Grpc(dapi_grpc::tonic::Status::internal(
            "boxed test",
        )));
        let serialized = original.mock_serialize().expect("should serialize");
        let deserialized =
            Box::<TransportError>::mock_deserialize(&serialized).expect("should deserialize");

        match *deserialized {
            TransportError::Grpc(status) => {
                assert_eq!(status.code(), Code::Internal);
            }
        }
    }
}
