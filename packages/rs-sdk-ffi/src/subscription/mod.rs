//! Event subscriptions (`subscribeToEvents`, protocol version 16) as a pull-based handle.
//! Thin bindings over `Sdk::subscribe_to_events` and `StateTransitionSubscription` of
//! rs-sdk, which decide everything: the filter rules, the sources, reconnects, proofs, what a
//! checkpoint means and when the subscription is interrupted (see the rs-sdk module
//! `dash_sdk::platform::subscriptions`). These functions read C arguments, call it, and copy
//! its events out.
//!
//! # Use
//!
//! 1. [`dash_sdk_subscription_open`] opens a subscription and returns its handle.
//! 2. [`dash_sdk_subscription_next`] blocks until the next event and returns it, a
//!    [`DashSDKSubscriptionEvent`]. Call it again for each event, from one thread at a time.
//! 3. To stop, call [`dash_sdk_subscription_cancel`] from any thread: a blocked
//!    [`dash_sdk_subscription_next`] returns `SubscriptionEventKindCancelled` promptly, and so
//!    does every later call. The subscription's streams are closed then, whether a read was
//!    in progress or not.
//! 4. Save [`dash_sdk_subscription_resume_height`] (after the cancelled call returned, or after
//!    an error) and open the next subscription from it after a restart.
//! 5. Free the handle with [`dash_sdk_subscription_destroy`].
//!
//! An error from [`dash_sdk_subscription_next`] ends the subscription: open a new one from the
//! resume height.
//!
//! # Threads
//!
//! The handle is shared state behind an `Arc`. Every function but
//! [`dash_sdk_subscription_destroy`] may be called from any thread at any time. Two
//! [`dash_sdk_subscription_next`] calls at once on one handle are refused, the second with
//! `InvalidState`, never interleaved. The subscription keeps its own share of the SDK and its
//! runtime, so it works on after the SDK handle is destroyed.
//!
//! [`dash_sdk_subscription_destroy`] is the caller's to order: call it only once no other
//! call on the handle is running or can start. To stop a blocked
//! [`dash_sdk_subscription_next`], cancel, wait for it to return, then destroy. A call takes
//! its share of the state as it starts, so a call that had already taken it when the destroy
//! ran (a read blocked in Rust, for one) finishes safely and frees the state itself; a call
//! that was only being entered at that moment is not protected, and a caller cannot tell the
//! two apart from outside.

mod event;
mod request;

pub use event::*;
pub use request::DashSDKSubscriptionConfig;

use std::future::Future;
use std::os::raw::{c_char, c_void};
use std::panic::{self, AssertUnwindSafe, UnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

use dash_sdk::platform::subscriptions::{StateTransitionSubscription, SubscriptionEvent};
use tokio::sync::watch;

use crate::decision_proposal::{required_str, sdk_wrapper};
use crate::runtime::BigStackRuntime;
use crate::types::{DashSDKResultDataType, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};
use request::filters_from_json;

/// Opaque handle to an event subscription, from [`dash_sdk_subscription_open`].
pub struct DashSDKSubscriptionHandle {
    _private: [u8; 0],
}

/// The future of one event of a source.
type NextEvent<'a> =
    Pin<Box<dyn Future<Output = Result<SubscriptionEvent, dash_sdk::Error>> + Send + 'a>>;

/// What a subscription handle reads: the SDK's subscription. Tests put a source of their own
/// behind a handle, since no mock SDK serves a stream.
trait EventSource: Send {
    /// The next event. Dropping the future before it completes loses nothing.
    fn next_event(&mut self) -> NextEvent<'_>;

    /// The height to resume from.
    fn resume_height(&self) -> u64;
}

impl EventSource for StateTransitionSubscription {
    fn next_event(&mut self) -> NextEvent<'_> {
        Box::pin(self.next())
    }

    fn resume_height(&self) -> u64 {
        StateTransitionSubscription::resume_height(self)
    }
}

/// What a [`DashSDKSubscriptionHandle`] points to: an `Arc` of it, made by `Arc::into_raw`.
/// A call holds its own share for as long as it runs, so a destroy while it runs does not
/// free the state under it.
struct Subscription {
    /// The source, read by one [`dash_sdk_subscription_next`] at a time. `None` once a read was
    /// cancelled, which closes its streams.
    source: Mutex<Option<Box<dyn EventSource>>>,
    /// Set once by a cancel or a destroy; a read waiting on the source watches it.
    cancelled: watch::Sender<bool>,
    /// The source's resume height when a read last finished, for a read of it while another
    /// call reads the source. It only rises.
    resume_height: AtomicU64,
    /// The runtime the SDK's calls run on, shared with the SDK handle.
    runtime: Arc<BigStackRuntime>,
}

/// How a read waiting on the source ended.
enum Outcome {
    Event(Result<SubscriptionEvent, dash_sdk::Error>),
    Cancelled,
}

impl Subscription {
    fn new(source: Box<dyn EventSource>, runtime: Arc<BigStackRuntime>) -> Self {
        Self {
            resume_height: AtomicU64::new(source.resume_height()),
            source: Mutex::new(Some(source)),
            cancelled: watch::Sender::new(false),
            runtime,
        }
    }

    fn into_handle(self) -> *mut DashSDKSubscriptionHandle {
        Arc::into_raw(Arc::new(self)) as *mut DashSDKSubscriptionHandle
    }

    fn cancel(&self) {
        self.cancelled.send_replace(true);
        self.release_idle_source();
    }

    /// Drops the source, and with it its streams, when no read holds it. A read that holds it
    /// drops it itself when it ends cancelled, and any later read does it here.
    fn release_idle_source(&self) {
        let Ok(mut source) = self.source.try_lock() else {
            return;
        };
        if let Some(idle) = source.take() {
            self.resume_height
                .fetch_max(idle.resume_height(), Ordering::AcqRel);
            // The streams and timers of the source belong to the runtime: drop them inside it.
            let _entered = self.runtime.enter();
            drop(idle);
        }
    }

    /// The next event, or the cancelled outcome. Waits on the source on the runtime's
    /// big-stack thread, as the crate's other blocking calls do, until the source gives an
    /// event or the subscription is cancelled.
    fn next(&self) -> Result<DashSDKSubscriptionEvent, FFIError> {
        if *self.cancelled.borrow() {
            // A cancel that found a read holding the source left it to that read; if the read
            // ended with an event all the same, the source is still here.
            self.release_idle_source();
            return Ok(DashSDKSubscriptionEvent::cancelled());
        }
        let mut source = match self.source.try_lock() {
            Ok(source) => source,
            // A cancel holds the source for the moment it takes to drop it.
            Err(TryLockError::WouldBlock) if *self.cancelled.borrow() => {
                return Ok(DashSDKSubscriptionEvent::cancelled())
            }
            Err(TryLockError::WouldBlock) => {
                return Err(FFIError::InvalidState(
                    "another dash_sdk_subscription_next call is reading this subscription"
                        .to_string(),
                ))
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(FFIError::InternalError(
                    "a panic interrupted an earlier read of this subscription".to_string(),
                ))
            }
        };
        let Some(reading) = source.as_mut() else {
            return Ok(DashSDKSubscriptionEvent::cancelled());
        };
        let mut cancelled = self.cancelled.subscribe();
        let resume_height = &self.resume_height;
        let outcome = self.runtime.try_block_on(async move {
            let outcome = tokio::select! {
                biased;
                _ = cancelled.wait_for(|cancelled| *cancelled) => Outcome::Cancelled,
                event = reading.next_event() => Outcome::Event(event),
            };
            resume_height.fetch_max(reading.resume_height(), Ordering::AcqRel);
            outcome
        })?;
        match outcome {
            Outcome::Event(event) => DashSDKSubscriptionEvent::from_event(event?),
            Outcome::Cancelled => {
                // Nothing reads the source again: close its streams now rather than at destroy.
                let _entered = self.runtime.enter();
                source.take();
                Ok(DashSDKSubscriptionEvent::cancelled())
            }
        }
    }

    /// The source's resume height when a read last finished, at first the one it opened
    /// with. A source's height moves only in a read, so between reads this is its height. It
    /// is kept apart from the source so that reading it never holds what a read needs.
    fn resume_height(&self) -> u64 {
        self.resume_height.load(Ordering::Acquire)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // The streams and timers of the source belong to the runtime: drop them inside it.
        let _entered = self.runtime.enter();
        let source = match self.source.get_mut() {
            Ok(source) => source.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(source);
    }
}

/// A share of the subscription `handle` points to, for the length of a call.
///
/// # Safety
/// `handle` must be null or a live handle from [`dash_sdk_subscription_open`].
unsafe fn shared(handle: *const DashSDKSubscriptionHandle) -> Result<Arc<Subscription>, FFIError> {
    if handle.is_null() {
        return Err(FFIError::InvalidParameter(
            "subscription handle is null".to_string(),
        ));
    }
    let subscription = handle as *const Subscription;
    Arc::increment_strong_count(subscription);
    Ok(Arc::from_raw(subscription))
}

/// `call`'s result, or an `InternalError` naming `function` when it panicked, so that no
/// panic unwinds into the host. (Builds with `panic = "abort"` abort before this runs.)
fn guarded<T>(
    function: &str,
    call: impl FnOnce() -> T + UnwindSafe,
    panicked: impl FnOnce(DashSDKError) -> T,
) -> T {
    panic::catch_unwind(call).unwrap_or_else(|payload| {
        let reason = payload
            .downcast_ref::<&str>()
            .map(|reason| reason.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        panicked(DashSDKError::new(
            DashSDKErrorCode::InternalError,
            format!("panic in {function}: {reason}"),
        ))
    })
}

/// [`guarded`] for a call that returns a `DashSDKResult`.
fn guarded_result(
    function: &str,
    call: impl FnOnce() -> Result<DashSDKResult, FFIError>,
) -> DashSDKResult {
    guarded(
        function,
        AssertUnwindSafe(|| call().unwrap_or_else(|error| DashSDKResult::error(error.into()))),
        DashSDKResult::error,
    )
}

/// Open a subscription to committed state transitions matching any of the filters
/// (`Sdk::subscribe_to_events`). Blocks while the SDK checks the network and opens the first
/// stream; a refused request fails here.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `filters_json` - NUL-terminated JSON array of filters (the SDK takes 1 to 16), each an
///   object with exactly one key, `"documents"` or `"addresses"`:
///
///   ```json
///   [{"documents": {
///       "dataContractId": "<base58 id>",
///       "documentTypeName": "note",
///       "batchOwnerId": "<base58 id>",
///       "actions": [
///         {"action": "create",
///          "newDocumentWhere": [{"field": "label", "operator": "==", "value": "a"}]},
///         {"action": "delete",
///          "originalDocumentWhere": [{"field": "$id", "operator": "==", "value": "<base58 id>"}]},
///         {"action": "transfer", "ownerIds": ["<base58 id>"]},
///         {"action": "updatePrice", "price": {"operator": "<=", "value": 100000}}]}},
///    {"addresses": {"addresses": ["tdash1..."], "role": "recipient"}}]
///   ```
///
///   - `dataContractId` is required; `documentTypeName`, `batchOwnerId` and `actions` are
///     optional (no actions: every document transition on the contract, erases included).
///   - `action` is one of `create`, `replace`, `delete`, `transfer`, `updatePrice`,
///     `purchase`. `newDocumentWhere`, `originalDocumentWhere`, `ownerIds` and `price` are
///     optional.
///   - Where clauses are the `[{field, operator, value}]` array the document queries take
///     (`dash_sdk_document_count`'s `where_json`), read by the same reader: the same
///     operators and the same JSON values. A `price` clause is one such clause without its
///     `field`. A JSON integer is read exactly, up to `u64::MAX`.
///   - Identifiers (`dataContractId`, `batchOwnerId`, `ownerIds`) are base58 strings.
///     Platform addresses are bech32m strings (DIP-18), read as
///     `dash_sdk_decode_platform_address` reads them: `dash` or `tdash`, with no network
///     check.
///   - `role` is `any` (the default when absent), `sender` or `recipient`.
///   - An unknown key, filter kind, action or role is refused. Which counts, sizes and
///     combinations are allowed is the SDK's to decide; it refuses the request with its own
///     error.
/// * `has_from_block_height`, `from_block_height` - Scan from this height (inclusive) when
///   `has_from_block_height` is true, typically a saved resume height. Otherwise a live start:
///   from the block after the newest one a proved read shows.
/// * `config` - Null for the SDK's defaults, or the settings to change
///   ([`DashSDKSubscriptionConfig`]).
///
/// # Returns
/// A `DashSDKResult` with `data_type = ResultSubscriptionHandle` and `data` the
/// `DashSDKSubscriptionHandle *`. Free the handle with [`dash_sdk_subscription_destroy`];
/// `dash_sdk_result_free` on this result destroys it too. Errors:
/// - `InvalidParameter` for a null handle or filters, filters that are not UTF-8 or do not
///   read as described above, and filters the SDK refuses because no node takes them;
/// - the SDK's error otherwise, with the code and consensus fields other calls give it,
///   among them `Error::ProtocolVersionNotActive` before the network is proven at protocol
///   version 16, and its configuration error for settings it does not take.
///
/// # Safety
/// - `sdk_handle` must be null or a valid SDK handle.
/// - `filters_json` must be null or a NUL-terminated string, and `config` null or a valid
///   `DashSDKSubscriptionConfig`, for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_open(
    sdk_handle: *const SDKHandle,
    filters_json: *const c_char,
    has_from_block_height: bool,
    from_block_height: u64,
    config: *const DashSDKSubscriptionConfig,
) -> DashSDKResult {
    guarded_result("dash_sdk_subscription_open", || {
        let wrapper = sdk_wrapper(sdk_handle)?;
        let filters = filters_from_json(required_str(filters_json, "filters_json")?)?;
        let config = if config.is_null() {
            None
        } else {
            Some((*config).to_sdk()?)
        };
        let from_block_height = has_from_block_height.then_some(from_block_height);
        let subscription = wrapper
            .runtime
            .try_block_on(
                wrapper
                    .sdk
                    .subscribe_to_events(filters, from_block_height, config),
            )??;
        let handle =
            Subscription::new(Box::new(subscription), Arc::clone(&wrapper.runtime)).into_handle();
        Ok(DashSDKResult::success_handle(
            handle as *mut c_void,
            DashSDKResultDataType::ResultSubscriptionHandle,
        ))
    })
}

/// Wait for the next event of a subscription (`StateTransitionSubscription::next`) and
/// return it. Blocks the calling thread; the wait runs on the SDK's big-stack thread, as the
/// crate's other blocking calls do.
///
/// # Returns
/// A `DashSDKResult` with `data_type = SubscriptionEvent` and `data` a
/// `DashSDKSubscriptionEvent *`; free it with `dash_sdk_subscription_event_free` or the
/// result with `dash_sdk_result_free`. Its `kind` is:
/// - `SubscriptionEventKindStateTransition`, `SubscriptionEventKindCheckpoint`,
///   `SubscriptionEventKindInterrupted` or `SubscriptionEventKindResumed`: an event of the SDK;
/// - `SubscriptionEventKindCancelled`: the subscription was cancelled, before or during this
///   call. Not an error, and every later call returns it too.
///
/// Errors:
/// - `InvalidParameter` for a null handle;
/// - `InvalidState` when another `dash_sdk_subscription_next` call is reading this
///   subscription;
/// - the SDK's error, with the code other calls give it: the subscription cannot continue
///   (the SDK's errors are terminal). Save the resume height and open a new one.
///
/// # Safety
/// - `subscription` must be null or a handle from [`dash_sdk_subscription_open`] on which
///   [`dash_sdk_subscription_destroy`] has not been called before this call starts.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_next(
    subscription: *const DashSDKSubscriptionHandle,
) -> DashSDKResult {
    guarded_result("dash_sdk_subscription_next", || {
        let event = shared(subscription)?.next()?;
        Ok(DashSDKResult::success_subscription_event(event))
    })
}

/// Cancel a subscription. Returns at once, from any thread: a `dash_sdk_subscription_next`
/// blocked on this subscription returns `SubscriptionEventKindCancelled` promptly and closes
/// its streams, and every later `dash_sdk_subscription_next` returns it too. With no read in
/// progress the streams are closed here. Idempotent; a null handle is a no-op. The handle
/// stays valid: read the resume height, then destroy it.
///
/// # Safety
/// - `subscription` must be null or a handle from [`dash_sdk_subscription_open`] on which
///   [`dash_sdk_subscription_destroy`] has not been called before this call starts.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_cancel(
    subscription: *const DashSDKSubscriptionHandle,
) {
    guarded(
        "dash_sdk_subscription_cancel",
        AssertUnwindSafe(|| {
            if let Ok(subscription) = shared(subscription) {
                subscription.cancel();
            }
        }),
        |_| (),
    )
}

/// The height to open the next subscription from
/// (`StateTransitionSubscription::resume_height`): the highest checkpoint + 1, at first the
/// height the subscription started at. It never goes down. Readable at any time, after a
/// cancel and after an error included, which is when an app saves it. While another thread
/// is blocked in `dash_sdk_subscription_next`, this gives the value as of when the last
/// `dash_sdk_subscription_next` returned, which is never above the current one; read it after
/// the blocked call returned for the latest.
///
/// # Returns
/// Null on success, with the height written to `out_height`. Otherwise an error
/// (`InvalidParameter` for a null pointer) to free with `dash_sdk_error_free`; `out_height`
/// is then left alone.
///
/// # Safety
/// - `subscription` must be null or a handle from [`dash_sdk_subscription_open`] on which
///   [`dash_sdk_subscription_destroy`] has not been called before this call starts.
/// - `out_height` must be null or point to a writable `uint64_t`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_resume_height(
    subscription: *const DashSDKSubscriptionHandle,
    out_height: *mut u64,
) -> *mut DashSDKError {
    let read: Result<(), DashSDKError> = guarded(
        "dash_sdk_subscription_resume_height",
        AssertUnwindSafe(|| {
            if out_height.is_null() {
                return Err(FFIError::InvalidParameter("out_height is null".to_string()).into());
            }
            *out_height = shared(subscription)
                .map_err(DashSDKError::from)?
                .resume_height();
            Ok(())
        }),
        Err,
    );
    match read {
        Ok(()) => std::ptr::null_mut(),
        Err(error) => Box::into_raw(Box::new(error)),
    }
}

/// Destroy a subscription handle: cancel it and release the caller's share. Call it once no
/// other call on the handle is running or can start: cancel first, and wait for a blocked
/// `dash_sdk_subscription_next` to return. A read that had already taken its share of the
/// state when this ran still returns `SubscriptionEventKindCancelled` and frees the state
/// itself, but a call that was only being entered is not protected (see the module's
/// "Threads"). A null handle is a no-op.
///
/// # Safety
/// - `subscription` must be null or a handle from [`dash_sdk_subscription_open`], destroyed
///   once.
/// - No other call on it may be starting when this one runs, and none may start after it.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_destroy(
    subscription: *mut DashSDKSubscriptionHandle,
) {
    guarded(
        "dash_sdk_subscription_destroy",
        AssertUnwindSafe(|| {
            if subscription.is_null() {
                return;
            }
            let subscription = Arc::from_raw(subscription as *const Subscription);
            subscription.cancel();
        }),
        |_| (),
    )
}

#[cfg(test)]
mod tests;
