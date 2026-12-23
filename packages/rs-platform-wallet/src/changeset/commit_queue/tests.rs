use super::*;
use crate::changeset::{CoreChangeSet, PersistenceErrorKind};
use crate::test_support::{GatedPersister, RecordingPersister};

const WALLET: WalletId = [1; 32];
const OTHER: WalletId = [2; 32];

fn at(height: u32) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            synced_height: Some(height),
            ..CoreChangeSet::default()
        }),
        ..PlatformWalletChangeSet::default()
    }
}

fn queue() -> (Arc<RecordingPersister>, CommitQueue) {
    let backend = Arc::new(RecordingPersister::new());
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    (backend, queue)
}

fn heights(backend: &RecordingPersister, wallet_id: &WalletId) -> Vec<u32> {
    backend
        .committed(wallet_id)
        .into_iter()
        .filter_map(|changeset| changeset.core?.synced_height)
        .collect()
}

#[test]
fn should_never_write_a_commit_it_answered_with_an_error() {
    for kind in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let (backend, queue) = queue();
        backend.fail_next_store(kind);

        let refused = queue.commit(WALLET, at(1)).unwrap_err();
        assert_eq!(refused.kind(), Some(kind));
        queue.commit(WALLET, at(2)).unwrap();
        queue.settle(WALLET).unwrap();

        assert_eq!(heights(&backend, &WALLET), [2], "{kind:?}");
    }
}

#[test]
fn should_write_what_it_owes_before_anything_later() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    for height in 1..=3 {
        let refused = queue.commit_or_owe(WALLET, at(height)).unwrap_err();
        assert!(refused.is_transient());
    }
    assert!(heights(&backend, &WALLET).is_empty());

    backend.refuse_stores(None);
    queue.commit(WALLET, at(4)).unwrap();

    assert_eq!(heights(&backend, &WALLET), [1, 2, 3, 4]);
    queue.settle(WALLET).unwrap();
    assert_eq!(heights(&backend, &WALLET), [1, 2, 3, 4], "nothing is owed");
}

#[test]
fn should_not_let_a_later_write_overtake_what_it_still_owes() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    queue.commit_or_owe(WALLET, at(1)).unwrap_err();

    let mut ran = false;
    let blocked = queue.in_order(WALLET, |_| {
        ran = true;
        Ok(())
    });
    assert!(blocked.unwrap_err().is_transient());
    assert!(!ran, "a write ran over an older one that is still owed");
    assert!(queue.commit(WALLET, at(2)).unwrap_err().is_transient());

    backend.refuse_stores(None);
    queue.settle(WALLET).unwrap();
    assert_eq!(heights(&backend, &WALLET), [1], "the commit was not kept");
}

#[test]
fn should_keep_the_order_when_a_retry_fails_part_way() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    for height in 1..=2 {
        queue.commit_or_owe(WALLET, at(height)).unwrap_err();
    }
    backend.refuse_stores(None);
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue.commit_or_owe(WALLET, at(3)).unwrap_err();
    assert!(heights(&backend, &WALLET).is_empty());

    queue.settle(WALLET).unwrap();

    assert_eq!(heights(&backend, &WALLET), [1, 2, 3]);
}

#[test]
fn should_not_owe_a_change_refused_for_good() {
    for kind in [
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let (backend, queue) = queue();
        backend.fail_next_store(kind);
        queue.commit_or_owe(WALLET, at(1)).unwrap_err();
        queue.commit_or_owe(WALLET, at(2)).unwrap();
        assert_eq!(heights(&backend, &WALLET), [2], "{kind:?}");
    }
}

#[test]
fn should_drop_an_owed_change_that_is_refused_for_good_later() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue.commit_or_owe(WALLET, at(1)).unwrap_err();
    backend.fail_next_store(PersistenceErrorKind::Constraint);

    queue.commit(WALLET, at(2)).unwrap();

    assert_eq!(heights(&backend, &WALLET), [2]);
}

#[test]
fn should_hold_up_only_the_wallet_that_is_owed() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue.commit_or_owe(WALLET, at(1)).unwrap_err();

    queue.commit(OTHER, at(9)).unwrap();
    assert_eq!(heights(&backend, &OTHER), [9]);
    assert!(heights(&backend, &WALLET).is_empty());

    queue.settle_all();
    assert_eq!(heights(&backend, &WALLET), [1]);
}

#[test]
fn should_write_nothing_of_a_wallet_after_it_retired_it() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue.commit_or_owe(WALLET, at(1)).unwrap_err();
    queue.retire(WALLET);
    assert_eq!(heights(&backend, &WALLET), [1], "tried once more");

    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    queue.commit_or_owe(WALLET, at(2)).unwrap_err();
    queue.retire(WALLET);
    backend.refuse_stores(None);
    queue.settle_all();
    queue.commit(WALLET, at(3)).unwrap();

    assert_eq!(
        heights(&backend, &WALLET),
        [1, 3],
        "a removed wallet's row came back"
    );
}

#[test]
fn should_not_wait_for_a_store_that_does_not_return_when_it_settles_every_wallet() {
    let backend = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = backend.gate();
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>
    ));
    gate.close();
    let stuck = {
        let queue = Arc::clone(&queue);
        std::thread::spawn(move || queue.commit(WALLET, at(1)))
    };
    gate.wait_for_held(1);

    assert!(!queue.settle_all());

    assert!(heights(backend.inner(), &WALLET).is_empty());
    gate.open();
    stuck.join().unwrap().unwrap();
    assert!(queue.settle_all());
}

#[test]
fn should_owe_only_the_part_that_stays_true() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue
        .commit_or_owe_part(WALLET, at(7), |_| at(1))
        .unwrap_err();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    queue
        .commit_or_owe_part(WALLET, at(8), |_| PlatformWalletChangeSet::default())
        .unwrap_err();

    queue.settle(WALLET).unwrap();

    assert_eq!(heights(&backend, &WALLET), [1]);
    assert_eq!(backend.committed(&WALLET).len(), 1);
}
