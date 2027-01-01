//! Finishing the asset locks an earlier process left without a proof.
//!
//! A lock is stored as [`Built`](AssetLockStatus::Built) before its Core transaction is sent and
//! as [`Broadcast`](AssetLockStatus::Broadcast) until its proof is stored. A process that ends in
//! between leaves the row there, with the wallet's coins behind it. The catch-up loop
//! ([`AssetLockCatchUpManager`]) sends such a transaction again and waits for its proof, on every
//! host, without a request from the user. What the lock pays for stays the user's to resume.
//!
//! A transport that keeps announcing a transaction gets each lock once a run, and again once it
//! has stopped announcing it; until then, later attempts only wait for the proof. A send that says nothing new would hold the
//! wallet's lifecycle gate and the SPV client for a minute, each time.
//!
//! Only the locks the wallet was loaded with are caught up ([`InterruptedLocks`]). A lock built
//! in this process has its own flow, which sends it and waits for its proof; sending it from here
//! as well would turn a clean refusal of that flow's send into an unknown outcome.
//!
//! The reason a lock is still without a proof is kept for the host ([`AssetLockStuckReason`]),
//! in memory: the loop learns it again after a restart.
//!
//! [`AssetLockCatchUpManager`]: crate::manager::asset_lock_catch_up::AssetLockCatchUpManager

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dashcore::OutPoint;
use futures::StreamExt;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use super::manager::AssetLockManager;
use super::sync::recovery::{needs_a_proof, BROADCAST_TRANSPORT_READY_WAIT};
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::unsent_locks::shows_it_was_sent;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{AssetLockChangeSet, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::outbox::policy::ResumePolicy;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::WalletResult;

/// How many locks of one wallet are caught up at once. An attempt mostly waits for a proof, so
/// locks caught up one after another would wait for each other's.
const LOCKS_AT_ONCE: usize = 4;

/// How long one attempt may take. Always finite: a lock whose proof never comes would keep its
/// place, and a pass that never ends would never reach a wallet loaded meanwhile.
const ATTEMPT_LIMIT: Duration = Duration::from_secs(300);

/// How long a send is taken to be announced. dash-spv drops a transaction after a day; the hour
/// more makes sure it has, since a send it still announces would do nothing and count as new.
const ANNOUNCED_FOR: Duration = Duration::from_secs(25 * 60 * 60);

/// The send of a lock's transaction over a transport that keeps announcing it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sent {
    /// The run of the transport that took it ([`TransactionBroadcaster::sending_run`]).
    run: u64,
    at: Instant,
}

impl Sent {
    /// A send that `run` has just taken.
    pub(super) fn in_run(run: u64) -> Self {
        Self {
            run,
            at: Instant::now(),
        }
    }

    /// Whether the transport, now in `run`, still announces the transaction.
    pub(super) fn is_announced_in(&self, run: Option<u64>) -> bool {
        run == Some(self.run) && self.at.elapsed() < ANNOUNCED_FOR
    }
}

/// Why an asset lock an earlier process left unfinished still has no proof, as the last attempt
/// of the catch-up loop found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockStuckReason {
    /// The wallet has no connection to the Core network. The lock is sent once it has one.
    NotConnected,
    /// Another confirmed or InstantSend-locked transaction spends one of the lock's coins, so the
    /// lock may never confirm.
    InputContested,
    /// The transaction spends more inputs than Platform accepts, so it is not sent.
    TooManyInputs,
    /// The transaction could not be sent again, and whether an earlier send reached the network
    /// is not known.
    SendUnconfirmed,
    /// Platform would not credit what the lock pays, so the loop does not send it. Only a resume
    /// the user asks for can.
    NotCredited,
    /// The attempt failed otherwise. The loop tries again.
    Other,
    /// The lock holds less than a new identity needs at the protocol version the network runs, so
    /// the loop does not send it. The wallet keeps its coins for it until the user resumes it, with
    /// keys it covers, or gives it up ([`AssetLockManager::give_up_unsent_lock`]).
    BelowMinimum,
}

impl AssetLockStuckReason {
    /// The reason `error`, the failure of an attempt, stands for. Read through the payment-class
    /// wrapper, as a resume's other readers do.
    pub(crate) fn of_failure(error: &PlatformWalletError) -> Self {
        error.dispatched_source().class().asset_lock_stuck_reason()
    }
}

/// How one attempt to finish a lock ended.
#[derive(Debug)]
pub(crate) enum CatchUpAttempt {
    /// The lock has its proof, or is no longer one that needs it (used, or removed).
    Settled,
    /// The transaction was handed to the network, and no proof came within the attempt.
    AwaitingProof,
    /// There was no connection to send over, so nothing was sent.
    NotConnected,
    /// Platform would not credit what the lock pays, so nothing was sent.
    NotCredited,
    /// The lock holds less than its registration needs, so nothing was sent.
    BelowMinimum,
    /// Another failure.
    Failed(PlatformWalletError),
}

/// The locks of one wallet the catch-up loop has to finish, when each is tried next, and why each
/// is stuck. Kept in memory.
#[derive(Default)]
pub(super) struct InterruptedLocks(Mutex<Ledger>);

#[derive(Default)]
struct Ledger {
    /// The locks the loop still tries.
    open: BTreeMap<OutPoint, Pace>,
    /// Why the last attempt left a lock without a proof. Also for a lock the loop tries no more.
    reasons: BTreeMap<OutPoint, AssetLockStuckReason>,
}

/// When a lock is tried again.
#[derive(Default)]
struct Pace {
    /// How many attempts in a row failed.
    failures: u32,
    /// When the next attempt is due, in seconds since the Unix epoch.
    due_at: u64,
    /// The last send, over a transport that keeps announcing it.
    sent: Option<Sent>,
}

impl InterruptedLocks {
    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, locks: BTreeSet<OutPoint>) {
        let mut ledger = self.ledger();
        for out_point in locks {
            ledger.open.entry(out_point).or_default();
        }
    }

    fn open(&self) -> Vec<OutPoint> {
        self.ledger().open.keys().copied().collect()
    }

    fn due(&self, now: u64) -> Vec<OutPoint> {
        self.ledger()
            .open
            .iter()
            .filter(|(_, pace)| now >= pace.due_at)
            .map(|(out_point, _)| *out_point)
            .collect()
    }

    fn sent(&self, out_point: &OutPoint) -> Option<Sent> {
        self.ledger().open.get(out_point)?.sent
    }

    fn reason(&self, out_point: &OutPoint) -> Option<AssetLockStuckReason> {
        self.ledger().reasons.get(out_point).copied()
    }

    /// Forget the locks that need the loop no more.
    fn settled(&self, locks: &[OutPoint]) {
        let mut ledger = self.ledger();
        for out_point in locks {
            ledger.open.remove(out_point);
            ledger.reasons.remove(out_point);
        }
    }

    /// The connection is there. An attempt can wait for its proof for minutes, and the lock must
    /// not be shown as waiting for a connection until it ends.
    fn connected(&self) {
        self.ledger()
            .reasons
            .retain(|_, reason| *reason != AssetLockStuckReason::NotConnected);
    }

    /// Note how an attempt that ended at `now` left the lock, whose last send was `sent`.
    fn attempted(
        &self,
        out_point: OutPoint,
        attempt: &CatchUpAttempt,
        sent: Option<Sent>,
        policy: &ResumePolicy,
        now: u64,
    ) {
        let reason = match attempt {
            CatchUpAttempt::Settled => return self.settled(&[out_point]),
            CatchUpAttempt::AwaitingProof => None,
            CatchUpAttempt::NotConnected => Some(AssetLockStuckReason::NotConnected),
            CatchUpAttempt::NotCredited => Some(AssetLockStuckReason::NotCredited),
            CatchUpAttempt::BelowMinimum => Some(AssetLockStuckReason::BelowMinimum),
            CatchUpAttempt::Failed(error) => Some(AssetLockStuckReason::of_failure(error)),
        };
        let mut ledger = self.ledger();
        match reason {
            Some(reason) => ledger.reasons.insert(out_point, reason),
            None => ledger.reasons.remove(&out_point),
        };
        if matches!(
            attempt,
            CatchUpAttempt::NotCredited | CatchUpAttempt::BelowMinimum
        ) {
            ledger.open.remove(&out_point);
        }
        let Some(pace) = ledger.open.get_mut(&out_point) else {
            return;
        };
        pace.sent = sent;
        if matches!(attempt, CatchUpAttempt::Failed(_)) {
            pace.due_at = now.saturating_add(policy.check_delay(pace.failures));
            pace.failures = pace.failures.saturating_add(1);
        } else {
            // Nothing is wrong with the lock: the next pass tries it.
            pace.due_at = 0;
            pace.failures = 0;
        }
    }
}

/// The locks among `locks`, as a wallet is loaded with them, that an earlier process left without
/// a proof.
pub(crate) fn interrupted_locks(
    locks: &BTreeMap<OutPoint, TrackedAssetLock>,
) -> BTreeSet<OutPoint> {
    locks
        .values()
        .filter(|lock| needs_a_proof(lock))
        .map(|lock| lock.out_point)
        .collect()
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Hand the catch-up loop the locks this wallet was loaded with that need it
    /// ([`interrupted_locks`]).
    pub(crate) fn catch_up_on(&self, locks: BTreeSet<OutPoint>) {
        self.operations.interrupted_locks.add(locks);
    }

    /// Why the tracked lock at `out_point` still has no proof, as the last attempt of the
    /// catch-up loop found it. `None` for a lock the loop has not found stuck: one built in this
    /// process, one not tried yet or sent and waiting for its proof, and one that is settled.
    pub async fn asset_lock_stuck_reason(
        &self,
        out_point: &OutPoint,
    ) -> Option<AssetLockStuckReason> {
        let reason = self.operations.interrupted_locks.reason(out_point)?;
        let info = self.core.read_info().await.ok()?;
        let lock = info.tracked_asset_locks.get(out_point)?;
        // Another flow may have taken the lock further since the attempt.
        let still_holds = match reason {
            AssetLockStuckReason::BelowMinimum => self.is_left_unsent(&info, lock),
            _ => needs_a_proof(lock),
        };
        still_holds.then_some(reason)
    }

    /// Whether the loop left `lock` unsent because it is too small, and nothing has taken it
    /// further since: no resume of the user has it, and nothing shows that it was sent.
    fn is_left_unsent(&self, info: &PlatformWalletInfo, lock: &TrackedAssetLock) -> bool {
        let out_point = &lock.out_point;
        let (wallet, locks) = (&info.core_wallet, &info.tracked_asset_locks);
        lock.status == AssetLockStatus::Built
            && needs_a_proof(lock)
            && self.operations.interrupted_locks.reason(out_point)
                == Some(AssetLockStuckReason::BelowMinimum)
            && !self.resume_cleanup_excluded(out_point)
            && !shows_it_was_sent(wallet, locks, &out_point.txid)
    }

    /// Give up the registration lock at `out_point`, which the wallet does not send because it is
    /// too small ([`AssetLockStuckReason::BelowMinimum`]): it is not tracked any more, and holds
    /// its coins no longer. One that is locked for another reason as well stays locked.
    ///
    /// Only on the user's decision, after a confirmation that names the lock. Nothing proves that
    /// it was never sent. If it was, the network refuses a payment made with the same coins, and
    /// the wallet tracks the lock again once it sees its transaction.
    ///
    /// # Errors
    ///
    /// The wallet still tracks the lock, if it did, and keeps its coins:
    /// - [`PlatformWalletError::AssetLockNotTracked`] for a lock this wallet does not track.
    /// - [`PlatformWalletError::InvalidParameter`] for one the wallet does not leave unsent: it is
    ///   large enough or not decided on yet, it was sent, or a resume has it.
    /// - [`PlatformWalletError::PersisterStore`] when the store does not take the removal. After an
    ///   [unsettled](crate::changeset::PersistenceErrorKind::Unsettled) one a restart may find the
    ///   lock gone all the same. Giving it up again settles it.
    pub async fn give_up_unsent_lock(&self, out_point: &OutPoint) -> WalletResult<()> {
        let mut info = self.core.ledger().write().await?;
        let lock = info
            .tracked_asset_locks
            .get(out_point)
            .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
        if !self.is_left_unsent(&info, lock) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "asset lock {out_point} is not one the wallet leaves unsent as too small, so it \
                 may still pay, or has paid"
            )));
        }
        let removal = AssetLockChangeSet {
            removed: BTreeSet::from([*out_point]),
            ..Default::default()
        };
        // First: a row that came back at the next load could be sent beside the payment that has
        // the coins then.
        self.persister
            .store(PlatformWalletChangeSet {
                asset_locks: Some(removal),
                ..Default::default()
            })
            .map_err(PlatformWalletError::from_store_failure)?;
        info.untrack_lock(out_point);
        self.operations.interrupted_locks.settled(&[*out_point]);
        tracing::info!(%out_point, "the user gave up an asset lock that was not sent");
        Ok(())
    }

    /// The locks the catch-up loop still tries.
    #[cfg(test)]
    pub(crate) fn open_interrupted_locks(&self) -> Vec<OutPoint> {
        self.operations.interrupted_locks.open()
    }

    /// Set the reason [`Self::asset_lock_stuck_reason`] reads, for tests of its readers.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_asset_lock_stuck_reason_for_test(
        &self,
        out_point: OutPoint,
        reason: AssetLockStuckReason,
    ) {
        let mut ledger = self.operations.interrupted_locks.ledger();
        ledger.reasons.insert(out_point, reason);
    }

    /// One pass over the interrupted locks of this wallet: an attempt for each that is due, up to
    /// [`LOCKS_AT_ONCE`] at once.
    ///
    /// `clock` gives the time in seconds since the Unix epoch. It is asked again when an attempt
    /// ends, so that the wait for the next one starts there and not where the pass began.
    ///
    /// May be dropped at any point. No await separates a change of a lock's live row from the
    /// attempt to store it, and a lock whose send was cut off stays as it was, to be sent again.
    pub(crate) async fn catch_up_interrupted_locks(
        &self,
        policy: &ResumePolicy,
        clock: impl Fn() -> u64,
    ) {
        let locks = &self.operations.interrupted_locks;
        self.forget_settled_locks().await;
        // Asked once for the pass: without a connection, every lock would wait for one.
        let connection = OnceCell::new();
        let connected = || async {
            *connection
                .get_or_init(|| async {
                    let ready = self
                        .core
                        .broadcaster
                        .wait_until_ready(BROADCAST_TRANSPORT_READY_WAIT)
                        .await;
                    if ready {
                        locks.connected();
                    }
                    ready
                })
                .await
        };
        let (connected, clock) = (&connected, &clock);
        futures::stream::iter(locks.due(clock()))
            .for_each_concurrent(LOCKS_AT_ONCE, |out_point| async move {
                let mut sent = locks.sent(&out_point);
                let attempt = self
                    .catch_up_asset_lock(&out_point, ATTEMPT_LIMIT, &mut sent, connected)
                    .await;
                match &attempt {
                    CatchUpAttempt::Settled => tracing::info!(
                        %out_point,
                        "catch-up: the interrupted asset lock is settled"
                    ),
                    CatchUpAttempt::NotConnected => tracing::debug!(
                        %out_point,
                        "catch-up: no connection to send the interrupted asset lock over"
                    ),
                    unsettled => tracing::warn!(
                        %out_point,
                        attempt = ?unsettled,
                        "catch-up: the interrupted asset lock still has no proof"
                    ),
                }
                locks.attempted(out_point, &attempt, sent, policy, clock());
            })
            .await;
    }

    async fn forget_settled_locks(&self) {
        let locks = &self.operations.interrupted_locks;
        let mut settled = Vec::new();
        for out_point in locks.open() {
            if !self.lock_needs_a_proof(&out_point).await {
                settled.push(out_point);
            }
        }
        locks.settled(&settled);
    }
}

#[cfg(test)]
mod tests;
