//! Test the public request decoder and real Drive forwarding without background connections.

use super::block_proof::tenderdash_commit_json;
use super::{
    BlockSource, MAX_CONCURRENT_GET_BLOCKS, MAX_CONCURRENT_GET_OWNER_TRANSACTIONS,
    MAX_CONCURRENT_WAIT_RECEIPTS, MAX_EXECUTION_PROOF_REGISTRATIONS,
    MAX_PENDING_STATE_TRANSITION_WAITS, PlatformServiceImpl, ShieldedProofFailureBudget,
    SubscriptionLimits, SubscriptionService, Tip,
};
use crate::cache::LruResponseCache;
use crate::clients::TenderdashClient;
use crate::clients::drive_client::{DriveChannel, DriveClient};
use crate::clients::tenderdash_client::BlockTxResult;
use crate::config::Config;
use crate::server::{MAX_RESPONSE_BYTES, platform_server};
use crate::services::streaming_service::SubscriberManager;
use crate::sync::Workers;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::{BufMut, Bytes};
use dapi_grpc::Message;
use dapi_grpc::mock::Mockable;
use dapi_grpc::platform::v0::get_data_contracts_request::GetDataContractsRequestV0;
use dapi_grpc::platform::v0::get_data_contracts_response::get_data_contracts_response_v0::Result as ContractsResult;
use dapi_grpc::platform::v0::get_data_contracts_response::{
    DataContractEntry, DataContracts, GetDataContractsResponseV0, Version,
};
use dapi_grpc::platform::v0::platform_client::PlatformClient;
use dapi_grpc::platform::v0::{GetDataContractsRequest, GetDataContractsResponse};
use dapi_grpc::tonic::client::Grpc;
use dapi_grpc::tonic::codec::{BufferSettings, Codec, EncodeBuf, Encoder};
use dapi_grpc::tonic::codegen::http::{
    HeaderMap, HeaderValue, Response as HttpResponse, uri::PathAndQuery,
};
use dapi_grpc::tonic::transport::{Channel, Endpoint, Server};
use dapi_grpc::tonic::{Code, Request, Response, Status};
use dapi_grpc::tonic_prost::{ProstCodec, ProstDecoder};
use hyper_util::rt::TokioIo;
use rs_dapi_client::transport::{
    AppliedRequestSettings, BoxFuture, TransportClient, TransportError, TransportRequest,
    new_platform_client,
};
use rs_dapi_client::{
    AddressList, CanRetry, ConnectionPool, DapiClient, DapiClientError, DapiRequestExecutor,
    RequestSettings, Uri,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;
use tower::ServiceBuilder;
use tower_http::trace::TraceLayer;

#[derive(Clone, Copy)]
enum DriveReply {
    Valid,
    /// A valid response whose contract bytes compress almost to nothing.
    Compressible,
    /// Like `Compressible`, but larger than DAPI may send uncompressed.
    Oversized,
    Corrupt,
    Fault(Code),
}

struct Harness {
    channel: Channel,
    seen: Arc<Mutex<Vec<GetDataContractsRequest>>>,
    server: JoinHandle<()>,
    drive: JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
        self.drive.abort();
    }
}

impl PlatformServiceImpl {
    /// A service around the given Drive client, with no Tenderdash behind it.
    pub(super) fn with_test_drive(drive_client: DriveClient) -> Self {
        let config = Arc::new(Config::default());
        let tenderdash_client = Arc::new(TenderdashClient::without_test_connection());
        Self {
            drive_client,
            websocket_client: tenderdash_client.websocket_client(),
            subscriptions: Arc::new(SubscriptionService::new(
                Arc::new(BlockSource::new(tenderdash_client.clone())),
                watch::channel(Tip::default()).1,
                SubscriptionLimits::default(),
            )),
            tenderdash_client,
            config: Arc::clone(&config),
            platform_cache: LruResponseCache::with_capacity(
                "protobuf-request-test",
                config.dapi.platform_cache_bytes,
            ),
            subscriber_manager: Arc::new(SubscriberManager::new()),
            wait_receipt_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_WAIT_RECEIPTS)),
            state_transition_wait_permits: Arc::new(Semaphore::new(
                MAX_PENDING_STATE_TRANSITION_WAITS,
            )),
            execution_proof_registration_permits: Arc::new(Semaphore::new(
                MAX_EXECUTION_PROOF_REGISTRATIONS,
            )),
            get_blocks_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_GET_BLOCKS)),
            get_owner_transactions_permits: Arc::new(Semaphore::new(
                MAX_CONCURRENT_GET_OWNER_TRANSACTIONS,
            )),
            shielded_proof_failure_budget: Arc::new(ShieldedProofFailureBudget::default()),
            workers: Workers::new(),
        }
    }

    /// A service with no backend at all, for requests answered before reaching one.
    pub(super) fn without_backends() -> Self {
        let channel: DriveChannel = ServiceBuilder::new()
            .layer(TraceLayer::new_for_http())
            .service(Endpoint::from_static("http://drive.invalid").connect_lazy());
        Self::with_test_drive(DriveClient::from_test_channel(channel))
    }

    /// A service whose Tenderdash requests go to `url`, with no Drive behind it.
    pub(super) fn with_test_tenderdash(url: &str) -> Self {
        let mut service = Self::without_backends();
        service.tenderdash_client = Arc::new(TenderdashClient::with_test_base_url(url.to_owned()));
        service
    }
}

/// The validator quorum type [`AnsweringTenderdash`] reports.
pub(super) const QUORUM_TYPE: u32 = 6;

/// A Tenderdash stand-in that holds one block and answers for it as Tenderdash's RPC does:
/// the block, its results, and a commit whose header commits to both.
pub(super) struct AnsweringTenderdash {
    url: String,
    server: JoinHandle<()>,
}

impl Drop for AnsweringTenderdash {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// What [`AnsweringTenderdash`] answers each call with.
struct BlockAnswers {
    height: u64,
    block: Value,
    block_results: Value,
    commit: Value,
}

impl AnsweringTenderdash {
    /// Hold a block at `height` with these transactions, base64 encoded as in a block.
    /// The result of each transaction has its position in the block as the gas it used.
    pub(super) async fn start(height: u64, txs: Vec<String>) -> Self {
        let hashes = txs
            .iter()
            .map(|tx| {
                let transaction = STANDARD.decode(tx).expect("base64 transaction");
                Sha256::digest(transaction).to_vec()
            })
            .collect::<Vec<_>>();
        let results = (0..txs.len())
            .map(|index| BlockTxResult {
                gas_used: index as i64,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let commit = tenderdash_commit_json(height, &hashes, &results);
        let signed_header = &commit["signed_header"];
        let answers = Arc::new(BlockAnswers {
            height,
            block: json!({
                "block_id": signed_header["commit"]["block_id"],
                "block": { "header": signed_header["header"], "data": { "txs": txs } },
            }),
            block_results: json!({
                "height": height.to_string(),
                "txs_results": results
                    .iter()
                    .map(|result| json!({ "code": result.code, "gas_used": result.gas_used.to_string() }))
                    .collect::<Vec<_>>(),
            }),
            commit,
        });

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("answering Tenderdash listener");
        let address = listener.local_addr().expect("answering Tenderdash address");
        let router = Router::new()
            .route("/", post(answer_json_rpc))
            .with_state(answers);
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .await
                .expect("answering Tenderdash serves");
        });
        Self {
            url: format!("http://{address}"),
            server,
        }
    }

    /// A service whose Tenderdash requests come here.
    pub(super) fn service(&self) -> PlatformServiceImpl {
        PlatformServiceImpl::with_test_tenderdash(&self.url)
    }
}

impl BlockAnswers {
    /// Answer one JSON-RPC call. Any height but the block's own is past the tip.
    fn answer(&self, call: &Value) -> Value {
        let held = call["params"]["height"].as_u64() == Some(self.height);
        let result = match call["method"].as_str() {
            Some("validators") => Some(json!({ "quorum_type": QUORUM_TYPE })),
            Some("block") if held => Some(self.block.clone()),
            Some("block_results") if held => Some(self.block_results.clone()),
            Some("commit") if held => Some(self.commit.clone()),
            _ => None,
        };
        match result {
            Some(result) => json!({ "jsonrpc": "2.0", "id": call["id"], "result": result }),
            None => json!({
                "jsonrpc": "2.0",
                "id": call["id"],
                "error": {
                    "code": -32603,
                    "message": "Internal error",
                    "data": format!(
                        "height must be less than or equal to the head block height {}",
                        self.height
                    ),
                },
            }),
        }
    }
}

/// Answer a single call or a batch of them, as Tenderdash's JSON-RPC endpoint does.
async fn answer_json_rpc(
    State(answers): State<Arc<BlockAnswers>>,
    Json(request): Json<Value>,
) -> Json<Value> {
    Json(match request {
        Value::Array(calls) => calls.iter().map(|call| answers.answer(call)).collect(),
        call => answers.answer(&call),
    })
}

/// A Tenderdash stand-in that takes requests and leaves them unanswered.
pub(super) struct StalledTenderdash {
    url: String,
    requests: Arc<AtomicUsize>,
    server: JoinHandle<()>,
}

impl StalledTenderdash {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("stalled Tenderdash listener");
        let address = listener.local_addr().expect("stalled Tenderdash address");
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let mut connections = Vec::new();
            while let Ok((connection, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                connections.push(connection);
            }
        });
        Self {
            url: format!("http://{address}"),
            requests,
            server,
        }
    }

    /// A service whose Tenderdash requests come here.
    pub(super) fn service(&self) -> PlatformServiceImpl {
        PlatformServiceImpl::with_test_tenderdash(&self.url)
    }

    /// The requests taken so far, none of them answered.
    pub(super) fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    /// Wait until `count` requests have arrived.
    pub(super) async fn wait_for_requests(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.requests() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("requests reach the stalled Tenderdash");
    }

    /// Close every connection, failing the requests still waiting on them.
    pub(super) fn hang_up(self) {
        self.server.abort();
    }
}

/// A channel over one in-memory connection.
pub(super) fn channel(io: tokio::io::DuplexStream, uri: &'static str) -> Channel {
    let mut io = Some(io);
    Endpoint::from_static(uri)
        .timeout(Duration::from_secs(5))
        .connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
            let io = io.take();
            async move {
                io.map(TokioIo::new)
                    .ok_or_else(|| std::io::Error::other("single-use fixture channel"))
            }
        }))
}

fn frame(payload: &[u8]) -> Bytes {
    let mut bytes = vec![0];
    bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    bytes.extend_from_slice(payload);
    Bytes::from(bytes)
}

impl Harness {
    async fn new(reply: DriveReply) -> Self {
        let (drive_io, fake_io) = tokio::io::duplex(64 * 1024);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&seen);
        let drive = tokio::spawn(async move {
            let mut connection = h2::server::handshake(fake_io)
                .await
                .expect("fake Drive handshake");
            while let Some(request) = connection.accept().await {
                let (request, mut response) = request.expect("fake Drive request");
                let seen = Arc::clone(&requests);
                tokio::spawn(async move {
                    assert!(request.uri().path().ends_with("/getDataContracts"));
                    let mut body = request.into_body();
                    let mut bytes = Vec::new();
                    while let Some(data) = body.data().await {
                        let data = data.expect("forwarded request bytes");
                        body.flow_control()
                            .release_capacity(data.len())
                            .expect("request capacity");
                        bytes.extend_from_slice(&data);
                    }
                    let request = GetDataContractsRequest::decode(&bytes[5..])
                        .expect("DAPI forwards valid protobuf");
                    seen.lock().expect("recording requests").push(request);
                    let mut headers = HttpResponse::builder()
                        .status(200)
                        .header("content-type", "application/grpc");
                    if let DriveReply::Fault(code) = reply {
                        headers = headers.header("grpc-status", (code as i32).to_string());
                        response
                            .send_response(headers.body(()).expect("fault response"), true)
                            .expect("send node fault");
                        return;
                    }
                    let mut stream = response
                        .send_response(headers.body(()).expect("response"), false)
                        .expect("send headers");
                    let data_contract = match reply {
                        DriveReply::Compressible => Some(vec![0; 32 * 1024]),
                        DriveReply::Oversized => Some(vec![0; MAX_RESPONSE_BYTES + 1]),
                        _ => None,
                    };
                    let payload = match reply {
                        DriveReply::Corrupt => vec![0],
                        DriveReply::Valid | DriveReply::Compressible | DriveReply::Oversized => {
                            GetDataContractsResponse {
                                version: Some(Version::V0(GetDataContractsResponseV0 {
                                    result: Some(ContractsResult::DataContracts(DataContracts {
                                        data_contract_entries: vec![DataContractEntry {
                                            identifier: vec![1; 32],
                                            data_contract,
                                        }],
                                    })),
                                    metadata: None,
                                })),
                            }
                            .encode_to_vec()
                        }
                        DriveReply::Fault(_) => unreachable!(),
                    };
                    stream
                        .send_data(frame(&payload), false)
                        .expect("send response bytes");
                    let mut trailers = HeaderMap::new();
                    trailers.insert("grpc-status", HeaderValue::from_static("0"));
                    // A corrupt response may make the receiver cancel before its trailers.
                    let _ = stream.send_trailers(trailers);
                });
            }
        });

        let traced: DriveChannel = ServiceBuilder::new()
            .layer(TraceLayer::new_for_http())
            .service(channel(drive_io, "http://drive.in-memory"));
        let service = PlatformServiceImpl::with_test_drive(DriveClient::from_test_channel(traced));
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let incoming = tokio_stream::iter([Ok::<_, std::io::Error>(server_io)])
                .chain(tokio_stream::pending());
            Server::builder()
                .add_service(platform_server(service))
                .serve_with_incoming(incoming)
                .await
                .expect("serve actual DAPI service");
        });
        Self {
            channel: channel(client_io, "http://dapi.in-memory"),
            seen,
            server,
            drive,
        }
    }

    async fn raw_request(
        &self,
        payload: &[u8],
    ) -> Result<Response<GetDataContractsResponse>, Status> {
        let mut client = Grpc::new(self.channel.clone());
        client.ready().await.expect("ready in-memory DAPI channel");
        client
            .unary(
                Request::new(Bytes::copy_from_slice(payload)),
                PathAndQuery::from_static("/org.dash.platform.dapi.v0.Platform/getDataContracts"),
                PayloadCodec::<GetDataContractsResponse>(PhantomData),
            )
            .await
    }

    async fn valid_request(&self) -> Result<Response<GetDataContractsResponse>, Status> {
        PlatformClient::new(self.channel.clone())
            .get_data_contracts(valid_contracts_request())
            .await
    }
}

fn valid_contracts_request() -> GetDataContractsRequest {
    GetDataContractsRequest::from(GetDataContractsRequestV0 {
        ids: vec![vec![1; 32]],
        prove: false,
    })
}

struct PayloadCodec<T>(PhantomData<T>);
struct PayloadEncoder;

impl Encoder for PayloadEncoder {
    type Item = Bytes;
    type Error = Status;

    fn encode(&mut self, bytes: Bytes, buffer: &mut EncodeBuf<'_>) -> Result<(), Status> {
        buffer.put_slice(&bytes);
        Ok(())
    }
}

impl<T: Message + Default + Send + 'static> Codec for PayloadCodec<T> {
    type Encode = Bytes;
    type Decode = T;
    type Encoder = PayloadEncoder;
    type Decoder = ProstDecoder<T>;

    fn encoder(&mut self) -> PayloadEncoder {
        PayloadEncoder
    }
    fn decoder(&mut self) -> ProstDecoder<T> {
        ProstCodec::<T, T>::raw_decoder(BufferSettings::default())
    }
}

#[tokio::test]
async fn should_refuse_caller_protobuf_at_dapi_before_forwarding_to_drive() {
    let harness = Harness::new(DriveReply::Valid).await;
    let mut wrong = Vec::new();
    for payload in [&[0][..], &[0x80], &[0x0a, 0x02, 0x08], &[0x08, 0x01]] {
        let status = harness
            .raw_request(payload)
            .await
            .expect_err("malformed request");
        assert!(
            status
                .message()
                .starts_with("failed to decode Protobuf message: ")
        );
        if status.code() != Code::InvalidArgument {
            wrong.push(format!(
                "{payload:02x?}: {:?}: {}",
                status.code(),
                status.message()
            ));
        }
    }
    assert!(
        harness.seen.lock().expect("recorded requests").is_empty(),
        "malformed caller bytes never reach Drive"
    );
    let response = harness
        .valid_request()
        .await
        .expect("valid request reaches fake Drive")
        .into_inner();
    assert!(response.version.is_some());
    assert_eq!(harness.seen.lock().expect("recorded requests").len(), 1);
    assert!(
        wrong.is_empty(),
        "public DAPI caller protobuf statuses: {wrong:#?}"
    );
}

#[tokio::test]
async fn should_keep_corrupt_drive_response_internal_through_actual_dapi_forwarding() {
    let harness = Harness::new(DriveReply::Corrupt).await;
    let status = harness
        .valid_request()
        .await
        .expect_err("corrupt Drive response");
    assert_eq!(status.code(), Code::Internal);
    assert!(
        status
            .message()
            .starts_with("failed to decode Protobuf message: ")
    );
    assert!(
        status.can_retry(),
        "a corrupt node response is still a node failure"
    );
    assert_eq!(harness.seen.lock().expect("recorded requests").len(), 1);
    assert_node_failover(status).await;
}

#[tokio::test]
async fn should_preserve_actual_dapi_request_cap_and_node_faults() {
    let harness = Harness::new(DriveReply::Valid).await;
    let status = harness
        .raw_request(&vec![0; 128 * 1024 + 1])
        .await
        .expect_err("oversized frame");
    assert_eq!(status.code(), Code::OutOfRange);
    assert!(harness.seen.lock().expect("recorded requests").is_empty());
    for code in [Code::Internal, Code::DataLoss, Code::Unavailable] {
        let harness = Harness::new(DriveReply::Fault(code)).await;
        let status = harness.valid_request().await.expect_err("Drive fault");
        assert_eq!(status.code(), code);
        assert_node_failover(status).await;
    }
}

#[tokio::test]
async fn should_gzip_responses_only_for_clients_that_accept_gzip() {
    let harness = Harness::new(DriveReply::Valid).await;
    let plain = harness
        .valid_request()
        .await
        .expect("client without grpc-accept-encoding");
    assert_eq!(plain.metadata().get("grpc-encoding"), None);

    let compressed = new_platform_client(harness.channel.clone())
        .get_data_contracts(valid_contracts_request())
        .await
        .expect("rs-dapi-client accepts gzip");
    assert_eq!(
        compressed
            .metadata()
            .get("grpc-encoding")
            .expect("gzip response"),
        "gzip"
    );
    assert_eq!(compressed.into_inner(), plain.into_inner());
}

#[tokio::test]
async fn should_not_ban_nodes_for_a_gzip_response_over_the_client_limit() {
    let harness = Harness::new(DriveReply::Compressible).await;
    // The compressed frame fits the limit; the decompressed message does not.
    let status = new_platform_client(harness.channel.clone())
        .max_decoding_message_size(1024)
        .get_data_contracts(valid_contracts_request())
        .await
        .expect_err("response decompresses past the client limit");
    assert_eq!(status.code(), Code::ResourceExhausted);
    assert!(
        !status.can_retry(),
        "the limit is the client's own, every node fails alike: {status:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_drive_response_over_the_limit_even_if_it_compresses() {
    // tonic checks the response limit after compression, so the raw size has to be
    // bounded where DAPI decodes the Drive response.
    let harness = Harness::new(DriveReply::Oversized).await;
    let status = new_platform_client(harness.channel.clone())
        .max_decoding_message_size(usize::MAX)
        .get_data_contracts(valid_contracts_request())
        .await
        .expect_err("response larger than DAPI may send");
    assert!(
        status
            .message()
            .contains("decoded message length too large"),
        "refused when DAPI decodes the Drive response: {status:?}"
    );
}

#[derive(Debug)]
struct PoolNode {
    uri: Uri,
}

impl TransportClient for PoolNode {
    fn with_uri(uri: Uri, _: &ConnectionPool) -> Result<Self, TransportError> {
        Ok(Self { uri })
    }
    fn with_uri_and_settings(
        uri: Uri,
        _: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<Self, TransportError> {
        Self::with_uri(uri, pool)
    }
}

/// Replay the status delivered by the wire fixture through the existing executor policy.
#[derive(Clone, Debug)]
struct DeliveredStatus {
    status: Status,
    attempts: Arc<Mutex<Vec<Uri>>>,
}

impl Mockable for DeliveredStatus {}

impl TransportRequest for DeliveredStatus {
    type Client = PoolNode;
    type Response = GetDataContractsResponse;
    const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

    fn method_name(&self) -> &'static str {
        "get_data_contracts"
    }
    fn execute_transport<'c>(
        self,
        client: &'c mut PoolNode,
        _: &AppliedRequestSettings,
    ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
        let first = {
            let mut attempts = self.attempts.lock().expect("request attempts");
            attempts.push(client.uri.clone());
            attempts.len() == 1
        };
        Box::pin(async move {
            if first {
                Err(TransportError::Grpc(self.status))
            } else {
                Ok(GetDataContractsResponse::default())
            }
        })
    }
}

fn executor() -> DapiClient {
    let mut addresses = AddressList::with_settings(Duration::from_secs(3600));
    for port in [21001, 21002] {
        addresses.add(
            format!("http://127.0.0.1:{port}")
                .parse()
                .expect("synthetic address"),
        );
    }
    DapiClient::new(
        addresses,
        RequestSettings {
            retries: Some(1),
            ..RequestSettings::default()
        },
    )
}

async fn assert_node_failover(status: Status) {
    let request = DeliveredStatus {
        status,
        attempts: Default::default(),
    };
    let client = executor();
    let response = client
        .execute(request.clone(), RequestSettings::default())
        .await
        .expect("next node answers");
    let attempts = request.attempts.lock().expect("attempts").clone();
    assert_eq!(attempts.len(), 2);
    assert_ne!(attempts[0], attempts[1]);
    let failed = attempts[0].clone().try_into().expect("failed address");
    assert!(client.address_list().is_banned(&failed));
    assert_eq!(response.retries, 1);
    assert_eq!(response.address.uri(), &attempts[1]);
}

#[tokio::test]
async fn should_keep_nodes_available_for_served_malformed_caller_requests() {
    let harness = Harness::new(DriveReply::Valid).await;
    let status = harness
        .raw_request(&[0])
        .await
        .expect_err("malformed caller request");
    let request = DeliveredStatus {
        status,
        attempts: Default::default(),
    };
    let client = executor();
    let error = client
        .execute(request.clone(), RequestSettings::default())
        .await
        .expect_err("caller error stops");
    let DapiClientError::Transport(TransportError::Grpc(status)) = error.inner else {
        panic!("expected served gRPC refusal");
    };
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(error.retries, 0);
    assert_eq!(request.attempts.lock().expect("attempts").len(), 1);
    assert!(
        client
            .address_list()
            .ban_info()
            .iter()
            .all(|ban| !ban.banned)
    );
}
