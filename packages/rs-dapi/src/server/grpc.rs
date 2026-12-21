use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::time::Instant;
use tracing::{info, trace};

use crate::error::DAPIResult;
use crate::logging::AccessLogLayer;
use crate::metrics::MetricsLayer;
use axum::http::{HeaderMap, Request, Response};
use dapi_grpc::MAX_DAPI_RESPONSE_BYTES;
use dapi_grpc::core::v0::core_server::CoreServer;
use dapi_grpc::platform::v0::platform_server::PlatformServer;
use dapi_grpc::tonic::Status;
use dapi_grpc::tonic::codec::CompressionEncoding;
use tower::layer::util::{Identity, Stack};
use tower::util::Either;
use tower::{Layer, Service};

use super::DapiServer;
use crate::services::{CoreServiceImpl, PlatformServiceImpl};

/// Timeouts for regular requests - sync with envoy config if changed there
const UNARY_TIMEOUT_SECS: u64 = 15;
/// Timeouts for streaming requests - sync with envoy config if changed there
const STREAMING_TIMEOUT_SECS: u64 = 600;
/// Safety margin to ensure we respond before client-side gRPC deadlines fire
const GRPC_REQUEST_TIME_SAFETY_MARGIN: Duration = Duration::from_millis(50);

// Coarse DoS backstop on the *encoded* Platform request. Must stay
// strictly above every per-method app-layer budget plus protobuf
// envelope overhead, so that oversized-but-parseable requests reach
// the app-layer validators and get their precise errors instead of
// dying here with tonic's generic decode-limit status. The largest
// legitimate payloads are `getPathElements` (MAX_PATH_QUERY_BYTES,
// 64 KiB of raw components, ~65 KiB encoded) and broadcast state
// transitions (up to 112,000 bytes for contract creates and updates
// from protocol version 16, plus the protobuf envelope).
const MAX_PLATFORM_DECODING_BYTES: usize = 128 * 1024; // 128 KiB
// Same principle for Core: sized above the largest app-layer budget
// (raw transaction wire cap, 400 KB) plus envelope overhead.
const MAX_CORE_DECODING_BYTES: usize = 512 * 1024; // 512 KiB
/// Largest response DAPI sends. With gzip on, tonic checks this against the
/// compressed message, so the Drive client bounds the raw response to it too.
/// Shared with clients through `dapi-grpc`, which receive up to it.
pub(crate) const MAX_RESPONSE_BYTES: usize = MAX_DAPI_RESPONSE_BYTES;

/// Platform service with the message limits and response compression DAPI serves it with.
///
/// Responses are gzip-compressed only for clients that list gzip in
/// `grpc-accept-encoding`; everyone else still gets them uncompressed.
/// Compressed requests are not accepted: requests are small, and refusing them
/// keeps decompression out of the request path.
pub(crate) fn platform_server(service: PlatformServiceImpl) -> PlatformServer<PlatformServiceImpl> {
    PlatformServer::new(service)
        .max_decoding_message_size(MAX_PLATFORM_DECODING_BYTES)
        .max_encoding_message_size(MAX_RESPONSE_BYTES)
        .send_compressed(CompressionEncoding::Gzip)
}

/// Core service with the message limits and response compression DAPI serves it with.
/// See [platform_server].
fn core_server(service: CoreServiceImpl) -> CoreServer<CoreServiceImpl> {
    CoreServer::new(service)
        .max_decoding_message_size(MAX_CORE_DECODING_BYTES)
        .max_encoding_message_size(MAX_RESPONSE_BYTES)
        .send_compressed(CompressionEncoding::Gzip)
}

impl DapiServer {
    /// Start the unified gRPC server that exposes both Platform and Core services.
    /// Configures timeouts, message limits, optional access logging, and then awaits completion.
    /// Returns when the server stops serving.
    pub(super) async fn start_unified_grpc_server(&self) -> DAPIResult<()> {
        let addr = self.config.grpc_server_addr()?;
        info!(
            "Starting unified gRPC server on {} (Core + Platform services)",
            addr
        );

        let platform_service = self.platform_service.clone();
        let core_service = self.core_service.clone();

        let builder = dapi_grpc::tonic::transport::Server::builder()
            .tcp_keepalive(Some(Duration::from_secs(25)))
            .timeout(Duration::from_secs(
                STREAMING_TIMEOUT_SECS.max(UNARY_TIMEOUT_SECS) + 5,
            )); // failsafe timeout - we handle timeouts in the timeout_layer

        // Create timeout layer with different timeouts for unary vs streaming
        let timeout_layer = TimeoutLayer::new(
            Duration::from_secs(UNARY_TIMEOUT_SECS),
            Duration::from_secs(STREAMING_TIMEOUT_SECS),
        );

        let metrics_layer = MetricsLayer::new();
        let access_layer = if let Some(ref access_logger) = self.access_logger {
            Either::Left(AccessLogLayer::new(access_logger.clone()))
        } else {
            Either::Right(Identity::new())
        };

        // Stack layers (execution order: metrics -> access log -> timeout)
        let combined_layer = Stack::new(Stack::new(timeout_layer, access_layer), metrics_layer);
        let mut builder = builder.layer(combined_layer);

        builder
            .add_service(platform_server(platform_service))
            .add_service(core_server(core_service))
            .serve(addr)
            .await?;

        Ok(())
    }
}

/// When a handler's optional work must be done so that its answer leaves before the call is cut
/// off: the earlier of this layer's own timer and the client's `grpc-timeout` less the safety
/// margin, both counted from when the request's headers arrived, before its message is read.
/// When the margin does not fit in the client's timeout there is no time for optional work, and
/// it is the instant the headers arrived: tonic still enforces the header on its own.
///
/// The layer puts it in the request's extensions. It is not when the call ends: the layer and
/// tonic end it with their own transport status, which clients retry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IngressDeadline(pub(crate) Instant);

/// Middleware layer to apply different timeouts based on gRPC method type.
///
/// Streaming methods (subscriptions) get longer timeouts to support long-lived connections,
/// while unary methods get shorter timeouts to prevent resource exhaustion.
#[derive(Clone)]
pub(crate) struct TimeoutLayer {
    unary_timeout: Duration,
    streaming_timeout: Duration,
}

impl TimeoutLayer {
    pub(crate) fn new(unary_timeout: Duration, streaming_timeout: Duration) -> Self {
        Self {
            unary_timeout,
            streaming_timeout,
        }
    }

    /// Determine the appropriate timeout for a given gRPC method path.
    fn timeout_for_method(&self, path: &str) -> Duration {
        // All known streaming methods in Core service (all use "stream" return type)
        const STREAMING_METHODS: &[&str] = &[
            "/org.dash.platform.dapi.v0.Core/subscribeToBlockHeadersWithChainLocks",
            "/org.dash.platform.dapi.v0.Core/subscribeToTransactionsWithProofs",
            "/org.dash.platform.dapi.v0.Core/subscribeToMasternodeList",
            "/org.dash.platform.dapi.v0.Platform/waitForStateTransitionResult",
            "/org.dash.platform.dapi.v0.Platform/subscribeToEvents",
        ];

        // Check if this is a known streaming method
        if STREAMING_METHODS.contains(&path) {
            tracing::trace!(
                path,
                "Detected streaming gRPC method, applying streaming timeout"
            );
            self.streaming_timeout
        } else {
            self.unary_timeout
        }
    }
}

impl<S> Layer<S> for TimeoutLayer {
    type Service = TimeoutService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        TimeoutService {
            inner,
            config: self.clone(),
        }
    }
}

/// Service wrapper that applies per-method timeouts.
#[derive(Clone)]
pub(crate) struct TimeoutService<S> {
    inner: S,
    config: TimeoutLayer,
}

impl<S, ReqBody, ResBody> Service<Request<ReqBody>> for TimeoutService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>> + Send + 'static,
    ReqBody: Send + 'static,
    ResBody: Default + Send + 'static,
{
    type Response = S::Response;
    type Error = Box<dyn std::error::Error + Send + Sync>;
    type Future =
        Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, mut req: Request<ReqBody>) -> Self::Future {
        let path = req.uri().path().to_owned();
        let default_timeout = self.config.timeout_for_method(&path);
        let timeout_from_header = parse_grpc_timeout_header(req.headers());
        let effective_timeout = timeout_from_header
            .and_then(|d| d.checked_sub(GRPC_REQUEST_TIME_SAFETY_MARGIN))
            .unwrap_or(default_timeout)
            .min(default_timeout);

        if timeout_from_header.is_some() {
            trace!(
                path,
                header_timeout = timeout_from_header.unwrap_or_default().as_secs_f32(),
                timeout = effective_timeout.as_secs_f32(),
                "Applying gRPC timeout from header"
            );
        } else {
            tracing::trace!(
                path,
                timeout = effective_timeout.as_secs_f32(),
                "Applying default gRPC timeout"
            );
        }
        let timeout_duration = effective_timeout;
        let timeout_secs = timeout_duration.as_secs_f64();
        // The timer below starts now
        let optional_work_time = timeout_from_header.map_or(timeout_duration, |header| {
            header
                .saturating_sub(GRPC_REQUEST_TIME_SAFETY_MARGIN)
                .min(timeout_duration)
        });
        req.extensions_mut()
            .insert(IngressDeadline(Instant::now() + optional_work_time));
        let fut = tower::timeout::Timeout::new(self.inner.clone(), timeout_duration).call(req);

        Box::pin(async move {
            fut.await.map_err(|err| {
                if err.is::<tower::timeout::error::Elapsed>() {
                    // timeout from TimeoutLayer
                    Status::deadline_exceeded(format!(
                        "request timed out after {:.3}s: {err}",
                        timeout_secs
                    ))
                    .into()
                } else {
                    err
                }
            })
        })
    }
}

/// Parse inbound grpc-timeout header into Duration (RFC 8681 style units)
fn parse_grpc_timeout_header(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("grpc-timeout")?;
    let as_str = value.to_str().ok()?;
    if as_str.is_empty() {
        return None;
    }
    let (num_part, unit_part) = as_str.split_at(as_str.len().saturating_sub(1));
    let amount: u64 = num_part.parse().ok()?;
    match unit_part {
        "H" => Some(Duration::from_secs(amount.saturating_mul(60 * 60))),
        "M" => Some(Duration::from_secs(amount.saturating_mul(60))),
        "S" => Some(Duration::from_secs(amount)),
        "m" => Some(Duration::from_millis(amount)),
        "u" => Some(Duration::from_micros(amount)),
        "n" => Some(Duration::from_nanos(amount)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::Message;
    use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
    use dpp::version::PLATFORM_VERSIONS;
    use std::future::Future;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    #[test]
    fn should_fit_every_contract_transition_with_its_request_framing() {
        for version in PLATFORM_VERSIONS {
            let limit = version.system_limits.max_contract_state_transition_size as usize;
            let request = BroadcastStateTransitionRequest {
                witness: Vec::new(),
                state_transition: vec![0; limit],
            };
            assert!(request.encoded_len() <= MAX_PLATFORM_DECODING_BYTES);
        }
    }

    #[derive(Clone)]
    struct SlowService;

    impl Service<Request<()>> for SlowService {
        type Response = Response<()>;
        type Error = Box<dyn std::error::Error + Send + Sync>;
        type Future =
            Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: Request<()>) -> Self::Future {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(Response::new(()))
            })
        }
    }

    /// Records the ingress deadline the layer hands the service behind it.
    #[derive(Clone, Default)]
    struct DeadlineRecorder(Arc<Mutex<Option<Instant>>>);

    impl Service<Request<()>> for DeadlineRecorder {
        type Response = Response<()>;
        type Error = Box<dyn std::error::Error + Send + Sync>;
        type Future =
            Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, req: Request<()>) -> Self::Future {
            *self.0.lock().unwrap() = req
                .extensions()
                .get::<IngressDeadline>()
                .map(|deadline| deadline.0);
            Box::pin(async { Ok(Response::new(())) })
        }
    }

    #[tokio::test]
    async fn should_hand_the_service_the_instant_the_call_is_cut_off() {
        let timeout_layer = TimeoutLayer::new(Duration::from_secs(15), Duration::from_secs(600));
        let recorder = DeadlineRecorder::default();
        let mut service = timeout_layer.layer(recorder.clone());
        let request = Request::builder()
            .uri("/org.dash.platform.dapi.v0.Platform/waitForStateTransitionResult")
            .header("grpc-timeout", "5S")
            .body(())
            .unwrap();

        let called_at = Instant::now();
        service.call(request).await.expect("expected an answer");
        let answered_at = Instant::now();

        let deadline = recorder
            .0
            .lock()
            .unwrap()
            .expect("expected the layer to hand its deadline on");
        let timeout = Duration::from_secs(5) - GRPC_REQUEST_TIME_SAFETY_MARGIN;
        assert!(deadline >= called_at + timeout);
        assert!(deadline <= answered_at + timeout);
    }

    #[tokio::test]
    async fn should_leave_no_time_for_optional_work_when_the_margin_does_not_fit_the_client_deadline()
     {
        let timeout_layer = TimeoutLayer::new(Duration::from_secs(15), Duration::from_secs(600));
        let recorder = DeadlineRecorder::default();
        let mut service = timeout_layer.layer(recorder.clone());
        // 40 ms: less than the margin, so the layer falls back to its own 600 s timer, while
        // tonic still ends the call after 40 ms
        let request = Request::builder()
            .uri("/org.dash.platform.dapi.v0.Platform/waitForStateTransitionResult")
            .header("grpc-timeout", "40m")
            .body(())
            .unwrap();

        service.call(request).await.expect("expected an answer");
        let answered_at = Instant::now();

        let deadline = recorder
            .0
            .lock()
            .unwrap()
            .expect("expected the layer to hand its deadline on");
        assert!(deadline <= answered_at);
    }

    #[tokio::test]
    async fn timeout_service_returns_deadline_exceeded_status() {
        let timeout_layer = TimeoutLayer::new(Duration::from_millis(5), Duration::from_secs(1));
        let mut service = timeout_layer.layer(SlowService);

        let request = Request::builder().uri("/test").body(()).unwrap();

        let err = service
            .call(request)
            .await
            .expect_err("expected timeout error");

        let status = err
            .downcast::<Status>()
            .expect("expected tonic status error");

        assert_eq!(status.code(), dapi_grpc::tonic::Code::DeadlineExceeded);
        assert!(
            status.message().contains("0.005"),
            "status message should include timeout value, got '{}'",
            status.message()
        );
    }

    /// `core_server` is a separate constructor from `platform_server`, so its
    /// compression needs its own check. Nothing runs behind the clients:
    /// `getBlockchainStatus` still answers, with what it could not fetch left empty.
    #[tokio::test]
    async fn should_gzip_core_responses_for_clients_that_accept_gzip() {
        use crate::clients::{CoreClient, DriveClient, TenderdashClient};
        use crate::config::Config;
        use crate::services::StreamingServiceImpl;
        use dapi_grpc::core::v0::GetBlockchainStatusRequest;
        use dapi_grpc::core::v0::core_client::CoreClient as CoreGrpcClient;
        use dapi_grpc::tonic::transport::{Endpoint, Server, Uri};
        use hyper_util::rt::TokioIo;
        use rs_dapi_client::transport::new_core_client;
        use std::sync::Arc;
        use tokio_stream::StreamExt;
        use tower::ServiceBuilder;
        use tower_http::trace::TraceLayer;
        use zeroize::Zeroizing;

        let config = Arc::new(Config::default());
        let unreachable = "http://127.0.0.1:1";
        let core_client = CoreClient::new(
            unreachable.to_owned(),
            "user".to_owned(),
            Zeroizing::new("pass".to_owned()),
            1024,
        )
        .expect("Core RPC client");
        let drive_client = DriveClient::from_test_channel(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .service(Endpoint::from_static(unreachable).connect_lazy()),
        );
        let streaming = StreamingServiceImpl::new(
            drive_client,
            Arc::new(TenderdashClient::without_test_connection()),
            core_client.clone(),
            Arc::clone(&config),
        )
        .expect("streaming service");
        let service = CoreServiceImpl::new(Arc::new(streaming), config, core_client).await;

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let incoming = tokio_stream::iter([Ok::<_, std::io::Error>(server_io)])
                .chain(tokio_stream::pending());
            Server::builder()
                .add_service(core_server(service))
                .serve_with_incoming(incoming)
                .await
                .expect("serve Core service");
        });
        let mut io = Some(client_io);
        let channel = Endpoint::from_static("http://dapi.in-memory")
            .timeout(Duration::from_secs(5))
            .connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
                let io = io.take();
                async move {
                    io.map(TokioIo::new)
                        .ok_or_else(|| std::io::Error::other("single-use fixture channel"))
                }
            }));

        let plain = CoreGrpcClient::new(channel.clone())
            .get_blockchain_status(GetBlockchainStatusRequest {})
            .await
            .expect("client without grpc-accept-encoding");
        assert_eq!(plain.metadata().get("grpc-encoding"), None);

        let compressed = new_core_client(channel)
            .get_blockchain_status(GetBlockchainStatusRequest {})
            .await
            .expect("rs-dapi-client accepts gzip");
        assert_eq!(
            compressed
                .metadata()
                .get("grpc-encoding")
                .expect("gzip response"),
            "gzip"
        );
        server.abort();
    }
}
