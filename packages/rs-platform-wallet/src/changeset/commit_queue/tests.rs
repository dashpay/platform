use super::*;
use crate::changeset::{
    CoreChangeSet, IdentityChangeSet, IdentityEntry, InvitationChangeSet, InvitationEntry,
    InvitationStatus, PersistenceErrorKind,
};
use crate::test_support::prelude::*;
use crate::test_support::{GatedPersister, RecordedWrite, RecordingPersister};
use crate::wallet::identity::{ManagedIdentity, PaymentEntry, PaymentStatus};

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

/// The fork itself is never tried here: the older write it has to wait for is refused again.
#[test]
fn should_keep_a_fork_that_waits_behind_an_older_write() {
    let backend = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    let commits = on(&queue, WALLET);
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    commits.commit_or_owe(at(12)).unwrap_err();
    commits
        .commit_or_owe_truncation(ChainTruncation {
            height: 10,
            ..Default::default()
        })
        .unwrap_err();
    commits.commit_or_owe(at(11)).unwrap_err();

    backend.refuse_stores(None);
    commits.settle().unwrap();

    let order: Vec<_> = backend
        .writes()
        .into_iter()
        .map(|write| match write {
            RecordedWrite::Changes(round) => (false, round.core.unwrap().synced_height.unwrap()),
            RecordedWrite::Truncation(truncation) => (true, truncation.height),
        })
        .collect();
    assert_eq!(order, [(false, 12), (true, 10), (false, 11)]);
}

/// A round with the wallet's one sent payment as confirmed, in an identity snapshot and on its own.
fn confirmed(txid: Txid) -> PlatformWalletChangeSet {
    let owner = Identifier::from([0xA1; 32]);
    let mut payment = PaymentEntry::new_sent(Identifier::from([0xB1; 32]), 1, None);
    payment.status = PaymentStatus::Confirmed;
    let payments = BTreeMap::from([(txid.to_string(), payment)]);
    let mut identity = ManagedIdentity::new(fixtures::identity(owner, BTreeMap::new()), 0);
    *identity.dashpay_payments_mut() = payments.clone();
    let mut identities = IdentityChangeSet::default();
    identities
        .identities
        .insert(owner, IdentityEntry::from_managed(&identity));
    PlatformWalletChangeSet {
        identities: Some(identities),
        dashpay_payments_overlay: Some(BTreeMap::from([(owner, payments)])),
        ..Default::default()
    }
}

/// The status each stored round of [`confirmed`] gave the payment.
fn statuses(backend: &RecordingPersister, txid: Txid) -> Vec<PaymentStatus> {
    backend
        .committed(&WALLET)
        .into_iter()
        .filter_map(|round| {
            let snapshot = round.identities?.identities;
            let snapshot = snapshot.values().next().unwrap().dashpay_payments.clone();
            let overlay = round.dashpay_payments_overlay.unwrap();
            assert_eq!(overlay.values().next(), Some(&snapshot));
            Some(snapshot[&txid.to_string()].status)
        })
        .collect()
}

/// An identity is stored whole, payments included, by writers that know nothing of the fork. One
/// that took its snapshot before the fork must not store the payment as confirmed after it, and
/// neither must one that itself makes the store take the fork.
#[test]
fn should_store_no_confirmation_a_fork_took_until_the_wallet_follows() {
    let txid = Txid::from_byte_array([7; 32]);
    let fork = ChainTruncation {
        height: 10,
        ..Default::default()
    };
    for refused_first in [false, true] {
        let backend = Arc::new(RecordingPersister::new().following_forks(vec![txid]));
        let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
        let commits = on(&queue, WALLET);
        if refused_first {
            backend.refuse_stores(Some(PersistenceErrorKind::Transient));
            commits.commit_or_owe_truncation(fork.clone()).unwrap_err();
            commits.commit_or_owe(confirmed(txid)).unwrap_err();
            backend.refuse_stores(None);
        } else {
            commits.commit_or_owe_truncation(fork.clone()).unwrap();
            commits.commit_or_owe(confirmed(txid)).unwrap();
        }
        commits.commit(confirmed(txid)).unwrap();
        commits.forget_unmined(&BTreeSet::from([txid]));
        commits.commit(confirmed(txid)).unwrap();

        assert_eq!(
            statuses(&backend, txid),
            [
                PaymentStatus::Pending,
                PaymentStatus::Pending,
                PaymentStatus::Confirmed
            ],
            "refused first: {refused_first}"
        );
    }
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

#[test]
fn should_store_nothing_before_what_a_wallet_has_to_store_first() {
    for refusal in [
        PersistenceErrorKind::Transient,
        PersistenceErrorKind::Unsettled,
        PersistenceErrorKind::Constraint,
        PersistenceErrorKind::Fatal,
    ] {
        let (backend, queue) = queue();
        let commits = queue.register_owing(WALLET, at(1));
        backend.refuse_stores(Some(refusal));

        // They were not offered, so nothing of them is stored, and what can be owed is.
        let transient = Some(PersistenceErrorKind::Transient);
        assert_eq!(commits.commit(at(2)).unwrap_err().kind(), transient);
        assert_eq!(commits.commit_or_owe(at(3)).unwrap_err().kind(), transient);
        assert_eq!(commits.try_settle(), Settlement::Owed, "{refusal:?}");
        assert!(heights(&backend, &WALLET).is_empty(), "{refusal:?}");

        backend.refuse_stores(None);
        commits.commit(at(4)).unwrap();
        assert_eq!(heights(&backend, &WALLET), [1, 3, 4], "{refusal:?}");
        assert_eq!(commits.try_settle(), Settlement::Stored, "{refusal:?}");
    }
}

/// Whoever registers the wallet next decides anew what it has to store first.
#[test]
fn should_forget_what_a_removed_wallet_had_to_store_first() {
    let (backend, queue) = queue();
    let removed = queue.register_owing(WALLET, at(1));
    queue.retire(&WALLET);

    removed.commit(at(2)).unwrap_err();
    queue.register(WALLET).commit(at(3)).unwrap();

    assert_eq!(heights(&backend, &WALLET), [3]);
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

/// The replaced blocks are on disk, not in the removed wallet: the next one to load that disk needs
/// the fork as much. The other writes the wallet owes go with it.
#[test]
fn should_still_store_the_fork_of_a_removed_wallet() {
    let backend = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    let removed = on(&queue, WALLET);
    backend.refuse_stores(Some(PersistenceErrorKind::Transient));
    removed.commit_or_owe(at(12)).unwrap_err();
    let fork = |height| ChainTruncation {
        height,
        ..Default::default()
    };
    removed.commit_or_owe_truncation(fork(10)).unwrap_err();
    removed.commit_or_owe(at(11)).unwrap_err();
    queue.retire(&WALLET);
    assert!(removed.still_owes_a_fork());

    backend.refuse_stores(None);
    assert!(!removed.still_owes_a_fork());
    removed.commit_or_owe_truncation(fork(9)).unwrap();
    removed.commit(at(13)).unwrap_err();

    let forks: Vec<_> = backend
        .writes()
        .into_iter()
        .map(|write| match write {
            RecordedWrite::Truncation(truncation) => Some(truncation.height),
            RecordedWrite::Changes(_) => None,
        })
        .collect();
    assert_eq!(forks, [Some(10), Some(9)]);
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

/// A snapshot from before the wallet followed the fork can still be owed after it did. It is stored
/// without the confirmation all the same, whether it was owed before or after the store took the
/// fork.
#[test]
fn should_owe_no_confirmation_a_fork_took() {
    const BUSY: Option<PersistenceErrorKind> = Some(PersistenceErrorKind::Transient);
    let txid = Txid::from_byte_array([7; 32]);
    let fork = ChainTruncation {
        height: 10,
        ..Default::default()
    };
    for owed_before in [false, true] {
        let backend = Arc::new(RecordingPersister::new().following_forks(vec![txid]));
        let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
        let commits = on(&queue, WALLET);
        if owed_before {
            backend.answer_next_writes([BUSY, BUSY, BUSY, None, BUSY]);
            commits.commit_or_owe_truncation(fork.clone()).unwrap_err();
        } else {
            backend.answer_next_writes([None, BUSY, BUSY]);
            commits.commit_or_owe_truncation(fork.clone()).unwrap();
        }
        commits.commit_or_owe(at(11)).unwrap_err();
        commits.commit_or_owe(confirmed(txid)).unwrap_err();
        if owed_before {
            commits.settle().unwrap_err();
        }

        commits.forget_unmined(&BTreeSet::from([txid]));
        commits.settle().unwrap();

        assert_eq!(
            statuses(&backend, txid),
            [PaymentStatus::Pending],
            "owed before the store took the fork: {owed_before}"
        );
    }
}

/// The store keeps the replaced blocks for good, so its records prove nothing any more.
#[test]
fn should_call_the_store_behind_once_it_refused_a_fork_for_good() {
    let backend = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
    let commits = on(&queue, WALLET);
    backend.fail_next_store(PersistenceErrorKind::Fatal);
    commits
        .commit_or_owe_truncation(ChainTruncation::default())
        .unwrap_err();

    commits.settle().unwrap_err();
    assert_eq!(queue.settle_all(), Settlement::Lost);
}

/// A panic says no more about the fork than a refusal for good, whether the store was offered it for
/// the first time or again.
#[test]
fn should_call_the_store_behind_once_it_panicked_on_a_fork() {
    for refused_before in [false, true] {
        let backend = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
        let queue = CommitQueue::new(Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>);
        let commits = on(&queue, WALLET);
        if refused_before {
            backend.fail_next_store(PersistenceErrorKind::Transient);
            commits
                .commit_or_owe_truncation(ChainTruncation::default())
                .unwrap_err();
        }
        backend.panic_in_next_write();
        let writing = Arc::clone(&commits);
        let write = std::thread::spawn(move || {
            if refused_before {
                writing.still_owes_a_fork();
            } else {
                let _ = writing.commit_or_owe_truncation(ChainTruncation::default());
            }
        });
        write.join().unwrap_err();

        commits.settle().unwrap_err();
        assert_eq!(queue.settle_all(), Settlement::Lost, "{refused_before}");
        commits.commit(at(1)).unwrap();
    }
}
