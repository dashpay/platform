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
use futures::future::{select, BoxFuture, Either};
use futures::{pin_mut, FutureExt, TryFutureExt};
use http::Response;
use tonic_web_wasm_client::Client;
use wasm_bindgen_futures::spawn_local;

/// Platform Client using gRPC transport.
pub type PlatformGrpcClient = PlatformClient<WasmClient>;
/// Core Client using gRPC transport.
pub type CoreGrpcClient = CoreClient<WasmClient>;

/// Create a Platform client over `channel`. The gateway's CORS preflight
/// rejects the `grpc-accept-encoding` header.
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
        into_send_sleep(dur)
    }
}

/// The longest delay `setTimeout` accepts, in milliseconds.
///
/// The HTML standard keeps a timeout's delay in a signed 32-bit integer, so a browser fires a
/// longer one immediately rather than late. [gloo_timers] casts to that type without checking,
/// and its [sleep](gloo_timers::future::sleep) first panics when the duration exceeds a `u32`.
const MAX_SET_TIMEOUT_MS: u128 = i32::MAX as u128;

/// Sleep for the given duration, wrapped to be Send-compatible.
///
/// This uses [into_send_cancel_on_drop] to convert the non-Send gloo_timers future into a Send
/// future that stops when the caller stops waiting for it.
///
/// The duration is capped at [MAX_SET_TIMEOUT_MS]. Durations come from callers as a count of
/// milliseconds that a JavaScript caller chooses, so one past what `setTimeout` takes is reachable
/// from the SDK's public API: `waitTimeoutMs: Number.MAX_SAFE_INTEGER` for "wait indefinitely" is
/// the obvious way to arrive at one. Uncapped, such a duration panics inside the wasm module
/// instead of sleeping, and that panic also leaves the client it was called on unusable.
///
/// A duration past the cap therefore elapses after about 24.8 days rather than when it asked to,
/// and the timeout error built from it still names the duration the caller gave. Every caller that reaches a duration this long is asking for a wait with no real
/// limit, so the difference is not one it can observe; a caller that needs a longer exact limit
/// needs successive bounded timers instead.
pub fn into_send_sleep(dur: Duration) -> BoxFuture<'static, ()> {
    let dur = if dur.as_millis() > MAX_SET_TIMEOUT_MS {
        Duration::from_millis(MAX_SET_TIMEOUT_MS as u64)
    } else {
        dur
    };

    into_send_cancel_on_drop(gloo_timers::future::sleep(dur)).boxed()
}

/// Convert a future into a boxed future that can be sent between threads.
///
/// This is a workaround using oneshot channel to synchronize.
/// It spawns a local task that sends the result of the future to the channel.
///
/// `f` runs to completion even when the returned future is dropped, which is what a request in
/// flight wants. A future that holds a resource until it is dropped wants
/// [into_send_cancel_on_drop] instead.
///
/// ## Panics
///
/// It panics if the sender is dropped (e.g. `f` panics) before it sends the result.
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

/// As [into_send], but dropping the returned future drops `f` instead of leaving it to finish.
///
/// The spawned task owns `f`, so [into_send] keeps it running after its caller has stopped
/// waiting for it. A [gloo_timers] sleep clears its `setTimeout` only when it is dropped, so one
/// left to finish stays armed for the rest of its duration. A wait that completes before its own
/// time limit leaves exactly that behind, and the armed timer holds Node's event loop open until
/// it fires -- a process that should have exited waits out the whole `waitTimeoutMs`.
fn into_send_cancel_on_drop<'a, F: Future + 'static>(f: F) -> BoxFuture<'a, F::Output>
where
    F::Output: Send,
{
    let (mut tx, rx) = oneshot::channel::<F::Output>();
    spawn_local(async move {
        pin_mut!(f);
        // `cancellation` resolves once the caller drops the receiver, and returning here drops `f`.
        if let Either::Left((output, _)) = select(f, tx.cancellation()).await {
            tx.send(output).ok();
        }
    });

    rx.unwrap_or_else(|e| panic!("Failed to receive result: {:?}", e))
        .boxed()
}
