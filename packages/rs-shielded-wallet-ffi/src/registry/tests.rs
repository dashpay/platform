use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;

use super::{Closable, Owner, Registry};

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

async fn close(registry: &TestRegistry, alias: &str, owner: &Owner) -> Result<(), String> {
    match registry.start_close(alias, owner)? {
        Some(closing) => closing.finish().await,
        None => Ok(()),
    }
}

#[tokio::test]
async fn should_refuse_a_second_open_while_the_first_is_under_way() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    let reservation = registry.reserve("main", &app).await.expect("a free alias");
    assert!(registry.reserve("main", &app).await.is_err());
    assert!(registry.call("main", &app).is_err());
    assert!(close(&registry, "main", &app).await.is_err());
    reservation.open(session(0).0);
    assert!(registry.reserve("main", &app).await.is_err());
    assert!(registry.call("main", &app).is_ok());
    assert!(registry.reserve("other", &app).await.is_ok());
}

#[tokio::test]
async fn should_free_the_alias_of_an_open_that_failed() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    drop(registry.reserve("main", &app).await.expect("a free alias"));
    assert!(registry.reserve("main", &app).await.is_ok());
}

#[tokio::test]
async fn should_wait_for_a_call_under_way_and_refuse_new_ones_while_closing() {
    let registry = Arc::new(TestRegistry::default());
    let app = Owner::default();
    let (session, closes) = session(0);
    registry
        .reserve("main", &app)
        .await
        .expect("a free alias")
        .open(session);
    let call = registry.call("main", &app).expect("an open alias");

    let closing = tokio::spawn({
        let registry = Arc::clone(&registry);
        let app = app.clone();
        async move { close(&registry, "main", &app).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!closing.is_finished());
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    assert!(registry.call("main", &app).is_err());
    // It must not say the wallet is closed while the first close still runs.
    assert!(close(&registry, "main", &app).await.is_err());

    drop(call);
    assert_eq!(closing.await.expect("no panic"), Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(registry.reserve("main", &app).await.is_ok());
}

#[tokio::test]
async fn should_keep_the_alias_after_a_close_that_failed_and_finish_it_on_the_next() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    let (session, closes) = session(1);
    registry
        .reserve("main", &app)
        .await
        .expect("a free alias")
        .open(session);

    assert!(close(&registry, "main", &app).await.is_err());
    assert!(registry.reserve("main", &app).await.is_err());
    assert!(registry.call("main", &app).is_err());

    assert_eq!(close(&registry, "main", &app).await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 2);
    assert!(registry.reserve("main", &app).await.is_ok());
}

#[tokio::test]
async fn should_close_what_a_failed_open_left_running() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    let (session, closes) = session(0);
    registry
        .reserve("main", &app)
        .await
        .expect("a free alias")
        .close_failed(session.into());
    assert!(registry.reserve("main", &app).await.is_err());
    assert_eq!(close(&registry, "main", &app).await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(registry.reserve("main", &app).await.is_ok());
}

#[tokio::test]
async fn should_find_nothing_to_close_for_an_unknown_alias() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    assert_eq!(close(&registry, "main", &app).await, Ok(()));
}

#[tokio::test]
async fn should_open_an_alias_again_once_its_gone_owner_is_done_with_it() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    let (session, closes) = session(0);
    registry
        .reserve("main", &old)
        .await
        .expect("a free alias")
        .open(session);
    let call = registry.call("main", &old).expect("an open alias");
    let closing = registry.abandon(&old).pop().expect("an open wallet");

    let mut reopening = Box::pin(registry.reserve("main", &new));
    assert!((&mut reopening).now_or_never().is_none());
    // The new owner waits for a payment the old one left running, and then for the shutdown.
    let (closed, reopened) = tokio::join!(closing.finish(), async {
        drop(call);
        reopening.await.map(|_| closes.load(Ordering::SeqCst))
    });
    assert_eq!((closed, reopened), (Ok(()), Ok(1)));
}

#[tokio::test]
async fn should_close_a_wallet_whose_owner_went_away_while_it_was_opening() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    let (session, closes) = session(0);
    let reservation = registry.reserve("main", &old).await.expect("a free alias");
    assert!(registry.abandon(&old).is_empty());
    let mut reopening = Box::pin(registry.reserve("main", &new));
    assert!((&mut reopening).now_or_never().is_none());

    let closing = reservation.open(session).expect("a wallet nobody wants");
    assert!((&mut reopening).now_or_never().is_none());
    assert_eq!(closing.finish().await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(reopening.await.is_ok());
}

#[tokio::test]
async fn should_leave_the_wallets_of_other_owners_open() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    registry
        .reserve("main", &old)
        .await
        .expect("a free alias")
        .open(session(0).0);
    let closing = registry.start_close("main", &old).unwrap();
    assert_eq!(closing.expect("an open wallet").finish().await, Ok(()));
    registry
        .reserve("main", &new)
        .await
        .expect("a free alias")
        .open(session(0).0);

    assert!(registry.abandon(&old).is_empty());
    assert!(registry.call("main", &new).is_ok());
}

#[tokio::test]
async fn should_know_the_owner_of_a_wallet_reopened_while_it_was_closing() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    registry
        .reserve("main", &app)
        .await
        .expect("a free alias")
        .open(session(0).0);
    let closing = registry
        .start_close("main", &app)
        .unwrap()
        .expect("an open wallet");
    let (closed, _) = tokio::join!(closing.finish(), async {
        registry
            .reserve("main", &app)
            .await
            .expect("a free alias")
            .open(session(0).0)
    });
    assert_eq!(closed, Ok(()));
    assert_eq!(registry.abandon(&app).len(), 1);
}

#[tokio::test]
async fn should_open_nothing_for_an_owner_that_is_gone() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    registry
        .reserve("main", &old)
        .await
        .expect("a free alias")
        .open(session(0).0);
    let closing = registry
        .start_close("main", &old)
        .unwrap()
        .expect("an open wallet");
    let mut waiting = Box::pin(registry.reserve("main", &old));
    assert!((&mut waiting).now_or_never().is_none());

    assert!(registry.abandon(&old).is_empty());
    assert!(waiting.await.is_err());
    assert_eq!(closing.finish().await, Ok(()));
    assert!(registry.reserve("main", &old).await.is_err());
    assert!(registry.reserve("main", &new).await.is_ok());
}

#[tokio::test]
async fn should_keep_the_calls_of_another_owner_away_from_a_wallet() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    let (session, closes) = session(0);
    registry
        .reserve("main", &new)
        .await
        .expect("a free alias")
        .open(session);

    // What an old instance still had queued when the new one opened the alias.
    assert!(registry.call("main", &old).is_err());
    assert!(registry.start_close("main", &old).unwrap().is_none());

    assert!(registry.call("main", &new).is_ok());
    assert_eq!(closes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_let_a_new_owner_finish_the_close_a_gone_one_left() {
    let registry = TestRegistry::default();
    let old = Owner::default();
    let new = Owner::default();
    registry
        .reserve("main", &old)
        .await
        .expect("a free alias")
        .open(session(1).0);
    let closing = registry.abandon(&old).pop().expect("an open wallet");
    assert!(closing.finish().await.is_err());

    let closing = registry.start_close("main", &new).unwrap();
    assert_eq!(closing.expect("a wallet to close").finish().await, Ok(()));
    assert!(registry.reserve("main", &new).await.is_ok());
}

#[tokio::test]
async fn should_keep_the_alias_when_a_close_is_given_up_while_a_call_runs() {
    let registry = TestRegistry::default();
    let app = Owner::default();
    let (session, closes) = session(0);
    registry
        .reserve("main", &app)
        .await
        .expect("a free alias")
        .open(session);
    let call = registry.call("main", &app).expect("an open alias");

    assert!(close(&registry, "main", &app).now_or_never().is_none());
    // The call still uses the wallet's files.
    assert!(registry.reserve("main", &app).await.is_err());
    assert!(registry.call("main", &app).is_err());

    drop(call);
    assert_eq!(close(&registry, "main", &app).await, Ok(()));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(registry.reserve("main", &app).await.is_ok());
}

#[test]
fn should_close_a_wallet_cleanly_the_moment_it_opened() {
    // The close has to fall right behind the open, so it is tried without a pause, many times over.
    for _ in 0..5_000 {
        let registry = TestRegistry::default();
        let app = Owner::default();
        let reservation = registry
            .reserve("main", &app)
            .now_or_never()
            .expect("nothing to wait for")
            .expect("a free alias");
        let closed = std::thread::scope(|scope| {
            let closing = scope.spawn(|| loop {
                if let Ok(Some(closing)) = registry.start_close("main", &app) {
                    return closing.finish().now_or_never();
                }
            });
            reservation.open(session(0).0);
            closing.join().expect("no panic")
        });
        assert_eq!(closed, Some(Ok(())));
    }
}
