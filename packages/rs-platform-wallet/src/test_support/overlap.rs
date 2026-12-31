//! Calls that overlap: a place where a test holds one of them, and the check that another waits.

use std::fmt::Debug;
use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::task::Poll;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::consume_budget;
use tokio::time::timeout;

/// Long enough for a call to run to its end over the mock, were nothing to hold it.
const HELD: Duration = Duration::from_millis(300);

/// A place in a call where the test holds it.
#[derive(Default)]
pub(crate) struct Pause {
    reached: Notify,
    released: Notify,
}

impl Pause {
    /// What the call runs there.
    pub(crate) async fn hold(&self) {
        self.reached.notify_one();
        self.released.notified().await;
    }

    /// Run `call` until it is held here.
    pub(crate) async fn reached_by<T: Debug>(&self, call: Pin<&mut impl Future<Output = T>>) {
        tokio::select! {
            biased;
            ended = call => panic!("ended before it was held: {ended:?}"),
            () = self.reached.notified() => {}
        }
    }

    pub(crate) fn release(&self) {
        self.released.notify_one();
    }
}

/// `call` goes no further while the test holds the one before it.
pub(crate) async fn assert_waits<T: Debug>(call: Pin<&mut impl Future<Output = T>>) {
    if let Ok(ended) = timeout(HELD, call).await {
        panic!("did not wait for the call before it: {ended:?}");
    }
}

/// Run `call` until the first thing it awaits, whatever that is: a lock that is free too, which it
/// then holds until it goes on or is dropped.
///
/// Tokio makes a task that used up its budget wait at the next of its locks. The budget is used
/// up here, and the call polled once.
pub(crate) async fn begin<T: Debug>(mut call: Pin<&mut (impl Future<Output = T> + ?Sized)>) {
    poll_fn(|context| {
        while pin!(consume_budget()).poll(context).is_ready() {}
        match call.as_mut().poll(context) {
            Poll::Pending => Poll::Ready(()),
            Poll::Ready(ended) => panic!("ended without waiting for anything: {ended:?}"),
        }
    })
    .await
}
