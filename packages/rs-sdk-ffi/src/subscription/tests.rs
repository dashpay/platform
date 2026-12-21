//! The subscription exports, on handles over a source of the test's own: no mock SDK serves a
//! stream, so a subscription the SDK opens cannot be held open without a network. The open
//! export is tested up to the SDK's refusals, which come before any stream is opened.

use super::*;
use crate::test_utils::test_utils::{
    create_mock_sdk_handle, create_mock_sdk_handle_on_network, destroy_mock_sdk_handle,
};
use crate::types::dash_sdk_result_free;
use crate::{dash_sdk_error_free, DashSDKErrorCode};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::platform::subscriptions::StateTransitionEvent;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Weak};
use std::thread;
use std::time::Duration;

/// How long a test waits for a call that should return promptly.
const PROMPTLY: Duration = Duration::from_secs(10);

/// What a test source gives: the events in order, then it waits forever.
struct TestSource {
    events: VecDeque<Result<SubscriptionEvent, dash_sdk::Error>>,
    resume_height: u64,
    /// Told each time a read starts waiting forever.
    waiting: mpsc::Sender<()>,
    /// Set when the source is dropped.
    dropped: Arc<AtomicBool>,
}

impl EventSource for TestSource {
    fn next_event(&mut self) -> NextEvent<'_> {
        // Nothing is taken until the future is polled, as with the SDK's subscription: a
        // future dropped unpolled has consumed nothing.
        Box::pin(async move {
            if let Some(event) = self.events.pop_front() {
                if let Ok(SubscriptionEvent::Checkpoint { block_height }) = &event {
                    self.resume_height = block_height + 1;
                }
                return event;
            }
            let _ = self.waiting.send(());
            std::future::pending().await
        })
    }

    fn resume_height(&self) -> u64 {
        self.resume_height
    }
}

impl Drop for TestSource {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct Opened {
    handle: *mut DashSDKSubscriptionHandle,
    waiting: mpsc::Receiver<()>,
    dropped: Arc<AtomicBool>,
}

/// A handle over a [`TestSource`] giving `events`, starting at `resume_height`.
fn open_test_source(
    events: Vec<Result<SubscriptionEvent, dash_sdk::Error>>,
    resume_height: u64,
) -> Opened {
    let (waiting_tx, waiting) = mpsc::channel();
    let dropped = Arc::new(AtomicBool::new(false));
    let source = TestSource {
        events: events.into(),
        resume_height,
        waiting: waiting_tx,
        dropped: Arc::clone(&dropped),
    };
    let runtime = Arc::new(BigStackRuntime::new_isolated().expect("a runtime"));
    Opened {
        handle: Subscription::new(Box::new(source), runtime).into_handle(),
        waiting,
        dropped,
    }
}

/// A handle that may cross to another thread in a test.
#[derive(Clone, Copy)]
struct SendHandle(*mut DashSDKSubscriptionHandle);
// SAFETY: the handle is an `Arc` of `Send + Sync` state; the tests destroy it only once no
// call on it remains to start.
unsafe impl Send for SendHandle {}

impl SendHandle {
    fn get(self) -> *mut DashSDKSubscriptionHandle {
        self.0
    }
}

/// The kind of the event a next call returned, after checking the result holds an event and
/// freeing it.
fn kind_of(mut result: DashSDKResult) -> DashSDKSubscriptionEventKind {
    assert!(result.error.is_null(), "{}", unsafe { message_of(&result) });
    assert_eq!(result.data_type, DashSDKResultDataType::SubscriptionEvent);
    let kind = unsafe { (*(result.data as *const DashSDKSubscriptionEvent)).kind };
    unsafe { dash_sdk_result_free(&mut result) };
    kind
}

/// The error code and message of a failed call, the result freed.
fn error_of(mut result: DashSDKResult) -> (DashSDKErrorCode, String) {
    assert!(!result.error.is_null(), "expected an error");
    assert!(result.data.is_null());
    let outcome = unsafe { ((*result.error).code, message_of(&result)) };
    unsafe { dash_sdk_result_free(&mut result) };
    outcome
}

unsafe fn message_of(result: &DashSDKResult) -> String {
    if result.error.is_null() || (*result.error).message.is_null() {
        return String::new();
    }
    CStr::from_ptr((*result.error).message)
        .to_string_lossy()
        .into_owned()
}

fn resume_height_of(handle: *const DashSDKSubscriptionHandle) -> u64 {
    let mut height = u64::MAX;
    let error = unsafe { dash_sdk_subscription_resume_height(handle, &mut height) };
    assert!(error.is_null());
    height
}

/// An SDK error a subscription can end with.
fn timeout() -> dash_sdk::Error {
    dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "the test source timed out".into())
}

/// A weak reference to the state behind `handle`, to tell when it is freed.
fn weak_of(handle: *mut DashSDKSubscriptionHandle) -> Weak<Subscription> {
    let shared = unsafe { shared(handle) }.expect("a live handle");
    Arc::downgrade(&shared)
}

/// Calls next on another thread, and gives what it returned.
fn next_on_another_thread(handle: SendHandle) -> mpsc::Receiver<DashSDKSubscriptionEventKind> {
    let (returned_tx, returned) = mpsc::channel();
    thread::spawn(move || {
        let result = unsafe { dash_sdk_subscription_next(handle.get()) };
        let _ = returned_tx.send(kind_of(result));
    });
    returned
}

#[test]
fn should_return_each_event_of_the_source_in_order() {
    let transition = SubscriptionEvent::StateTransition(Box::new(StateTransitionEvent {
        block_height: 7,
        block_time_ms: 8,
        protocol_version: 16,
        state_transition_hash: [5; 32],
        state_transition: StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(Default::default()),
        ),
        state_transition_bytes: Vec::new(),
        matched_filters: vec![0],
        matched_batch_positions: vec![],
    }));
    let opened = open_test_source(
        vec![
            Ok(transition),
            Ok(SubscriptionEvent::Checkpoint {
                block_height: (1 << 53) + 1,
            }),
            Ok(SubscriptionEvent::Interrupted),
            Ok(SubscriptionEvent::Resumed),
        ],
        5,
    );
    assert_eq!(resume_height_of(opened.handle), 5);

    let mut result = unsafe { dash_sdk_subscription_next(opened.handle) };
    assert_eq!(result.data_type, DashSDKResultDataType::SubscriptionEvent);
    unsafe {
        let event = &*(result.data as *const DashSDKSubscriptionEvent);
        assert_eq!(
            event.kind,
            DashSDKSubscriptionEventKind::SubscriptionEventKindStateTransition
        );
        assert_eq!(event.block_height, 7);
        assert_eq!(event.state_transition_hash, [5; 32]);
        assert!(!event.state_transition.is_null());
        dash_sdk_result_free(&mut result);
    }

    let result = unsafe { dash_sdk_subscription_next(opened.handle) };
    assert!(result.error.is_null());
    unsafe {
        let event = &*(result.data as *const DashSDKSubscriptionEvent);
        assert_eq!(
            event.kind,
            DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint
        );
        assert_eq!(event.block_height, (1 << 53) + 1);
        // The event can be freed on its own too.
        dash_sdk_subscription_event_free(result.data as *mut DashSDKSubscriptionEvent);
    }
    assert_eq!(resume_height_of(opened.handle), (1 << 53) + 2);

    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindInterrupted
    );
    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindResumed
    );
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
    assert!(opened.dropped.load(Ordering::SeqCst));
}

#[test]
fn should_return_cancelled_to_a_blocked_next_when_another_thread_cancels() {
    let opened = open_test_source(vec![], 42);
    let handle = SendHandle(opened.handle);
    let returned = next_on_another_thread(handle);
    opened
        .waiting
        .recv_timeout(PROMPTLY)
        .expect("the next call waits on the source");
    assert!(
        returned.try_recv().is_err(),
        "the call is blocked until cancelled"
    );

    unsafe { dash_sdk_subscription_cancel(opened.handle) };

    assert_eq!(
        returned
            .recv_timeout(PROMPTLY)
            .expect("next returns promptly"),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
    );
    assert!(
        opened.dropped.load(Ordering::SeqCst),
        "the cancelled read closes the source's streams"
    );
    // Every later call is cancelled too, and the resume height is still readable.
    for _ in 0..2 {
        assert_eq!(
            kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
            DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
        );
    }
    assert_eq!(resume_height_of(opened.handle), 42);
    // Cancelling again changes nothing.
    unsafe { dash_sdk_subscription_cancel(opened.handle) };
    // Destroying after that frees the state.
    let state = weak_of(opened.handle);
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
    assert!(state.upgrade().is_none(), "the state is freed");
}

#[test]
fn should_cancel_before_any_next() {
    let opened = open_test_source(vec![Ok(SubscriptionEvent::Resumed)], 3);
    unsafe { dash_sdk_subscription_cancel(opened.handle) };
    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
    );
    assert_eq!(resume_height_of(opened.handle), 3);
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
    assert!(opened.dropped.load(Ordering::SeqCst));
}

#[test]
fn should_close_the_streams_of_an_idle_subscription_when_it_is_cancelled() {
    let opened = open_test_source(
        vec![Ok(SubscriptionEvent::Checkpoint { block_height: 8 })],
        3,
    );
    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint
    );
    assert!(!opened.dropped.load(Ordering::SeqCst));

    // No read is in progress: the cancel itself drops the source, and its streams with it.
    unsafe { dash_sdk_subscription_cancel(opened.handle) };
    assert!(opened.dropped.load(Ordering::SeqCst));
    // The handle lives on for its resume height.
    assert_eq!(resume_height_of(opened.handle), 9);
    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
    );
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
}

#[test]
fn should_not_disturb_a_read_when_the_resume_height_is_read_at_the_same_time() {
    let events = (0..2_000)
        .map(|block_height| Ok(SubscriptionEvent::Checkpoint { block_height }))
        .collect();
    let opened = open_test_source(events, 0);
    let handle = SendHandle(opened.handle);
    let reading = Arc::new(AtomicBool::new(true));
    let poller = {
        let reading = Arc::clone(&reading);
        thread::spawn(move || {
            while reading.load(Ordering::SeqCst) {
                resume_height_of(handle.get());
            }
        })
    };
    // Reading the height never takes what a read needs: no read is refused as concurrent.
    for _ in 0..2_000 {
        assert_eq!(
            kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
            DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint
        );
    }
    reading.store(false, Ordering::SeqCst);
    poller.join().expect("the poller ends");
    assert_eq!(resume_height_of(opened.handle), 2_000);
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
}

#[test]
fn should_let_a_blocked_next_finish_safely_when_the_handle_is_destroyed() {
    let opened = open_test_source(vec![], 9);
    let returned = next_on_another_thread(SendHandle(opened.handle));
    opened
        .waiting
        .recv_timeout(PROMPTLY)
        .expect("the next call waits on the source");

    let state = weak_of(opened.handle);
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
    assert!(
        state.upgrade().is_some(),
        "the blocked call holds its own share past the destroy"
    );

    assert_eq!(
        returned
            .recv_timeout(PROMPTLY)
            .expect("next returns promptly"),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
    );
    // The call released its share before it returned: the state went with it.
    assert!(state.upgrade().is_none(), "the state is freed");
    assert!(
        opened.dropped.load(Ordering::SeqCst),
        "the source is dropped"
    );
}

#[test]
fn should_refuse_a_second_next_while_one_is_blocked() {
    let opened = open_test_source(vec![], 1);
    let returned = next_on_another_thread(SendHandle(opened.handle));
    opened
        .waiting
        .recv_timeout(PROMPTLY)
        .expect("the first call waits on the source");

    let (code, message) = error_of(unsafe { dash_sdk_subscription_next(opened.handle) });
    assert_eq!(code, DashSDKErrorCode::InvalidState, "{message}");
    // The resume height is readable while the first call reads.
    assert_eq!(resume_height_of(opened.handle), 1);

    unsafe { dash_sdk_subscription_cancel(opened.handle) };
    assert_eq!(
        returned
            .recv_timeout(PROMPTLY)
            .expect("next returns promptly"),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled
    );
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
}

#[test]
fn should_return_the_sdk_error_with_its_class_and_keep_the_resume_height() {
    let opened = open_test_source(
        vec![
            Ok(SubscriptionEvent::Checkpoint { block_height: 99 }),
            Err(timeout()),
        ],
        10,
    );
    assert_eq!(
        kind_of(unsafe { dash_sdk_subscription_next(opened.handle) }),
        DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint
    );
    let expected: DashSDKError = FFIError::SDKError(timeout()).into();
    let (code, message) = error_of(unsafe { dash_sdk_subscription_next(opened.handle) });
    assert_eq!(code, expected.code, "{message}");
    assert_eq!(code, DashSDKErrorCode::Timeout);
    unsafe { dash_sdk_error_free(Box::into_raw(Box::new(expected))) };
    assert_eq!(resume_height_of(opened.handle), 100);
    unsafe { dash_sdk_subscription_destroy(opened.handle) };
}

#[test]
fn should_destroy_the_handle_when_its_open_result_is_freed() {
    let opened = open_test_source(vec![], 0);
    let mut result = DashSDKResult::success_handle(
        opened.handle as *mut c_void,
        DashSDKResultDataType::ResultSubscriptionHandle,
    );
    unsafe { dash_sdk_result_free(&mut result) };
    assert!(result.data.is_null());
    assert!(opened.dropped.load(Ordering::SeqCst));
}

#[test]
fn should_refuse_null_pointers_on_every_export() {
    let filters = CString::new("[]").expect("no NUL");

    let (code, _) = error_of(unsafe {
        dash_sdk_subscription_open(
            std::ptr::null(),
            filters.as_ptr(),
            false,
            0,
            std::ptr::null(),
        )
    });
    assert_eq!(code, DashSDKErrorCode::InvalidParameter);

    let sdk = create_mock_sdk_handle();
    let (code, message) = error_of(unsafe {
        dash_sdk_subscription_open(sdk, std::ptr::null(), false, 0, std::ptr::null())
    });
    assert_eq!(code, DashSDKErrorCode::InvalidParameter);
    assert!(message.contains("filters_json"), "{message}");
    destroy_mock_sdk_handle(sdk);

    let (code, _) = error_of(unsafe { dash_sdk_subscription_next(std::ptr::null()) });
    assert_eq!(code, DashSDKErrorCode::InvalidParameter);

    let mut height = 5u64;
    let error = unsafe { dash_sdk_subscription_resume_height(std::ptr::null(), &mut height) };
    assert!(!error.is_null());
    assert_eq!(unsafe { (*error).code }, DashSDKErrorCode::InvalidParameter);
    assert_eq!(height, 5, "left alone on an error");
    unsafe { dash_sdk_error_free(error) };

    let opened = open_test_source(vec![], 0);
    let error = unsafe { dash_sdk_subscription_resume_height(opened.handle, std::ptr::null_mut()) };
    assert!(!error.is_null());
    assert_eq!(unsafe { (*error).code }, DashSDKErrorCode::InvalidParameter);
    unsafe { dash_sdk_error_free(error) };
    unsafe { dash_sdk_subscription_destroy(opened.handle) };

    // Cancel and destroy take null as a no-op.
    unsafe { dash_sdk_subscription_cancel(std::ptr::null()) };
    unsafe { dash_sdk_subscription_destroy(std::ptr::null_mut()) };
}

#[test]
fn should_refuse_filters_that_do_not_read_before_asking_the_sdk() {
    let sdk = create_mock_sdk_handle();
    for json in [
        &b"{}"[..],
        b"[{\"documents\": {\"dataContractId\": \"x\"}}]",
        b"\xff",
    ] {
        let filters = CString::new(json).expect("no NUL");
        let (code, message) = error_of(unsafe {
            dash_sdk_subscription_open(sdk, filters.as_ptr(), true, 1, std::ptr::null())
        });
        assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
    }
    destroy_mock_sdk_handle(sdk);
}

/// A filter list the JSON reader takes.
fn one_document_filter() -> CString {
    CString::new(format!(
        r#"[{{"documents": {{"dataContractId": "{}"}}}}]"#,
        Identifier::new([1; 32]).to_string(Encoding::Base58)
    ))
    .expect("no NUL")
}

#[test]
fn should_return_the_sdk_refusal_of_a_filter_count_with_its_class() {
    let sdk = create_mock_sdk_handle();
    let none = CString::new("[]").expect("no NUL");
    let (code, message) = error_of(unsafe {
        dash_sdk_subscription_open(sdk, none.as_ptr(), true, 1, std::ptr::null())
    });
    let expected: DashSDKError = FFIError::SDKError(dash_sdk::Error::Config(String::new())).into();
    assert_eq!(code, expected.code, "{message}");
    assert!(message.contains("1 to 16 filters"), "{message}");
    unsafe { dash_sdk_error_free(Box::into_raw(Box::new(expected))) };
    destroy_mock_sdk_handle(sdk);
}

#[test]
fn should_return_the_sdk_refusal_of_a_source_count_with_its_class() {
    let sdk = create_mock_sdk_handle();
    let filters = one_document_filter();
    let config = DashSDKSubscriptionConfig {
        has_sources: true,
        sources: 9,
        ..Default::default()
    };
    let (code, message) =
        error_of(unsafe { dash_sdk_subscription_open(sdk, filters.as_ptr(), true, 1, &config) });
    let expected: DashSDKError = FFIError::SDKError(dash_sdk::Error::Config(String::new())).into();
    assert_eq!(code, expected.code, "{message}");
    assert!(message.contains("sources"), "{message}");
    unsafe { dash_sdk_error_free(Box::into_raw(Box::new(expected))) };
    destroy_mock_sdk_handle(sdk);
}

/// A mock SDK does not enforce the protocol gate (rs-sdk keeps the switch to its own tests),
/// so the open goes as far as the first stream, which no mock serves. The request the SDK
/// built from the filters and the start height shows in its error.
#[test]
fn should_return_the_sdk_error_when_the_first_stream_does_not_open() {
    let sdk = create_mock_sdk_handle_on_network(16);
    let filters = one_document_filter();
    let (code, message) = error_of(unsafe {
        dash_sdk_subscription_open(sdk, filters.as_ptr(), true, 77, std::ptr::null())
    });
    assert_eq!(code, DashSDKErrorCode::NetworkError, "{message}");
    assert!(message.contains("SubscribeToEventsRequest"), "{message}");
    assert!(message.contains("from_block_height: Some(77)"), "{message}");
    destroy_mock_sdk_handle(sdk);
}

/// The refusal before protocol version 16 keeps the code other calls give it: a protocol
/// error when the network's version was proved, a network error when the query for it failed.
#[test]
fn should_return_a_protocol_version_refusal_with_the_code_other_calls_give_it() {
    let refusal = |cause: Option<dash_sdk::Error>| dash_sdk::Error::ProtocolVersionNotActive {
        method: "subscribe_to_events",
        required: 16,
        feature: None,
        network: 15,
        pinned: false,
        cause: cause.map(Box::new),
    };
    for (cause, code) in [
        (None, DashSDKErrorCode::ProtocolError),
        (Some(timeout()), DashSDKErrorCode::NetworkError),
    ] {
        let opened = open_test_source(vec![Err(refusal(cause))], 0);
        let (returned, message) = error_of(unsafe { dash_sdk_subscription_next(opened.handle) });
        assert_eq!(returned, code, "{message}");
        assert!(message.contains("16"), "{message}");
        unsafe { dash_sdk_subscription_destroy(opened.handle) };
    }
}
