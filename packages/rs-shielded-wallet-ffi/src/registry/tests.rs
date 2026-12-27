use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;

use super::{Closable, Registry};

/// A session whose shutdown fails `failures` times before it succeeds.
struct Session {
    failures: usize,
    closes: Arc<AtomicUsize>,
}

struct Rest(Session);

impl From<Session> for Rest {
    fn from(session: Session) -> Self {
        Self(session)
    }
}

impl Closable for Rest {
    async fn close(&self) -> Result<(), String> {
        let attempt = self.0.closes.fetch_add(1, Ordering::SeqCst);
        if attempt < self.0.failures {
            return Err("a worker is still running".into());
        }
        Ok(())
    }
}

fn session(failures: usize) -> (Session, Arc<AtomicUsize>) {
    let closes = Arc::new(AtomicUsize::new(0));
    let session = Session {
        failures,
        closes: Arc::clone(&closes),
    };
    (session, closes)
}

type TestRegistry = Registry<Session, Rest>;

async fn close(registry: &TestRegistry, alias: &str) -> Result<(), String> {
    match registry.start_close(alias)? {
        Some(closing) => closing.finish().await,
        None => Ok(()),
    }
}

#[tokio::test]
async fn should_refuse_a_second_open_while_the_first_is_under_way() {
    let registry = TestRegistry::default();
    let reservation = registry.reserve("main").await.expect("a free alias");
    assert!(registry.reserve("main").await.is_err());
    assert!(registry.call("main").is_err());
    assert!(close(&registry, "main").await.is_err());
    reservation.open(session(0).0);
    assert!(registry.reserve("main").await.is_err());
    assert!(registry.call("main").is_ok());
    assert!(registry.reserve("other").await.is_ok());
}

#[tokio::test]
async fn should_free_the_alias_of_an_open_that_failed() {
    let registry = TestRegistry::default();
    drop(registry.reserve("main").await.expect("a free alias"));
    assert!(registry.reserve("main").await.is_ok());
}

#[tokio::test]
async fn should_wait_for_a_call_under_way_and_refuse_new_ones_while_closing() {
    let registry = Arc::new(TestRegistry::default());
    let (session, closes) = session(0);
    registry
        .reserve("main")
        .await
        .expect("a free alias")
        .open(session);
    let call = registry.call("main").expect("an open alias");

    let closing = tokio::spawn({
        let registry = Arc::clone(&registry);
        async move { close(&registry, "main").await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!closing.is_finished());
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    assert!(registry.call("main").is_err());
    // It must not say the wallet is closed while the first close still runs.
    assert!(close(&registry, "main").await.is_err());

    drop(call);
    assert_eq!(closing.await.expect("no panic"), Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(registry.reserve("main").await.is_ok());
}

#[tokio::test]
async fn should_keep_the_alias_after_a_close_that_failed_and_finish_it_on_the_next() {
    let registry = TestRegistry::default();
    let (session, closes) = session(1);
    registry
        .reserve("main")
        .await
        .expect("a free alias")
        .open(session);

    assert!(close(&registry, "main").await.is_err());
    assert!(registry.reserve("main").await.is_err());
    assert!(registry.call("main").is_err());

    assert_eq!(close(&registry, "main").await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 2);
    assert!(registry.reserve("main").await.is_ok());
}

#[tokio::test]
async fn should_close_what_a_failed_open_left_running() {
    let registry = TestRegistry::default();
    let (session, closes) = session(0);
    registry
        .reserve("main")
        .await
        .expect("a free alias")
        .close_failed(session.into());
    assert!(registry.reserve("main").await.is_err());
    assert_eq!(close(&registry, "main").await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(registry.reserve("main").await.is_ok());
}

#[tokio::test]
async fn should_find_nothing_to_close_for_an_unknown_alias() {
    let registry = TestRegistry::default();
    assert_eq!(close(&registry, "main").await, Ok(()));
}

#[tokio::test]
async fn should_open_an_alias_again_once_the_close_under_way_is_done() {
    let registry = TestRegistry::default();
    let (session, closes) = session(0);
    registry
        .reserve("main")
        .await
        .expect("a free alias")
        .open(session);
    let call = registry.call("main").expect("an open alias");
    let closing = registry.give_up("main").expect("an open wallet");

    let mut reopening = Box::pin(registry.reserve("main"));
    assert!((&mut reopening).now_or_never().is_none());
    // The new owner waits for a payment the old one left running, and then for the shutdown.
    let (closed, reopened) = tokio::join!(closing.finish(), async {
        drop(call);
        reopening.await.map(|_| closes.load(Ordering::SeqCst))
    });
    assert_eq!((closed, reopened), (Ok(()), Ok(1)));
}

#[tokio::test]
async fn should_close_a_wallet_given_up_while_it_was_opening() {
    let registry = TestRegistry::default();
    let (session, closes) = session(0);
    let reservation = registry.reserve("main").await.expect("a free alias");
    assert!(registry.give_up("main").is_none());
    let mut reopening = Box::pin(registry.reserve("main"));
    assert!((&mut reopening).now_or_never().is_none());

    let closing = reservation.open(session).expect("a wallet nobody wants");
    assert!((&mut reopening).now_or_never().is_none());
    assert_eq!(closing.finish().await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(reopening.await.is_ok());
}

#[tokio::test]
async fn should_have_nothing_to_give_up_for_an_alias_that_is_not_open() {
    let registry = TestRegistry::default();
    assert!(registry.give_up("main").is_none());
    assert!(registry.reserve("main").await.is_ok());
}
