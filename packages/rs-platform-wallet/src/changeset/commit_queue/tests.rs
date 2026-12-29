use super::*;
use crate::changeset::{
    CoreChangeSet, InvitationChangeSet, InvitationEntry, InvitationStatus, PersistenceErrorKind,
};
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

/// The commits `queue` has for `wallet_id`, registered now if it was not.
fn on(queue: &CommitQueue, wallet_id: WalletId) -> Arc<WalletCommits> {
    queue
        .registered(&wallet_id)
        .unwrap_or_else(|| queue.register(wallet_id))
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

        let refused = on(&queue, WALLET).commit(at(1)).unwrap_err();
        assert_eq!(refused.kind(), Some(kind));
        on(&queue, WALLET).commit(at(2)).unwrap();
        on(&queue, WALLET).settle().unwrap();

        assert_eq!(heights(&backend, &WALLET), [2], "{kind:?}");
    }
}

#[test]
fn should_write_what_it_owes_before_anything_later() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    for height in 1..=3 {
        let refused = on(&queue, WALLET).commit_or_owe(at(height)).unwrap_err();
        assert!(refused.is_transient());
    }
    assert!(heights(&backend, &WALLET).is_empty());

    backend.refuse_stores(None);
    on(&queue, WALLET).commit(at(4)).unwrap();

    assert_eq!(heights(&backend, &WALLET), [1, 2, 3, 4]);
    on(&queue, WALLET).settle().unwrap();
    assert_eq!(heights(&backend, &WALLET), [1, 2, 3, 4], "nothing is owed");
}

/// An invitation recorded and then removed is gone however late the store takes either change.
#[test]
fn should_leave_no_invitation_when_its_removal_is_owed_behind_its_record() {
    let out_point = OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0);
    let record = InvitationChangeSet::record(InvitationEntry {
        out_point,
        funding_index: 0,
        amount_duffs: 1_000_000,
        expiry_unix: 1,
        created_at_secs: 1,
        has_inviter: false,
        status: InvitationStatus::Created,
    });
    let removal = InvitationChangeSet::remove(out_point);
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    for change in [&record, &removal] {
        on(&queue, WALLET)
            .commit_or_owe(PlatformWalletChangeSet {
                invitations: Some(change.clone()),
                ..Default::default()
            })
            .unwrap_err();
    }

    backend.refuse_stores(None);
    on(&queue, WALLET).settle().unwrap();

    let written: Vec<_> = backend
        .committed(&WALLET)
        .into_iter()
        .filter_map(|changeset| changeset.invitations)
        .collect();
    assert_eq!(written, [record, removal], "the removal is the last write");
}

/// Nobody knows whether an unsettled change is on disk, so it is written again
/// like one that is not: when it is first stored, and when it was owed already.
#[test]
fn should_keep_owing_a_change_whose_commit_was_not_settled() {
    let (backend, queue) = queue();
    let commits = on(&queue, WALLET);
    for (height, kind) in [
        (1, PersistenceErrorKind::Unsettled),
        (2, PersistenceErrorKind::Transient),
        (3, PersistenceErrorKind::Unsettled),
    ] {
        backend.fail_next_store(kind);
        let refused = commits.commit_or_owe(at(height)).unwrap_err();
        assert_eq!(refused.kind(), Some(kind));
        assert!(heights(&backend, &WALLET).is_empty());
    }
    backend.refuse_stores(Some(PersistenceErrorKind::Unsettled));
    assert_eq!(queue.settle_all(), Settlement::Owed);

    backend.refuse_stores(None);
    assert_eq!(queue.settle_all(), Settlement::Stored);
    assert_eq!(heights(&backend, &WALLET), [1, 2, 3]);
}

#[test]
fn should_not_let_a_later_write_overtake_what_it_still_owes() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    on(&queue, WALLET).commit_or_owe(at(1)).unwrap_err();

    let mut ran = false;
    let blocked = on(&queue, WALLET).in_order(|_| {
        ran = true;
        Ok(())
    });
    assert!(blocked.unwrap_err().is_transient());
    assert!(!ran, "a write ran over an older one that is still owed");
    assert!(on(&queue, WALLET).commit(at(2)).unwrap_err().is_transient());

    backend.refuse_stores(None);
    on(&queue, WALLET).settle().unwrap();
    assert_eq!(heights(&backend, &WALLET), [1], "the commit was not kept");
}

#[test]
fn should_keep_the_order_when_a_retry_fails_part_way() {
    let (backend, queue) = queue();
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    for height in 1..=2 {
        on(&queue, WALLET).commit_or_owe(at(height)).unwrap_err();
    }
    backend.refuse_stores(None);
    backend.fail_next_store(PersistenceErrorKind::Transient);
    on(&queue, WALLET).commit_or_owe(at(3)).unwrap_err();
    assert!(heights(&backend, &WALLET).is_empty());

    on(&queue, WALLET).settle().unwrap();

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
        on(&queue, WALLET).commit_or_owe(at(1)).unwrap_err();
        on(&queue, WALLET).commit_or_owe(at(2)).unwrap();
        assert_eq!(heights(&backend, &WALLET), [2], "{kind:?}");
    }
}

#[test]
fn should_drop_an_owed_change_that_is_refused_for_good_later() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    on(&queue, WALLET).commit_or_owe(at(1)).unwrap_err();
    backend.fail_next_store(PersistenceErrorKind::Constraint);

    on(&queue, WALLET).commit(at(2)).unwrap();

    assert_eq!(heights(&backend, &WALLET), [2]);
}

/// The caller of the lost change was told that it is stored later, so whoever asks whether
/// everything is stored must hear that it is not.
#[test]
fn should_not_call_a_wallet_settled_that_lost_an_owed_change() {
    for kind in [
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let (backend, queue) = queue();
        let commits = on(&queue, WALLET);
        backend.fail_next_store(PersistenceErrorKind::Transient);
        commits.commit_or_owe(at(1)).unwrap_err();
        backend.fail_next_store(kind);

        let lost = commits.settle().unwrap_err();
        assert_eq!(lost.kind(), Some(PersistenceErrorKind::Fatal));

        commits.commit(at(2)).unwrap();
        commits.settle().unwrap_err();
        assert_eq!(queue.settle_all(), Settlement::Lost);
        assert_eq!(heights(&backend, &WALLET), [2], "{kind:?}");

        queue.retire(&WALLET);
        on(&queue, WALLET).settle().unwrap();
        assert_eq!(queue.settle_all(), Settlement::Stored);
    }
}

#[test]
fn should_hold_up_only_the_wallet_that_is_owed() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    on(&queue, WALLET).commit_or_owe(at(1)).unwrap_err();

    on(&queue, OTHER).commit(at(9)).unwrap();
    assert_eq!(heights(&backend, &OTHER), [9]);
    assert!(heights(&backend, &WALLET).is_empty());

    queue.settle_all();
    assert_eq!(heights(&backend, &WALLET), [1]);
}

#[test]
fn should_store_nothing_of_a_removed_wallet() {
    let (backend, queue) = queue();
    let removed = on(&queue, WALLET);
    backend.fail_next_store(PersistenceErrorKind::Transient);
    removed.commit_or_owe(at(1)).unwrap_err();

    queue.retire(&WALLET);

    for refused in [
        removed.commit(at(2)),
        removed.commit_or_owe(at(2)),
        removed.settle(),
    ] {
        assert!(!refused.unwrap_err().is_transient());
    }
    on(&queue, WALLET).commit(at(3)).unwrap();
    assert_eq!(queue.settle_all(), Settlement::Stored);
    assert_eq!(
        heights(&backend, &WALLET),
        [3],
        "only the next registration's"
    );
}

/// The removal runs under the wallet manager's lock, so a store that does not return must not hold
/// it up, and a write that was waiting behind that store must not land on the next registration.
#[test]
fn should_remove_a_wallet_without_waiting_for_its_store() {
    let backend = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = backend.gate();
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    let commit = |height| {
        let commits = on(&queue, WALLET);
        std::thread::spawn(move || commits.commit(at(height)))
    };
    gate.close();
    let running = commit(1);
    gate.wait_for_held(1);
    let waiting = commit(2);

    queue.retire(&WALLET);

    gate.open();
    running.join().unwrap().unwrap();
    assert!(!waiting.join().unwrap().unwrap_err().is_transient());
    assert_eq!(heights(backend.inner(), &WALLET), [1]);
}

#[test]
fn should_say_what_a_settlement_left() {
    let (backend, queue) = queue();
    assert_eq!(queue.settle_all(), Settlement::Stored);
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    on(&queue, WALLET).commit_or_owe(at(1)).unwrap_err();
    assert_eq!(queue.settle_all(), Settlement::Owed);
    backend.refuse_stores(None);
    assert_eq!(queue.settle_all(), Settlement::Stored);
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
        std::thread::spawn(move || on(&queue, WALLET).commit(at(1)))
    };
    gate.wait_for_held(1);

    assert_eq!(queue.settle_all(), Settlement::Running);

    assert!(heights(backend.inner(), &WALLET).is_empty());
    gate.open();
    stuck.join().unwrap().unwrap();
    assert_eq!(queue.settle_all(), Settlement::Stored);
}

#[test]
fn should_owe_only_the_part_that_stays_true() {
    let (backend, queue) = queue();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    on(&queue, WALLET)
        .commit_or_owe_part(at(7), |_| at(1))
        .unwrap_err();
    backend.fail_next_store(PersistenceErrorKind::Transient);
    on(&queue, WALLET)
        .commit_or_owe_part(at(8), |_| PlatformWalletChangeSet::default())
        .unwrap_err();

    on(&queue, WALLET).settle().unwrap();

    assert_eq!(heights(&backend, &WALLET), [1]);
    assert_eq!(backend.committed(&WALLET).len(), 1);
}

/// A store that outlives its registration is still a store of that id: the next registration's
/// rows must land on top of it, and a shutdown must not call it finished.
#[test]
fn should_keep_a_removed_wallets_running_store_in_order_and_in_sight() {
    let backend = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = backend.gate();
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    let store = |height| {
        let commits = queue.register(WALLET);
        std::thread::spawn(move || commits.commit(at(height)))
    };
    gate.close();
    let removed = store(1);
    gate.wait_for_held(1);
    queue.retire(&WALLET);
    assert_eq!(queue.settle_all(), Settlement::Running);

    let next = store(2);
    assert_eq!(queue.settle_all(), Settlement::Running);

    gate.open();
    removed.join().unwrap().unwrap();
    next.join().unwrap().unwrap();
    assert_eq!(heights(backend.inner(), &WALLET), [1, 2]);
    assert_eq!(queue.settle_all(), Settlement::Stored);
}
