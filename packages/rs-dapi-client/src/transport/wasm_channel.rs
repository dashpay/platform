//! Listing of gRPC requests used in DAPI.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use super::{grpc_web_base_url, AttemptDeadlineExceeded, TransportError};
use crate::{request_settings::AppliedRequestSettings, Uri};
use dapi_grpc::core::v0::core_client::CoreClient;

use dapi_grpc::platform::v0::platform_client::PlatformClient;
use dapi_grpc::tonic::{self as tonic, Status};
use futures::channel::oneshot;
use futures::future::BoxFuture;
use futures::{FutureExt, TryFutureExt};
use http::Response;
use tonic_web_wasm_client::Client;
use wasm_bindgen_futures::spawn_local;

/// Platform Client using gRPC transport.
pub type PlatformGrpcClient = PlatformClient<WasmClient>;
/// Core Client using gRPC transport.
pub type CoreGrpcClient = CoreClient<WasmClient>;

/// Create a Platform client over `channel`. Browsers negotiate HTTP compression
/// themselves, and `grpc-accept-encoding` would fail the gateway's CORS preflight.
pub fn new_platform_client(channel: WasmClient) -> PlatformGrpcClient {
    PlatformClient::new(channel)
}

/// Create a Core client over `channel`. See [new_platform_client].
pub fn new_core_client(channel: WasmClient) -> CoreGrpcClient {
    CoreClient::new(channel)
}

/// Create a channel that will be used to communicate with the DAPI.
pub fn create_channel(
    uri: Uri,
    _settings: Option<&AppliedRequestSettings>,
) -> Result<WasmClient, TransportError> {
    WasmClient::new(&uri.to_string())
}

/// Transport client used in wasm32 target (eg. Javascript family)
#[derive(Clone, Debug)]
pub struct WasmClient {
    client: Client,
}

impl WasmClient {
    /// Create a new instance of the client, connecting to provided uri.
    pub fn new(uri: &str) -> Result<Self, TransportError> {
        let client = tonic_web_wasm_client::Client::new(grpc_web_base_url(uri).to_string());
        Ok(Self { client })
    }
}

impl tonic::client::GrpcService<tonic::body::Body> for WasmClient {
    type Future = BoxFuture<'static, Result<http::Response<Self::ResponseBody>, Self::Error>>;
    type ResponseBody = tonic::body::Body;
    type Error = Status;

    fn call(&mut self, request: http::Request<tonic::body::Body>) -> Self::Future {
        let mut client = self.client.clone();

        let fut = async move {
            match client.call(request).await {
                Ok(resp) => {
                    let (parts, body) = resp.into_parts();
                    let tonic_body = tonic::body::Body::new(body);
                    Ok(Response::from_parts(parts, tonic_body))
                }
                Err(e) => Err(wasm_client_error_to_status(e)),
            }
        };

        // For WASM, we need to use into_send to make the future Send
        into_send(fut)
    }

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.client
            .poll_ready(cx)
            .map_err(wasm_client_error_to_status)
    }
}

/// Map [`tonic_web_wasm_client::Error`] to [`tonic::Status`].
///
/// A status a node sent is read from its response and does not come through here. When the
/// browser could not complete the request, or the request timed out, no node answered: the
/// status gets a source, which marks it as unanswered
/// ([CanRetry::is_unanswered](crate::CanRetry::is_unanswered)). A response that arrived and
/// cannot be read as gRPC-Web is an answer, and gets none.
///
/// TODO: Add more error handling.
fn wasm_client_error_to_status(e: tonic_web_wasm_client::Error) -> Status {
    match e {
        // The only status the client raises itself is its request timeout.
        tonic_web_wasm_client::Error::TonicStatusError(mut status) => {
            status.set_source(Arc::new(AttemptDeadlineExceeded));
            status
        }
        // The browser's fetch failed or was aborted, or the body stopped arriving.
        error @ tonic_web_wasm_client::Error::JsError(_) => {
            let mut status = Status::internal(format!("Failed to call gRPC service: {}", error));
            status.set_source(Arc::new(error));
            status
        }
        error => Status::internal(format!("Failed to call gRPC service: {}", error)),
    }
}

/// backon::Sleeper implementation for Wasm.
///
/// ## Note
///
/// It is already implemented in [::backon] crate, but it is not Send, so it cannot be used in our context.
/// We reimplement it here to make it Send.
// TODO: Consider moving it to different module.
#[derive(Default, Clone, Debug)]
pub struct WasmBackonSleeper {}
impl backon::Sleeper for WasmBackonSleeper {
    type Sleep = BoxFuture<'static, ()>;
    fn sleep(&self, dur: Duration) -> Self::Sleep {
        into_send(gloo_timers::future::sleep(dur)).boxed()
    }
}

/// Sleep for the given duration, wrapped to be Send-compatible.
///
/// This uses [into_send] to convert the non-Send gloo_timers future into a Send future.
pub fn into_send_sleep(dur: Duration) -> BoxFuture<'static, ()> {
    into_send(gloo_timers::future::sleep(dur)).boxed()
}

/// Convert a future into a boxed future that can be sent between threads.
///
/// This is a workaround using oneshot channel to synchronize.
/// It spawns a local task that sends the result of the future to the channel.
///
/// ## Panics
///
/// It panics if the receiver is dropped (e.g. `f` panics or is cancelled) before the sender sends the result.
fn into_send<'a, F: Future + 'static>(f: F) -> BoxFuture<'a, F::Output>
where
    F::Output: Send,
{
    let (tx, rx) = oneshot::channel::<F::Output>();
    spawn_local(async move {
        tx.send(f.await).ok();
    });

    rx.unwrap_or_else(|e| panic!("Failed to receive result: {:?}", e))
        .boxed()
}
