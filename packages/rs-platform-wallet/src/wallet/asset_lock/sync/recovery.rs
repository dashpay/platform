//! Crash recovery and resume for asset locks.
//!
//! Contains methods for recovering asset locks from persisted state,
//! resolving status from wallet info, resuming interrupted locks,
//! and re-deriving private keys.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::PlatformWalletInfo;

use super::super::input_cap_violation;
use super::super::manager::AssetLockManager;
use super::super::orchestration::UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::proof::FinalityReadPolicy;
use super::tracking::ResumeDispatchClaim;

// ---------------------------------------------------------------------------
// Blocking accessor (for synchronous / evo-tool contexts)
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Blocking version of [`recover_asset_lock`](Self::recover_asset_lock).
    ///
    /// Uses `tokio::sync::RwLock::blocking_write` / `blocking_read` — must NOT
    /// be called from within a tokio async context.
    ///
    /// When `proof` is `None`, the method looks up the transaction's actual
    /// on-chain context from `ManagedWalletInfo` to determine the correct
    /// status (and constructs a `ChainAssetLockProof` if the TX is in a
    /// chain-locked block).
    #[allow(clippy::too_many_arguments)]
    pub fn recover_asset_lock_blocking(
        &self,
        tx: dashcore::Transaction,
        amount: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        out_point: OutPoint,
        proof: Option<dpp::prelude::AssetLockProof>,
    ) {
        // Phase 1 (lock held): claim the tracked-asset-lock slot and
        // pull the in-memory record out so the lookup work is
        // bounded to a single hashmap fetch.
        let in_memory_record = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            // Only fetch the in-memory record when we actually need
            // it (no proof was provided). Otherwise the proof we
            // already have determines the status without a lookup.
            if proof.is_none() {
                super::proof::funding_tx_record(
                    &info.core_wallet.accounts,
                    account_index,
                    &out_point.txid,
                )
            } else {
                None
            }
            // wm dropped here — release before persister I/O.
        };

        // Phase 2 (no lock held): resolve status. The persister
        // fallback's I/O (synchronous lookup, possibly an FFI
        // callback into a SwiftData query) is not serialized
        // behind the wallet-manager write lock.
        let (status, proof) = match proof {
            Some(ref p) => {
                let status = match p {
                    dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        // Phase 3 (lock held): commit the tracked-asset-lock entry.
        // We re-check `tracked_asset_locks.contains_key` because
        // another caller could have raced in during phase 2 — first
        // writer wins.
        let cs = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            let lock = TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: tx,
                account_index,
                funding_type,
                identity_index,
                amount,
                status,
                proof,
            };
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(out_point, (&lock).into());
            info.tracked_asset_locks.insert(out_point, lock);
            cs
            // wm dropped here — must release before queue_asset_lock_changeset
            // since the persister flush may need the wallet-manager lock
            // for other sub-changesets.
        };
        self.queue_asset_lock_changeset(cs);
    }

    /// Determine asset lock status from a pre-snapshotted in-memory
    /// record, falling back to the persister if the snapshot was
    /// `None`. The caller is responsible for dropping the
    /// wallet-manager lock between the snapshot and this call so the
    /// persister fallback's I/O isn't serialized behind it.
    ///
    /// If the TX is in a chain-locked block, returns `ChainLocked` with a
    /// constructed `ChainAssetLockProof`. If the TX has an InstantSend
    /// context, returns `InstantSendLocked` (without a proof, since we lack
    /// the IS-lock data). Otherwise defaults to `Broadcast`.
    ///
    /// Persister errors are logged at `error` and treated the same as
    /// "not found" — we'd rather classify as `Broadcast` (and let
    /// `resume_asset_lock` re-derive the proof via SPV) than abort
    /// recovery entirely. The `error` log surfaces the failure to
    /// operators since this is a one-shot path: a silently-degraded
    /// `Broadcast` classification for a genuinely chain-locked tx
    /// makes `resume_asset_lock` take the wasteful `wait_for_proof`
    /// path instead of constructing a `ChainAssetLockProof`
    /// directly, with no other signal that anything went wrong.
    fn resolve_status_with_in_memory(
        &self,
        in_memory: Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        account_index: u32,
        out_point: &OutPoint,
    ) -> (AssetLockStatus, Option<dpp::prelude::AssetLockProof>) {
        use super::proof::record_or_persister;

        let record = match record_or_persister(in_memory, &self.persister, &out_point.txid) {
            Ok(opt) => opt,
            Err(e) => {
                tracing::error!(
                    txid = %out_point.txid,
                    account_index,
                    error = %e,
                    "Persister fallback failed during asset-lock status \
                     recovery; classifying as Broadcast (resume will \
                     re-derive the proof via SPV)"
                );
                None
            }
        };

        match record {
            Some(record) => match &record.context {
                TransactionContext::InChainLockedBlock(_) => {
                    if let Some(height) = record.height() {
                        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
                        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height: height,
                            out_point: *out_point,
                        });
                        (AssetLockStatus::ChainLocked, Some(proof))
                    } else {
                        (AssetLockStatus::ChainLocked, None)
                    }
                }
                TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
                _ => (AssetLockStatus::Broadcast, None),
            },
            None => (AssetLockStatus::Broadcast, None),
        }
    }
}

// ---------------------------------------------------------------------------
// Resumable asset lock
// ---------------------------------------------------------------------------

/// Longest a resume holds a broadcast waiting for the broadcaster's transport
/// to come up.
///
/// Sized for the gap it exists to cover — an SPV client that is mid-startup
/// while the launch catch-up runs — and no larger. The ceiling is what keeps
/// the wait a delay rather than a deadlock: the hosts drive the catch-up
/// through the FFI's blocking entry point, several locks at a time, on the
/// same fixed-width thread pool the host itself needs in order to reach
/// `start_spv` and bring that transport up. Parking those threads without a
/// ceiling parks the transport's own start.
///
/// Expiry costs nothing beyond the delay: the broadcast is attempted anyway
/// and reports exactly what it would have reported with no wait at all.
const BROADCAST_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(15);

/// Longest a readiness-deferred retry waits for the transport before giving
/// the lock back to the next catch-up.
///
/// Where [`BROADCAST_TRANSPORT_READY_WAIT`] is sized against the host
/// thread it occupies, this one runs on the manager's own runtime and
/// occupies nothing the host needs, so it can afford to cover a slow first
/// peer connection or a network that comes back minutes after launch. It
/// is still a ceiling and not a park: a transport that never comes up in a
/// session must not keep one task per stuck lock alive for the session's
/// whole life. On expiry the row is exactly as it was — tracked, resumable
/// — and the next catch-up (launch, foreground, reconnect) starts over.
const DEFERRED_RESUME_TRANSPORT_WAIT: Duration = Duration::from_secs(10 * 60);

/// RAII membership in the manager's deferred-resume set: dropped on every
/// exit of the retry task — completion, expiry, or the runtime tearing the
/// task down — so an outpoint can be deferred again afterwards.
struct DeferredResumeMembership {
    deferred: Arc<Mutex<BTreeSet<OutPoint>>>,
    out_point: OutPoint,
}

impl Drop for DeferredResumeMembership {
    fn drop(&mut self) {
        self.deferred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.out_point);
    }
}

/// Find the first outpoint of `lock`'s transaction that some **other,
/// confirmed** transaction of this wallet already spent, returning
/// `(conflicting_input, spending_txid, spender_height)`.
///
/// A hit means the asset lock is a double spend of a settled outpoint.
/// Peers reject such a transaction at the mempool boundary and relay
/// nothing back — Core has not sent BIP61 `reject` messages by default
/// since 0.17 — so while the spender stands the lock can neither be mined
/// nor IS-locked, and an unbounded proof wait on it never terminates.
/// Callers use a hit to BOUND that wait and, if it expires with the
/// conflict still standing, to report
/// [`PlatformWalletError::AssetLockInputContested`].
///
/// **A hit does not refuse the resume**, and must not be made to. Part of
/// the history this reads is rebuilt at load from persisted rows, and such
/// a record is never checked against the active chain: a wallet offline
/// while the spender's block was reorganized out restores the sighting all
/// the same, and nothing repairs it — key-wallet keeps an existing
/// confirmed record even when the transaction is re-observed unconfirmed
/// (reconciling record, UTXOs and balances together is key-wallet-boundary
/// work that has not landed). Short-circuiting
/// ahead of the (re-)broadcast and the proof wait on that evidence would
/// hand back the same verdict on every resume and every launch for a lock
/// that can in fact still confirm. Running the wait keeps the recovery
/// path open and gives an arriving proof its window to settle the lock
/// outright.
///
/// **The gate is `is_confirmed()`, deliberately not `is_chain_locked()`.**
/// Under the default `keep-finalized-transactions = OFF` build,
/// `apply_chain_lock` evicts a record the moment a chainlock buries it and
/// retains only the txid, so a chainlocked spender essentially never
/// appears in `transaction_history()` at all: demanding ChainLock finality
/// here would make the whole screen dead code in production while leaving
/// the very failure it exists for — an old, long-settled spender — reported
/// as an unbounded proof wait.
///
/// **The verdict is always provisional, so no finality travels out of
/// here.** Reporting the conflict on a confirmed sibling is fund-safe:
/// that sibling is necessarily one of this wallet's own transactions
/// (nobody else can sign this wallet's outpoints), so the value it
/// carries is already the wallet's, and bounding the doomed wait costs
/// nothing — the lock is unrelayable for as long as the sibling stands.
/// What no evidence reachable here justifies is *refusing* the resume
/// outright (see above) or *discarding* the tracked lock: the sibling's
/// block can still reorg out, at which point a peer can relay the tracked
/// lock transaction and it can confirm — with its tracking state
/// gone, the confirmed lock's credits would be stranded.
///
/// A terminal verdict would need proof that the spender's block is an
/// ancestor of the FINALIZED chain, and the wallet layer cannot produce
/// one. A record's `is_chain_locked()` context and the wallet's applied
/// chainlock height are both promotion artifacts, not ancestry proofs:
/// promotion is height-based, and the pinned SPV chainlock manager
/// counts a missing header as a passing block-hash check, so a chainlock
/// arriving on a replacement branch ahead of its headers promotes
/// records that sit on the losing branch. Provenance does not rescue the
/// check either — under `keep-finalized-transactions` the key wallet
/// height-mutates a stale RESTORED `InBlock` record straight to
/// `InChainLockedBlock`, so a restored-record guard is bypassed by the
/// same flaw. Until SPV exposes a finalized-ancestry predicate, this
/// helper reports the conflict and nothing about its finality.
///
/// **Best-effort in one direction only.** A hit is conclusive: the
/// spender is a confirmed transaction sitting in this wallet's own
/// history, and confirmed spends of an outpoint are mutually exclusive.
/// A miss proves nothing — for the same eviction reason above, precisely
/// the oldest and therefore most likely conflicts are invisible here. A
/// lock that clears this scan may still be a double spend, and the
/// existing timeout path remains its only backstop. Do not restructure
/// callers to treat "no conflict" as proof of liveness.
///
/// Confirmation is required rather than mere presence: an unconfirmed
/// sibling that spends the same outpoint is a competing candidate, not a
/// verdict. Either transaction can still win, and the tracked lock is
/// often the one the user actually wants to push through, so a mempool
/// record must not condemn it.
fn first_confirmed_input_conflict(
    info: &PlatformWalletInfo,
    lock: &TrackedAssetLock,
) -> Option<(OutPoint, Txid, Option<CoreBlockHeight>)> {
    let lock_txid = lock.transaction.txid();
    let lock_inputs: BTreeSet<OutPoint> = lock
        .transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();

    let history = info.core_wallet.transaction_history();

    // The source of truth: live transaction history. The load path restores
    // the relevant spender records into it (see the unresolved-record
    // restore in the FFI persister), so the same records serve app-launch
    // catch-up and the live session — and `apply_chain_lock` keeps them
    // honest in the strengthening direction, promoting a record when a
    // chainlock buries its block. Retraction is the direction nothing
    // performs yet; see the memory branch below. An earlier revision
    // carried a separate load-time snapshot map instead, holding copies
    // that not even a chainlock could promote, so its verdicts could not
    // resolve at all.
    if let Some(hit) = history
        .iter()
        .filter(|record| record.txid != lock_txid && record.is_confirmed())
        .find_map(|record| {
            let conflicting_input = record
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
                .find(|outpoint| lock_inputs.contains(outpoint))?;
            Some((conflicting_input, record.txid, record.height()))
        })
    {
        // Remember the observation before returning it. Promotion is also
        // EVICTION under the default `keep-finalized-transactions = OFF`
        // build: the moment a chainlock buries the spender's block,
        // `apply_chain_lock` removes the record this scan just read, and a
        // retry would otherwise find nothing at all and fall back into the
        // proof wait. The session memory below keeps the conflict visible
        // across that disappearance. A poisoned mutex degrades to no
        // memory, never a failure.
        let (input, spender, height) = hit;
        if let (Some(h), Ok(mut cache)) = (height, info.observed_input_conflicts.lock()) {
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict { spender, height: h },
            );
        }
        return Some((input, spender, height));
    }

    // No live record — consult the session memory. Two cases per
    // remembered input:
    //  * the remembered spender is back in history UNCONFIRMED: its block
    //    was reorged away and the record demoted in place — the memory is
    //    stale, retract it;
    //  * the spender has LEFT history: promotion-eviction is the only path
    //    that removes a record (a reorg demotes, nothing deletes), so the
    //    remembered in-block spend still stands and still makes the proof
    //    wait pointless. The eviction attests a height-based promotion,
    //    not finalized ancestry, so the verdict it feeds stays the
    //    provisional one — as it does everywhere else here.
    //
    // The first case is aspirational today: no live pipeline performs that
    // demotion. The wallet's transaction checker only ever strengthens a
    // record's context, so a record filed `InBlock` still reads as
    // confirmed once its block is reorged away, and demoting it here alone
    // would desync it from the received UTXOs and balances that only the
    // key-wallet boundary owning all three can move with it. Until that
    // reconciliation exists upstream, a reorged-out sibling leaves the
    // provisional verdict standing — the lock it contests is bounded by
    // the resume's proof-wait backstop, not freed by a retraction.
    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return None;
    };
    for input in &lock_inputs {
        let Some(observed) = cache.get(input).copied() else {
            continue;
        };
        // Same invariant as the live scan's `record.txid != lock_txid`:
        // a lock's own spend of its input is not a conflict with itself,
        // full stop. Two tracked locks sharing an input can cross-remember
        // each other, and after the winner's record is promotion-evicted a
        // resume of the WINNER must not read the memory as evidence
        // against it.
        if observed.spender == lock_txid {
            continue;
        }
        if let Some(record) = history
            .iter()
            .find(|record| record.txid == observed.spender)
        {
            if !record.is_confirmed() {
                cache.remove(input);
            }
            // A confirmed record for this spender would have been the
            // scan's hit above; nothing to add here either way.
            continue;
        }
        return Some((*input, observed.spender, Some(observed.height)));
    }
    None
}

/// The deadline a proof wait runs under once
/// [`first_confirmed_input_conflict`] has reported a sighting.
///
/// The sighting cannot refuse the wait (see that function), but it does cap
/// it at [`UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`], shortening a caller's
/// longer budget down to the policy's own. While the spender stands the
/// lock is unrelayable, so a caller's extra minutes only delay the verdict
/// a host needs in order to explain the stalled funding attempt. Nothing is given up on the recovery path the cap exists to keep
/// open: a proof that has already arrived resolves on `wait_for_proof`'s
/// first pass, straight from the record, before any deadline is consulted.
fn conflict_capped_proof_wait(timeout: Option<Duration>) -> Option<Duration> {
    Some(
        timeout.map_or(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, |caller| {
            caller.min(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT)
        }),
    )
}

/// Seed the double-spend screen's session memory from freshly restored
/// state, before any resume runs.
///
/// The screen normally learns conflicts by reading them from history — but
/// SPV's chainlock dispatcher can win the race to the wallet lock and
/// promotion-evict a restored spender record before the first catch-up
/// resume ever reads it, leaving neither a record nor a memory: the silent
/// proof-wait hang all of this exists to prevent. Seeding at load closes
/// that window. Seeding decides only whether the screen fires at all:
/// entries seeded here surface as the same provisional verdict every
/// other sighting does.
pub(crate) fn seed_observed_input_conflicts(info: &PlatformWalletInfo) {
    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return;
    };
    let history = info.core_wallet.transaction_history();
    for lock in info.tracked_asset_locks.values() {
        if !matches!(
            lock.status,
            AssetLockStatus::Built | AssetLockStatus::Broadcast
        ) {
            continue;
        }
        let lock_txid = lock.transaction.txid();
        for input in lock.transaction.input.iter().map(|i| i.previous_output) {
            let Some(record) = history.iter().find(|record| {
                record.txid != lock_txid
                    && record.is_confirmed()
                    && record
                        .transaction
                        .input
                        .iter()
                        .any(|i| i.previous_output == input)
            }) else {
                continue;
            };
            let Some(height) = record.height() else {
                continue;
            };
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict {
                    spender: record.txid,
                    height,
                },
            );
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Wait for the broadcaster's transport to come up before a resume
    /// broadcasts, and return the finality budget left over.
    ///
    /// A resume that still needs a broadcast (`Built` / `Broadcast`) is
    /// typically driven by the app-launch catch-up, which runs while the SPV
    /// client is still starting. Broadcasting into an unstarted client — or
    /// one with no connected peers yet — fails as
    /// [`BroadcastError::Rejected`], the never-sent verdict, which on both
    /// broadcasting arms ends the resume in an unconfirmed outcome. Nothing
    /// reschedules the catch-up, so a lock that loses this race is left
    /// exactly as it was and the next session repeats it, with the funds
    /// sitting behind it the whole time.
    ///
    /// The wait is bounded twice over: by
    /// [`BROADCAST_TRANSPORT_READY_WAIT`], and by the caller's own `timeout`
    /// when it asked for one. Whatever it consumes is deducted from that
    /// timeout, so a bounded caller's total stays inside the budget it asked
    /// for, and `None` stays `None` — the recovery policy's own
    /// [`UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`] default still applies to the
    /// proof wait downstream.
    ///
    /// A wait that expires without readiness is recorded in `missed`, so
    /// the resume can hand the lock to a readiness-deferred retry once its
    /// own attempt has run its course — see
    /// [`resume_asset_lock`](Self::resume_asset_lock).
    async fn await_broadcast_ready(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        missed: &AtomicBool,
    ) -> Result<Option<Duration>, PlatformWalletError> {
        let budget = timeout.map_or(BROADCAST_TRANSPORT_READY_WAIT, |t| {
            t.min(BROADCAST_TRANSPORT_READY_WAIT)
        });
        let started = tokio::time::Instant::now();
        let ready = tokio::select! {
            biased;
            _ = self.finality_cancel.cancelled() => {
                return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
            }
            ready = self.broadcaster.wait_until_ready(budget) => ready,
        };
        if self.finality_cancel.is_cancelled() {
            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
        }
        if !ready {
            missed.store(true, Ordering::Relaxed);
            tracing::warn!(
                outpoint = %out_point,
                ?budget,
                "resume_asset_lock: broadcast transport still not ready; \
                 attempting the broadcast anyway"
            );
        }
        let waited = started.elapsed();
        tracing::debug!(
            outpoint = %out_point,
            ?waited,
            "resume_asset_lock: broadcast transport wait finished"
        );
        Ok(timeout.map(|t| t.saturating_sub(waited)))
    }

    /// The status `out_point` would be deferred from: its current status
    /// when that is one of the two that still need a send, `None` for a
    /// row that is settled, consumed or gone. A resume of such a row may put
    /// its Core transaction on the network for the first time.
    pub(crate) async fn status_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Result<Option<AssetLockStatus>, PlatformWalletError> {
        let wm = tokio::select! {
            biased;
            _ = self.finality_cancel.cancelled() => return Err(PlatformWalletError::FinalityCancelled(Some(*out_point))),
            wm = self.wallet_manager.read() => wm,
        };
        Ok(wm
            .get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(|lock| lock.status.clone())
            .filter(|status| matches!(status, AssetLockStatus::Built | AssetLockStatus::Broadcast)))
    }

    /// The amount of the row at `out_point` when its status, read in the same snapshot, still
    /// needs a send (`Built` or `Broadcast`); `None` for a row that is settled, consumed or gone.
    /// Unlike [`Self::status_needing_a_send`], a wallet free to read is read even after finality
    /// waits are cancelled, so the answer comes from the row. Only a read a writer holds up past
    /// cancellation ends with `FinalityCancelled`, naming no held lock: the status is unconfirmed.
    pub(crate) async fn amount_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Result<Option<u64>, PlatformWalletError> {
        let wm = tokio::select! {
            biased;
            wm = self.wallet_manager.read() => wm,
            _ = self.finality_cancel.cancelled() => {
                return Err(
                    PlatformWalletError::FinalityCancelled(Some(*out_point)).without_held_lock(),
                );
            }
        };
        Ok(wm
            .get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .filter(|lock| {
                matches!(
                    lock.status,
                    AssetLockStatus::Built | AssetLockStatus::Broadcast
                )
            })
            .map(|lock| lock.amount))
    }

    /// Retry a resume whose bounded transport wait expired, once the
    /// transport actually comes up — off the caller's thread.
    ///
    /// The bounded wait in [`await_broadcast_ready`](Self::await_broadcast_ready)
    /// is the most the synchronous FFI entry point can afford: the host
    /// drives the catch-up on the same fixed-width pool it needs to reach
    /// `start_spv`, so parking there for longer would delay the very
    /// transport being waited for. But an expiry followed by the pre-dispatch
    /// rejection ends the resume with nothing rescheduling it, and the
    /// in-tree hosts start the catch-up only while loading a wallet. A cold
    /// start or a first peer connection that takes longer than the ceiling
    /// therefore recreated the original stranding: SPV usable seconds later,
    /// the transaction unsent until the next launch.
    ///
    /// This closes that gap without lengthening the host's wait. The retry
    /// is a task on the manager's runtime — the one the FFI's
    /// `runtime().block_on(...)` already runs on — holding a
    /// [`shared_handle`](Self::shared_handle) onto the same manager. It waits
    /// for readiness under [`DEFERRED_RESUME_TRANSPORT_WAIT`], re-checks that
    /// the row still reads exactly `deferred_from` — any change means another
    /// resume, a funding flow or a proof got there first, and the retry
    /// stands down rather than add a send of its own — and then runs an
    /// ordinary resume with the caller's own `timeout`. That inner resume
    /// never defers again: readiness was just observed, so a second miss is
    /// a transport that went away, which is the next catch-up's problem.
    ///
    /// Cancellation after readiness suppresses the deferred attempt.
    ///
    /// One retry per outpoint at a time: `deferred_resumes` membership makes
    /// a second deferral while the first is waiting a no-op, so a host that
    /// re-runs its catch-up on foreground and reconnect cannot stack retries.
    /// Without a runtime to spawn on — a purely blocking caller — nothing is
    /// scheduled and the row is simply left for the next catch-up, exactly
    /// as before.
    fn resume_when_transport_ready(
        &self,
        out_point: OutPoint,
        deferred_from: AssetLockStatus,
        timeout: Option<Duration>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                outpoint = %out_point,
                "resume_asset_lock: transport not ready and no runtime to \
                 defer the retry onto; leaving the lock for the next catch-up"
            );
            return;
        };
        {
            let mut deferred = self
                .deferred_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !deferred.insert(out_point) {
                tracing::debug!(
                    outpoint = %out_point,
                    "resume_asset_lock: a readiness-deferred retry is already \
                     waiting for this lock"
                );
                return;
            }
        }
        tracing::info!(
            outpoint = %out_point,
            ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
            "resume_asset_lock: transport not ready within the bounded wait; \
             deferring a retry until it comes up"
        );
        let manager = self.shared_handle();
        runtime.spawn(async move {
            let _membership = DeferredResumeMembership {
                deferred: Arc::clone(&manager.deferred_resumes),
                out_point,
            };
            let ready = tokio::select! {
                biased;
                _ = manager.finality_cancel.cancelled() => return,
                ready = manager.broadcaster.wait_until_ready(DEFERRED_RESUME_TRANSPORT_WAIT) => ready,
            };
            if !ready {
                tracing::warn!(
                    outpoint = %out_point,
                    ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
                    "deferred resume: transport never came up; leaving the \
                     lock tracked for the next catch-up"
                );
                return;
            }
            let Ok(current) = manager.status_needing_a_send(&out_point).await else {
                return;
            };
            if current.as_ref() != Some(&deferred_from) {
                tracing::info!(
                    outpoint = %out_point,
                    ?deferred_from,
                    ?current,
                    "deferred resume: the row moved on since the deferral; \
                     standing down"
                );
                return;
            }
            if manager.finality_cancel.is_cancelled() {
                tracing::debug!(
                    outpoint = %out_point,
                    "deferred resume: finality cancelled; standing down"
                );
                return;
            }
            match manager.resume_asset_lock_attempt(&out_point, timeout).await {
                Ok(_) => tracing::info!(
                    outpoint = %out_point,
                    "deferred resume: completed once the transport came up"
                ),
                Err(error) => tracing::warn!(
                    outpoint = %out_point,
                    %error,
                    "deferred resume: the retry did not settle the lock; it \
                     stays tracked and resumable"
                ),
            }
        });
    }

    /// Re-run the double-spend screen once a proof wait has expired, and
    /// render a conflict that still stands as the verdict explaining that
    /// expiry.
    ///
    /// Reading the screen AFTER the wait rather than before it is what
    /// keeps a restored sighting from condemning a lock forever. Restored
    /// block records enter history from persisted rows without ever being
    /// checked against the active chain, and no event demotes one whose
    /// block was reorganized out while the wallet was offline; a resume
    /// that refused to broadcast or wait on that evidence would report the
    /// same conflict on every launch for the rest of the lock's life.
    /// Running the wait first gives an arriving proof its window: a proof
    /// settles the lock and this is never reached; a sighting that still
    /// stands yields only this provisional verdict, never a terminal one.
    ///
    /// The verdict is always the provisional
    /// [`PlatformWalletError::AssetLockInputContested`] — see
    /// [`first_confirmed_input_conflict`] for why nothing reachable here
    /// can prove the spender's block is on the finalized branch.
    ///
    /// A proof still outranks the sighting at this point, exactly as it
    /// does during the wait. The wait's expiry is a deadline race, not a
    /// statement about the lock: `wait_for_proof` re-reads the record at
    /// the top of each iteration and then selects between the notification
    /// and the deadline, so finality becoming visible while the deadline
    /// branch wins arrives one instant too late to be seen there — and a
    /// concurrent resume under a longer budget can equally have attached
    /// the proof and advanced the row while this one was expiring. Either
    /// way a sibling is still sitting in history, so the scan alone would
    /// answer "contested" for a lock that is already settled. A
    /// zero-duration proof probe runs first (a single local
    /// record/persister check — the same one the rejected-re-broadcast
    /// paths use, and no network wait), because only it can reach the
    /// persister for a record the in-memory map has evicted.
    ///
    /// Everything the verdict is then built from is read from ONE wallet
    /// snapshot: the funding transaction's own finality — its record, or the
    /// finalized-txid set a promotion that evicted the record leaves behind —
    /// the tracked row's proof and status, and the sibling scan. Splitting
    /// those reads is what let the race back in — finality landing after the
    /// probe's own lookup but before a later read left a locally final lock
    /// reported as contested, because the later read consulted only the row,
    /// which a record-only finality never advances. Holding one guard makes
    /// the three answers describe the same instant.
    ///
    /// A suppression tells the caller only that the conflict must not replace
    /// its current outcome. The row is left where it was, so the caller can
    /// read a newly-arrived proof immediately or the next resume can return it
    /// from the record on `wait_for_proof`'s first pass.
    async fn input_conflict_verdict(
        &self,
        out_point: &OutPoint,
        read_policy: FinalityReadPolicy,
    ) -> Option<PlatformWalletError> {
        let probe = self
            .read_with_policy(
                *out_point,
                read_policy,
                self.wait_for_proof(out_point, Some(Duration::ZERO)),
            )
            .await;
        if let Err(cancelled @ PlatformWalletError::FinalityCancelled(_)) = probe {
            return Some(cancelled);
        }
        if probe.is_ok() {
            tracing::info!(
                outpoint = %out_point,
                "resume_asset_lock: local finality is present before the input \
                 conflict verdict — the conflict is not the explanation and no \
                 contested verdict is reported"
            );
            return None;
        }

        let wm = match self
            .read_with_policy(*out_point, read_policy, async {
                Ok(self.wallet_manager.read().await)
            })
            .await
        {
            Ok(wm) => wm,
            Err(cancelled) => return Some(cancelled),
        };
        let info = wm.get_wallet_info(&self.wallet_id)?;
        let lock = info.tracked_asset_locks.get(out_point)?;
        // Finality that landed during the probe. The record can carry it
        // while the row still says `Broadcast` with no proof attached —
        // `LockNotifyHandler` wakes waiters without advancing the status —
        // so the row check below cannot stand in for this one.
        //
        // Asked of the record AND of the account's finalized-txid set,
        // because the promotion that grants finality is also what takes the
        // record away: under the default `keep-finalized-transactions`
        // configuration a chainlocked record is evicted and only its txid
        // retained, so a chainlock landing between the probe and this
        // snapshot leaves nothing for a record lookup to find. Reading only
        // the record there condemned a locally final lock on the strength of
        // a sibling the promotion had not touched.
        {
            use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
            let wallet_chain_lock_height = info
                .core_wallet
                .metadata
                .last_applied_chain_lock
                .as_ref()
                .map(|chain_lock| chain_lock.block_height);
            let networks_match = info.network() == self.sdk.network;
            let record_is_final = super::proof::funding_tx_record(
                &info.core_wallet.accounts,
                lock.account_index,
                &out_point.txid,
            )
            .is_some_and(|record| {
                super::proof::record_holds_local_finality(
                    &record,
                    wallet_chain_lock_height,
                    networks_match,
                )
            });
            if record_is_final
                || super::proof::funding_tx_is_finalized(
                    &info.core_wallet.accounts,
                    lock.account_index,
                    &out_point.txid,
                )
            {
                tracing::info!(
                    outpoint = %out_point,
                    "resume_asset_lock: the funding transaction reached finality \
                     while the input conflict verdict was being read — the \
                     conflict is not the explanation and no contested verdict \
                     is reported"
                );
                return None;
            }
        }
        // The screen speaks only for the two proof-less statuses
        // (`resume_asset_lock` screens on exactly those), and a row carrying
        // a proof is settled by evidence this scan cannot outrank — see the
        // status match in `resume_asset_lock`.
        if lock.proof.is_some()
            || !matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
        {
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                "resume_asset_lock: the tracked lock was settled before the input \
                 conflict verdict — no contested verdict is reported"
            );
            return None;
        }
        let (input, spent_by, height) = first_confirmed_input_conflict(info, lock)?;
        tracing::warn!(
            outpoint = %out_point,
            %input,
            %spent_by,
            ?height,
            "resume_asset_lock: the input conflict is still standing on the \
             verdict's fresh read; reporting it as the provisional verdict"
        );
        Some(PlatformWalletError::AssetLockInputContested {
            out_point: *out_point,
            input,
            spent_by,
            height,
        })
    }

    /// Resume a tracked asset lock from whatever stage it's at.
    ///
    /// Looks up the tracked lock by `txid`, then:
    ///
    /// - **`Built`**: re-broadcasts the transaction, advances an attempt that
    ///   was not definitely rejected before dispatch to `Broadcast`, and waits
    ///   for a proof.
    /// - **`Broadcast`**: defensively re-broadcasts and waits for a proof.
    /// - **`InstantSendLocked` / `ChainLocked`**: uses the existing proof
    ///   (upgrading a stale IS-lock to a ChainLock proof if necessary).
    ///
    /// After obtaining the proof, advances the tracked lock status and
    /// re-derives the one-time credit-output derivation path from the
    /// wallet's funding-account address pool.
    ///
    /// Returns `(proof, derivation_path)` ready for use in identity
    /// registration or top-up via the `_with_signer` SDK methods. The
    /// caller passes `derivation_path` to the same signer used for the
    /// build phase when the credit output is later consumed on Platform.
    ///
    /// Before either broadcasting arm touches the transport, the local
    /// record is probed once under a zero bound: a row that already holds
    /// finality — the ordinary state after a send whose proof arrived with
    /// no waiter active — completes offline, sending nothing and waiting for
    /// nothing. Only a row that still needs a send gives the broadcaster's
    /// transport a bounded chance to come up (see
    /// [`await_broadcast_ready`](Self::await_broadcast_ready)), so a resume
    /// driven by the app-launch catch-up doesn't spend its one send on an
    /// SPV client that has not started yet. `InstantSendLocked` /
    /// `ChainLocked` / `RecoveredFromChain` broadcast nothing at all and
    /// never wait for the transport.
    ///
    /// `timeout` is `Option<Duration>` and is only consulted when the lock
    /// still needs a proof: `Built` / `Broadcast` rows that the local probe
    /// did not settle, and the defensive fallback for a `RecoveredFromChain`
    /// row whose persisted proof was lost. Everywhere else — including a
    /// `RecoveredFromChain` row that still carries its proof, which is what
    /// reconstruction assigns that status with — the proof already exists
    /// and no wait happens, so the value is moot.
    ///
    /// `None` does not request an unbounded wait — it declines to name a
    /// bound, and every proof-waiting path then substitutes
    /// [`UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`]. No evidence a resume can
    /// gather rules out a wait that can never end: even a re-broadcast the
    /// broadcaster positively accepted only establishes that the
    /// transaction reached the network, and a sibling spending the same
    /// outpoint may confirm the instant afterwards, at which point no
    /// proof for this transaction can ever arrive. The wait itself cannot
    /// see that happen — it wakes on lock events and re-reads the tracked
    /// funding transaction only — so an unbounded one is a `Notify` loop
    /// with no terminating event, which under the FFI's
    /// `runtime().block_on(...)` pins a host thread permanently rather
    /// than merely delaying an answer. Expiry leaves the tracked row
    /// untouched, so the next resume picks up a proof that arrives later
    /// straight from the record; on the `Built` and `Broadcast` arms it is
    /// reported as
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`].
    ///
    /// A `Built` / `Broadcast` lock is screened by
    /// [`first_confirmed_input_conflict`], and a hit never refuses the send
    /// attempt. When the transport was ready, it caps the proof wait at the
    /// policy's own bound — a caller's longer budget only delays a verdict a
    /// lock no peer will relay cannot escape — and the verdict is re-read
    /// afterwards by [`Self::input_conflict_verdict`]. In the `Broadcast` arm,
    /// when readiness was missed and the send was rejected before dispatch,
    /// no live transport can deliver a new proof, so a freshly re-checked
    /// conflict returns immediately and the readiness-deferred retry owns the
    /// next proof wait. The conflict verdict is coherent as of the snapshot
    /// read by [`Self::input_conflict_verdict`]: a recoverable proof settles
    /// the lock, while finality evidence without a recoverable proof can only
    /// suppress the contested verdict and returns
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`]. Any contested
    /// verdict is provisional as of that refreshed snapshot; a proof arriving
    /// afterwards is reported by the next resume. Blocking the send attempt
    /// outright is what this evidence does NOT support:
    /// the screen also reads records the load path rebuilt from persisted
    /// rows, which no event can demote once their block has been
    /// reorganized out behind an offline wallet, so a pre-emptive refusal
    /// would return the same verdict on every launch for a lock that is
    /// free to confirm. Proving the spender's block is on the finalized
    /// branch would take an ancestry predicate the wallet does not have —
    /// chainlock contexts and applied chainlock heights are promotion
    /// artifacts, not ancestry proofs — so the terminal
    /// [`PlatformWalletError::AssetLockInputConflict`] is never
    /// constructed here. A conflict that persists across sessions is in
    /// practice permanent, but acting on that (discarding the tracked
    /// lock) is host and user policy; the SDK does not license it
    /// unilaterally on this evidence. The screen is one-sided — read its
    /// docs before treating a clean pass as evidence the lock is alive.
    ///
    /// A `Built` / `Broadcast` resume whose bounded transport wait expires
    /// still makes its one attempt and reports what it drew — but if the
    /// row still needs a send afterwards, a retry is deferred until the
    /// transport comes up, off this thread, unless finality was cancelled. See
    /// [`resume_when_transport_ready`](Self::resume_when_transport_ready).
    ///
    /// Whatever ends a resume, an error that leaves the lock tracked and
    /// unconsumed names it ([`PaymentDelivery::LockHeld`](crate::PaymentDelivery::LockHeld)
    /// through [`PlatformWalletError::PaymentAlreadyDispatched`]), keeping the
    /// failed step's diagnostic: the variants named above are then its
    /// [`dispatched_source`](PlatformWalletError::dispatched_source). An entry
    /// refusal (the lock not tracked, already consumed) keeps its own class.
    /// A cancelled resume names the lock only when it is known to be
    /// resumable; when Platform reported it consumed, or its consumption is
    /// unknown, the cancellation is `MaybeSent` instead.
    pub async fn resume_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        let transport_missed = AtomicBool::new(false);
        let error = match self
            .resume_asset_lock_with(out_point, timeout, &transport_missed)
            .await
        {
            Ok(resumed) => return Ok(resumed),
            Err(error)
                if matches!(
                    error.dispatched_source(),
                    PlatformWalletError::FinalityCancelled(_)
                ) =>
            {
                return Err(error);
            }
            Err(error) => error,
        };
        if transport_missed.load(Ordering::Relaxed) {
            if let Some(deferred_from) = self
                .status_needing_a_send(out_point)
                .await
                .map_err(PlatformWalletError::without_held_lock)?
            {
                if !self.finality_cancel.is_cancelled() {
                    self.resume_when_transport_ready(*out_point, deferred_from, timeout);
                }
            }
        }
        // A lock the failed resume leaves tracked and unconsumed is the way
        // on, whichever step failed: name it, keeping the step's diagnostic.
        Err(self.resume_error(error, out_point).await)
    }

    /// The catch-up of a tracked lock that the host runs, unasked by the user, for every row
    /// still `Built` or `Broadcast` when a wallet loads (and again on foreground or
    /// reconnect): [`Self::resume_asset_lock`], except where that resume would broadcast the
    /// lock's Core transaction for a payment Platform may refuse at the protocol version the
    /// network runs ([`Self::refuse_uncreditable_catch_up_send`]).
    ///
    /// A request names the platform addresses its payment credits and is checked against the
    /// network's version before it sends ([`Self::refuse_uncreditable_addresses_before_funding`]).
    /// A catch-up has no request, and a row does not record those addresses, so it asks what
    /// the lock's flow can credit instead, and only when the resume would broadcast: not for a
    /// lock that funds an identity, needs no send, or whose record already proves its
    /// transaction final.
    ///
    /// A lock refused that way, or one for which the network's version cannot be read, is left
    /// exactly as it is: no broadcast, no status or proof written, and no readiness-deferred
    /// retry. That is `Ok(None)`; the next catch-up asks again, and an explicit resume names
    /// its addresses and checks them itself. A catch-up that would broadcast after finality
    /// waits are cancelled asks nothing and ends with `FinalityCancelled`, the row as it was.
    ///
    /// Every other lock is resumed as [`Self::resume_asset_lock`] resumes it, with its result,
    /// as `Ok(Some(..))` or its error.
    pub async fn catch_up_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<Option<(dpp::prelude::AssetLockProof, DerivationPath)>, PlatformWalletError> {
        if let Err(refusal) = self.refuse_uncreditable_catch_up_send(out_point).await {
            if matches!(
                refusal.dispatched_source(),
                PlatformWalletError::FinalityCancelled(_)
            ) {
                return Err(refusal);
            }
            tracing::warn!(
                outpoint = %out_point,
                %refusal,
                "catch_up_asset_lock: resuming the lock would broadcast its Core transaction, \
                 and the network's protocol version, asked afresh, does not show that Platform \
                 takes what its payment can credit; not sending it, and leaving the row as it \
                 is for the next catch-up or an explicit resume"
            );
            return Ok(None);
        }
        self.resume_asset_lock(out_point, timeout).await.map(Some)
    }

    /// One resume attempt, with no readiness-deferred retry: what the
    /// deferred retry itself runs, having just observed readiness.
    async fn resume_asset_lock_attempt(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        self.resume_asset_lock_with(out_point, timeout, &AtomicBool::new(false))
            .await
    }

    /// The resume proper. `transport_missed` is set when a broadcasting
    /// arm's bounded transport wait expired without readiness.
    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        transport_missed: &AtomicBool,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        tracing::info!(outpoint = %out_point, ?timeout, "resume_asset_lock: entered");
        // Only the caller's zero, never an exhausted readiness budget, is a probe.
        let read_policy = FinalityReadPolicy::from(timeout);

        // 1. Look up the tracked lock — snapshot the fields we need.
        let (tx, status, existing_proof, account_index, input_conflict, mut dispatch_claim) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let tracked_count = info.tracked_asset_locks.len();
            let lock = info.tracked_asset_locks.get(out_point).ok_or_else(|| {
                tracing::warn!(
                    outpoint = %out_point,
                    tracked_count,
                    "resume_asset_lock: asset lock not in tracked_asset_locks map"
                );
                PlatformWalletError::AssetLockNotTracked(*out_point)
            })?;
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                account_index = lock.account_index,
                "resume_asset_lock: lock looked up"
            );
            // A drain's lock is settled under the drain persistence contract
            // whichever path resumes it (same-UUID resume, the generic
            // exact-outpoint resume behind "Finish now", a readiness-deferred
            // retry), so the admission policy applies here, before any
            // dispatch or lifecycle write. Untagged legacy locks are unaffected.
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            // Only the two proof-less statuses are candidates. A lock
            // carrying an IS/Chain proof, a `RecoveredFromChain` entry
            // (reconstructed from a record the chain itself accepted), and
            // a `Consumed` tombstone are all settled by evidence stronger
            // than this scan; re-classifying one of them as a double spend
            // on the strength of an unrelated history record would
            // invalidate a lock the network already honoured.
            let input_conflict = match lock.status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    first_confirmed_input_conflict(info, lock)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            };
            // Claim the dispatch window for the two statuses that can still
            // send, while the read guard that produced this snapshot is
            // still held. From here until the send is made and recorded, the
            // initial build's rejection cleanup cannot remove the row and
            // release its inputs — see `untrack_asset_lock`. The claim is
            // taken HERE rather than at the broadcast because the whole
            // point is to cover the suspension points in between; taking it
            // later would leave the same window under a shorter name.
            let dispatch_claim = matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
            .then(|| self.claim_resume_dispatch(*out_point));
            (
                lock.transaction.clone(),
                lock.status.clone(),
                lock.proof.clone(),
                lock.account_index,
                input_conflict,
                dispatch_claim,
            )
        };

        // A cancelled Built resume must keep the outpoint it reports as held.
        let preserve_cancelled =
            |error: &PlatformWalletError, claim: &mut Option<ResumeDispatchClaim<'_>>| {
                if status == AssetLockStatus::Built
                    && matches!(error, PlatformWalletError::FinalityCancelled(_))
                {
                    if let Some(claim) = claim {
                        claim.preserve_on_drop();
                    }
                }
            };

        // A sighting does NOT stop the resume. It cannot: the screen reads
        // records the load path rebuilt from persisted rows, and a block
        // record restored that way has never been checked against the
        // active chain. A wallet that was offline while the spender's block
        // was reorganized out restores the sighting anyway, and nothing
        // repairs it — key-wallet keeps an existing confirmed record even
        // when that transaction is re-observed unconfirmed, so the stale
        // sighting stands until record/UTXO/balance reconciliation lands
        // at the key-wallet boundary that owns all three.
        // Refusing the (re-)broadcast and the proof wait on that evidence
        // would return the same verdict on every resume and every launch
        // for a lock that is in fact free to confirm.
        //
        // So the sighting only caps the wait (below), shortening whatever
        // budget the resume would otherwise have run under. The verdict is
        // read afterwards, from whatever live synchronization left behind
        // while the wait ran — a proof that arrives settles the lock
        // outright, and a conflict the wait did not clear becomes the error
        // explaining the expiry.
        if let Some((input, spent_by, height)) = input_conflict {
            tracing::warn!(
                outpoint = %out_point,
                %input,
                %spent_by,
                ?height,
                "resume_asset_lock: asset lock double-spends an outpoint a \
                 confirmed transaction of this wallet already consumed; \
                 resuming under a bounded wait rather than refusing, since \
                 the sighting may be restored evidence no live event can \
                 retract"
            );
        }

        // Local finality is probed BEFORE anything touching the transport.
        // A row can already carry its proof in the record while sitting at
        // `Built` or `Broadcast` — finality that lands with no waiter active
        // enriches the record without advancing the tracked status — and
        // that is exactly the state the launch catch-up resumes from, before
        // the SPV client has started. Such a resume needs no transport at
        // all: waiting for one first made an already-final lock pay the
        // readiness ceiling on every offline launch, and then completed it
        // from the same record anyway. The probe is a single local
        // record/persister check under a zero bound — it never touches the
        // network and never waits. A proof outranks a sighted input conflict
        // here for the same reason it outranks one at every other point in
        // this function: the transaction is final, so no sibling can take it.
        let local_finality = match status {
            AssetLockStatus::Built | AssetLockStatus::Broadcast => self
                .read_with_policy(
                    *out_point,
                    read_policy,
                    self.wait_for_proof(out_point, Some(Duration::ZERO)),
                )
                .await
                .inspect_err(|error| preserve_cancelled(error, &mut dispatch_claim))
                .map(Some)
                .or_else(|error| match error {
                    PlatformWalletError::FinalityCancelled(_) => Err(error),
                    _ => Ok(None),
                })?,
            AssetLockStatus::InstantSendLocked
            | AssetLockStatus::ChainLocked
            | AssetLockStatus::RecoveredFromChain
            | AssetLockStatus::Consumed
            | AssetLockStatus::DrainCompleted => None,
        };
        if status == AssetLockStatus::Built && local_finality.is_some() {
            dispatch_claim
                .as_mut()
                .expect("Built resumes hold a cleanup-exclusion claim")
                .preserve_on_drop();
        }

        // A row that still needs a send is judged against the asset-lock
        // input cap before the transport is touched. Every peer drops a
        // larger lock silently (`assetlocktx-too-many-inputs`), so
        // re-sending it can never settle the row, and the host never learns
        // why. Such a row predates the pre-broadcast check or came from the
        // build-only API. The resume refuses it with the typed error and
        // changes nothing: the row stays tracked, because a node older than
        // the relay rule may have mined the lock and this wallet cannot
        // always tell (a restored InstantSend record carries no finality).
        // A row the local record already proves final is completed from
        // that proof below, cap or no cap.
        if local_finality.is_none() {
            if let Some(cap_error) = match status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    input_cap_violation(&tx, self.sdk.version(), true)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            } {
                tracing::warn!(
                    outpoint = %out_point,
                    inputs = tx.input.len(),
                    "resume_asset_lock: the asset lock is over the input cap and no \
                     peer will relay it — not sending it, and leaving the row as it is"
                );
                return Err(cap_error);
            }
        }

        // 2. Resume from the current status.
        let proof = match (&status, local_finality) {
            // Already final locally: no send, no transport wait, no proof
            // wait. The row is advanced and the proof attached below exactly
            // as a waited-for proof would be.
            (AssetLockStatus::Built | AssetLockStatus::Broadcast, Some(proof)) => {
                // The claim is deliberately NOT released here. Nothing will
                // be dispatched, but a `Built` row stays `Built` until the
                // status advance at the end of this function, and a
                // rejection cleanup that removed it in between would release
                // the reservation and the fence of a transaction the record
                // says is already final — reporting the definite rejection,
                // whose contract licenses a rebuild, for an outpoint that is
                // settled on chain. Everything from here to that advance is
                // record reads and one lock acquisition, so holding the
                // claim across them costs a racing cleanup nothing it would
                // have been right to do.
                tracing::info!(
                    outpoint = %out_point,
                    status = ?status,
                    "resume_asset_lock: the local record already holds finality — \
                     completing the resume without waiting for the broadcast \
                     transport or sending anything"
                );
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Built, None) => {
                // Nothing final locally, so this row still needs a send:
                // re-broadcast and wait for proof — but not into a transport
                // that cannot carry the send. See `await_broadcast_ready`.
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await
                    .inspect_err(|error| preserve_cancelled(error, &mut dispatch_claim))?;

                // No verdict this broadcaster can return ends the resume by
                // itself. `MaybeSent` means the outcome is unknown — and for
                // a lock stuck at `Built` that is the expected answer when
                // the app died between a successful broadcast and this
                // status advance: the tx is in a mempool (or mined) and
                // every re-broadcast reports the same ambiguity. Failing on
                // it left the lock at `Built` forever, so each recovery pass
                // repeated the same broadcast and the same abort, and the
                // top-up never completed. Advancing to `Broadcast` and
                // waiting matches what the `Broadcast` arm below already
                // does with the identical signal.
                //
                // `MaybeSent` is however ALSO what the broadcaster reports
                // for a genuinely rejected transaction: `DapiBroadcaster`
                // classifies every failure that way by construction, and the
                // SPV broadcaster only reaches `Rejected` on `NotConnected`.
                // So the advance above cannot be read as evidence the tx is
                // live, and the expiry of the bounded wait that follows it is
                // translated back into the same `TransactionBroadcastUnconfirmed`
                // an immediate failure reports.
                //
                // A DEFINITE `Rejected` is scoped to the attempt that
                // produced it, exactly as on the `Broadcast` arm below: with
                // the production `SpvBroadcaster` it is reachable only from
                // an unstarted client and dash-spv's zero-connected-peers
                // check, so it means "*this* send never left the device". It
                // is not a statement about the row. A lock sits at `Built`
                // after a SUCCESSFUL broadcast too — the app killed between
                // the send and the status advance is the very case this arm
                // exists for — so the original may be in a mempool or already
                // mined, and the record may already carry its proof. The
                // rejection is therefore handled here rather than returned:
                // probe the local record once without waiting, and where a
                // conflict was sighted go on to the bounded wait, which is
                // the only path that can produce the sighting's verdict.
                //
                // What must NOT happen is the raw conversion. `Rejected`
                // becomes `TransactionBroadcast`, the FFI's definite-
                // rejection code 26, whose contract is that Core rejected the
                // transaction, the inputs' reservation was released, and a
                // rebuild is safe. Only the initial build path performs that
                // untrack-and-release; the resume keeps both the row and its
                // reservation, so a host honouring code 26 here would rebuild
                // from other UTXOs and create a SECOND asset lock beside a
                // possibly-live one. The non-terminal
                // `TransactionBroadcastUnconfirmed` is the contract that
                // matches what this arm actually knows: outcome unknown,
                // inputs still reserved, do not retry.
                let mut local_proof = None;
                let mut maybe_sent_reason = None;
                let mut undispatched = None;
                // The broadcaster cannot report whether it had side effects
                // until the await completes. Make the claim sticky before
                // entering it, so cancellation during or immediately after a
                // possible send cannot license cleanup of the inputs.
                dispatch_claim
                    .as_mut()
                    .expect("Built resumes hold a cleanup-exclusion claim")
                    .preserve_on_drop();
                match self.broadcaster.broadcast(&tx).await {
                    Ok(_) => {}
                    Err(BroadcastError::MaybeSent { reason }) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            reason = %reason,
                            "resume_asset_lock: re-broadcast of a Built lock returned an \
                             unknown outcome (the network may already hold this tx, or may \
                             have rejected it — the broadcaster cannot tell); advancing to \
                             Broadcast and waiting for proof under a bounded timeout"
                        );
                        maybe_sent_reason = Some(reason);
                    }
                    Err(rejected @ BroadcastError::Rejected { .. }) => {
                        match self
                            .read_with_policy(
                                *out_point,
                                read_policy,
                                self.wait_for_proof(out_point, Some(Duration::ZERO)),
                            )
                            .await
                        {
                            Ok(proof) => {
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch, but the local record already \
                                     holds finality — completing the resume from the local \
                                     proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(cancelled @ PlatformWalletError::FinalityCancelled(_)) => {
                                return Err(cancelled);
                            }
                            Err(probe_err) => {
                                // No proof, and this attempt never left the
                                // device. Without a sighting there is nothing
                                // this call can still learn — the `Broadcast`
                                // arm returns the same unknown-outcome error
                                // here, and for the same reason.
                                if input_conflict.is_none() {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %rejected,
                                        probe = %probe_err,
                                        "resume_asset_lock: re-broadcast of a Built lock \
                                         was rejected before dispatch and no local proof \
                                         exists — this attempt proves nothing about an \
                                         earlier send; leaving the row tracked at Built \
                                         and failing the resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked at \
                                                 Built after the re-broadcast was rejected \
                                                 before dispatch; an earlier broadcast may \
                                                 still be on the network: {rejected}"
                                            ),
                                        ),
                                    );
                                }
                                tracing::warn!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    probe = %probe_err,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch with an input conflict \
                                     sighted; entering the bounded proof wait, since the \
                                     sighting bounds the wait rather than replacing it and \
                                     its verdict is only readable afterwards"
                                );
                                undispatched = Some(rejected.to_string());
                            }
                        }
                    }
                }
                let proof = if let Some(proof) = local_proof {
                    // Held to the status advance for the same reason as the
                    // already-final arm above: this send never left the
                    // device and none will follow, but the row reads `Built`
                    // until then and its transaction is final, so a cleanup
                    // that removed it would free inputs that are spent.
                    proof
                } else {
                    // The status advance belongs to a send that actually
                    // dispatched. An attempt rejected before dispatch leaves
                    // the row exactly where it was, so the next resume
                    // re-sends the transaction instead of dropping into the
                    // `Broadcast` arm's wait for a send that never happened.
                    //
                    // The advance is conditional on the row still reading
                    // `Built`. It records "this send dispatched", nothing
                    // more; a concurrent resume that already carried the
                    // row to a proof-bearing status must not be regressed,
                    // and a `Consumed` tombstone laid down by an explicit
                    // funding flow while this resume was suspended must
                    // stay one — that case ends the resume here, as the
                    // consumed lock has nothing left to wait for.
                    if undispatched.is_none() {
                        if let Some(cs) = self
                            .advance_asset_lock_status_if(
                                out_point,
                                |current| *current == AssetLockStatus::Built,
                                AssetLockStatus::Broadcast,
                                None,
                            )
                            .await?
                        {
                            self.queue_asset_lock_changeset(cs);
                        }
                        drop(dispatch_claim.take());
                    }
                    // Every resumed lock waits under a deadline, and a
                    // sighting only shortens it. An accepted re-broadcast is
                    // evidence the transaction reached the network, never
                    // evidence it can still confirm — a sibling spending the
                    // same outpoint may confirm at any point after the
                    // pre-broadcast screen ran, and from that moment no proof
                    // for this transaction can ever arrive. Nothing inside the
                    // wait would notice: it wakes on lock events, re-reads the
                    // tracked funding transaction and looks up where that
                    // transaction was mined, never the sibling, so an unbounded
                    // wait started before that sibling confirmed never ends.
                    // The bound costs nothing — the row is left at `Broadcast`,
                    // so a proof that lands after the expiry is returned by the
                    // very next resume, straight from the record, without
                    // waiting at all.
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self
                        .read_with_policy(
                            *out_point,
                            read_policy,
                            self.wait_for_resumed_proof(out_point, bounded),
                        )
                        .await
                    {
                        Ok(proof) => proof,
                        Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                            // The wait has now given live synchronization its
                            // window, so the screen is re-read and what it says
                            // NOW decides. A conflict it still reports is the
                            // honest explanation for the expiry; one it has
                            // retracted meanwhile leaves the pre-existing
                            // outcome untouched.
                            if let Some(contested) =
                                self.input_conflict_verdict(out_point, read_policy).await
                            {
                                return Err(contested);
                            }
                            // A caller who chose its own bound is left exactly
                            // as it was, `FinalityTimeout` and all. Every
                            // re-typing below exists to keep an UNBOUNDED wait
                            // from hanging on a signal that cannot arrive, and
                            // that reason is absent the moment the caller
                            // named a deadline: the shielded seed pool reads
                            // `FinalityTimeout` as a pacing signal and resumes
                            // the lock later, so substituting a do-not-retry
                            // error for the bound it asked for would break a
                            // working flow to fix an unrelated one. The check
                            // comes FIRST because both translations below are
                            // reachable under an explicit timeout.
                            if timeout.is_some() {
                                return Err(expiry);
                            }
                            // The wait ran on a send that never dispatched, so
                            // the outcome of any earlier one is still unknown
                            // and the row is still tracked and reserved. That
                            // is the unknown-outcome contract, never the
                            // definite-rejection code the raw conversion would
                            // have produced.
                            if let Some(rejection) = undispatched {
                                return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                    format!(
                                        "asset lock {} remains tracked at Built after the \
                                         re-broadcast was rejected before dispatch and no \
                                         InstantSend/ChainLock proof arrived within {:?}; an \
                                         earlier attempt may still be on the network: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, rejection
                                    ),
                                ));
                            }
                            // The caller declined to name a bound, so the
                            // expiry is this policy's own and says nothing
                            // about the row: the transaction was dispatched,
                            // it is still tracked and reserved, and only the
                            // proof is missing. That is the unknown-outcome
                            // contract, the same one the `Broadcast` arm
                            // returns from the identical position.
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                match &maybe_sent_reason {
                                    Some(reason) => format!(
                                        "asset lock {} was re-broadcast with an unknown \
                                         outcome and no InstantSend/ChainLock proof arrived \
                                         within {:?}: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, reason
                                    ),
                                    None => format!(
                                        "asset lock {} was re-broadcast but no \
                                         InstantSend/ChainLock proof arrived within {:?}; \
                                         the lock remains tracked and resumable",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                                    ),
                                },
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Broadcast, None) => {
                // Defensive re-broadcast, then wait for proof — and, as on
                // the `Built` arm, not into a transport that cannot carry
                // the send. See `await_broadcast_ready`.
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await?;

                // A lock can sit at `Broadcast` across app restarts long
                // enough for its funding tx to be evicted from every mempool
                // (Core's default `-mempoolexpiry` is two weeks), or the
                // original broadcast may have reached no peers at all (SPV
                // connectivity gap). Once no node holds the tx, no IS/CL
                // proof can ever arrive and the wait below can only run out
                // its bound. A re-broadcast revives an evicted/undelivered
                // tx, so it is worth attempting before every wait.
                //
                // Best-effort for the AMBIGUOUS verdict only: `Broadcast`
                // records an attempt that was not definitely rejected before
                // dispatch; it does not prove network delivery. That or an
                // earlier attempt may still have reached a mempool or already
                // been mined — in which case the network reports "already
                // known" / "already in block chain", which the broadcaster
                // cannot distinguish from a real rejection and reports as
                // `MaybeSent`. We log that and proceed to `wait_for_proof`
                // rather than failing the resume on a tx that is actually
                // fine. If the tx really was mined, `wait_for_proof` resolves
                // immediately from the SPV/persisted record.
                //
                // Without a standing input conflict, a DEFINITE `Rejected`
                // ends the resume early — but it says NOTHING about the row,
                // and must not be read as one. A standing conflict only falls
                // through to the bounded proof wait when transport readiness
                // succeeded; after a readiness miss there is no live source
                // for a new proof, so the deferred retry owns that wait. The
                // local finality and conflict reads are refreshed before the
                // fast verdict, because already-queued finality can still land
                // while the transport is down. A lock can sit at `Broadcast`
                // while its transaction record carries an IS lock or a
                // chain-locked context, because
                // finality that arrives with no waiter active enriches the
                // record without advancing the tracked status
                // (`LockNotifyHandler` only wakes waiters, and
                // `enrich_from_record` upgrades only chain-locked records
                // on scan paths). So before surfacing the rejection, probe
                // the record once, without waiting — `wait_for_proof` with
                // a zero bound performs exactly one local record/persister
                // check and expires before touching the network. On the
                // canonical trigger (`catchUpStuckAssetLocks` resuming
                // rows at launch before SPV connects) that probe is the
                // difference between completing an already-final lock
                // entirely offline and failing it every launch until
                // connectivity returns.
                //
                // `Rejected` is scoped to the attempt that produced it. With
                // the production `SpvBroadcaster` it is reachable from
                // exactly two places, an unstarted client and dash-spv's
                // zero-connected-peers check (`spv/runtime.rs`), so it means
                // "*this* send never left the device" — not "the transaction
                // is not on the network". Any earlier attempt represented by
                // this row may still have succeeded, and its outcome is
                // untouched by a re-broadcast that never dispatched.
                //
                // So there is no untrack here. `catchUpStuckAssetLocks` runs
                // on every wallet load, selects `statusRaw < 2` (which
                // includes `Broadcast` = 1) and has no SPV-connected gate, so
                // dropping the row on this verdict deleted tracking for a
                // possibly-mined asset lock on an ordinary offline relaunch —
                // and reconstruction only re-inserts on a FRESH detection
                // event, which an already-recorded mined transaction never
                // produces again. The row stays exactly as it was; a later
                // resume, once SPV is connected, re-broadcasts and resolves
                // it normally.
                //
                // The error type follows the same logic. `Rejected` converts
                // to `TransactionBroadcast`, which the FFI surfaces as the
                // definite-rejection code: it promises the host that Core
                // rejected the transaction, that its inputs' reservation was
                // released, and that rebuilding is therefore safe. None of
                // that holds here — the row and its reservation are kept
                // precisely because the original may still confirm, so a host
                // honouring that contract would rebuild from other UTXOs and
                // create a SECOND asset lock beside a live one. The resume
                // fails as `TransactionBroadcastUnconfirmed` instead: outcome
                // unknown, inputs still reserved, do not retry.
                //
                // Nor is there a state on this path where non-dispatch of the
                // original send IS provable: a row can sit at `Built` after a
                // successful broadcast too (app killed between the send and
                // the status advance), which is precisely why the `Built` arm
                // above reaches the same verdict from the same position.
                let mut local_proof = None;
                if let Err(e) = self.broadcaster.broadcast(&tx).await {
                    if matches!(e, BroadcastError::Rejected { .. }) {
                        match self
                            .read_with_policy(
                                *out_point,
                                read_policy,
                                self.wait_for_proof(out_point, Some(Duration::ZERO)),
                            )
                            .await
                        {
                            Ok(proof) => {
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %e,
                                    "resume_asset_lock: defensive re-broadcast of a \
                                     Broadcast-status lock was rejected, but the \
                                     local record already holds finality — \
                                     completing the resume from the local proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(cancelled @ PlatformWalletError::FinalityCancelled(_)) => {
                                return Err(cancelled);
                            }
                            Err(probe_err) => {
                                if input_conflict.is_some() {
                                    if transport_missed.load(Ordering::Relaxed) {
                                        if let Some(contested) = self
                                            .input_conflict_verdict(out_point, read_policy)
                                            .await
                                        {
                                            if matches!(
                                                contested,
                                                PlatformWalletError::FinalityCancelled(_)
                                            ) {
                                                return Err(contested);
                                            }
                                            tracing::warn!(
                                                outpoint = %out_point,
                                                error = %e,
                                                probe = %probe_err,
                                                "resume_asset_lock: defensive re-broadcast was \
                                                 rejected after transport readiness was missed; \
                                                 the refreshed conflict still stands, so returning \
                                                 it immediately and leaving the next proof wait to \
                                                 the deferred retry"
                                            );
                                            return Err(contested);
                                        }

                                        // `input_conflict_verdict` suppresses code 48 when
                                        // finality or a settled row became visible during its
                                        // fresh read. Prefer the proof already attached to the
                                        // row, then repeat the zero-duration local probe: a
                                        // record can become final inside the verdict's own
                                        // persister fallback, after that probe missed it.
                                        let attached_proof = {
                                            let wm = self
                                                .read_with_policy(*out_point, read_policy, async {
                                                    Ok(self.wallet_manager.read().await)
                                                })
                                                .await?;
                                            wm.get_wallet_info(&self.wallet_id)
                                                .and_then(|info| {
                                                    info.tracked_asset_locks.get(out_point)
                                                })
                                                .and_then(|lock| lock.proof.clone())
                                        };
                                        match attached_proof {
                                            Some(proof) => local_proof = Some(proof),
                                            None => match self
                                                .read_with_policy(
                                                    *out_point,
                                                    read_policy,
                                                    self.wait_for_proof(out_point, Some(Duration::ZERO)),
                                                )
                                                .await
                                            {
                                                Ok(proof) => local_proof = Some(proof),
                                                Err(
                                                    refresh_err
                                                    @ PlatformWalletError::FinalityTimeout(_),
                                                ) => {
                                                    tracing::warn!(
                                                        outpoint = %out_point,
                                                        error = %e,
                                                        probe = %probe_err,
                                                        refresh = %refresh_err,
                                                        "resume_asset_lock: defensive re-broadcast \
                                                         was rejected after transport readiness was \
                                                         missed, but the refreshed conflict no longer \
                                                         stands and no reportable local proof is \
                                                         available; preserving the Broadcast row and \
                                                         returning an unknown outcome"
                                                    );
                                                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                                        format!(
                                                            "asset lock {out_point} remains tracked after the \
                                                             defensive re-broadcast was rejected before dispatch; \
                                                             an earlier attempt may still be on the network: {e}"
                                                        ),
                                                    ));
                                                }
                                                Err(refresh_err) => return Err(refresh_err),
                                            },
                                        }
                                    } else {
                                        tracing::warn!(
                                            outpoint = %out_point,
                                            error = %e,
                                            probe = %probe_err,
                                            "resume_asset_lock: defensive re-broadcast of a \
                                             Broadcast-status lock was rejected before dispatch \
                                             with an input conflict sighted over a ready transport; \
                                             entering the bounded proof wait so live synchronization \
                                             can settle the lock before the conflict verdict is re-read"
                                        );
                                    }
                                } else {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %e,
                                        probe = %probe_err,
                                        "resume_asset_lock: defensive re-broadcast of a \
                                         Broadcast-status lock was rejected before \
                                         dispatch and no local proof exists — this \
                                         attempt never left the device, which proves \
                                         nothing about any earlier attempt; leaving \
                                         the row tracked at Broadcast and failing the \
                                         resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked after the \
                                                 defensive re-broadcast was rejected before \
                                                 dispatch; an earlier attempt may still be on \
                                                 the network: {e}"
                                            ),
                                        ),
                                    );
                                }
                            }
                        }
                    } else {
                        tracing::debug!(
                            outpoint = %out_point,
                            error = %e,
                            "resume_asset_lock: defensive re-broadcast of a \
                             Broadcast-status lock returned an unknown outcome (likely \
                             already in a mempool or mined); proceeding to wait \
                             for proof"
                        );
                    }
                }
                // The send is done and this arm records nothing about it (the
                // row is already at `Broadcast`), so the dispatch window ends
                // here; everything below only waits.
                drop(dispatch_claim.take());

                // Bounded like the `Built` arm, and for the same reason. This
                // arm is only entered on a RESUME, i.e. for a transaction
                // whose earlier broadcast window already failed to produce a
                // proof — so "finality is only a matter of time", the premise
                // that justifies the unbounded `wait_for_proof(None)` on the
                // initial funding path, does not hold here. The `None` this
                // receives from `resume_asset_lock(.., None)` (and from the
                // FFI's `timeout_secs == 0`) drove an unbounded `Notify` loop
                // under `runtime().block_on(...)`, which pins the calling host
                // thread permanently rather than merely delaying a result.
                //
                // The bound costs nothing: the row is left at `Broadcast`, so
                // a proof that lands after the expiry is picked up by the very
                // next resume — `wait_for_resumed_proof` returns it on its
                // first iteration, straight from the record, without waiting
                // at all.
                //
                // Callers that supplied their own timeout keep their exact
                // semantics, `FinalityTimeout` and all: `or` is the identity
                // on `Some`, and the re-typing below is gated on the caller
                // having asked for an unbounded wait. The shielded seed pool
                // reads `FinalityTimeout` as a pacing signal, so re-typing it
                // for everyone would break a working flow to fix another.
                let proof = if let Some(proof) = local_proof {
                    proof
                } else {
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self
                        .read_with_policy(
                            *out_point,
                            read_policy,
                            self.wait_for_resumed_proof(out_point, bounded),
                        )
                        .await
                    {
                        Ok(proof) => proof,
                        Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                            // Same reading as the `Built` arm: the wait gave
                            // live synchronization its window, so the screen
                            // is re-read afterwards and a conflict that still
                            // stands explains the expiry.
                            if let Some(contested) =
                                self.input_conflict_verdict(out_point, read_policy).await
                            {
                                return Err(contested);
                            }
                            if timeout.is_some() {
                                return Err(expiry);
                            }
                            let reason = format!(
                                "asset lock {} is tracked as broadcast but no \
                                 InstantSend/ChainLock proof arrived within {:?}; the \
                                 lock remains tracked and resumable",
                                out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            );
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                reason,
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked, _) => {
                // Already have a proof — validate / upgrade if stale.
                let proof = existing_proof.ok_or_else(|| {
                    PlatformWalletError::AssetLockProofWait(format!(
                        "Asset lock {} is marked as {:?} but has no proof attached",
                        out_point, status
                    ))
                })?;
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::RecoveredFromChain, _) => {
                // Reconstructed from a chain-locked record after a
                // restore — Platform-side consumption is unknown. An
                // explicit resume is allowed to try consuming it:
                // Platform rejects an already-spent outpoint with a
                // typed error, and a genuinely unspent lock is real
                // recoverable value. The reconstruction path only
                // assigns this status alongside a chain proof — at
                // creation for records already finalized, or via
                // `enrich_from_record` when finality arrives later
                // (non-final detections enter as
                // `Broadcast`/`InstantSendLocked` and take those arms,
                // re-broadcast included, until then) — so the proof is
                // present by construction; the `None` arm is a
                // defensive fallback for a row whose persisted proof
                // was lost, and its wait resolves from the already
                // chain-locked record rather than blocking on new
                // network events.
                //
                // That last part is a "by construction" argument, and it
                // holds only while the chain-locked record is still
                // reachable — the same lost-state accident that produced a
                // proof-less `RecoveredFromChain` row could equally have
                // taken the record with it, and then only the mined-height
                // lookup `wait_for_resumed_proof` makes can still place the
                // transaction; when it cannot either, the wait would block
                // forever on `Notify`. The bound is free where the argument
                // holds (the wait returns from the record on its first
                // iteration, before any deadline is consulted) and closes the
                // case where it doesn't, so it is applied for uniformity with
                // the two arms above. No
                // re-typing here: nothing was broadcast on this path, so
                // `FinalityTimeout` is the honest verdict.
                let proof = match existing_proof {
                    Some(proof) => proof,
                    None => {
                        let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                        // Chain-only: the status asserts a ChainLock proof, so
                        // an InstantSend record does not settle it. It comes
                        // straight from the record, so the ChainLock wait
                        // still has the whole bound.
                        match self.wait_for_resumed_proof(out_point, bound).await {
                            Ok(dpp::prelude::AssetLockProof::Instant(_)) => {
                                self.upgrade_to_chain_lock_proof(out_point, bound).await
                            }
                            result => result,
                        }
                        .map_err(|error| match error {
                            PlatformWalletError::FinalityCancelled(_) => error.without_held_lock(),
                            other => other,
                        })?
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Consumed | AssetLockStatus::DrainCompleted, _) => {
                // Terminal tombstone — the asset lock was already
                // burned by a successful identity registration / top-up.
                // Retaining this state makes the typed distinction from
                // an unknown outpoint available before and after restart.
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
        };

        // 3. Advance status and attach proof. A `RecoveredFromChain`
        // entry keeps its status: the resume proved (or refreshed)
        // Core-side finality, which that status already asserts — it
        // proved nothing new about Platform-side consumption, so
        // advancing into `InstantSendLocked`/`ChainLocked` (which
        // consumers read as "in flight") would silently re-enter the
        // pending window and resurrect the false-"Pending" rendering
        // on every restored lock whose resume didn't end in a spend.
        // Consumption is recorded separately (`consume_asset_lock`)
        // when the credit output actually lands on Platform — and a
        // tombstone that landed while this resume was suspended wins:
        // `advance_asset_lock_status` refuses to overwrite `Consumed`,
        // so the proof gathered here is never handed out for a lock the
        // wallet has already spent.
        let new_status = if status == AssetLockStatus::RecoveredFromChain {
            AssetLockStatus::RecoveredFromChain
        } else {
            match &proof {
                dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
            }
        };
        let cs = self
            .advance_asset_lock_status(out_point, new_status, Some(proof.clone()))
            .await?;
        self.queue_asset_lock_changeset(cs);
        drop(dispatch_claim.take());

        // 4. Re-derive the one-time credit-output derivation path. One read
        //    guard for the whole step: the re-derivation reads the funding
        //    account through the same `info`, so it must not take the lock
        //    again (a second `read()` under a live guard parks behind any
        //    queued writer, which then waits for this guard — a deadlock
        //    that froze a host's main thread for good).
        let path = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            self.rederive_credit_output_path(info, lock)?
        };

        Ok((proof, path))
    }

    /// Re-derive the one-time credit-output **derivation path** for a
    /// tracked asset lock.
    ///
    /// The credit output address was generated from a funding account
    /// (identity registration, top-up, etc.). This method finds that
    /// address in the funding account's address pool and retrieves
    /// its derivation path — the path is what the caller hands to a
    /// `key_wallet::signer::Signer` when later consuming the credit
    /// output on Platform.
    ///
    /// The private key itself is never derived here: the wallet's root
    /// xpriv is not in-process for `ExternalSignable` wallets, and the
    /// signer-based architecture doesn't need it — the signer owns
    /// derivation end-to-end.
    ///
    /// Synchronous and lock-free by design: `info` is the wallet info the
    /// caller already holds a wallet-manager guard for (and `lock` is
    /// borrowed from it). Re-acquiring `wallet_manager` in here would be a
    /// recursive read on tokio's fair `RwLock` — it parks behind any queued
    /// writer while the caller's guard keeps that writer waiting.
    fn rederive_credit_output_path(
        &self,
        info: &PlatformWalletInfo,
        lock: &TrackedAssetLock,
    ) -> Result<DerivationPath, PlatformWalletError> {
        use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        // 1. Extract the credit output from the AssetLockPayload.
        let payload = lock
            .transaction
            .special_transaction_payload
            .as_ref()
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "Transaction has no special transaction payload".to_string(),
                )
            })?;
        let asset_lock_payload = match payload {
            TransactionPayload::AssetLockPayloadType(p) => p,
            _ => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Transaction payload is not an AssetLockPayload".to_string(),
                ));
            }
        };
        let credit_output = asset_lock_payload.credit_outputs.first().ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "AssetLockPayload has no credit outputs".to_string(),
            )
        })?;

        // 2. Get the address from the credit output's script_pubkey.
        let address = DashAddress::from_script(&credit_output.script_pubkey, self.sdk.network)
            .map_err(|e| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Failed to derive address from credit output script: {}",
                    e
                ))
            })?;

        // 3. Find the derivation path in the funding account, through the
        //    caller's guard (see the method doc: never re-lock here).
        let wi = &info.core_wallet;
        let funding_account = match lock.funding_type {
            AssetLockFundingType::IdentityRegistration => {
                wi.accounts.identity_registration.as_ref()
            }
            // An index of 2^31 or above names no top-up account.
            AssetLockFundingType::IdentityTopUp => ChildIndex::new(lock.identity_index)
                .ok()
                .and_then(|index| wi.accounts.identity_topup.get(&index)),
            AssetLockFundingType::IdentityTopUpNotBound => {
                wi.accounts.identity_topup_not_bound.as_ref()
            }
            AssetLockFundingType::IdentityInvitation => wi.accounts.identity_invitation.as_ref(),
            AssetLockFundingType::AssetLockAddressTopUp => {
                wi.accounts.asset_lock_address_topup.as_ref()
            }
            AssetLockFundingType::AssetLockShieldedAddressTopUp => {
                wi.accounts.asset_lock_shielded_address_topup.as_ref()
            }
        };

        let funding_account = funding_account.ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(format!(
                "Funding account {:?} not found for re-derivation",
                lock.funding_type
            ))
        })?;

        let derivation_path = funding_account
            .address_derivation_path(&address)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Address {} not found in funding account {:?}",
                    address, lock.funding_type
                ))
            })?;

        Ok(derivation_path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use dashcore::bls_sig_utils::BLSSignature;
    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use dashcore::prelude::CoreBlockHeight;
    use dashcore::{BlockHash, Network, OutPoint, Transaction, TxIn, Txid};
    use key_wallet::account::account_collection::AccountCollection;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::{Account, AccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
    use key_wallet::wallet::Wallet;
    use key_wallet_manager::WalletManager;
    use tokio::sync::{Notify, OwnedRwLockWriteGuard, RwLock};
    use tokio_util::sync::CancellationToken;

    use super::{
        FinalityReadPolicy, BROADCAST_TRANSPORT_READY_WAIT, DEFERRED_RESUME_TRANSPORT_WAIT,
    };
    use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
    use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::PlatformWalletError;
    use crate::test_support::{
        cold_mock_sdk_on_network_at, funded_wallet_manager, test_platform_wallet_manager,
        AlwaysMaybeSentBroadcaster, AlwaysRejectedBroadcaster, WalletSigner,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::orchestration::{
        AssetLockFunding, FundingResolution, ResolvedFunding,
    };
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
    use crate::AssetLockFundingType;

    /// Persistence stub that records every stored changeset so the test
    /// can replay the registration rounds the way the FFI load path does.
    #[derive(Default)]
    struct RecordingPersistence {
        stored: Mutex<Vec<PlatformWalletChangeSet>>,
    }

    /// Captures the exact transaction passed to the resumed `Built` branch.
    /// Recovery must never rebuild a replacement transaction/outpoint.
    ///
    /// `reject` reproduces the production `SpvBroadcaster` before it is
    /// connected: the send is recorded (it was attempted) and then refused
    /// with the DEFINITE `Rejected`, which on that broadcaster means only
    /// that this attempt never left the device.
    #[derive(Default)]
    struct RecordingBroadcaster {
        transactions: Mutex<Vec<Transaction>>,
        reject: bool,
    }

    #[async_trait]
    impl TransactionBroadcaster for RecordingBroadcaster {
        async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
            self.transactions
                .lock()
                .expect("recording broadcaster mutex")
                .push(transaction.clone());
            if self.reject {
                return Err(BroadcastError::Rejected {
                    reason: "simulated pre-send rejection".to_string(),
                });
            }
            Ok(transaction.txid())
        }
    }

    /// `Rejected` on every send — the production `SpvBroadcaster`'s verdict
    /// for an unstarted client — while counting the sends it was asked for.
    /// The count is what separates "completed from the local record" from
    /// "retried the broadcast until something worked".
    #[derive(Default)]
    struct CountingRejectedBroadcaster {
        sends: AtomicU32,
    }

    impl CountingRejectedBroadcaster {
        fn sends(&self) -> u32 {
            self.sends.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl TransactionBroadcaster for CountingRejectedBroadcaster {
        async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            Err(BroadcastError::Rejected {
                reason: "SPV broadcast not sent: client not started".to_string(),
            })
        }
    }

    impl PlatformWalletPersistence for RecordingPersistence {
        fn store(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.stored
                .lock()
                .expect("recording persistence mutex")
                .push(changeset);
            Ok(())
        }

        fn flush(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// Persistence stub that mutates the wallet manager from inside the N-th
    /// persister-backed record lookup, placing a change at an interleaving
    /// no test can otherwise reach.
    ///
    /// `wait_for_proof` reads the in-memory record under the wallet lock,
    /// DROPS that guard, and only then falls back to the persister — so a
    /// mutation applied here lands strictly after the probe's own read and
    /// strictly before whatever the caller reads next. That is the exact gap
    /// the verdict has to survive: finality (or a retraction) that becomes
    /// visible between the probe and the snapshot the verdict is built from.
    ///
    /// The lookup is synchronous, so the wallet is taken with `try_write` —
    /// sound precisely because no wallet guard is held across it.
    struct InterleavedPersistence {
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        hold_write: bool,
        record: Option<TransactionRecord>,
        held_write: Mutex<Option<OwnedRwLockWriteGuard<WalletManager<PlatformWalletInfo>>>>,
        /// Zero-based index of the persister lookup to mutate on.
        target_lookup: usize,
        lookups: std::sync::atomic::AtomicUsize,
        #[allow(clippy::type_complexity)]
        mutate:
            Mutex<Option<Box<dyn FnOnce(&mut WalletManager<PlatformWalletInfo>, WalletId) + Send>>>,
    }

    struct ReadCompletion(tokio::sync::Notify);

    impl std::task::Wake for ReadCompletion {
        fn wake(self: Arc<Self>) {
            self.0.notify_one();
        }
    }

    struct ReadGate {
        entered: tokio::sync::oneshot::Receiver<()>,
        release: std::sync::mpsc::Sender<()>,
    }

    impl ReadGate {
        fn new() -> (Self, impl FnOnce() + Send) {
            let (start, entered) = tokio::sync::oneshot::channel();
            let (release, proceed) = std::sync::mpsc::channel();
            (Self { entered, release }, move || {
                start.send(()).unwrap();
                let _ = proceed.recv();
            })
        }

        // Register a separate waker on the blocked read. Its next wake makes the
        // result available without letting the resume consume it before cancellation.
        async fn complete<F: std::future::Future>(self, mut wait: std::pin::Pin<&mut F>) {
            tokio::select! {
                _ = &mut wait => panic!("wait finished before the storage read"),
                result = self.entered => result.unwrap(),
            }
            let done = Arc::new(ReadCompletion(Notify::new()));
            let waker = std::task::Waker::from(done.clone());
            assert!(wait
                .as_mut()
                .poll(&mut std::task::Context::from_waker(&waker))
                .is_pending());
            self.release.send(()).unwrap();
            done.0.notified().await;
        }
    }

    impl InterleavedPersistence {
        fn new(
            wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
            wallet_id: WalletId,
            target_lookup: usize,
            mutate: impl FnOnce(&mut WalletManager<PlatformWalletInfo>, WalletId) + Send + 'static,
        ) -> Self {
            Self {
                wallet_manager,
                wallet_id,
                hold_write: false,
                record: None,
                held_write: Mutex::new(None),
                target_lookup,
                lookups: std::sync::atomic::AtomicUsize::new(0),
                mutate: Mutex::new(Some(Box::new(mutate))),
            }
        }

        fn fired(&self) -> bool {
            self.mutate.lock().expect("interleave mutex").is_none()
        }
    }

    impl PlatformWalletPersistence for InterleavedPersistence {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }

        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            _txid: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            let lookup = self
                .lookups
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if lookup == self.target_lookup {
                if let Some(mutate) = self.mutate.lock().expect("interleave mutex").take() {
                    let mut wm = loop {
                        if let Ok(guard) = self.wallet_manager.clone().try_write_owned() {
                            break guard;
                        }
                        std::thread::yield_now();
                    };
                    mutate(&mut wm, self.wallet_id);
                    if self.hold_write {
                        *self.held_write.lock().expect("held write mutex") = Some(wm);
                    }
                }
                return Ok(self.record.clone());
            }
            // This backend keeps no records of its own; the mutation above is
            // its whole purpose.
            Ok(None)
        }
    }

    /// File `record` into the wallet's BIP44 account 0 — the synchronous
    /// twin of `ConflictFixture::file_record`, for use from inside
    /// [`InterleavedPersistence`].
    fn insert_record(info: &mut PlatformWalletInfo, record: TransactionRecord) {
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .insert(record.txid, record);
    }

    #[tokio::test]
    async fn built_resume_rebroadcasts_original_and_typed_failures_do_not_broadcast() {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persistence = Arc::new(RecordingPersistence::default());
        let broadcaster = Arc::new(RecordingBroadcaster::default());
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster),
            WalletPersister::new(wallet_id, persistence),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction: transaction.clone(),
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Built,
                    proof: None,
                },
            );
        }

        let timed_out = manager
            .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof event should arrive");
        assert!(matches!(
            timed_out,
            PlatformWalletError::FinalityTimeout(actual) if actual == out_point
        ));
        {
            let broadcast = broadcaster
                .transactions
                .lock()
                .expect("recording broadcaster mutex");
            assert_eq!(broadcast.as_slice(), std::slice::from_ref(&transaction));
            assert_eq!(broadcast[0].txid(), out_point.txid);
        }

        // The real consume path leaves a terminal tombstone. That gives a
        // same-process retry a truthful typed error, while a foreign outpoint
        // remains distinguishable as never tracked.
        let consumed_changeset = manager
            .consume_asset_lock(&out_point)
            .await
            .expect("consume tracked lock");
        assert_eq!(
            consumed_changeset
                .asset_locks
                .get(&out_point)
                .expect("consumed snapshot")
                .status,
            AssetLockStatus::Consumed
        );
        {
            let wm = wallet_manager.read().await;
            assert_eq!(
                wm.get_wallet_info(&wallet_id)
                    .expect("wallet")
                    .tracked_asset_locks
                    .get(&out_point)
                    .expect("consumed tombstone")
                    .status,
                AssetLockStatus::Consumed
            );
        }
        manager.finality_cancel.cancel();
        let consumed = manager
            .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("consumed lock must fail");
        assert!(matches!(
            consumed,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == out_point
        ));

        let foreign = OutPoint::new(Txid::all_zeros(), 7);
        let unknown = manager
            .resume_asset_lock(&foreign, Some(Duration::from_millis(10)))
            .await
            .expect_err("foreign outpoint must fail");
        assert!(matches!(
            unknown,
            PlatformWalletError::AssetLockNotTracked(actual) if actual == foreign
        ));
        assert_eq!(
            broadcaster
                .transactions
                .lock()
                .expect("recording broadcaster mutex")
                .len(),
            1,
            "terminal/foreign failures must not trigger another broadcast"
        );
    }

    /// Builds a tracked `Built`-status lock on a funded wallet and resumes it
    /// through `broadcaster`, returning the resume error and the lock's status
    /// afterwards. Shared by the two ambiguity/rejection cases below.
    ///
    /// The manager and signer come back too, so a caller can attempt a second
    /// build on the SAME wallet — the only way to observe from outside that
    /// the funding inputs are still reserved.
    async fn resume_built_lock_with(
        broadcaster: Arc<dyn TransactionBroadcaster>,
    ) -> (
        PlatformWalletError,
        AssetLockStatus,
        AssetLockManager<dyn TransactionBroadcaster>,
        WalletSigner,
    ) {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster,
            WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityTopUp,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction,
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityTopUp,
                        identity_index: 4,
                        amount: 1_000_000,
                        status: AssetLockStatus::Built,
                        proof: None,
                    },
                );
        }

        let error = manager
            .resume_asset_lock(&out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof event should arrive in either case");
        let status = wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("lock stays tracked")
            .status
            .clone();
        (error, status, manager, signer)
    }

    /// An AMBIGUOUS re-broadcast must not end the resume. A lock sitting at
    /// `Built` whose transaction was in fact already broadcast (app killed
    /// between the send and the status advance) draws `MaybeSent` on every
    /// retry, so failing on it pinned the lock at `Built` forever and the
    /// top-up could never complete. It must advance to `Broadcast` and go on
    /// to wait for the proof — here, until the 10ms test timeout.
    #[tokio::test]
    async fn built_resume_survives_an_ambiguous_rebroadcast_and_advances() {
        let (error, status, ..) =
            resume_built_lock_with(Arc::new(AlwaysMaybeSentBroadcaster)).await;

        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "resume must reach the proof wait, not fail on the broadcast: {error:?}"
        );
        assert_eq!(
            status,
            AssetLockStatus::Broadcast,
            "an ambiguous re-broadcast must still advance the lock, or every \
             later pass repeats the same broadcast and the same failure"
        );
    }

    /// A DEFINITE rejection also fails the resume, but as an UNKNOWN
    /// outcome — never as the definite-rejection contract.
    ///
    /// `Rejected` is scoped to the attempt that produced it: the production
    /// `SpvBroadcaster` reaches it only from an unstarted client and the
    /// zero-connected-peers check, so it means "this send never left the
    /// device". A row sits at `Built` after a SUCCESSFUL broadcast too (the
    /// app killed between the send and the status advance), so an earlier
    /// send may be in a mempool or already mined. `TransactionBroadcast` —
    /// the FFI's code 26 — would tell the host that Core rejected the
    /// transaction, that its inputs' reservation was released and that a
    /// rebuild is safe; the resume releases nothing and keeps the row, so a
    /// host honouring that would build a SECOND asset lock beside a
    /// possibly-live one. Only the initial build path, which does untrack
    /// and release, may emit 26.
    #[tokio::test]
    async fn built_resume_of_a_rejected_rebroadcast_reports_an_unknown_outcome() {
        let (error, status, manager, signer) =
            resume_built_lock_with(Arc::new(AlwaysRejectedBroadcaster)).await;

        let PlatformWalletError::TransactionBroadcastUnconfirmed(reason) =
            error.dispatched_source()
        else {
            panic!(
                "a rejection that never dispatched must not be reported as a \
                 definite rejection, whose contract is that the inputs were \
                 released and a rebuild is safe: {error:?}"
            );
        };
        assert!(
            reason.contains("rejected before dispatch"),
            "the failure must name the undispatched send: {reason}"
        );
        assert_eq!(
            status,
            AssetLockStatus::Built,
            "a send that never dispatched must leave the row resumable at \
             Built, with its inputs still reserved"
        );

        // "Inputs still reserved" is half of the contract the non-terminal
        // verdict promises, and the status alone does not carry it: a resume
        // that kept the row at `Built` while releasing its reservation would
        // satisfy every assertion above and still hand the host exactly what
        // the definite-rejection code was rejected for — a wallet whose funds
        // look free for a rebuild while a possibly-live asset lock holds them.
        // A second build on the same wallet is what tells the two apart. The
        // fixture funds one UTXO, so the reservation leaves nothing to select
        // and the build fails with the typed shortfall rather than any
        // unrelated error.
        let rebuild = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityTopUp,
                4,
                &signer,
            )
            .await;
        assert!(
            matches!(
                rebuild,
                Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
            ),
            "the rejected resume must keep the funding reservation, leaving a \
             same-wallet rebuild zero available funds, got {rebuild:?}"
        );
    }

    /// A lazily-created `IdentityTopUp` funding account must survive a
    /// restart. Its persisted registration round (account xpub + pool
    /// snapshot) is the ONLY record the load path can rebuild the account
    /// from — the `account_registrations` / `account_address_pools`
    /// changeset fields are not replayed by `apply_changeset` — so
    /// without it, `resume_asset_lock` on a relaunched wallet fails at
    /// `rederive_credit_output_path` ("Funding account IdentityTopUp not
    /// found for re-derivation") and the already-broadcast top-up is
    /// stranded.
    #[tokio::test]
    async fn topup_credit_output_path_rederives_after_restart() {
        const TOPUP_INDEX: u32 = 7;

        // --- Session 1: build a top-up asset lock. This lazily creates
        // the IdentityTopUp{7} account and must persist its registration.
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persistence = Arc::new(RecordingPersistence::default());
        // The mock SDK network must match the testnet wallet fixture:
        // `rederive_credit_output_path` decodes the credit-output address
        // against `sdk.network`.
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = AssetLockManager::new(
            Arc::clone(&sdk),
            wallet_manager,
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(
                wallet_id,
                Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
            ),
        );
        let (tx, path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityTopUp,
                TOPUP_INDEX,
                &signer,
            )
            .await
            .expect("build top-up asset lock");

        let topup_account_type = AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(TOPUP_INDEX),
        };
        let registrations: Vec<crate::changeset::AccountRegistrationEntry> = {
            let stored = persistence.stored.lock().expect("recording mutex");
            assert!(
                stored.iter().any(|cs| cs
                    .account_address_pools
                    .iter()
                    .any(|p| p.account_type == topup_account_type && !p.addresses.is_empty())),
                "the lazily-created top-up account must persist a non-empty \
                 initial address-pool snapshot"
            );
            stored
                .iter()
                .flat_map(|cs| cs.account_registrations.iter().cloned())
                .collect()
        };
        assert!(
            registrations
                .iter()
                .any(|r| r.account_type == topup_account_type),
            "the lazily-created top-up account must persist an \
             AccountRegistrationEntry, got {registrations:?}"
        );

        // --- "Restart": rebuild the wallet the way the FFI load path
        // does (`build_wallet_start_state`) — an external-signable
        // Wallet holding ONLY the persisted account registrations (pool
        // windows regenerate deterministically from each account xpub) —
        // and re-track the lock from its persisted row.
        let mut accounts = AccountCollection::new();
        for reg in &registrations {
            let account = Account::from_xpub(
                Some(wallet_id),
                reg.account_type,
                reg.account_xpub,
                Network::Testnet,
            )
            .expect("Account::from_xpub");
            accounts.insert(account).expect("insert restored account");
        }
        let restored_wallet = Wallet::new_external_signable(Network::Testnet, wallet_id, accounts);
        let mut restored_info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: ManagedWalletInfo::from_wallet(&restored_wallet, 0),
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let out_point = OutPoint::new(tx.txid(), 0);
        let lock = TrackedAssetLock {
            operation_id: None,
            shielded_recipient: None,
            out_point,
            transaction: tx,
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityTopUp,
            identity_index: TOPUP_INDEX,
            amount: 1_000_000,
            status: AssetLockStatus::Built,
            proof: None,
        };
        restored_info
            .tracked_asset_locks
            .insert(out_point, lock.clone());

        let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let restored_id = wm
            .insert_wallet(restored_wallet, restored_info)
            .expect("insert restored wallet");
        assert_eq!(
            restored_id, wallet_id,
            "external-signable restore must keep the persisted wallet id"
        );

        let restored_manager = AssetLockManager::new(
            sdk,
            Arc::new(RwLock::new(wm)),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, persistence as Arc<dyn PlatformWalletPersistence>),
        );
        // Re-derive under a held read guard while a writer is queued behind
        // it — the shape `resume_asset_lock` step 4 runs in. tokio's
        // `RwLock` is fair, so a second `read()` inside the guard would park
        // behind that writer forever; the re-derivation must therefore
        // never take the lock itself.
        let queued_writer = {
            use std::future::Future;

            let wallet_manager = Arc::clone(&restored_manager.wallet_manager);
            let guard = restored_manager.wallet_manager.read().await;
            let mut writer = Box::pin(async move {
                let _w = wallet_manager.write().await;
            });
            // Queue the writer deterministically: poll it once by hand. The
            // read guard above is live, so the poll must return `Pending`
            // with the writer parked in the lock's queue — no scheduler
            // timing (`yield_now`) involved.
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(
                writer.as_mut().poll(&mut cx).is_pending(),
                "the writer must queue behind the held read guard"
            );
            let info = guard
                .get_wallet_info(&wallet_id)
                .expect("restored wallet info");
            let rederived = restored_manager
                .rederive_credit_output_path(info, &lock)
                .expect(
                    "credit-output path must re-derive from the persisted \
                     IdentityTopUp account after a restart",
                );
            assert_eq!(
                rederived, path,
                "re-derived credit-output path must match the build-time path"
            );
            writer
        };
        tokio::time::timeout(Duration::from_secs(5), queued_writer)
            .await
            .expect("the queued writer must acquire the lock once the guard drops");

        // End to end through the call site the deadlock lived at: drive
        // `resume_asset_lock` itself while a writer repeatedly contends for
        // the wallet-manager lock. Step 4 holds a read guard across the
        // re-derivation, so any `read().await` reintroduced inside that
        // block parks behind a queued writer that in turn waits for the
        // guard — the permanent freeze this fix removed. A settled
        // chain-proof row is used so the resume reaches step 4 without a
        // network wait.
        {
            let chain_proof = dpp::prelude::AssetLockProof::Chain(
                dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                    core_chain_locked_height: 1_234,
                    out_point,
                },
            );
            {
                let mut wm = restored_manager.wallet_manager.write().await;
                let tracked = wm
                    .get_wallet_info_mut(&wallet_id)
                    .expect("wallet info")
                    .tracked_asset_locks
                    .get_mut(&out_point)
                    .expect("tracked lock");
                tracked.status = AssetLockStatus::ChainLocked;
                tracked.proof = Some(chain_proof);
            }

            let contend = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let writer = {
                let wallet_manager = Arc::clone(&restored_manager.wallet_manager);
                let contend = Arc::clone(&contend);
                tokio::spawn(async move {
                    while contend.load(std::sync::atomic::Ordering::Relaxed) {
                        {
                            let _w = wallet_manager.write().await;
                        }
                        tokio::task::yield_now().await;
                    }
                })
            };

            let (_proof, resumed_path) = tokio::time::timeout(
                Duration::from_secs(10),
                restored_manager.resume_asset_lock(&out_point, Some(Duration::from_millis(10))),
            )
            .await
            .expect(
                "resume_asset_lock must complete while a writer contends for \
                 the wallet-manager lock",
            )
            .expect("a chain-locked lock resumes from its own proof");
            assert_eq!(
                resumed_path, path,
                "the resumed credit-output path must match the build-time path"
            );

            contend.store(false, std::sync::atomic::Ordering::Relaxed);
            tokio::time::timeout(Duration::from_secs(5), writer)
                .await
                .expect("the contending writer must finish")
                .expect("writer task");
        }
    }

    // -----------------------------------------------------------------
    // Input-conflict screen (double-spent asset locks)
    // -----------------------------------------------------------------

    /// Everything the input-conflict tests need: a funded wallet, a built
    /// asset-lock transaction over its spendable UTXO, its outpoint, and a
    /// manager whose broadcaster records every send so a test can prove
    /// the screen fired *before* the (re-)broadcast rather than after it.
    struct ConflictFixture {
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        manager: AssetLockManager<RecordingBroadcaster>,
        broadcaster: Arc<RecordingBroadcaster>,
        transaction: Transaction,
        out_point: OutPoint,
        /// Kept so a test can attempt a REBUILD: the wallet's whole balance
        /// rides on the one UTXO this fixture's transaction spends, so a
        /// rebuild that fails at input selection is direct proof the funding
        /// reservation is still held.
        signer: crate::test_support::WalletSigner,
        /// The handle `LockNotifyHandler` fires on IS/ChainLock events, so
        /// a test can wake an in-flight proof wait the way the live wallet
        /// does.
        lock_notify: Arc<Notify>,
    }

    impl ConflictFixture {
        async fn new() -> Self {
            Self::with_broadcaster(RecordingBroadcaster::default()).await
        }

        /// The same fixture whose (re-)broadcast is refused before dispatch,
        /// the way an app-launch catch-up resume meets an SPV client that
        /// has not connected yet.
        async fn rejecting() -> Self {
            Self::with_broadcaster(RecordingBroadcaster {
                reject: true,
                ..Default::default()
            })
            .await
        }

        async fn with_broadcaster(broadcaster: RecordingBroadcaster) -> Self {
            Self::with_broadcaster_and_persistence(broadcaster, |_, _| {
                Arc::new(RecordingPersistence::default())
            })
            .await
        }

        /// The fixture wired to a caller-supplied persistence backend, built
        /// from the wallet handle so an interleaving stub can reach back into
        /// the wallet it is going to mutate.
        async fn with_broadcaster_and_persistence(
            broadcaster: RecordingBroadcaster,
            persistence: impl FnOnce(
                Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
                WalletId,
            ) -> Arc<dyn PlatformWalletPersistence>,
        ) -> Self {
            let (wallet_manager, wallet_id, _generation, signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let broadcaster = Arc::new(broadcaster);
            let sdk = Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .expect("mock sdk"),
            );
            let lock_notify = Arc::new(Notify::new());
            let manager = AssetLockManager::new(
                sdk,
                Arc::clone(&wallet_manager),
                wallet_id,
                Arc::clone(&lock_notify),
                Arc::clone(&broadcaster),
                WalletPersister::new(
                    wallet_id,
                    persistence(Arc::clone(&wallet_manager), wallet_id),
                ),
            );
            let (transaction, _path) = manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    4,
                    &signer,
                )
                .await
                .expect("build asset lock");
            let out_point = OutPoint::new(transaction.txid(), 0);
            Self {
                wallet_manager,
                wallet_id,
                manager,
                broadcaster,
                transaction,
                out_point,
                signer,
                lock_notify,
            }
        }

        /// Attempt a fresh asset-lock build over the same wallet. The funded
        /// fixture holds exactly one spendable UTXO, so this can only succeed
        /// once that UTXO's reservation has been released.
        async fn rebuild(&self) -> Result<(), PlatformWalletError> {
            self.manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    5,
                    &self.signer,
                )
                .await
                .map(|_| ())
        }

        /// The single outpoint the asset-lock transaction spends — the one
        /// a rescan-resurrected UTXO would have handed it a second time.
        fn funded_input(&self) -> OutPoint {
            self.transaction
                .input
                .first()
                .expect("asset lock spends at least one input")
                .previous_output
        }

        async fn track(
            &self,
            status: AssetLockStatus,
            proof: Option<dpp::prelude::AssetLockProof>,
        ) {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered");
            info.tracked_asset_locks.insert(
                self.out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point: self.out_point,
                    transaction: self.transaction.clone(),
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 4,
                    amount: 1_000_000,
                    status,
                    proof,
                },
            );
        }

        /// Park the wallet's applied-chainlock watermark at `height`
        /// without running the promotion pass, so restored rows keep the
        /// pre-chainlock context they were persisted with.
        async fn set_chain_lock_boundary(&self, height: CoreBlockHeight) {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered");
            info.core_wallet.metadata.last_applied_chain_lock = Some(ChainLock {
                block_height: height,
                block_hash: BlockHash::all_zeros(),
                signature: BLSSignature::from([0u8; 96]),
            });
        }

        /// File `record` in the wallet's BIP44 account by direct map
        /// insertion. Going through the detection pipeline instead would
        /// route the record by relevance and, for a chainlocked context,
        /// evict it again under the default `keep-finalized-transactions`
        /// build — the scan under test reads `transaction_history()`, so
        /// the record has to actually be there.
        async fn file_record(&self, record: TransactionRecord) {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered");
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(record.txid, record);
        }

        /// Route `tx` through the wallet's real transaction pipeline at
        /// `context` — the same `check_core_transaction` path SPV drives,
        /// relevance routing, record bookkeeping and all. `file_record`
        /// bypasses that machinery, so only this can exercise how the
        /// wallet reacts to an observation rather than to a record.
        async fn observe(&self, tx: &Transaction, context: TransactionContext) {
            let mut wm = self.wallet_manager.write().await;
            wm.check_transaction_in_all_wallets(tx, context, true, true)
                .await;
        }

        /// Move the wallet's view of the chain to `height`, the way
        /// processing a block does.
        async fn advance_tip(&self, height: CoreBlockHeight) {
            let mut wm = self.wallet_manager.write().await;
            wm.get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered")
                .update_last_processed_height(height);
        }

        /// Prime the screen's session memory directly, the way the load
        /// seeder or a prior resume would.
        async fn remember_conflict(&self, spender: Txid, height: u32) {
            let wm = self.manager.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .expect("wallet must remain registered");
            info.observed_input_conflicts
                .lock()
                .expect("test cache")
                .insert(
                    self.funded_input(),
                    crate::wallet::platform_wallet::ObservedInputConflict { spender, height },
                );
        }

        /// Remove `txid`'s record from the wallet's BIP44 account, the way
        /// `apply_chain_lock`'s promotion-eviction does under the default
        /// `keep-finalized-transactions = OFF` build.
        async fn evict_record(&self, txid: Txid) {
            let mut wm = self.manager.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered");
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .remove(&txid);
        }

        fn broadcast_count(&self) -> usize {
            self.broadcaster
                .transactions
                .lock()
                .expect("recording broadcaster mutex")
                .len()
        }
    }

    /// Wrap `transaction` as a history record filed against BIP44 account 0.
    fn record_for(transaction: Transaction, context: TransactionContext) -> TransactionRecord {
        TransactionRecord::new(
            transaction,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_resume_keep_reservations_and_resume_with_a_fresh_manager() {
        let persistence = Arc::new(RecordingPersistence::default());
        let fixture = ConflictFixture::with_broadcaster_and_persistence(
            RecordingBroadcaster::default(),
            |_, _| persistence.clone(),
        )
        .await;
        fixture.track(AssetLockStatus::Broadcast, None).await;
        let cs = fixture
            .manager
            .advance_asset_lock_status(&fixture.out_point, AssetLockStatus::Broadcast, None)
            .await
            .expect("snapshot broadcast row");
        fixture.manager.queue_asset_lock_changeset(cs);
        fixture.manager.persister.flush().expect("persist row");
        let wait = fixture.manager.resume_asset_lock(&fixture.out_point, None);
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        fixture.manager.finality_cancel.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .expect("cancel wakes resume")
            .expect_err("cancelled");
        assert!(
            matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point)
        );
        {
            let wm = fixture.wallet_manager.read().await;
            let row = wm
                .get_wallet_info(&fixture.wallet_id)
                .unwrap()
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("still tracked");
            assert_eq!(row.status, AssetLockStatus::Broadcast);
            assert!(row.proof.is_none());
        }
        assert!(matches!(
            fixture.rebuild().await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ));
        fixture
            .manager
            .persister
            .flush()
            .expect("flush after cancel");
        let persisted = {
            let stored = persistence.stored.lock().unwrap();
            let changes = stored
                .iter()
                .filter_map(|cs| cs.asset_locks.as_ref())
                .collect::<Vec<_>>();
            assert!(changes
                .iter()
                .all(|cs| !cs.removed.contains(&fixture.out_point)));
            changes
                .iter()
                .rev()
                .find_map(|cs| cs.asset_locks.get(&fixture.out_point))
                .unwrap()
                .clone()
        };
        assert_eq!(persisted.status, AssetLockStatus::Broadcast);
        assert!(persisted.proof.is_none());
        fixture
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&fixture.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .insert(
                fixture.out_point,
                TrackedAssetLock {
                    operation_id: persisted.operation_id,
                    out_point: persisted.out_point,
                    transaction: persisted.transaction,
                    account_index: persisted.account_index,
                    funding_type: persisted.funding_type,
                    identity_index: persisted.identity_index,
                    amount: persisted.amount_duffs,
                    status: persisted.status,
                    proof: persisted.proof,
                    shielded_recipient: persisted.shielded_recipient,
                },
            );
        let fresh = AssetLockManager::new(
            Arc::clone(&fixture.manager.sdk),
            Arc::clone(&fixture.wallet_manager),
            fixture.wallet_id,
            Arc::clone(&fixture.lock_notify),
            Arc::clone(&fixture.broadcaster),
            fixture.manager.persister.clone(),
        )
        .with_finality_cancel(tokio_util::sync::CancellationToken::new().child_token());
        let resumed = fresh.resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point: fixture.out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::IdentityRegistration,
            4,
            None,
            &fixture.signer,
            None,
        );
        tokio::pin!(resumed);
        assert!(futures::poll!(&mut resumed).is_pending());
        fixture
            .file_record(record_for(
                fixture.transaction.clone(),
                chain_locked_at(1_500),
            ))
            .await;
        fixture.lock_notify.notify_waiters();
        let resolution = tokio::time::timeout(Duration::from_secs(1), resumed)
            .await
            .expect("finality wakes new manager")
            .expect("resume succeeds");
        assert!(matches!(
            resolution,
            FundingResolution::Resolved(ResolvedFunding {
                proof: dpp::prelude::AssetLockProof::Chain(_),
                ..
            })
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_give_a_replacement_wallet_manager_fresh_finality_tokens() {
        let (old, old_id) = test_platform_wallet_manager().await;
        let old_wallet = old.get_wallet(&old_id).await.unwrap();
        old.cancel_pending_asset_lock_waits();
        assert!(old_wallet.asset_locks().finality_cancel.is_cancelled());
        let (fresh, fresh_id) = test_platform_wallet_manager().await;
        let fresh_wallet = fresh.get_wallet(&fresh_id).await.unwrap();
        assert!(!fresh_wallet.asset_locks().finality_cancel.is_cancelled());
        assert!(fresh.shutdown().await.all_clean());
        assert!(fresh_wallet.asset_locks().finality_cancel.is_cancelled());
        assert!(old.shutdown().await.all_clean());
    }

    struct MissedReadinessBroadcaster;

    struct BudgetExhaustingBroadcaster {
        cancel: CancellationToken,
        cancel_on_broadcast: bool,
        rejected: bool,
        sends: AtomicU32,
    }

    #[async_trait]
    impl TransactionBroadcaster for BudgetExhaustingBroadcaster {
        async fn wait_until_ready(&self, timeout: Duration) -> bool {
            tokio::time::sleep(timeout).await;
            true
        }

        async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            if self.cancel_on_broadcast {
                self.cancel.cancel();
            }
            if self.rejected {
                return Err(BroadcastError::Rejected {
                    reason: "test transport rejected before dispatch".to_owned(),
                });
            }
            Ok(transaction.txid())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_distinguish_exhausted_readiness_budget_from_explicit_zero_probe() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for timeout in [Duration::from_secs(5), Duration::ZERO] {
                for cancelled in [true, false] {
                    for rejected in [true, false] {
                        let broadcaster = Arc::new(BudgetExhaustingBroadcaster {
                            cancel: CancellationToken::new(),
                            cancel_on_broadcast: cancelled,
                            rejected,
                            sends: AtomicU32::new(0),
                        });
                        let mut fixture =
                            tracked_lock_at(broadcaster.clone(), status.clone()).await;
                        fixture.file_unconfirmed_funding_record().await;
                        fixture.manager.finality_cancel = broadcaster.cancel.clone();
                        let error = fixture
                            .manager
                            .resume_asset_lock(&fixture.out_point, Some(timeout))
                            .await
                            .expect_err("no proof arrives");
                        if cancelled && !timeout.is_zero() {
                            assert!(
                                matches!(error,
                                    PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point
                                ),
                                "{status:?}, {timeout:?}, rejected={rejected}: {error:?}"
                            );
                        } else if rejected {
                            assert!(
                                matches!(
                                    error,
                                    PlatformWalletError::TransactionBroadcastUnconfirmed(_)
                                ),
                                "{error:?}"
                            );
                        } else {
                            assert!(
                                matches!(error,
                                    PlatformWalletError::FinalityTimeout(op) if op == fixture.out_point
                                ),
                                "{status:?}, {timeout:?}: {error:?}"
                            );
                        }
                        assert_eq!(broadcaster.sends.load(Ordering::SeqCst), 1);
                        let expected = if rejected {
                            status.clone()
                        } else {
                            AssetLockStatus::Broadcast
                        };
                        assert_eq!(fixture.status().await, Some(expected));
                        assert!(!fixture.retry_deferred());
                    }
                }
            }
        }
    }

    struct PausedBroadcast {
        finish: Notify,
        rejected: bool,
        sends: AtomicU32,
    }

    #[async_trait]
    impl TransactionBroadcaster for PausedBroadcast {
        async fn wait_until_ready(&self, timeout: Duration) -> bool {
            tokio::time::sleep(timeout).await;
            true
        }

        async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            self.finish.notified().await;
            if self.rejected {
                Err(BroadcastError::Rejected {
                    reason: "not dispatched".to_owned(),
                })
            } else {
                Ok(transaction.txid())
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_preserve_caller_policy_when_proof_arrives_during_broadcast() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for timeout in [Duration::ZERO, Duration::from_secs(5)] {
                for rejected in [false, true] {
                    let broadcaster = Arc::new(PausedBroadcast {
                        finish: Notify::new(),
                        rejected,
                        sends: AtomicU32::new(0),
                    });
                    let fixture = tracked_lock_at(broadcaster.clone(), status.clone()).await;
                    fixture.file_unconfirmed_funding_record().await;
                    let wait = fixture
                        .manager
                        .resume_asset_lock(&fixture.out_point, Some(timeout));
                    tokio::pin!(wait);
                    assert!(futures::poll!(&mut wait).is_pending());
                    tokio::time::advance(timeout).await;
                    assert!(futures::poll!(&mut wait).is_pending());
                    assert_eq!(broadcaster.sends.load(Ordering::SeqCst), 1);
                    {
                        let mut wm = fixture.wallet_manager.write().await;
                        let info = wm.get_wallet_info_mut(&fixture.wallet_id).unwrap();
                        let tx = info.tracked_asset_locks[&fixture.out_point]
                            .transaction
                            .clone();
                        insert_record(info, record_for(tx, chain_locked_at(1_500)));
                    }
                    fixture.manager.finality_cancel.cancel();
                    broadcaster.finish.notify_one();
                    let result = wait.await;
                    let (proof, _) = result.expect("ready proof wins cancellation");
                    assert!(matches!(proof, dpp::prelude::AssetLockProof::Chain(p)
                        if p.out_point == fixture.out_point && p.core_chain_locked_height == 1_500));
                    assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
                    assert!(!fixture.retry_deferred());
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cancelled_resume_claim_after_rejected_broadcast() {
        let broadcaster = Arc::new(PausedBroadcast {
            finish: Notify::new(),
            rejected: true,
            sends: AtomicU32::new(0),
        });
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        fixture.file_unconfirmed_funding_record().await;
        let wait = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(5)));
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(futures::poll!(&mut wait).is_pending());
        assert_eq!(broadcaster.sends.load(Ordering::SeqCst), 1);
        assert!(fixture
            .manager
            .untrack_asset_lock(&fixture.out_point)
            .await
            .removed
            .is_empty());
        fixture.manager.finality_cancel.cancel();
        broadcaster.finish.notify_one();
        assert!(
            matches!(wait.await, Err(PlatformWalletError::FinalityCancelled(Some(op)))
            if op == fixture.out_point)
        );
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
        assert!(fixture
            .manager
            .untrack_asset_lock(&fixture.out_point)
            .await
            .removed
            .is_empty());
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
        assert!(!fixture.retry_deferred());
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_observed_proof_claim_when_initial_read_cancels() {
        assert_observed_proof_claim_survives_cancellation(0).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_observed_proof_claim_when_rejected_read_cancels() {
        assert_observed_proof_claim_survives_cancellation(1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_observed_proof_claim_when_conflicted_wait_cancels() {
        assert_observed_proof_claim_survives_cancellation(2).await;
    }

    async fn assert_observed_proof_claim_survives_cancellation(target_lookup: usize) {
        for interrupt_status_write in [false, true] {
            let mut fixture = ConflictFixture::rejecting().await;
            fixture.track(AssetLockStatus::Built, None).await;
            if target_lookup == 2 {
                fixture
                    .file_record(record_for(
                        transaction_spending(fixture.funded_input()),
                        confirmed_at(1_234),
                    ))
                    .await;
            }
            let (gate, enter) = ReadGate::new();
            let mut persistence = InterleavedPersistence::new(
                fixture.wallet_manager.clone(),
                fixture.wallet_id,
                target_lookup,
                move |_, _| enter(),
            );
            persistence.record = Some(record_for(
                fixture.transaction.clone(),
                chain_locked_at(1_500),
            ));
            persistence.hold_write = interrupt_status_write;
            let persistence = Arc::new(persistence);
            fixture.manager.persister =
                WalletPersister::new(fixture.wallet_id, persistence.clone());
            let mut resume = Box::pin(
                fixture
                    .manager
                    .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(5))),
            );
            gate.complete(resume.as_mut()).await;
            fixture.manager.finality_cancel.cancel();
            if interrupt_status_write {
                // The proof is observed, but the status write cannot acquire the wallet.
                assert!(futures::poll!(&mut resume).is_pending());
                assert!(persistence.held_write.lock().unwrap().is_some());
                drop(resume);
                persistence.held_write.lock().unwrap().take();
            } else {
                let (proof, _) = resume.await.expect("observed proof wins cancellation");
                assert!(matches!(proof, dpp::prelude::AssetLockProof::Chain(p)
                    if p.out_point == fixture.out_point && p.core_chain_locked_height == 1_500));
            }
            assert!(persistence.fired());
            assert_eq!(fixture.broadcast_count(), usize::from(target_lookup != 0));
            let expected_status = if interrupt_status_write {
                AssetLockStatus::Built
            } else {
                AssetLockStatus::ChainLocked
            };
            {
                let wm = fixture.wallet_manager.read().await;
                let lock = &wm
                    .get_wallet_info(&fixture.wallet_id)
                    .unwrap()
                    .tracked_asset_locks[&fixture.out_point];
                assert_eq!(lock.status, expected_status);
                assert_eq!(lock.proof.is_none(), interrupt_status_write);
            }
            assert!(
                fixture
                    .manager
                    .untrack_asset_lock(&fixture.out_point)
                    .await
                    .removed
                    .is_empty(),
                "observed finality must exclude rejection cleanup"
            );
            assert_eq!(
                fixture
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet_info(&fixture.wallet_id)
                    .unwrap()
                    .tracked_asset_locks[&fixture.out_point]
                    .status,
                expected_status
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_apply_caller_policy_to_initial_ready_proof() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for timeout in [Duration::ZERO, Duration::from_secs(5)] {
                let broadcaster = Arc::new(RecordingBroadcaster::default());
                let fixture = tracked_lock_at(broadcaster.clone(), status.clone()).await;
                {
                    let mut wm = fixture.wallet_manager.write().await;
                    let info = wm.get_wallet_info_mut(&fixture.wallet_id).unwrap();
                    let tx = info.tracked_asset_locks[&fixture.out_point]
                        .transaction
                        .clone();
                    insert_record(info, record_for(tx, chain_locked_at(1_500)));
                }
                fixture.manager.finality_cancel.cancel();
                let result = fixture
                    .manager
                    .resume_asset_lock(&fixture.out_point, Some(timeout))
                    .await;
                let (proof, _) = result.expect("ready proof wins cancellation");
                assert!(matches!(proof, dpp::prelude::AssetLockProof::Chain(p)
                    if p.out_point == fixture.out_point && p.core_chain_locked_height == 1_500));
                assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
                assert!(broadcaster.transactions.lock().unwrap().is_empty());
                assert!(!fixture.retry_deferred());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cancelled_resume_claim_during_conflict_wait() {
        // The waiter caches its persister miss; lookup 3 is the conflict verdict.
        for target_lookup in [2, 3] {
            let mut fixture = ConflictFixture::rejecting().await;
            fixture.track(AssetLockStatus::Built, None).await;
            fixture
                .file_record(record_for(
                    transaction_spending(fixture.funded_input()),
                    confirmed_at(1_234),
                ))
                .await;
            let cancel = fixture.manager.finality_cancel.clone();
            let persistence = Arc::new(InterleavedPersistence::new(
                fixture.wallet_manager.clone(),
                fixture.wallet_id,
                target_lookup,
                move |_, _| cancel.cancel(),
            ));
            fixture.manager.persister =
                WalletPersister::new(fixture.wallet_id, persistence.clone());
            let error = fixture
                .manager
                .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(5)))
                .await
                .expect_err("cancelled in the post-rejection proof wait");
            assert!(persistence.fired());
            assert!(
                matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point)
            );
            assert_eq!(fixture.broadcast_count(), 1);
            assert!(fixture
                .manager
                .untrack_asset_lock(&fixture.out_point)
                .await
                .removed
                .is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_exhausted_resume_when_persister_cancels_during_the_final_poll() {
        assert_cancelled_during_resume_lookup(false, 1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_exhausted_resume_when_rejected_probe_cancels() {
        assert_cancelled_during_resume_lookup(true, 1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_exhausted_resume_when_conflict_probe_cancels() {
        assert_cancelled_during_resume_lookup(false, 2).await;
    }

    async fn assert_cancelled_during_resume_lookup(rejected: bool, target_lookup: usize) {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for timeout in [Duration::ZERO, Duration::from_secs(5)] {
                let cancel = CancellationToken::new();
                let broadcaster = Arc::new(BudgetExhaustingBroadcaster {
                    cancel: cancel.clone(),
                    cancel_on_broadcast: false,
                    rejected,
                    sends: AtomicU32::new(0),
                });
                let mut fixture = tracked_lock_at(broadcaster, status.clone()).await;
                fixture.manager.finality_cancel = cancel.clone();
                let (gate, enter) = ReadGate::new();
                let out_point = fixture.out_point;
                let persistence = Arc::new(InterleavedPersistence::new(
                    fixture.wallet_manager.clone(),
                    fixture.wallet_id,
                    target_lookup,
                    move |wm, id| {
                        let info = wm.get_wallet_info_mut(&id).unwrap();
                        let tx = info.tracked_asset_locks[&out_point].transaction.clone();
                        insert_record(info, record_for(tx, TransactionContext::Mempool));
                        enter();
                    },
                ));
                fixture.manager.persister =
                    WalletPersister::new(fixture.wallet_id, persistence.clone());
                let wait = fixture
                    .manager
                    .resume_asset_lock(&fixture.out_point, Some(timeout));
                tokio::pin!(wait);
                gate.complete(wait.as_mut()).await;
                cancel.cancel();
                let error = wait.await.expect_err("no proof arrives");
                assert!(persistence.fired());
                if !timeout.is_zero() {
                    assert!(
                        matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point),
                        "{error:?}"
                    );
                } else if rejected {
                    assert!(
                        matches!(
                            error,
                            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
                        ),
                        "{error:?}"
                    );
                } else {
                    assert!(
                        matches!(error, PlatformWalletError::FinalityTimeout(op) if op == fixture.out_point),
                        "{error:?}"
                    );
                }
                let expected = if rejected {
                    status.clone()
                } else {
                    AssetLockStatus::Broadcast
                };
                assert_eq!(fixture.status().await, Some(expected));
                assert!(!fixture.retry_deferred());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_conflict_snapshot_while_writer_holds_wallet_after_probe() {
        for policy in [FinalityReadPolicy::Probe, FinalityReadPolicy::Wait] {
            let mut fixture = tracked_lock_at(
                Arc::new(MissedReadinessBroadcaster),
                AssetLockStatus::Broadcast,
            )
            .await;
            let (gate, enter) = ReadGate::new();
            let mut persistence = InterleavedPersistence::new(
                fixture.wallet_manager.clone(),
                fixture.wallet_id,
                0,
                move |_, _| enter(),
            );
            persistence.hold_write = true;
            let persistence = Arc::new(persistence);
            fixture.manager.persister =
                WalletPersister::new(fixture.wallet_id, persistence.clone());
            let wait = fixture
                .manager
                .input_conflict_verdict(&fixture.out_point, policy);
            tokio::pin!(wait);
            gate.complete(wait.as_mut()).await;
            assert!(futures::poll!(&mut wait).is_pending());
            assert!(persistence.fired());
            assert!(persistence.held_write.lock().unwrap().is_some());
            fixture.manager.finality_cancel.cancel();
            assert!(matches!(futures::poll!(&mut wait),
            std::task::Poll::Ready(Some(PlatformWalletError::FinalityCancelled(Some(op))))
            if op == fixture.out_point));
        }
    }

    #[async_trait]
    impl TransactionBroadcaster for MissedReadinessBroadcaster {
        async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
            Ok(transaction.txid())
        }

        async fn wait_until_ready(&self, _timeout: Duration) -> bool {
            false
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_transport_readiness_immediately() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        let wait = fixture.manager.resume_asset_lock(&fixture.out_point, None);
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        fixture.manager.finality_cancel.cancel();
        assert!(matches!(futures::poll!(&mut wait),
            std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op))))
                if op == fixture.out_point));
        assert!(broadcaster.attempts().is_empty());
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
        assert!(!fixture.retry_deferred());
    }

    #[tokio::test(start_paused = true)]
    async fn should_release_deferred_membership_immediately_on_cancel() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        fixture.manager.resume_when_transport_ready(
            fixture.out_point,
            AssetLockStatus::Built,
            None,
        );
        tokio::task::yield_now().await;
        assert!(fixture.retry_deferred());
        fixture.manager.finality_cancel.cancel();
        tokio::task::yield_now().await;
        assert!(!fixture.retry_deferred());
        assert!(broadcaster.attempts().is_empty());
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cleanup_exclusion_when_finality_arrives_in_the_conflict_probe() {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        for promote_during_probe in [false, true] {
            let mut fixture = ConflictFixture::rejecting().await;
            fixture.track(AssetLockStatus::Built, None).await;
            fixture
                .file_record(record_for(
                    transaction_spending(fixture.funded_input()),
                    confirmed_at(1_234),
                ))
                .await;
            let tx = fixture.transaction.clone();
            let final_record = record_for(tx.clone(), chain_locked_at(1_200));
            let mut persistence = InterleavedPersistence::new(
                fixture.wallet_manager.clone(),
                fixture.wallet_id,
                3,
                move |wm, id| {
                    let info = wm.get_wallet_info_mut(&id).unwrap();
                    if promote_during_probe {
                        let txid = tx.txid();
                        insert_record(info, record_for(tx, confirmed_at(1_200)));
                        info.apply_chain_lock(ChainLock {
                            block_height: 1_220,
                            block_hash: BlockHash::all_zeros(),
                            signature: BLSSignature::from([0u8; 96]),
                        });
                        let account = info
                            .core_wallet
                            .accounts
                            .standard_bip44_accounts
                            .get(&ChildIndex::ZERO)
                            .unwrap();
                        assert!(account.transaction_is_finalized(&txid));
                        #[cfg(not(feature = "keep-finalized-transactions"))]
                        assert!(!account.transactions().contains_key(&txid));
                    } else {
                        insert_record(info, record_for(tx, chain_locked_at(1_200)));
                    }
                },
            );
            if !promote_during_probe {
                persistence.record = Some(final_record.clone());
            }
            let persistence = Arc::new(persistence);
            fixture.manager.persister =
                WalletPersister::new(fixture.wallet_id, persistence.clone());
            let error = fixture
                .manager
                .resume_asset_lock(&fixture.out_point, Some(Duration::ZERO))
                .await
                .unwrap_err();
            assert!(persistence.fired());
            assert!(
                matches!(error, PlatformWalletError::FinalityTimeout(op) if op == fixture.out_point)
            );
            assert!(fixture
                .manager
                .untrack_asset_lock(&fixture.out_point)
                .await
                .removed
                .is_empty());
            if promote_during_probe {
                fixture.file_record(final_record).await;
            }
            let (proof, _) = fixture
                .manager
                .resume_asset_lock(&fixture.out_point, Some(Duration::ZERO))
                .await
                .unwrap();
            assert!(
                matches!(proof, dpp::prelude::AssetLockProof::Chain(p) if p.core_chain_locked_height == 1_200)
            );
            assert_eq!(fixture.broadcast_count(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_the_foreground_status_read_after_missing_readiness() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let mut fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        let (gate, enter) = ReadGate::new();
        let mut storage = InterleavedPersistence::new(
            fixture.wallet_manager.clone(),
            fixture.wallet_id,
            1,
            move |_, _| enter(),
        );
        storage.hold_write = true;
        let storage = Arc::new(storage);
        fixture.manager.persister = WalletPersister::new(fixture.wallet_id, storage.clone());
        let wait = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::ZERO));
        tokio::pin!(wait);
        gate.complete(wait.as_mut()).await;
        assert!(futures::poll!(&mut wait).is_pending());
        assert_eq!(broadcaster.attempts().len(), 1);
        fixture.manager.finality_cancel.cancel();
        let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut wait) else {
            panic!("cancelled status read must return while the wallet is locked");
        };
        assert!(matches!(error.dispatched_source(),
            PlatformWalletError::FinalityCancelled(Some(op)) if *op == fixture.out_point));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(error.held_asset_lock(), None);
        assert!(!fixture.retry_deferred());
        storage.held_write.lock().unwrap().take();
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_a_deferred_status_read_behind_a_writer() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(1));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        let guard = fixture.wallet_manager.write().await;
        fixture.manager.resume_when_transport_ready(
            fixture.out_point,
            AssetLockStatus::Built,
            None,
        );
        tokio::task::yield_now().await;
        assert!(broadcaster.ready.load(Ordering::SeqCst));
        assert!(fixture.retry_deferred());
        fixture.manager.finality_cancel.cancel();
        tokio::task::yield_now().await;
        assert!(!fixture.retry_deferred());
        assert!(broadcaster.attempts().is_empty());
        drop(guard);
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cleanup_exclusion_after_uncertain_resume_errors() {
        for conflicted in [false, true] {
            let fixture = ConflictFixture::rejecting().await;
            fixture.track(AssetLockStatus::Built, None).await;
            if conflicted {
                fixture
                    .file_record(record_for(
                        transaction_spending(fixture.funded_input()),
                        confirmed_at(1_234),
                    ))
                    .await;
            }
            let error = fixture
                .manager
                .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(5)))
                .await
                .unwrap_err();
            if conflicted {
                assert!(matches!(
                    error,
                    PlatformWalletError::AssetLockInputContested { .. }
                ));
            } else {
                assert!(matches!(
                    error,
                    PlatformWalletError::TransactionBroadcastUnconfirmed(_)
                ));
            }
            assert!(fixture
                .manager
                .untrack_asset_lock(&fixture.out_point)
                .await
                .removed
                .is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cancelled_resume_claim_during_readiness() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for timeout in [None, Some(Duration::from_secs(5))] {
                let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
                let fixture = tracked_lock_at(broadcaster.clone(), status.clone()).await;
                let wait = fixture
                    .manager
                    .resume_asset_lock(&fixture.out_point, timeout);
                tokio::pin!(wait);
                assert!(futures::poll!(&mut wait).is_pending());
                fixture.manager.finality_cancel.cancel();
                assert!(matches!(wait.await,
                    Err(PlatformWalletError::FinalityCancelled(Some(op))) if op == fixture.out_point));
                assert!(fixture
                    .manager
                    .untrack_asset_lock(&fixture.out_point)
                    .await
                    .removed
                    .is_empty());
                assert_eq!(fixture.status().await, Some(status.clone()));
                assert!(broadcaster.attempts().is_empty());
                assert!(!fixture.retry_deferred());
            }
        }
    }

    struct CancellingReadiness {
        token: CancellationToken,
        ready: bool,
    }

    #[async_trait]
    impl TransactionBroadcaster for CancellingReadiness {
        async fn wait_until_ready(&self, _: Duration) -> bool {
            self.token.cancel();
            self.ready
        }

        async fn broadcast(&self, _: &Transaction) -> Result<Txid, BroadcastError> {
            panic!("cancelled readiness must not dispatch");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cancelled_resume_claim_on_final_readiness_poll() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            for ready in [false, true] {
                let token = CancellationToken::new();
                let mut fixture = tracked_lock_at(
                    Arc::new(CancellingReadiness {
                        token: token.clone(),
                        ready,
                    }),
                    status.clone(),
                )
                .await;
                fixture.manager.finality_cancel = token;
                let error = fixture
                    .manager
                    .resume_asset_lock(&fixture.out_point, None)
                    .await
                    .unwrap_err();
                assert!(
                    matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point)
                );
                assert!(fixture
                    .manager
                    .untrack_asset_lock(&fixture.out_point)
                    .await
                    .removed
                    .is_empty());
                assert_eq!(fixture.status().await, Some(status.clone()));
                assert!(!fixture.retry_deferred());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_cancelled_resume_claim_during_initial_probe() {
        let mut fixture = ConflictFixture::rejecting().await;
        fixture.track(AssetLockStatus::Built, None).await;
        let cancel = fixture.manager.finality_cancel.clone();
        fixture.manager.persister = WalletPersister::new(
            fixture.wallet_id,
            Arc::new(InterleavedPersistence::new(
                fixture.wallet_manager.clone(),
                fixture.wallet_id,
                0,
                move |_, _| cancel.cancel(),
            )),
        );
        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == fixture.out_point)
        );
        assert!(fixture
            .manager
            .untrack_asset_lock(&fixture.out_point)
            .await
            .removed
            .is_empty());
        assert!(matches!(
            fixture.rebuild().await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ));
        assert_eq!(fixture.broadcast_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_defer_another_resume_after_finality_cancellation() {
        let fixture =
            tracked_lock_at(Arc::new(MissedReadinessBroadcaster), AssetLockStatus::Built).await;
        let wait = fixture.manager.resume_asset_lock(&fixture.out_point, None);
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        fixture.manager.finality_cancel.cancel();
        assert!(
            matches!(wait.await, Err(PlatformWalletError::FinalityCancelled(Some(op))) if op == fixture.out_point)
        );
        assert!(
            !fixture.retry_deferred(),
            "cancelled requests must not schedule another broadcast"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_defer_after_cancellation_during_short_readiness_wait() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let fixture = tracked_lock_at(broadcaster, AssetLockStatus::Broadcast).await;
        let wait = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(5)));
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        fixture.manager.finality_cancel.cancel();
        assert!(wait.await.is_err());
        assert!(
            !fixture.retry_deferred(),
            "cancelled requests must not defer"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_run_deferred_attempt_after_cancellation() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(2));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        fixture.manager.resume_when_transport_ready(
            fixture.out_point,
            AssetLockStatus::Built,
            Some(Duration::from_secs(5)),
        );
        tokio::task::yield_now().await;
        assert!(fixture.retry_deferred());
        assert_eq!(broadcaster.readiness_budgets().len(), 1);
        fixture.manager.finality_cancel.cancel();
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
        assert!(
            broadcaster.attempts().is_empty(),
            "cancelled deferral must not broadcast"
        );
        assert!(!fixture.retry_deferred());
    }

    /// A distinct transaction that spends `spends`. Its txid falls out of
    /// the inputs, so it never collides with the asset lock's own.
    fn transaction_spending(spends: OutPoint) -> Transaction {
        Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: spends,
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        }
    }

    fn confirmed_at(height: u32) -> TransactionContext {
        TransactionContext::InBlock(BlockInfo::new(
            height,
            BlockHash::all_zeros(),
            1_700_000_000,
        ))
    }

    fn chain_locked_at(height: u32) -> TransactionContext {
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            height,
            BlockHash::all_zeros(),
            1_700_000_000,
        ))
    }

    /// The base case: a confirmed sibling spending the lock's input makes
    /// the resume end in the contested variant — the screen's one verdict,
    /// which carries no licence to discard the tracked lock. It arrives
    /// after the resume has run its course, not instead of it.
    #[tokio::test]
    async fn broadcast_resume_reports_a_contested_input_for_a_merely_in_block_spender() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a currently double-spent asset lock must fail, not wait");
        match error {
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input,
                spent_by,
                height,
            } => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(input, fixture.funded_input());
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
        assert_eq!(
            fixture.broadcast_count(),
            1,
            "the screen must not refuse the defensive re-broadcast — the \
             sighting may be restored evidence nothing can retract"
        );
    }

    /// Regression: a conflict sighting must never cost the lock a proof
    /// that has already arrived.
    ///
    /// The screen reads history the load path rebuilt from persisted rows,
    /// and such a record is never checked against the active chain — a
    /// wallet offline while the spender's block was reorganized out
    /// restores the sighting all the same, and no later event demotes a
    /// transaction that is absent from both the replacement chain and every
    /// mempool. Refusing to broadcast or wait on that evidence returned the
    /// contested verdict on every resume and every launch for a lock whose
    /// own funding transaction was sitting in history chain-locked, ready
    /// to settle. The resume must run and take the proof — which it now
    /// does before the transport is consulted at all, since the record is
    /// already final; the sighting must not stand in the way of that either.
    #[tokio::test]
    async fn a_standing_conflict_never_costs_the_lock_a_proof_that_has_arrived() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        // The unreconciled sighting.
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;
        // ... and the lock's own funding transaction, chain-locked: the
        // proof `wait_for_proof` resolves from without touching the network.
        fixture
            .file_record(record_for(
                fixture.transaction.clone(),
                chain_locked_at(1_500),
            ))
            .await;

        let (proof, _path) = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect("a lock whose own record is chain-locked must resume despite the sighting");
        match proof {
            dpp::prelude::AssetLockProof::Chain(chain) => {
                assert_eq!(chain.out_point, fixture.out_point);
                assert_eq!(chain.core_chain_locked_height, 1_500);
            }
            other => panic!("expected a ChainAssetLockProof, got {other:?}"),
        }
    }

    /// Regression: a `Built` row whose re-broadcast is refused before it
    /// dispatches must still take a proof that has already arrived.
    ///
    /// This is the launch catch-up shape: `catchUpStuckAssetLocks` resumes
    /// a restored row before SPV connects, where every send draws the
    /// DEFINITE `Rejected` (unstarted client / zero peers), while history
    /// carries both a restored spender of the lock's input and the lock's
    /// own chain-locked funding record. Returning the rejection there
    /// skipped the record entirely — an already-final lock failed on every
    /// launch until connectivity returned, and it failed as the FFI's code
    /// 26, whose released-reservation contract this path does not honour.
    /// The record is now read before a send is even considered, so this
    /// fixture's rejecting broadcaster is never reached; what the test still
    /// pins is that the standing sighting does not cost the lock the proof
    /// its own record already holds.
    #[tokio::test]
    async fn a_rejected_rebroadcast_of_a_conflicted_built_lock_still_takes_an_arrived_proof() {
        let fixture = ConflictFixture::rejecting().await;
        fixture.track(AssetLockStatus::Built, None).await;

        // The unreconciled sighting...
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;
        // ... and the lock's own funding transaction, chain-locked.
        fixture
            .file_record(record_for(
                fixture.transaction.clone(),
                chain_locked_at(1_500),
            ))
            .await;

        let (proof, _path) = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect(
                "a locally-proven lock must resume despite a rejected re-broadcast and a \
                 standing sighting",
            );
        match proof {
            dpp::prelude::AssetLockProof::Chain(chain) => {
                assert_eq!(chain.core_chain_locked_height, 1_500);
            }
            other => panic!("expected a ChainAssetLockProof, got {other:?}"),
        }
        assert_eq!(
            fixture
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::ChainLocked,
            "the resume must advance the row exactly as a waited-for proof would"
        );
        // Completing from a local proof releases nothing either: the lock is
        // settled and its inputs stay spent by it, so a rebuild must still
        // find no candidates.
        let rebuild = fixture.rebuild().await;
        assert!(
            matches!(
                rebuild,
                Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
            ),
            "a settled lock must keep its funding reservation, got {rebuild:?}"
        );
    }

    /// The same shape without a proof, over a broadcaster whose transport is
    /// ready: the rejection must not pre-empt the bounded wait the sighting
    /// exists to bound, and its expiry must be reported as the provisional
    /// contested verdict — never as the definite-rejection code 26, which
    /// promises a released reservation this path does not release.
    #[tokio::test]
    async fn a_rejected_rebroadcast_of_a_conflicted_built_lock_reports_the_contested_verdict() {
        let fixture = ConflictFixture::rejecting().await;
        fixture.track(AssetLockStatus::Built, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof exists, so the bounded wait must expire");
        match error {
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input,
                spent_by,
                height,
            } => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(input, fixture.funded_input());
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!(
                "a rejected re-broadcast must not pre-empt the sighting's bounded wait, \
                 and must never surface the released-reservation contract, got {other:?}"
            ),
        }
        assert_eq!(
            fixture.broadcast_count(),
            1,
            "the re-broadcast is still attempted — the sighting bounds the resume, it \
             never refuses it"
        );
        assert_eq!(
            fixture
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::Built,
            "a send rejected before dispatch must leave the row at Built"
        );

        // Exercise the independent defensive-Broadcast path on the second
        // resume. This models a later send whose outcome was not definitely
        // undispatched advancing the same retained row.
        fixture.track(AssetLockStatus::Broadcast, None).await;
        assert_eq!(
            fixture
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::Broadcast,
            "the second resume must start from the defensive Broadcast arm"
        );

        let second_started = tokio::time::Instant::now();
        let second_error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the standing conflict must keep bounding later resumes");
        let second_elapsed = second_started.elapsed();
        match second_error {
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input,
                spent_by,
                height,
            } => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(input, fixture.funded_input());
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!(
                "a rejected defensive re-broadcast must preserve the standing conflict's \
                 verdict across resumes, got {other:?}"
            ),
        }
        assert_eq!(
            fixture.broadcast_count(),
            2,
            "each resume still attempts its own re-broadcast before reporting the conflict"
        );
        assert!(
            second_elapsed >= Duration::from_millis(10),
            "a ready transport with a standing conflict must still enter the bounded proof wait"
        );

        // The retained status is only half the invariant. A row that is
        // resumable while its inputs are re-spendable is exactly the state
        // the release gate exists to prevent, and only a rebuild attempt can
        // prove the reservation is still held: the fixture's whole balance
        // rides on the one UTXO this lock spends, so a released reservation
        // would let this build succeed and put a second asset lock on the
        // wire beside the first.
        let rebuild = fixture.rebuild().await;
        assert!(
            matches!(
                rebuild,
                Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
            ),
            "the funding reservation must still be held after a rejected re-broadcast, \
             leaving a rebuild with zero spendable candidates, got {rebuild:?}"
        );
    }

    /// Regression: finality that lands BETWEEN the verdict's proof probe and
    /// the snapshot the verdict is built from must still outrank the
    /// standing sighting.
    ///
    /// This is the narrowest interleaving the decision has to survive, and
    /// the whole resume is driven through the public entry point to reach
    /// it. The funding record is filed from inside the probe's own persister
    /// lookup — after that probe has already read the in-memory map and
    /// missed, before anything else is read. Finality arriving that way
    /// never touches the tracked row (`LockNotifyHandler` wakes waiters
    /// without advancing a status), so the row still says `Broadcast` with
    /// no proof and the sibling is still sitting in history: reading the
    /// record and the row in two separate snapshots reported a locally final
    /// lock as contested.
    #[tokio::test]
    async fn finality_landing_between_the_probe_and_the_snapshot_outranks_the_conflict() {
        let funding_tx = Mutex::new(None);
        let interleave = Mutex::new(None);
        let fixture = ConflictFixture::with_broadcaster_and_persistence(
            RecordingBroadcaster::default(),
            |wallet_manager, wallet_id| {
                // The lock's own transaction is only known once the fixture
                // has built it, so the stub reads it back out of the shared
                // slot the fixture fills in below.
                let built = Arc::new(Mutex::new(None::<Transaction>));
                let handle = Arc::clone(&built);
                let stub = Arc::new(InterleavedPersistence::new(
                    wallet_manager,
                    wallet_id,
                    // Lookup 0 is the pre-transport local-finality probe's
                    // miss and lookup 1 is the expiring proof wait's own;
                    // lookup 2 is the verdict's probe, the gap under test.
                    2,
                    move |wm, wallet_id| {
                        let transaction = handle
                            .lock()
                            .expect("built transaction slot")
                            .clone()
                            .expect("fixture files the transaction before resuming");
                        let info = wm
                            .get_wallet_info_mut(&wallet_id)
                            .expect("wallet must remain registered");
                        insert_record(info, record_for(transaction, chain_locked_at(1_500)));
                    },
                ));
                *funding_tx.lock().expect("slot") = Some(built);
                *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
                stub as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        let funding_tx = funding_tx.lock().expect("slot").take().expect("slot set");
        let interleave = interleave.lock().expect("slot").take().expect("slot set");
        *funding_tx.lock().expect("built transaction slot") = Some(fixture.transaction.clone());

        fixture.track(AssetLockStatus::Broadcast, None).await;
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the proof arrives too late for this wait to return it");
        assert!(
            interleave.fired(),
            "the test proves nothing unless the finality actually landed inside the \
             verdict's probe"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a lock whose own record reached finality during the probe must not be \
             reported as contested on the strength of a sibling still sitting in \
             history — the caller keeps its expiry and the next resume returns the \
             proof, got {error:?}"
        );
        assert_eq!(
            fixture
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::Broadcast,
            "suppressing the verdict must leave the row exactly where it was"
        );
    }

    /// Regression: a ChainLock that lands in that same gap must outrank the
    /// sighting even though the promotion it performs takes the funding
    /// record away.
    ///
    /// Promotion is EVICTION under the default
    /// `keep-finalized-transactions = OFF` build: `apply_chain_lock` drops
    /// the record it has just promoted and keeps only its txid in the
    /// account's finalized set. A snapshot that asks the record alone
    /// therefore questions the one place finality no longer lives, and
    /// condemns a locally final lock on the strength of a sibling the same
    /// chainlock never buried. The chainlock here is applied for real —
    /// the funding transaction is filed in a block below the lock height and
    /// promoted by the wallet's own pass — so the eviction is the wallet's,
    /// not the test's. The sibling sits in a HIGHER block on purpose: the
    /// same pass must leave it standing, or there would be no conflict left
    /// to suppress and the test would pass on any code.
    #[tokio::test]
    async fn a_chainlock_evicting_the_funding_record_mid_verdict_outranks_the_conflict() {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let funding_tx = Mutex::new(None);
        let interleave = Mutex::new(None);
        let fixture = ConflictFixture::with_broadcaster_and_persistence(
            RecordingBroadcaster::default(),
            |wallet_manager, wallet_id| {
                let built = Arc::new(Mutex::new(None::<Transaction>));
                let handle = Arc::clone(&built);
                let stub = Arc::new(InterleavedPersistence::new(
                    wallet_manager,
                    wallet_id,
                    // Lookup 0 is the pre-transport local-finality probe's
                    // miss and lookup 1 is the expiring proof wait's own;
                    // lookup 2 is the verdict's probe, the gap under test.
                    2,
                    move |wm, wallet_id| {
                        let transaction = handle
                            .lock()
                            .expect("built transaction slot")
                            .clone()
                            .expect("fixture files the transaction before resuming");
                        let info = wm
                            .get_wallet_info_mut(&wallet_id)
                            .expect("wallet must remain registered");
                        insert_record(info, record_for(transaction, confirmed_at(1_200)));
                        info.apply_chain_lock(ChainLock {
                            block_height: 1_220,
                            block_hash: BlockHash::all_zeros(),
                            signature: BLSSignature::from([0u8; 96]),
                        });
                    },
                ));
                *funding_tx.lock().expect("slot") = Some(built);
                *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
                stub as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        let funding_tx = funding_tx.lock().expect("slot").take().expect("slot set");
        let interleave = interleave.lock().expect("slot").take().expect("slot set");
        *funding_tx.lock().expect("built transaction slot") = Some(fixture.transaction.clone());

        fixture.track(AssetLockStatus::Broadcast, None).await;
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the chainlock arrives too late for this wait to return a proof");
        assert!(
            interleave.fired(),
            "the test proves nothing unless the chainlock actually landed inside the \
             verdict's probe"
        );
        {
            let wm = fixture.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet must remain registered");
            let account = info
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0");
            #[cfg(not(feature = "keep-finalized-transactions"))]
            assert!(
                !account.transactions().contains_key(&fixture.out_point.txid),
                "the interleaving under test is promotion-EVICTION: a record still \
                 sitting in the map would leave the resident-record check able to \
                 answer, and the eviction path untested"
            );
            assert!(
                account.transaction_is_finalized(&fixture.out_point.txid),
                "the finalized-txid set is where the promotion leaves the finality, \
                 and the only trace of it the verdict can still read"
            );
            assert!(
                info.core_wallet
                    .transaction_history()
                    .iter()
                    .any(|record| record.txid != fixture.out_point.txid && record.is_confirmed()),
                "the sibling must survive the same chainlock, or there is no \
                 contested verdict left for the finality to suppress"
            );
        }
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a lock whose funding transaction was chainlocked during the probe must \
             not be reported as contested because the promotion evicted the record \
             that said so — the caller keeps its expiry and the next resume returns \
             the proof, got {error:?}"
        );
        assert_eq!(
            fixture
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::Broadcast,
            "suppressing the verdict must leave the row exactly where it was"
        );
    }

    /// The same precedence against a concurrent resume rather than against
    /// the record: two overlapping resumes run under different budgets, and
    /// the longer one attaches the proof and advances the row while the
    /// shorter one is expiring. Driven end to end, with the settling landing
    /// in the same probe-to-snapshot gap.
    #[tokio::test]
    async fn a_concurrent_resume_that_settled_the_lock_suppresses_the_contested_verdict() {
        let interleave = Mutex::new(None);
        let fixture = ConflictFixture::with_broadcaster_and_persistence(
            RecordingBroadcaster::default(),
            |wallet_manager, wallet_id| {
                let stub = Arc::new(InterleavedPersistence::new(
                    wallet_manager,
                    wallet_id,
                    // Lookup 0 is the pre-transport local-finality probe's
                    // miss and lookup 1 is the expiring proof wait's own;
                    // lookup 2 is the verdict's probe, the gap the settling
                    // has to land in.
                    2,
                    |wm, wallet_id| {
                        let info = wm
                            .get_wallet_info_mut(&wallet_id)
                            .expect("wallet must remain registered");
                        let (out_point, lock) = info
                            .tracked_asset_locks
                            .iter_mut()
                            .next()
                            .map(|(out_point, lock)| (*out_point, lock))
                            .expect("the lock under resume is tracked");
                        lock.status = AssetLockStatus::ChainLocked;
                        lock.proof = Some(dpp::prelude::AssetLockProof::Chain(
                            dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                                core_chain_locked_height: 1_500,
                                out_point,
                            },
                        ));
                    },
                ));
                *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
                stub as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        let interleave = interleave.lock().expect("slot").take().expect("slot set");

        fixture.track(AssetLockStatus::Broadcast, None).await;
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("this resume's own wait found no proof before its deadline");
        assert!(
            interleave.fired(),
            "the concurrent resume must actually have settled the row mid-verdict"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a row another resume already settled must not be re-condemned by the \
             screen, got {error:?}"
        );
    }

    /// Regression: a caller that named its own deadline keeps
    /// `FinalityTimeout` on the rejected-`Built` path too.
    ///
    /// The re-typings on that path exist to stop an UNBOUNDED wait hanging
    /// on a signal that cannot arrive; a caller that supplied a bound never
    /// had that problem. The shielded seed pool reads `FinalityTimeout` as a
    /// pacing signal and resumes the lock later, so handing it a
    /// do-not-retry error instead — and one quoting the 180-second policy
    /// cap rather than the bound it asked for — silently drops the lock out
    /// of that flow. The conflict retracts mid-verdict so the contested
    /// verdict is out of the way and the undispatched translation is the
    /// only thing left that could win.
    #[tokio::test]
    async fn a_rejected_built_rebroadcast_keeps_an_explicit_timeout_as_finality_timeout() {
        let spender = Mutex::new(None);
        let interleave = Mutex::new(None);
        let fixture = ConflictFixture::with_broadcaster_and_persistence(
            RecordingBroadcaster {
                reject: true,
                ..Default::default()
            },
            |wallet_manager, wallet_id| {
                let demoted = Arc::new(Mutex::new(None::<Transaction>));
                let handle = Arc::clone(&demoted);
                let stub = Arc::new(InterleavedPersistence::new(
                    wallet_manager,
                    wallet_id,
                    // Lookup 0 is the pre-transport local-finality probe's
                    // miss, lookup 1 the rejection's own local-proof probe,
                    // lookup 2 the expiring wait, lookup 3 the verdict's
                    // probe — the gap the retraction has to land in.
                    3,
                    move |wm, wallet_id| {
                        let transaction = handle
                            .lock()
                            .expect("spender slot")
                            .clone()
                            .expect("fixture files the spender before resuming");
                        let info = wm
                            .get_wallet_info_mut(&wallet_id)
                            .expect("wallet must remain registered");
                        // A reorg drops the block; the record survives,
                        // demoted, which retracts the remembered sighting.
                        insert_record(info, record_for(transaction, TransactionContext::Mempool));
                    },
                ));
                *spender.lock().expect("slot") = Some(demoted);
                *interleave.lock().expect("slot") = Some(Arc::clone(&stub));
                stub as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        let spender_slot = spender.lock().expect("slot").take().expect("slot set");
        let interleave = interleave.lock().expect("slot").take().expect("slot set");

        fixture.track(AssetLockStatus::Built, None).await;
        let spender = transaction_spending(fixture.funded_input());
        *spender_slot.lock().expect("spender slot") = Some(spender.clone());
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof exists, so the caller's bounded wait must expire");
        assert!(
            interleave.fired(),
            "the conflict must actually have retracted mid-verdict, or the contested \
             verdict would be doing the work this test is about"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a caller-selected timeout must expire as FinalityTimeout, not be retyped \
             into the unknown-outcome contract that quotes the policy cap it never \
             asked for, got {error:?}"
        );
    }

    /// The same on the memory path: a remembered sighting whose record has
    /// left history under a covering boundary still reports the
    /// provisional verdict, never the discard-licensing terminal one. The
    /// eviction attests a height-based promotion, not that the spender's
    /// block is on the finalized branch.
    #[tokio::test]
    async fn a_remembered_spender_evicted_under_the_boundary_stays_provisional() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender_txid = transaction_spending(fixture.funded_input()).txid();
        fixture.remember_conflict(spender_txid, 1_234).await;
        fixture.set_chain_lock_boundary(1_300).await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the remembered conflict still stops the wait");
        assert!(
            matches!(error, PlatformWalletError::AssetLockInputContested { .. }),
            "a remembered sighting must not upgrade on the boundary, got {error:?}"
        );
    }

    /// The memory must never condemn a lock with its own txid: two tracked
    /// locks sharing an input cross-remember each other, and after the
    /// winner's record is promotion-evicted a resume of the WINNER must
    /// not read the memory as evidence against it — a lock's own spend is
    /// not a conflict with itself.
    #[tokio::test]
    async fn remembered_evidence_never_condemns_the_lock_itself() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        fixture
            .remember_conflict(fixture.transaction.txid(), 1_234)
            .await;
        fixture.set_chain_lock_boundary(1_300).await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof means the resume runs and then times out");
        assert!(
            !matches!(
                error,
                PlatformWalletError::AssetLockInputConflict { .. }
                    | PlatformWalletError::AssetLockInputContested { .. }
            ),
            "a lock's own remembered spend must never condemn it, got {error:?}"
        );
    }

    /// The load-time seeder primes the memory before any resume runs, so
    /// a chainlock dispatcher that promotion-evicts the restored spender
    /// before the first catch-up still leaves the screen with evidence —
    /// reported, like every other sighting, as the provisional verdict.
    #[tokio::test]
    async fn seeding_survives_a_pre_resume_promotion_eviction() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;
        // The load path's seeding pass, then the dispatcher's promotion
        // eviction — all before the first resume.
        {
            let wm = fixture.manager.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&fixture.wallet_id)
                .expect("wallet must remain registered");
            super::seed_observed_input_conflicts(info);
        }
        fixture.evict_record(spender_txid).await;
        fixture.set_chain_lock_boundary(1_300).await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the seeded conflict must stop the wait");
        match error {
            PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
                assert_eq!(spent_by, spender_txid, "the seeded spender, provisionally");
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
    }

    /// Promotion is eviction: once a chainlock buries the spender's block,
    /// `apply_chain_lock` removes its record from history. The screen's
    /// session memory must carry the conflict across that disappearance
    /// instead of letting the resume fall back into the proof wait — and it
    /// must carry it as the SAME provisional verdict, because a
    /// height-based promotion is not proof that the spender's block is on
    /// the finalized branch.
    #[tokio::test]
    async fn a_chainlock_evicted_spender_keeps_the_remembered_verdict_provisional() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;

        // First resume: the screen reports and remembers the sighting.
        let first = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a currently double-spent asset lock must fail, not wait");
        assert!(
            matches!(first, PlatformWalletError::AssetLockInputContested { .. }),
            "the screen's one verdict is provisional, got {first:?}"
        );

        // The chainlock lands: boundary moves past the spender's height and
        // the promotion evicts its record.
        fixture.evict_record(spender_txid).await;
        fixture.set_chain_lock_boundary(1_300).await;

        let second = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a chainlock-settled double spend must fail, not wait");
        match second {
            PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
                assert_eq!(spent_by, spender_txid, "the remembered spender, unchanged");
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
    }

    /// KNOWN LIMITATION, pinned on purpose: an `InBlock` spender record
    /// survives a later unconfirmed re-observation, so it keeps contesting
    /// the lock.
    ///
    /// Both sightings here go through the wallet's real transaction
    /// checker, the only path the live app ever drives: the spender is
    /// observed in a block, the wallet tip advances past that height, and
    /// the same transaction is then observed again with a plain mempool
    /// context. The checker accepts a context change only in the
    /// strengthening direction and returns early for a transaction it
    /// already holds whenever the incoming context is unconfirmed, so the
    /// record stays `InBlock` and the screen goes on reading it as a live
    /// conflict. (This models the observations a reorg would produce, not
    /// a full reorg: no block is removed and no replacement chain is
    /// processed here.)
    ///
    /// The repair does not belong at this seam. A record demoted on its
    /// own desyncs from the received UTXOs' confirmed flags and from the
    /// balances derived from them, so record, UTXO and balance have to
    /// move together at the key-wallet boundary that owns all three. Until
    /// they do, a stale sighting does not free the lock; the resume's own
    /// proof-wait backstop bounds it instead.
    #[tokio::test]
    async fn an_in_block_spender_record_survives_an_unconfirmed_reobservation() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture.observe(&spender, confirmed_at(1_234)).await;
        let first = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a currently double-spent asset lock must fail, not wait");
        assert!(matches!(
            first,
            PlatformWalletError::AssetLockInputContested { .. }
        ));

        // The tip advances past the spender's block and the spender is
        // observed again with only a mempool context — the observation
        // sequence a reorg would produce.
        fixture.advance_tip(1_240).await;
        fixture.observe(&spender, TransactionContext::Mempool).await;

        let still_confirmed = {
            let wm = fixture.wallet_manager.read().await;
            wm.get_wallet_info(&fixture.wallet_id)
                .expect("wallet must remain registered")
                .core_wallet
                .transaction_history()
                .into_iter()
                .find(|record| record.txid == spender_txid)
                .map(|record| (record.is_confirmed(), record.height()))
        };
        assert_eq!(
            still_confirmed,
            Some((true, Some(1_234))),
            "the unconfirmed re-observation does not reach the record: it is still \
             filed in the block the chain dropped"
        );

        match fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the stale confirmation still condemns the lock")
        {
            PlatformWalletError::AssetLockInputContested {
                spent_by, height, ..
            } => {
                assert_eq!(spent_by, spender_txid);
                assert_eq!(
                    height,
                    Some(1_234),
                    "the verdict still quotes the reorged-away block"
                );
            }
            other => panic!("expected the standing AssetLockInputContested, got {other:?}"),
        }
    }

    /// A sibling that confirms only AFTER the pre-broadcast screen ran
    /// must still end the resume.
    ///
    /// The screen runs once, before the broadcast, and a mempool sibling
    /// is not a verdict there — either transaction can still win — so the
    /// wait starts with no conflict recorded and, from a caller that
    /// declined to name a bound, no deadline of the caller's own. Nothing
    /// inside the wait can notice the sibling turning confirmed: a lock
    /// notification only sends it back to re-read the tracked funding
    /// transaction, which is exactly what can no longer confirm. The
    /// backstop every resumed lock runs under is the only thing that ends
    /// it, and the verdict is then re-read from live history — provisional,
    /// because a merely-in-block spender proves nothing about finality.
    ///
    /// Time is virtual: the backstop is 180s, so a real-clock version of
    /// this test would be unrunnable, and the unbounded wait it pins would
    /// hang the suite rather than fail it. The outer bound makes the hang
    /// an assertion failure instead.
    #[tokio::test(start_paused = true)]
    async fn a_sibling_confirming_after_the_snapshot_still_ends_the_resume() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Built, None).await;

        // Unconfirmed when the screen looks: a competing candidate, not a
        // conflict, so the resume enters the wait with no caller-provided
        // bound and no conflict cap — the recovery backstop applies.
        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture.observe(&spender, TransactionContext::Mempool).await;

        // The sibling confirms while the wait is running, and the lock
        // notification that accompanies a block wakes the waiter.
        let confirming = {
            let wallet_manager = Arc::clone(&fixture.wallet_manager);
            let wallet_id = fixture.wallet_id;
            let lock_notify = Arc::clone(&fixture.lock_notify);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(10)).await;
                {
                    let mut wm = wallet_manager.write().await;
                    let info = wm
                        .get_wallet_info_mut(&wallet_id)
                        .expect("wallet must remain registered");
                    info.core_wallet
                        .accounts
                        .standard_bip44_accounts
                        .get_mut(&ChildIndex::ZERO)
                        .expect("funded fixture has BIP44 account 0")
                        .transactions_mut()
                        .get_mut(&spender_txid)
                        .expect("the mempool sighting filed a record")
                        .update_context(confirmed_at(1_234));
                }
                lock_notify.notify_waiters();
            })
        };

        let outcome = tokio::time::timeout(
            Duration::from_secs(600),
            fixture.manager.resume_asset_lock(&fixture.out_point, None),
        )
        .await
        .expect(
            "a resumed Built lock must run under a finite backstop; without one \
             the wait outlives any bound a caller could impose",
        );
        confirming.await.expect("confirming task");

        match outcome.expect_err("no proof exists, so the resume cannot succeed") {
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input,
                spent_by,
                height,
            } => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(input, fixture.funded_input());
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
    }

    /// The backstop stands on its own: with no sibling anywhere and an
    /// accepted re-broadcast, a caller that declined to name a bound still
    /// gets an answer instead of a parked thread. Acceptance says the
    /// transaction reached the network, never that it can still confirm,
    /// and the row is left at `Broadcast` so a proof arriving afterwards is
    /// returned by the very next resume.
    #[tokio::test(start_paused = true)]
    async fn an_accepted_rebroadcast_still_ends_a_boundless_resume() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Built, None).await;

        let outcome = tokio::time::timeout(
            Duration::from_secs(600),
            fixture.manager.resume_asset_lock(&fixture.out_point, None),
        )
        .await
        .expect("an accepted re-broadcast must not license an unbounded wait");

        assert!(
            matches!(
                outcome
                    .as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
            ),
            "expected the unknown-outcome contract, got {outcome:?}"
        );
        // The row survives in the tracked list; an unknown outcome names no
        // lock.
        let error = outcome.as_ref().expect_err("unknown outcome");
        assert_eq!(error.held_asset_lock(), None);
        assert!(!error.is_retryable());
        let status = {
            let wm = fixture.wallet_manager.read().await;
            wm.get_wallet_info(&fixture.wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("the row must survive the expiry")
                .status
                .clone()
        };
        assert_eq!(
            status,
            AssetLockStatus::Broadcast,
            "the dispatched send advanced the row, and the expiry must leave it there"
        );
    }

    /// The memory outlives the record with no applied chainlock in sight:
    /// the conflict is still reported, still provisionally. The boundary
    /// is not consulted at all — with or without one, the screen has the
    /// same evidence and gives the same answer.
    #[tokio::test]
    async fn an_evicted_spender_without_a_covering_boundary_stays_provisional() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;
        let _ = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await;
        fixture.evict_record(spender_txid).await;

        let second = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("the remembered conflict still stops the wait");
        assert!(
            matches!(second, PlatformWalletError::AssetLockInputContested { .. }),
            "no boundary, no terminal claim, got {second:?}"
        );
    }

    /// The applied chainlock watermark is NOT an ancestry proof, so a live
    /// in-block record sitting at or below it earns no promotion. The
    /// watermark is height-based, and the SPV chainlock manager counts a
    /// missing header as a passing block-hash check, so a chainlock landing
    /// on a replacement branch ahead of its headers can move it past a
    /// record that sits on the losing branch. The verdict stays contested.
    #[tokio::test]
    async fn a_live_spender_below_the_boundary_stays_contested() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, confirmed_at(1_234)))
            .await;
        fixture.set_chain_lock_boundary(1_300).await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a double-spent asset lock must fail, not wait");
        match error {
            PlatformWalletError::AssetLockInputContested { spent_by, .. } => {
                assert_eq!(spent_by, spender_txid);
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
    }

    /// The strongest evidence the wallet can hold — a spender whose own
    /// record carries a chain-locked context — still buys no upgrade. That
    /// context is set by the same height-based promotion, so it attests a
    /// chainlock at the record's height, not that the record's block is on
    /// the branch the chainlock covers. The terminal variant has no
    /// emitter; the resume reports the provisional one here too.
    #[tokio::test]
    async fn a_chain_locked_spender_still_reports_only_the_contested_verdict() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        let spender = transaction_spending(fixture.funded_input());
        let spender_txid = spender.txid();
        fixture
            .file_record(record_for(spender, chain_locked_at(1_234)))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a double-spent asset lock must fail, not wait");
        let rendered = error.to_string();
        match error {
            PlatformWalletError::AssetLockInputContested {
                spent_by, height, ..
            } => {
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
        assert!(
            rendered.contains("provisional"),
            "the rendered Display must say the verdict is provisional: {rendered}"
        );
        assert_eq!(
            fixture.broadcast_count(),
            1,
            "not even a chain-locked-looking spender may refuse the resume"
        );
    }

    /// An unconfirmed sibling spending the same outpoint is a competing
    /// candidate, not a verdict — either transaction can still win, and
    /// condemning the tracked lock on a mempool record would discard a
    /// perfectly live funding attempt. The resume must take its normal
    /// course (re-broadcast, then wait) instead.
    #[tokio::test]
    async fn broadcast_resume_ignores_an_unconfirmed_spend_of_the_same_input() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                TransactionContext::Mempool,
            ))
            .await;

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof event should arrive within the deadline");
        assert!(
            !matches!(
                error,
                PlatformWalletError::AssetLockInputConflict { .. }
                    | PlatformWalletError::AssetLockInputContested { .. }
            ),
            "an unconfirmed conflict must not condemn the lock, got {error:?}"
        );
        assert_eq!(
            fixture.broadcast_count(),
            1,
            "the resume must still reach its defensive re-broadcast"
        );
    }

    /// The asset-lock transaction is itself filed in wallet history once
    /// it is seen on chain, and it necessarily spends every outpoint it
    /// spends. Matching on the outpoints alone would therefore make every
    /// confirmed lock report itself as its own double spend; the txid
    /// guard is what prevents that.
    #[tokio::test]
    async fn resume_does_not_treat_the_locks_own_confirmed_record_as_a_conflict() {
        let fixture = ConflictFixture::new().await;
        fixture.track(AssetLockStatus::Broadcast, None).await;

        fixture
            .file_record(record_for(fixture.transaction.clone(), confirmed_at(1_234)))
            .await;

        let outcome = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await;
        assert!(
            !matches!(
                outcome,
                Err(PlatformWalletError::AssetLockInputConflict { .. })
                    | Err(PlatformWalletError::AssetLockInputContested { .. })
            ),
            "a lock's own record must never condemn it under either variant, got {outcome:?}"
        );
    }

    /// Settled locks are decided by evidence the screen has no standing to
    /// overturn: a `Consumed` tombstone records a completed Platform spend,
    /// and a proof-carrying lock holds finality the network already granted.
    /// Both must return exactly what they returned before the screen
    /// existed, even with a confirmed conflicting record sitting in history
    /// — and neither may broadcast.
    #[tokio::test]
    async fn settled_locks_keep_their_outcome_despite_a_confirmed_conflict_and_cancellation() {
        let fixture = ConflictFixture::new().await;
        fixture.manager.finality_cancel.cancel();
        fixture
            .file_record(record_for(
                transaction_spending(fixture.funded_input()),
                confirmed_at(1_234),
            ))
            .await;

        let chain_proof = dpp::prelude::AssetLockProof::Chain(
            dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
                core_chain_locked_height: 1_234,
                out_point: fixture.out_point,
            },
        );
        fixture
            .track(AssetLockStatus::ChainLocked, Some(chain_proof.clone()))
            .await;
        let (resumed_proof, _path) = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect("a chain-locked lock resumes from its own proof");
        assert_eq!(resumed_proof, chain_proof);

        fixture.track(AssetLockStatus::Consumed, None).await;
        let consumed = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("a consumed lock must stay terminal");
        assert!(
            matches!(
                consumed,
                PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
            ),
            "expected AssetLockAlreadyConsumed, got {consumed:?}"
        );
        assert_eq!(
            fixture.broadcast_count(),
            0,
            "settled locks never re-enter the broadcast path"
        );
    }

    /// A tracked lock at `status` on a funded wallet, plus the manager that
    /// resumes it through `broadcaster` and the handles a test needs to
    /// read the row back afterwards.
    struct TrackedLockFixture {
        manager: AssetLockManager<dyn TransactionBroadcaster>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        out_point: OutPoint,
    }

    impl TrackedLockFixture {
        async fn file_unconfirmed_funding_record(&self) {
            let mut wm = self.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&self.wallet_id).unwrap();
            let tx = info.tracked_asset_locks[&self.out_point]
                .transaction
                .clone();
            insert_record(info, record_for(tx, TransactionContext::Mempool));
        }

        /// The lock's tracked status right now (`None` = untracked).
        async fn status(&self) -> Option<AssetLockStatus> {
            self.wallet_manager
                .read()
                .await
                .get_wallet_info(&self.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&self.out_point)
                .map(|lock| lock.status.clone())
        }

        /// The lock's attached proof right now.
        async fn proof(&self) -> Option<dpp::prelude::AssetLockProof> {
            self.wallet_manager
                .read()
                .await
                .get_wallet_info(&self.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&self.out_point)
                .and_then(|lock| lock.proof.clone())
        }

        /// Whether a readiness-deferred retry is currently registered for
        /// the lock.
        fn retry_deferred(&self) -> bool {
            self.manager
                .deferred_resumes
                .lock()
                .expect("deferred set mutex")
                .contains(&self.out_point)
        }
    }

    /// Builds a tracked lock at `status` on a funded wallet and resumes it
    /// through `broadcaster` with the given `timeout`, returning the resume
    /// error and the lock's tracked state afterwards (`None` = untracked).
    async fn resume_lock_at(
        broadcaster: Arc<dyn TransactionBroadcaster>,
        status: AssetLockStatus,
        timeout: Option<Duration>,
    ) -> (PlatformWalletError, Option<AssetLockStatus>) {
        let fixture = tracked_lock_at(broadcaster, status).await;
        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, timeout)
            .await
            .expect_err("no proof event is ever delivered in these cases");
        let tracked = fixture.status().await;
        (error, tracked)
    }

    /// Builds a tracked lock at `status` on a funded wallet, resumable
    /// through `broadcaster`.
    async fn tracked_lock_at(
        broadcaster: Arc<dyn TransactionBroadcaster>,
        status: AssetLockStatus,
    ) -> TrackedLockFixture {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk");
        tracked_lock_with(
            sdk,
            broadcaster,
            AssetLockFundingType::AssetLockAddressTopUp,
            status,
        )
        .await
    }

    /// Builds a tracked lock of `funding_type` at `status` on a funded
    /// wallet, resumable through `broadcaster` by a manager on `sdk`.
    async fn tracked_lock_with(
        sdk: dash_sdk::Sdk,
        broadcaster: Arc<dyn TransactionBroadcaster>,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
    ) -> TrackedLockFixture {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let manager = AssetLockManager::new(
            Arc::new(sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster,
            WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(1_000_000, 0, funding_type, 4, &signer)
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction,
                        account_index: 0,
                        funding_type,
                        identity_index: 4,
                        amount: 1_000_000,
                        status,
                        proof: None,
                    },
                );
        }
        TrackedLockFixture {
            manager,
            wallet_manager,
            wallet_id,
            out_point,
        }
    }

    /// The catch-up of a lock of `funding_type` at `status`, by a manager on
    /// `sdk`, through a broadcaster that accepts every send and records it.
    /// With `locally_final`, the wallet's record of the lock's transaction
    /// already holds an InstantSend lock, as when the proof arrived while
    /// nothing waited for it. Returns the call's result, the transactions
    /// sent, the row's status and proof afterwards, and whether a
    /// readiness-deferred retry waits.
    async fn catch_up_lock_with(
        sdk: dash_sdk::Sdk,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
        locally_final: bool,
    ) -> CaughtUp {
        use dashcore::ephemerealdata::instant_lock::InstantLock;

        let broadcaster = Arc::new(RecordingBroadcaster::default());
        let fixture = tracked_lock_with(sdk, broadcaster.clone(), funding_type, status).await;
        if locally_final {
            let mut wm = fixture.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&fixture.wallet_id)
                .expect("wallet must remain registered");
            let transaction = info.tracked_asset_locks[&fixture.out_point]
                .transaction
                .clone();
            insert_record(
                info,
                TransactionRecord::new(
                    transaction,
                    AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    TransactionContext::InstantSend(InstantLock::default()),
                    TransactionType::Standard,
                    TransactionDirection::Outgoing,
                    Vec::new(),
                    Vec::new(),
                    0,
                ),
            );
        }
        let result = fixture
            .manager
            .catch_up_asset_lock(&fixture.out_point, Some(Duration::from_millis(10)))
            .await;
        let sent = broadcaster
            .transactions
            .lock()
            .expect("recording broadcaster mutex")
            .clone();
        CaughtUp {
            result,
            sent,
            status: fixture.status().await,
            proof: fixture.proof().await,
            retry_deferred: fixture.retry_deferred(),
        }
    }

    /// What [`catch_up_lock_with`] observed.
    struct CaughtUp {
        result: Result<
            Option<(
                dpp::prelude::AssetLockProof,
                key_wallet::bip32::DerivationPath,
            )>,
            PlatformWalletError,
        >,
        sent: Vec<Transaction>,
        status: Option<AssetLockStatus>,
        proof: Option<dpp::prelude::AssetLockProof>,
        retry_deferred: bool,
    }

    /// `caught_up` sent the lock's Core transaction once and went on to the
    /// proof wait, which ends at its bound.
    fn assert_sent(caught_up: &CaughtUp, context: &str) {
        let Err(error) = &caught_up.result else {
            panic!("{context}: no proof arrives: {:?}", caught_up.result);
        };
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::FinalityTimeout(_)
            ),
            "{context}: the resume reached the proof wait: {error:?}"
        );
        assert_eq!(caught_up.sent.len(), 1, "{context}: the lock is sent");
        assert_eq!(
            caught_up.status,
            Some(AssetLockStatus::Broadcast),
            "{context}"
        );
    }

    /// `caught_up` left a row that was at `status` exactly as it was: nothing
    /// sent, nothing written, no retry deferred.
    fn assert_left(caught_up: &CaughtUp, status: AssetLockStatus, context: &str) {
        assert!(
            matches!(caught_up.result, Ok(None)),
            "{context}: left as it is: {:?}",
            caught_up.result
        );
        assert!(caught_up.sent.is_empty(), "{context}: nothing sent");
        assert_eq!(
            caught_up.status,
            Some(status),
            "{context}: the row is as it was"
        );
        assert!(caught_up.proof.is_none(), "{context}: no proof written");
        assert!(!caught_up.retry_deferred, "{context}: no retry deferred");
    }

    /// A platform-address funding's row does not record its recipients, and
    /// its flow credits P2PKH addresses only. When resuming it would
    /// broadcast its Core transaction, the catch-up asks the network's
    /// version afresh: on a network proven at 15, where Platform credits a
    /// P2PKH address, the lock is sent as before; at 16, where it no longer
    /// does, the lock is left exactly as it is.
    #[tokio::test]
    async fn should_send_a_platform_address_lock_on_catch_up_only_while_the_network_credits_its_recipient_type(
    ) {
        let funding_type = AssetLockFundingType::AssetLockAddressTopUp;
        let at_15 = catch_up_lock_with(
            cold_mock_sdk_on_network_at(15),
            funding_type,
            AssetLockStatus::Built,
            false,
        )
        .await;
        assert_sent(&at_15, "Built on 15");

        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let at_16 = catch_up_lock_with(
                cold_mock_sdk_on_network_at(16),
                funding_type,
                status.clone(),
                false,
            )
            .await;
            assert_left(&at_16, status.clone(), &format!("{status:?} on 16"));
        }
    }

    /// A shielded funding's row does not record its surplus output, which
    /// its flow lets be of any type, so a catch-up that would broadcast its
    /// Core transaction would need the network to have and credit every
    /// address type, which no protocol version does: before 16 the
    /// post-quantum types do not exist, from 16 the ECDSA types are
    /// refused. So catch-up leaves it, at 15 and at 16, for an explicit
    /// resume that names its surplus.
    #[tokio::test]
    async fn should_leave_a_shielded_lock_needing_a_broadcast_for_an_explicit_resume() {
        let funding_type = AssetLockFundingType::AssetLockShieldedAddressTopUp;
        for network in [15, 16] {
            let caught_up = catch_up_lock_with(
                cold_mock_sdk_on_network_at(network),
                funding_type,
                AssetLockStatus::Built,
                false,
            )
            .await;
            assert_left(
                &caught_up,
                AssetLockStatus::Built,
                &format!("Built on {network}"),
            );
        }
    }

    /// A lock whose transaction the wallet's record already proves final
    /// needs no broadcast: the resume completes from that proof and locks
    /// nothing new. The catch-up completes it as before, on a network proven
    /// at 16 too, with nothing sent.
    #[tokio::test]
    async fn should_complete_an_already_final_lock_on_catch_up_without_a_broadcast() {
        for funding_type in [
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
        ] {
            for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
                let context = format!("{funding_type:?} at {status:?} on 16");
                let caught_up =
                    catch_up_lock_with(cold_mock_sdk_on_network_at(16), funding_type, status, true)
                        .await;

                let (proof, _path) = caught_up
                    .result
                    .unwrap_or_else(|error| panic!("{context}: {error:?}"))
                    .unwrap_or_else(|| panic!("{context}: completed, not left"));
                assert!(
                    matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
                    "{context}: the proof comes from the record: {proof:?}"
                );
                assert!(caught_up.sent.is_empty(), "{context}: nothing sent");
                assert_eq!(
                    caught_up.status,
                    Some(AssetLockStatus::InstantSendLocked),
                    "{context}"
                );
            }
        }
    }

    /// When the network's version cannot be read (its only node refuses the
    /// connection), a catch-up that would broadcast leaves the row exactly as
    /// it is and sends nothing; the next catch-up asks again.
    #[tokio::test]
    async fn should_leave_the_lock_unsent_on_catch_up_when_the_network_cannot_be_asked() {
        for funding_type in [
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
        ] {
            let (sdk, _port) = cold_sdk_refusing_connections();
            let caught_up =
                catch_up_lock_with(sdk, funding_type, AssetLockStatus::Built, false).await;

            assert_left(
                &caught_up,
                AssetLockStatus::Built,
                &format!("{funding_type:?}"),
            );
        }
    }

    /// A platform-address funding's lock whose resume sends no Core
    /// transaction is resumed by the catch-up as before: a consumed one is
    /// reported consumed, with nothing sent.
    #[tokio::test]
    async fn should_resume_an_address_crediting_lock_on_catch_up_once_it_needs_no_send() {
        let caught_up = catch_up_lock_with(
            cold_mock_sdk_on_network_at(16),
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockStatus::Consumed,
            false,
        )
        .await;

        let error = caught_up.result.expect_err("the resume ran");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::AssetLockAlreadyConsumed(_)
            ),
            "{error:?}"
        );
        assert!(caught_up.sent.is_empty());
        assert_eq!(caught_up.status, Some(AssetLockStatus::Consumed));
    }

    /// A lock funding an identity credits no platform address, so no
    /// protocol version can refuse its payment for one, and the catch-up of
    /// a `Built` one sends it as before, with no round trip: here through an
    /// SDK whose every query fails in transport. The row moves to
    /// `Broadcast`, and the call ends at the proof wait's bound.
    #[tokio::test]
    async fn should_send_a_built_identity_lock_on_catch_up_without_asking_the_network() {
        for funding_type in [
            AssetLockFundingType::IdentityRegistration,
            AssetLockFundingType::IdentityTopUp,
        ] {
            let (sdk, _port) = cold_sdk_refusing_connections();
            let caught_up =
                catch_up_lock_with(sdk, funding_type, AssetLockStatus::Built, false).await;

            assert_sent(&caught_up, &format!("{funding_type:?}"));
        }
    }

    /// Readiness polls before a transport that misses the bounded wait
    /// comes up: the ceiling is `BROADCAST_TRANSPORT_READY_WAIT` of 5ms
    /// polls, and this lands a little after it.
    const TRANSPORT_COMES_UP_AFTER_THE_CEILING: u32 =
        (BROADCAST_TRANSPORT_READY_WAIT.as_millis() / 5) as u32 + 600;

    /// A transport that misses the bounded wait must not strand the lock
    /// for the session. The in-tree hosts start the catch-up only while
    /// loading a wallet, so a resume that spent its one send into a dead
    /// transport and reported the unknown outcome used to leave the row
    /// exactly as it was — the original failure, back again, whenever SPV
    /// startup took longer than the ceiling. The resume keeps its bounded
    /// wait (the host thread cannot afford more) and hands the lock to a
    /// retry off that thread, which sends once the transport is up.
    #[tokio::test(start_paused = true)]
    async fn a_missed_transport_wait_defers_a_retry_until_the_transport_comes_up() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_THE_CEILING,
        ));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;
        let caller_budget = Some(Duration::from_secs(300));

        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, caller_budget)
            .await
            .expect_err("the transport is down for the whole bounded wait");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ),
            "the caller still gets the attempt's own verdict: {error:?}"
        );
        let attempts = broadcaster.attempts();
        assert_eq!(attempts.len(), 1, "the bounded attempt spends its one send");
        assert!(
            !attempts[0].1,
            "and that send went into the transport as it was"
        );
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Built));
        assert!(
            fixture.retry_deferred(),
            "a row that still needs a send after a missed wait has a retry deferred"
        );

        // Let the paused clock run the deferred retry: the transport comes
        // up a few seconds in, and the retry sends into it.
        tokio::time::sleep(Duration::from_secs(60)).await;

        let attempts = broadcaster.attempts();
        assert_eq!(
            attempts.len(),
            2,
            "the deferred retry makes exactly one further send"
        );
        assert!(
            attempts[1].1,
            "and holds it until the transport is actually up"
        );
        assert_eq!(
            attempts[1].0, attempts[0].0,
            "the retry re-sends the ORIGINAL transaction, never a rebuild"
        );
        assert_eq!(
            fixture.status().await,
            Some(AssetLockStatus::Broadcast),
            "a send that dispatched advances the row"
        );
        assert_eq!(
            broadcaster.readiness_budgets(),
            vec![
                BROADCAST_TRANSPORT_READY_WAIT,
                DEFERRED_RESUME_TRANSPORT_WAIT,
                BROADCAST_TRANSPORT_READY_WAIT,
            ],
            "the host's wait keeps its ceiling; only the off-thread retry \
             waits under the longer one, and its own resume then finds the \
             transport ready at once"
        );

        // The retry's proof wait runs out the caller's budget and the task
        // ends, releasing the outpoint for a later deferral.
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(
            !fixture.retry_deferred(),
            "a finished retry no longer holds the outpoint"
        );
        assert_eq!(
            broadcaster.attempts().len(),
            2,
            "and nothing sends again on its own"
        );
    }

    /// The deferred retry acts only on a row that is exactly as the
    /// deferring resume left it. A host that resumed the same lock again
    /// meanwhile — with a transport that had come up by then — made the
    /// send itself and advanced the row, and the retry must not add a
    /// send of its own on top of that.
    #[tokio::test(start_paused = true)]
    async fn a_deferred_retry_stands_down_when_the_row_moved_on_meanwhile() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_THE_CEILING,
        ));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

        let _ = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)))
            .await;
        assert!(fixture.retry_deferred());

        // A second host-driven resume before the retry's own wait has
        // observed readiness: its bounded wait is what sees the transport
        // come up, and its send advances the row.
        let _ = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)))
            .await;
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Broadcast));
        let attempts = broadcaster.attempts();
        assert_eq!(attempts.len(), 2);
        assert!(
            attempts[1].1,
            "the second resume's send waited for the transport"
        );

        tokio::time::sleep(Duration::from_secs(400)).await;
        assert_eq!(
            broadcaster.attempts().len(),
            2,
            "the deferred retry saw a row that had moved on and sent nothing"
        );
        assert!(!fixture.retry_deferred());
    }

    /// A lock consumed while its resume is suspended stays consumed.
    ///
    /// The resume snapshots the row at `Built`, then waits for the
    /// transport; an explicit funding flow can consume the same lock in
    /// that interval. The stale resume's `Built` → `Broadcast` advance
    /// must not overwrite the tombstone — a `Consumed` row that reads
    /// `Broadcast` again is a spent lock the wallet would offer for reuse
    /// until the next restart — and the resume must report the lock as
    /// consumed rather than hand out a proof for it.
    #[tokio::test(start_paused = true)]
    async fn a_lock_consumed_while_the_resume_awaits_the_transport_keeps_its_tombstone() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_POLLS,
        ));
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Built).await;

        let resume = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, Some(Duration::from_secs(300)));
        let consume_meanwhile = async {
            // One poll into the transport wait: the resume has taken its
            // snapshot and is suspended.
            tokio::time::sleep(Duration::from_millis(1)).await;
            fixture
                .manager
                .consume_asset_lock(&fixture.out_point)
                .await
                .expect("consume")
        };
        let (outcome, _) = tokio::join!(resume, consume_meanwhile);

        let error = outcome.expect_err("a consumed lock yields no proof");
        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
            ),
            "expected AssetLockAlreadyConsumed, got {error:?}"
        );
        assert_eq!(
            fixture.status().await,
            Some(AssetLockStatus::Consumed),
            "the tombstone survives the stale resume's status advance"
        );
        assert!(
            fixture.proof().await.is_none(),
            "and no proof is re-attached to a consumed lock"
        );
        assert!(
            fixture
                .manager
                .resume_dispatch_claims
                .lock()
                .expect("claims mutex")
                .is_empty(),
            "consumption releases the resume's dispatch claim — there is no \
             cleanup left for it to exclude"
        );
        assert!(
            !fixture.retry_deferred(),
            "a consumed lock is not a lock that needs a send"
        );
    }

    /// `Consumed` absorbs every later transition, whatever proof it comes
    /// with: the proof-attaching advance a resume makes after its wait is
    /// the other place a stale resume could resurrect a spent lock.
    #[tokio::test]
    async fn a_consumed_tombstone_absorbs_every_later_status_advance() {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;

        let fixture = tracked_lock_at(
            Arc::new(RecordingBroadcaster::default()),
            AssetLockStatus::Broadcast,
        )
        .await;
        fixture
            .manager
            .consume_asset_lock(&fixture.out_point)
            .await
            .expect("consume");

        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 78,
            out_point: fixture.out_point,
        });
        let error = fixture
            .manager
            .advance_asset_lock_status(
                &fixture.out_point,
                AssetLockStatus::ChainLocked,
                Some(proof),
            )
            .await
            .expect_err("a tombstone is never overwritten");
        assert!(matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == fixture.out_point
        ));
        assert_eq!(fixture.status().await, Some(AssetLockStatus::Consumed));
        assert!(fixture.proof().await.is_none());
    }

    /// A conditional advance whose premise no longer holds leaves the row
    /// alone: a resume recording "this send dispatched" must not regress a
    /// row a concurrent resume already carried to a proof-bearing status.
    #[tokio::test]
    async fn a_conditional_advance_leaves_a_row_that_moved_on_alone() {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;

        let fixture = tracked_lock_at(
            Arc::new(RecordingBroadcaster::default()),
            AssetLockStatus::Built,
        )
        .await;
        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 78,
            out_point: fixture.out_point,
        });
        fixture
            .manager
            .advance_asset_lock_status(
                &fixture.out_point,
                AssetLockStatus::ChainLocked,
                Some(proof.clone()),
            )
            .await
            .expect("the concurrent resume's proof lands first");

        let advanced = fixture
            .manager
            .advance_asset_lock_status_if(
                &fixture.out_point,
                |current| *current == AssetLockStatus::Built,
                AssetLockStatus::Broadcast,
                None,
            )
            .await
            .expect("a stale premise is not an error");
        assert!(
            advanced.is_none(),
            "nothing to persist for a skipped advance"
        );
        assert_eq!(fixture.status().await, Some(AssetLockStatus::ChainLocked));
        assert_eq!(fixture.proof().await, Some(proof));

        let advanced = fixture
            .manager
            .advance_asset_lock_status_if(
                &fixture.out_point,
                |current| *current == AssetLockStatus::ChainLocked,
                AssetLockStatus::ChainLocked,
                None,
            )
            .await
            .expect("a premise that holds applies");
        assert!(advanced.is_some());
    }

    /// Regression: an ambiguous re-broadcast on the UNBOUNDED resume path
    /// must not hang.
    ///
    /// `MaybeSent` is the broadcaster's verdict for a genuinely rejected
    /// transaction as much as for an accepted one — `DapiBroadcaster`
    /// classifies every failure that way, and the SPV broadcaster reaches
    /// `Rejected` only on `NotConnected`. So advancing to `Broadcast` and
    /// then waiting with `wait_for_proof(None)` — which is what the three
    /// `resume_asset_lock(.., None)` production call sites do — would turn a
    /// broadcast failure into a wait that never ends, because no proof can
    /// arrive for a tx that was never accepted.
    ///
    /// `start_paused` auto-advances the substituted bound, so this asserts
    /// termination *and* that the caller gets the typed error back.
    #[tokio::test(start_paused = true)]
    async fn unbounded_resume_of_an_ambiguous_rebroadcast_terminates() {
        let (error, status) = resume_lock_at(
            Arc::new(AlwaysMaybeSentBroadcaster),
            AssetLockStatus::Built,
            None,
        )
        .await;

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ),
            "an unbounded resume whose re-broadcast was ambiguous must end as a \
             broadcast-unconfirmed failure rather than hang, got {error:?}"
        );
        assert_eq!(
            status,
            Some(AssetLockStatus::Broadcast),
            "the advance itself is still correct — the row stays resumable so a \
             later pass can pick up a proof that does eventually arrive"
        );
    }

    /// The bounded callers must be untouched by the fix above. The shielded
    /// seed pool passes its own timeout and treats `FinalityTimeout` as a
    /// pacing signal (pause, resume the lock later), so re-typing the error
    /// for every caller would have broken a working flow to fix a different
    /// one.
    #[tokio::test]
    async fn bounded_resume_of_an_ambiguous_rebroadcast_still_reports_finality_timeout() {
        let (error, status) = resume_lock_at(
            Arc::new(AlwaysMaybeSentBroadcaster),
            AssetLockStatus::Built,
            Some(Duration::from_millis(10)),
        )
        .await;

        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
        );
        assert_eq!(status, Some(AssetLockStatus::Broadcast));
    }

    /// A rejected defensive re-broadcast must not be reported as a rejection
    /// of the ORIGINAL transaction — and the row SURVIVES it.
    ///
    /// With the production `SpvBroadcaster`, `Rejected` means an unstarted
    /// client or zero connected peers: a fact about the re-broadcast attempt,
    /// not proof that every attempt represented by the `Broadcast` row failed.
    /// Two things followed from reading it as a verdict on the row.
    ///
    /// The first revision untracked the row here. `catchUpStuckAssetLocks`
    /// resumes every `statusRaw < 2` row on each wallet load with no
    /// SPV-connected gate, so that untrack deleted tracking for
    /// possibly-mined asset locks on ordinary offline relaunches, with no
    /// path back (reconstruction re-inserts only on a fresh detection event).
    ///
    /// The second was the error type. `TransactionBroadcast` is the FFI's
    /// code 26, which promises the host that Core rejected the transaction,
    /// its UTXO reservation was released and a rebuild is safe — while this
    /// arm deliberately keeps both the row and its reservation because an
    /// earlier attempt may still confirm. A host honouring code 26 would rebuild
    /// from other UTXOs and create a SECOND asset lock alongside a live one.
    /// The non-terminal `TransactionBroadcastUnconfirmed` (code 20) is the
    /// contract that matches what this arm actually knows: outcome unknown,
    /// do not retry.
    #[tokio::test]
    async fn rejected_defensive_rebroadcast_is_not_a_rejection_of_the_original_transaction() {
        let (error, tracked) = resume_lock_at(
            Arc::new(AlwaysRejectedBroadcaster),
            AssetLockStatus::Broadcast,
            None,
        )
        .await;

        assert!(
            !matches!(error, PlatformWalletError::TransactionBroadcast(_)),
            "a re-broadcast that never left the device is not evidence the original \
             transaction was rejected, so it must not claim the definite-rejection \
             contract, got {error:?}"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ),
            "a rejected defensive re-broadcast must fail the resume as an unknown \
             outcome instead of falling through to a proof wait, got {error:?}"
        );
        assert_eq!(
            tracked,
            Some(AssetLockStatus::Broadcast),
            "a re-broadcast that never left the device says nothing about any \
             earlier attempt — the row must survive, unchanged, for a later resume"
        );
    }

    /// A resume must consult the LOCAL record rather than fail on a
    /// transport that cannot carry a send it does not need.
    ///
    /// A row can sit at `Broadcast` while its transaction record already
    /// carries finality: `LockNotifyHandler` only wakes waiters, so an
    /// IS/CL event that arrives with no waiter active enriches the record
    /// but never advances the tracked status, and `enrich_from_record`
    /// upgrades only `InChainLockedBlock` records on scan paths — an
    /// `InstantSend` context is invisible to it. On the next launch
    /// `catchUpStuckAssetLocks` resumes the row before SPV connects, where
    /// every send draws `Rejected` (unstarted client / zero peers), and the
    /// pre-fix arm failed the resume even though `wait_for_proof` would have
    /// returned the proof on its first iteration, straight from the record,
    /// without any network at all. The record is now read before the send is
    /// even considered, so this broadcaster's rejection is never reached —
    /// the outcome the test pins is the same one either ordering owes the
    /// caller.
    #[tokio::test]
    async fn definite_rejection_on_a_broadcast_lock_yields_the_local_proof() {
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};

        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            // The finality that arrived while nobody was waiting: an
            // IS-locked record for the funding tx, filed under the BIP44
            // account the lock was built from.
            let record = TransactionRecord::new(
                transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InstantSend(InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded wallet has BIP44 account 0")
                .transactions_mut()
                .insert(record.txid, record);
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Broadcast,
                    proof: None,
                },
            );
        }

        let (proof, _path) = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect("a locally-proven lock must survive a rejected re-broadcast");
        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "the proof must come from the record's InstantSend context: {proof:?}"
        );
        assert_eq!(
            wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::InstantSendLocked,
            "the resume must advance the row exactly as a waited-for proof would"
        );
    }

    /// The `Built` twin of the test above — the same offline relaunch, one
    /// status earlier.
    ///
    /// A row sits at `Built` after a successful broadcast too, whenever the
    /// app died between the send and the status advance; the finality that
    /// followed is then filed on the funding account by the ordinary SPV scan
    /// while nothing is waiting for it. On the next launch the catch-up
    /// resumes the row before SPV connects, where every send draws
    /// `Rejected` (unstarted client), and the resume must complete from the
    /// record it already holds instead of failing a lock that is finished.
    ///
    /// What it must NOT do on the way is send at all, or advance the row to
    /// `Broadcast` first. That advance is the record of a send that reached
    /// the network, and the only send this pass made never left the device —
    /// writing it would tell the next reader that an undispatched attempt
    /// was broadcast. The final status is no evidence either way, since a
    /// `Broadcast` step would be overwritten by the same
    /// `InstantSendLocked` a moment later, so it is the persisted trail that
    /// is asserted.
    #[tokio::test]
    async fn definite_rejection_on_a_built_lock_yields_the_local_proof() {
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};

        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let broadcaster = Arc::new(CountingRejectedBroadcaster::default());
        let persistence = Arc::new(RecordingPersistence::default());
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
            WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            // The finality that arrived while nobody was waiting: an
            // IS-locked record for the funding tx, filed under the BIP44
            // account the lock was built from.
            let record = TransactionRecord::new(
                transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InstantSend(InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded wallet has BIP44 account 0")
                .transactions_mut()
                .insert(record.txid, record);
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Built,
                    proof: None,
                },
            );
        }

        let (proof, _path) = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect("a locally-proven Built lock must survive a rejected re-broadcast");
        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "the proof must come from the record's InstantSend context: {proof:?}"
        );
        assert_eq!(
            wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::InstantSendLocked,
            "the resume must advance the row exactly as a waited-for proof would"
        );
        assert_eq!(
            broadcaster.sends(),
            0,
            "an already-final row needs no send at all: the record is read \
             before the transport is even consulted, so nothing is dispatched \
             and nothing waits for a transport to dispatch it"
        );
        let persisted: Vec<AssetLockStatus> = persistence
            .stored
            .lock()
            .expect("recording mutex")
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .filter_map(|al| al.asset_locks.get(&out_point))
            .map(|entry| entry.status.clone())
            .collect();
        assert_eq!(
            persisted,
            vec![AssetLockStatus::InstantSendLocked],
            "the row must go straight to its proven status: an intermediate \
             Broadcast write would durably claim a send that never left the \
             device"
        );
    }

    /// Regression: the `Broadcast` arm's proof wait must terminate on the
    /// UNBOUNDED resume path too.
    ///
    /// The first revision of this fix bounded only the `Built` arm. Its own
    /// retained behavior — advance an ambiguous `Built` lock to `Broadcast`
    /// and leave the row there — routes exactly that lock into this arm on
    /// the next resume pass, where a bare `wait_for_proof(None)` waits on
    /// `Notify` forever. The hang was deferred by one pass, not removed, and
    /// under the FFI's `runtime().block_on(...)` it pins a host thread.
    ///
    /// `start_paused` auto-advances the substituted bound, so this asserts
    /// termination *and* the typed error the caller gets on expiry.
    #[tokio::test(start_paused = true)]
    async fn unbounded_resume_of_a_broadcast_row_terminates() {
        let (error, status) = resume_lock_at(
            Arc::new(AlwaysMaybeSentBroadcaster),
            AssetLockStatus::Broadcast,
            None,
        )
        .await;

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ),
            "an unbounded resume of a Broadcast row must end as a \
             broadcast-unconfirmed failure rather than hang, got {error:?}"
        );
        assert_eq!(
            status,
            Some(AssetLockStatus::Broadcast),
            "the row must stay exactly where it was so a proof arriving after the \
             bound is picked up by the next resume"
        );
    }

    /// The bounded callers of the `Broadcast` arm keep their semantics, the
    /// same way the `Built` arm's do: `or` is the identity on `Some`, and the
    /// re-typing is gated on the caller having asked for an unbounded wait.
    #[tokio::test]
    async fn bounded_resume_of_a_broadcast_row_still_reports_finality_timeout() {
        let (error, status) = resume_lock_at(
            Arc::new(AlwaysMaybeSentBroadcaster),
            AssetLockStatus::Broadcast,
            Some(Duration::from_millis(10)),
        )
        .await;

        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a caller-supplied timeout must keep its FinalityTimeout semantics: {error:?}"
        );
        assert_eq!(status, Some(AssetLockStatus::Broadcast));
    }

    #[tokio::test]
    async fn should_cancel_proofless_recovery_without_offering_the_lock() {
        for context in [
            TransactionContext::Mempool,
            TransactionContext::InstantSend(Default::default()),
        ] {
            let fixture = ConflictFixture::new().await;
            fixture
                .track(AssetLockStatus::RecoveredFromChain, None)
                .await;
            fixture
                .file_record(record_for(fixture.transaction.clone(), context))
                .await;
            let wait = fixture.manager.resume_asset_lock(&fixture.out_point, None);
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            let guard = fixture.wallet_manager.write().await;
            fixture.manager.finality_cancel.cancel();
            let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut wait) else {
                panic!("cancelled recovery must return while the wallet is locked");
            };
            assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
            assert_eq!(error.held_asset_lock(), None);
            assert!(matches!(error.dispatched_source(),
                PlatformWalletError::FinalityCancelled(Some(op)) if *op == fixture.out_point));
            assert!(!error.is_retryable());
            assert_eq!(fixture.broadcast_count(), 0);
            let row = &guard
                .get_wallet_info(&fixture.wallet_id)
                .unwrap()
                .tracked_asset_locks[&fixture.out_point];
            assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
            assert!(row.proof.is_none());
        }
    }

    /// The `RecoveredFromChain` proof-less fallback is bounded for the same
    /// reason, even though its wait resolves immediately whenever the
    /// chain-locked record it reads is still present. The accident that
    /// leaves a `RecoveredFromChain` row without its persisted proof can take
    /// the record too, and then the "resolves immediately by construction"
    /// argument yields an unbounded `Notify` loop. No re-typing: nothing is
    /// broadcast on this arm, so `FinalityTimeout` is the honest verdict.
    #[tokio::test(start_paused = true)]
    async fn unbounded_resume_of_a_proofless_recovered_row_terminates() {
        let (error, status) = resume_lock_at(
            Arc::new(AlwaysRejectedBroadcaster),
            AssetLockStatus::RecoveredFromChain,
            None,
        )
        .await;

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::FinalityTimeout(_)
            ),
            "a proof-less RecoveredFromChain resume must terminate, got {error:?}"
        );
        // Consumption-unknown: Platform may already have spent the lock, so
        // the timeout names none to resume.
        assert_eq!(error.held_asset_lock(), None, "{error:?}");
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(
            status,
            Some(AssetLockStatus::RecoveredFromChain),
            "the row keeps its status — the resume proved nothing new about it"
        );
    }
    /// How long the fake transport takes to "come up", expressed in
    /// readiness polls so the tests stay deterministic under a paused clock.
    const TRANSPORT_COMES_UP_AFTER_POLLS: u32 = 3;

    /// Broadcaster whose transport comes up partway through the resume, the
    /// way the SPV client does while an app is launching.
    ///
    /// Until it is up, `broadcast` reproduces `SpvRuntime`'s pre-send
    /// verdict for an unstarted client: `Rejected` — definitively never
    /// sent. Each attempt is recorded together with the readiness state at
    /// the moment it was made, so a test can tell "held the send until the
    /// transport was up" apart from "sent into a dead transport and got
    /// lucky".
    struct StartingUpBroadcaster {
        /// Readiness polls before the transport comes up; `None` never
        /// comes up at all.
        comes_up_after: Option<u32>,
        polls: AtomicU32,
        ready: AtomicBool,
        /// Every budget handed to `wait_until_ready`, in call order.
        readiness_budgets: Mutex<Vec<Duration>>,
        attempts: Mutex<Vec<(Transaction, bool)>>,
    }

    impl StartingUpBroadcaster {
        fn comes_up_after(polls: u32) -> Self {
            Self {
                comes_up_after: Some(polls),
                polls: AtomicU32::new(0),
                ready: AtomicBool::new(false),
                readiness_budgets: Mutex::new(Vec::new()),
                attempts: Mutex::new(Vec::new()),
            }
        }

        fn never_comes_up() -> Self {
            Self {
                comes_up_after: None,
                polls: AtomicU32::new(0),
                ready: AtomicBool::new(false),
                readiness_budgets: Mutex::new(Vec::new()),
                attempts: Mutex::new(Vec::new()),
            }
        }

        fn readiness_budgets(&self) -> Vec<Duration> {
            self.readiness_budgets
                .lock()
                .expect("readiness budget mutex")
                .clone()
        }

        fn attempts(&self) -> Vec<(Transaction, bool)> {
            self.attempts.lock().expect("attempts mutex").clone()
        }
    }

    #[async_trait]
    impl TransactionBroadcaster for StartingUpBroadcaster {
        async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
            let ready = self.ready.load(Ordering::SeqCst);
            self.attempts
                .lock()
                .expect("attempts mutex")
                .push((transaction.clone(), ready));
            if !ready {
                return Err(BroadcastError::Rejected {
                    reason: "SPV broadcast not sent: client not started".to_string(),
                });
            }
            Ok(transaction.txid())
        }

        async fn wait_until_ready(&self, timeout: Duration) -> bool {
            self.readiness_budgets
                .lock()
                .expect("readiness budget mutex")
                .push(timeout);
            tokio::time::timeout(timeout, async {
                let comes_up_after = match self.comes_up_after {
                    Some(polls) => polls,
                    // Never comes up. Park rather than spin, so a paused
                    // clock jumps straight to the budget's expiry however
                    // large that budget is.
                    None => match std::future::pending::<std::convert::Infallible>().await {},
                };
                loop {
                    let polls = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
                    if polls >= comes_up_after {
                        self.ready.store(true, Ordering::SeqCst);
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .is_ok()
        }
    }

    /// The launch catch-up resumes a `Built` lock while the SPV client is
    /// still starting. The resume gets exactly one send, and a send into an
    /// unstarted client draws `Rejected` — the never-sent verdict, which
    /// ends the `Built` arm. Nothing reschedules the catch-up, so a lock
    /// that loses that race stays at `Built` with its funds behind it, and
    /// every later session repeats the identical race. The send has to be
    /// held until the transport is actually up.
    #[tokio::test(start_paused = true)]
    async fn built_resume_holds_the_broadcast_until_the_transport_is_up() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_POLLS,
        ));
        let (error, status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::Built,
            Some(Duration::from_secs(300)),
        )
        .await;

        let attempts = broadcaster.attempts();
        assert_eq!(attempts.len(), 1, "the resume gets exactly one send");
        let (_broadcast_tx, was_ready) = &attempts[0];
        assert!(
            was_ready,
            "the send must land after the transport came up, not into a \
             client that cannot dispatch it"
        );
        assert_eq!(
            status,
            Some(AssetLockStatus::Broadcast),
            "a send that actually dispatched must advance the row: {error:?}"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "the resume must go on to the proof wait, not fail on the \
             broadcast: {error:?}"
        );
    }

    /// The transport wait must stay a delay and never become a park.
    ///
    /// Hosts drive the catch-up through the FFI's blocking entry point,
    /// several locks at a time, on a fixed-width thread pool — the same
    /// pool the host needs in order to reach `start_spv` and bring the
    /// transport up. A wait with no ceiling there parks the transport's own
    /// start, and the `None` these production call sites pass would be
    /// exactly that ceiling-free wait if the caller's budget were the only
    /// bound. `None` must draw the constant instead, and the resume must
    /// still terminate with the verdict it would have reported without any
    /// wait at all.
    ///
    /// That verdict is the non-terminal one. A pre-dispatch rejection says
    /// only that *this* attempt never left the device: a row sits at `Built`
    /// after a successful broadcast too, so an earlier send may be in a
    /// mempool or already mined. The resume keeps the row and its input
    /// reservation, which is exactly what the definite-rejection code
    /// promises it has released — a host honouring that promise would
    /// rebuild from other UTXOs and create a second asset lock beside a
    /// possibly-live one.
    #[tokio::test(start_paused = true)]
    async fn transport_wait_is_bounded_even_when_the_caller_named_no_timeout() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let (error, status) =
            resume_lock_at(broadcaster.clone(), AssetLockStatus::Built, None).await;

        assert_eq!(
            broadcaster.readiness_budgets().first(),
            Some(&BROADCAST_TRANSPORT_READY_WAIT),
            "an unbounded caller must still hand the transport wait a ceiling"
        );
        let PlatformWalletError::TransactionBroadcastUnconfirmed(reason) =
            error.dispatched_source()
        else {
            panic!(
                "once the wait expires the send is attempted anyway, and the \
                 pre-dispatch rejection it draws must surface as an unknown \
                 outcome — never as the definite rejection whose contract is \
                 that the inputs were released and a rebuild is safe: {error:?}"
            );
        };
        assert!(
            reason.contains("rejected before dispatch"),
            "the failure must name the undispatched send, so it is not \
             confused with the proof wait running out on a send that did \
             dispatch: {reason}"
        );
        assert_eq!(
            status,
            Some(AssetLockStatus::Built),
            "the row and its reservation stay exactly as they were — the \
             attempt proved nothing about any earlier send"
        );
        let attempts = broadcaster.attempts();
        assert_eq!(
            attempts.len(),
            1,
            "an expired wait still costs exactly ONE send. A second attempt \
             here would be a retry of a send whose outcome is unknown, which \
             is the double-broadcast this arm's contract exists to prevent"
        );
        assert!(
            !attempts[0].1,
            "and that one send goes into the transport as it actually is — \
             still down. The ceiling bounds the race, it does not resolve it"
        );
    }

    /// Regression: an offline `Broadcast` resume with a standing conflict
    /// must return after the transport-readiness wait, rejected send, and
    /// fresh local verdict reads. The unavailable transport cannot deliver a
    /// new proof, so the deferred retry owns the next wait for connectivity.
    ///
    /// A 10ms caller timeout cannot catch this delay: both the immediate path
    /// and an accidental proof wait finish inside that short explicit bound.
    /// Using `None` exercises the production proof-wait default, while paused
    /// time makes it practical to prove that only the 15s readiness wait ran.
    #[tokio::test(start_paused = true)]
    async fn offline_broadcast_resume_with_a_conflict_skips_the_dead_proof_wait() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let fixture = tracked_lock_at(broadcaster.clone(), AssetLockStatus::Broadcast).await;

        let (funded_input, spender_txid) = {
            let mut wm = fixture.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&fixture.wallet_id)
                .expect("wallet must remain registered");
            let funded_input = info
                .tracked_asset_locks
                .get(&fixture.out_point)
                .expect("lock stays tracked")
                .transaction
                .input
                .first()
                .expect("asset lock spends at least one input")
                .previous_output;
            let spender = transaction_spending(funded_input);
            let spender_txid = spender.txid();
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(spender_txid, record_for(spender, confirmed_at(1_234)));
            (funded_input, spender_txid)
        };

        let started = tokio::time::Instant::now();
        let error = fixture
            .manager
            .resume_asset_lock(&fixture.out_point, None)
            .await
            .expect_err("the standing conflict must explain the offline resume");
        let elapsed = started.elapsed();

        match error {
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input,
                spent_by,
                height,
            } => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(input, funded_input);
                assert_eq!(spent_by, spender_txid);
                assert_eq!(height, Some(1_234));
            }
            other => panic!("expected AssetLockInputContested, got {other:?}"),
        }
        assert_eq!(
            broadcaster.readiness_budgets(),
            vec![BROADCAST_TRANSPORT_READY_WAIT],
            "the foreground attempt gets exactly one bounded readiness wait"
        );
        assert_eq!(
            elapsed, BROADCAST_TRANSPORT_READY_WAIT,
            "the offline foreground resume must not add the default proof wait"
        );
        let attempts = broadcaster.attempts();
        assert_eq!(attempts.len(), 1, "the foreground resume gets one send");
        assert!(
            !attempts[0].1,
            "the send is rejected before dispatch because readiness was missed"
        );
    }

    /// Finality that lands while the post-rejection local probe is reading
    /// must outrank the conflict seen before the transport wait. The probe's
    /// persister fallback creates the narrow interleaving: it installs the
    /// chain-locked record after the probe's in-memory miss, then returns no
    /// record itself, so only a fresh read can observe the proof.
    ///
    /// The exact elapsed-time assertion also keeps this finality refresh from
    /// restoring the default proof wait to an offline `Broadcast` resume.
    #[tokio::test(start_paused = true)]
    async fn offline_broadcast_resume_refreshes_finality_before_reporting_a_conflict() {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let transaction_slot = Arc::new(Mutex::new(None::<Transaction>));
        let mutation_slot = Arc::clone(&transaction_slot);
        let persistence = Arc::new(InterleavedPersistence::new(
            Arc::clone(&wallet_manager),
            wallet_id,
            // Lookup 0 is the pre-transport proof probe. Lookup 1 injects
            // finality during the post-rejection probe, before the refreshed
            // conflict verdict is chosen.
            1,
            move |wm, wallet_id| {
                let transaction = mutation_slot
                    .lock()
                    .expect("transaction slot")
                    .clone()
                    .expect("asset-lock transaction was built");
                let info = wm
                    .get_wallet_info_mut(&wallet_id)
                    .expect("wallet must remain registered");
                insert_record(info, record_for(transaction, chain_locked_at(1_500)));
            },
        ));
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let manager = AssetLockManager::new(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .expect("mock SDK"),
            ),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster.clone(),
            WalletPersister::new(
                wallet_id,
                Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
            ),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                4,
                &signer,
            )
            .await
            .expect("build asset-lock transaction");
        let out_point = OutPoint::new(transaction.txid(), 0);
        *transaction_slot.lock().expect("transaction slot") = Some(transaction.clone());

        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            insert_record(
                info,
                record_for(
                    transaction_spending(transaction.input[0].previous_output),
                    confirmed_at(1_234),
                ),
            );
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Broadcast,
                    proof: None,
                },
            );
        }

        let started = tokio::time::Instant::now();
        let (proof, _path) = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect("fresh local finality must outrank the stale conflict snapshot");
        let elapsed = started.elapsed();

        assert!(
            persistence.fired(),
            "finality must land during the post-rejection proof probe"
        );
        match proof {
            dpp::prelude::AssetLockProof::Chain(chain) => {
                assert_eq!(chain.out_point, out_point);
                assert_eq!(chain.core_chain_locked_height, 1_500);
            }
            other => panic!("expected a ChainAssetLockProof, got {other:?}"),
        }
        assert_eq!(
            broadcaster.readiness_budgets(),
            vec![BROADCAST_TRANSPORT_READY_WAIT],
            "the foreground attempt gets exactly one bounded readiness wait"
        );
        assert_eq!(
            elapsed, BROADCAST_TRANSPORT_READY_WAIT,
            "refreshing finality must not restore the default proof wait"
        );
    }

    /// Removing a wallet while an offline resume is suspended invalidates
    /// every claim about its tracked row. The post-rejection refresh must
    /// preserve that lookup error instead of reporting an unknown broadcast
    /// outcome whose contract says the row and reservation still exist.
    #[tokio::test(start_paused = true)]
    async fn offline_broadcast_resume_preserves_wallet_removal_during_refresh() {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persistence = Arc::new(InterleavedPersistence::new(
            Arc::clone(&wallet_manager),
            wallet_id,
            // Lookup 0 is the pre-transport proof probe. Lookup 1 removes the
            // wallet during the post-rejection probe.
            1,
            move |wm, wallet_id| {
                wm.remove_wallet(&wallet_id)
                    .expect("wallet removal must win the interleaving");
            },
        ));
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let manager = AssetLockManager::new(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .expect("mock SDK"),
            ),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster.clone(),
            WalletPersister::new(
                wallet_id,
                Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
            ),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                4,
                &signer,
            )
            .await
            .expect("build asset-lock transaction");
        let out_point = OutPoint::new(transaction.txid(), 0);

        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            insert_record(
                info,
                record_for(
                    transaction_spending(transaction.input[0].previous_output),
                    confirmed_at(1_234),
                ),
            );
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 4,
                    amount: 1_000_000,
                    status: AssetLockStatus::Broadcast,
                    proof: None,
                },
            );
        }

        let started = tokio::time::Instant::now();
        let error = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect_err("a removed wallet must stop the resume");
        let elapsed = started.elapsed();

        assert!(
            persistence.fired(),
            "the wallet-removal interleaving must run"
        );
        assert!(
            matches!(error, PlatformWalletError::WalletNotFound(_)),
            "a removed wallet must report WalletNotFound, got {error:?}"
        );
        assert_eq!(
            elapsed, BROADCAST_TRANSPORT_READY_WAIT,
            "wallet removal must not restore the default proof wait"
        );
    }

    /// A caller that named its own budget keeps it: the transport wait is
    /// capped by the constant, and whatever it consumes is deducted so the
    /// resume's total stays inside what the caller asked for.
    #[tokio::test(start_paused = true)]
    async fn transport_wait_is_capped_and_deducted_from_the_caller_budget() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let caller_budget = Duration::from_secs(300);
        let started = tokio::time::Instant::now();
        let (_error, _status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::Broadcast,
            Some(caller_budget),
        )
        .await;
        let elapsed = started.elapsed();

        assert_eq!(
            broadcaster.readiness_budgets().first(),
            Some(&BROADCAST_TRANSPORT_READY_WAIT),
            "the caller's 300s must not become a 300s transport wait"
        );
        assert!(
            elapsed <= caller_budget,
            "the transport wait must come out of the caller's budget, not \
             on top of it: {elapsed:?} > {caller_budget:?}"
        );
    }

    /// The deduction is only observable once the transport actually comes
    /// up: the resume then goes on to the proof wait, and what that wait
    /// gets is the caller's budget MINUS what readiness spent.
    ///
    /// Without the subtraction the proof wait starts a fresh full budget
    /// and the resume overruns the bound its caller asked for — by the
    /// transport wait's whole length, up to 15s of a budget the host sized
    /// for its own timeout. Under a paused clock the total is exact, so it
    /// is the total that is asserted: readiness plus proof, inside the
    /// caller's budget, to the millisecond.
    #[tokio::test(start_paused = true)]
    async fn a_ready_transport_leaves_the_rest_of_the_budget_to_the_proof_wait() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_POLLS,
        ));
        let caller_budget = Duration::from_secs(300);
        let started = tokio::time::Instant::now();
        let (error, _status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::Built,
            Some(caller_budget),
        )
        .await;
        let elapsed = started.elapsed();

        assert!(
            broadcaster
                .attempts()
                .first()
                .is_some_and(|(_, ready)| *ready),
            "the premise: the transport came up and the send dispatched, so \
             the resume reached the proof wait this test measures"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "and that proof wait is what ran out, not the broadcast: {error:?}"
        );
        assert_eq!(
            elapsed, caller_budget,
            "readiness plus proof must total exactly the caller's budget — \
             a proof wait handed the undiminished budget overruns it by \
             however long readiness took"
        );
    }

    /// A caller whose budget is already below the ceiling gets its own
    /// number, not the ceiling.
    ///
    /// `min(caller, 15s)` is the whole policy: the constant is an upper
    /// bound on the wait, never a floor under it. A host that asks for a 5s
    /// resume has usually sized that against something of its own — a
    /// foreground refresh, a watchdog — and spending 15s in the transport
    /// wait alone would blow through it three times over before the send is
    /// even attempted.
    #[tokio::test(start_paused = true)]
    async fn a_caller_budget_under_the_ceiling_is_the_whole_transport_wait() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let caller_budget = Duration::from_secs(5);
        let started = tokio::time::Instant::now();
        let (error, _status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::Built,
            Some(caller_budget),
        )
        .await;
        let elapsed = started.elapsed();

        assert_eq!(
            broadcaster.readiness_budgets().first(),
            Some(&caller_budget),
            "a caller under the ceiling hands the transport wait its own \
             budget — the constant caps the wait, it never extends it"
        );
        assert_eq!(
            elapsed, caller_budget,
            "and the resume ends inside that budget rather than at the \
             ceiling: {error:?}"
        );
    }

    /// The `Broadcast` arm's defensive re-broadcast is worth attempting only
    /// once the transport can carry it: rejected before dispatch it proves
    /// nothing, ends the resume as an unknown outcome, and leaves the row to
    /// be retried on some later launch. It has to wait too.
    #[tokio::test(start_paused = true)]
    async fn broadcast_resume_also_holds_its_rebroadcast_for_the_transport() {
        let broadcaster = Arc::new(StartingUpBroadcaster::comes_up_after(
            TRANSPORT_COMES_UP_AFTER_POLLS,
        ));
        let (error, status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::Broadcast,
            Some(Duration::from_secs(300)),
        )
        .await;

        let attempts = broadcaster.attempts();
        assert_eq!(attempts.len(), 1, "one defensive re-broadcast");
        assert!(
            attempts[0].1,
            "the defensive re-broadcast must wait for the transport too — \
             rejected before dispatch it proves nothing and only ends the \
             resume early"
        );
        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "a dispatched re-broadcast leaves the resume in the proof wait: \
             {error:?}"
        );
        assert_eq!(status, Some(AssetLockStatus::Broadcast));
    }

    /// An arm that broadcasts nothing must not consult the transport at all.
    ///
    /// The proof-less `RecoveredFromChain` fallback resolves from an
    /// already chain-locked record, and four production call sites reach it
    /// with `timeout: None`. Gating it would buy nothing and cost every one
    /// of them the full transport wait on a device whose SPV client is
    /// down.
    #[tokio::test(start_paused = true)]
    async fn a_resume_that_broadcasts_nothing_never_waits_for_the_transport() {
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let (error, _status) = resume_lock_at(
            broadcaster.clone(),
            AssetLockStatus::RecoveredFromChain,
            None,
        )
        .await;

        assert!(
            broadcaster.readiness_budgets().is_empty(),
            "a proof-only arm must not wait on a transport it never uses"
        );
        assert!(
            broadcaster.attempts().is_empty(),
            "a proof-only arm must not broadcast"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::FinalityTimeout(_)
            ),
            "unchanged verdict for a record that never becomes final: {error:?}"
        );
        // Consumption-unknown: no lock is named for resume.
        assert_eq!(error.held_asset_lock(), None);
    }

    /// Resume a row at `status` whose funding record is ALREADY IS-locked,
    /// over a transport that never comes up, and report what the resume
    /// cost in virtual time.
    ///
    /// The IS-locked record is the ordinary state of a lock whose proof
    /// arrived while nothing was waiting for it: `LockNotifyHandler` only
    /// wakes waiters, so the record is enriched and the tracked status is
    /// left where it was.
    async fn locally_final_resume_over_a_down_transport(
        status: AssetLockStatus,
    ) -> (
        dpp::prelude::AssetLockProof,
        Duration,
        Arc<StartingUpBroadcaster>,
        AssetLockStatus,
    ) {
        use dashcore::ephemerealdata::instant_lock::InstantLock;

        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let broadcaster = Arc::new(StartingUpBroadcaster::never_comes_up());
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
            WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            let record = TransactionRecord::new(
                transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InstantSend(InstantLock::default()),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded wallet has BIP44 account 0")
                .transactions_mut()
                .insert(record.txid, record);
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    identity_index: 4,
                    amount: 1_000_000,
                    status,
                    proof: None,
                },
            );
        }

        let started = tokio::time::Instant::now();
        let (proof, _path) = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect("an already-final lock must resume with no transport at all");
        let elapsed = started.elapsed();
        let tracked = wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("lock stays tracked")
            .status
            .clone();
        (proof, elapsed, broadcaster, tracked)
    }

    /// Broadcaster whose transport comes up carrying the finality the record
    /// was missing, and whose sends never leave the device anyway.
    ///
    /// This is the second half of the launch window: the resume's opening
    /// probe reads a record with no proof in it, SPV connects and delivers
    /// the lock event while the resume is waiting for exactly that, and the
    /// send that follows still draws the pre-dispatch rejection because the
    /// client has no peers yet. Filing the record from inside
    /// `wait_until_ready` is what puts finality in that gap deterministically.
    struct FinalityArrivesWithTheTransport {
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        transaction: Mutex<Option<Transaction>>,
        sends: AtomicU32,
    }

    impl FinalityArrivesWithTheTransport {
        fn sends(&self) -> u32 {
            self.sends.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl TransactionBroadcaster for FinalityArrivesWithTheTransport {
        async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            Err(BroadcastError::Rejected {
                reason: "SPV broadcast not sent: no connected peers".to_string(),
            })
        }

        async fn wait_until_ready(&self, _timeout: Duration) -> bool {
            let transaction = self
                .transaction
                .lock()
                .expect("funding transaction slot")
                .clone()
                .expect("the fixture files the transaction before resuming");
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered");
            insert_record(
                info,
                record_for(
                    transaction,
                    TransactionContext::InstantSend(
                        dashcore::ephemerealdata::instant_lock::InstantLock::default(),
                    ),
                ),
            );
            true
        }
    }

    /// Regression: finality that lands DURING the transport wait must still
    /// complete the resume, even though the send it makes afterwards is
    /// rejected before dispatch.
    ///
    /// The opening probe is not the only place a proof can appear. The
    /// transport wait is what SPV needs in order to connect, and connecting
    /// is what delivers the lock event — so on the launch pass the record is
    /// routinely enriched inside the very wait that precedes the send, while
    /// the send itself still draws the never-sent verdict from a client with
    /// no peers. Reading the record again after that rejection is the only
    /// thing standing between an already-final lock and a resume that fails
    /// it every launch.
    async fn finality_landing_in_the_transport_wait_completes_the_resume(status: AssetLockStatus) {
        let (wallet_manager, wallet_id, _balance, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let broadcaster = Arc::new(FinalityArrivesWithTheTransport {
            wallet_manager: Arc::clone(&wallet_manager),
            wallet_id,
            transaction: Mutex::new(None),
            sends: AtomicU32::new(0),
        });
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::clone(&broadcaster) as Arc<dyn TransactionBroadcaster>,
            WalletPersister::new(wallet_id, Arc::new(RecordingPersistence::default())),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                4,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        *broadcaster
            .transaction
            .lock()
            .expect("funding transaction slot") = Some(transaction.clone());
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction,
                        account_index: 0,
                        funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                        identity_index: 4,
                        amount: 1_000_000,
                        status,
                        proof: None,
                    },
                );
        }

        let (proof, _path) = manager
            .resume_asset_lock(&out_point, None)
            .await
            .expect("a lock made final during the transport wait must still resume");
        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "the proof must come from the record the transport wait filed: {proof:?}"
        );
        assert_eq!(
            broadcaster.sends(),
            1,
            "the resume must have gone through the send — this is the arm that \
             reads the record AFTER a rejection, not the opening probe"
        );
        assert_eq!(
            wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&out_point)
                .expect("lock stays tracked")
                .status,
            AssetLockStatus::InstantSendLocked,
            "the resume must advance the row exactly as a waited-for proof would"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn finality_landing_in_the_transport_wait_completes_a_built_resume() {
        finality_landing_in_the_transport_wait_completes_the_resume(AssetLockStatus::Built).await;
    }

    #[tokio::test(start_paused = true)]
    async fn finality_landing_in_the_transport_wait_completes_a_broadcast_resume() {
        finality_landing_in_the_transport_wait_completes_the_resume(AssetLockStatus::Broadcast)
            .await;
    }

    /// Regression: a `Built` row that is already final locally must complete
    /// offline, without paying the transport-readiness ceiling first.
    ///
    /// This is the canonical launch shape — `catchUpStuckAssetLocks` resumes
    /// rows before `start_spv` — and for a row whose proof is already in the
    /// record there is nothing for the transport to carry. Consulting
    /// readiness first cost that resume the full ceiling on every launch of
    /// an offline device and then completed it from the same record anyway.
    ///
    /// `start_paused` makes the cost measurable: the assertion is that
    /// virtual time does not advance at all, which no arrangement of a
    /// sleeping wait can satisfy.
    #[tokio::test(start_paused = true)]
    async fn a_locally_final_built_row_completes_without_touching_the_transport() {
        let (proof, elapsed, broadcaster, status) =
            locally_final_resume_over_a_down_transport(AssetLockStatus::Built).await;

        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "the proof must come from the record's InstantSend context: {proof:?}"
        );
        assert!(
            broadcaster.readiness_budgets().is_empty(),
            "a row that needs no send must not wait for a transport to carry \
             it: readiness was consulted with {:?}",
            broadcaster.readiness_budgets()
        );
        assert!(
            broadcaster.attempts().is_empty(),
            "and it must not broadcast either — the transaction is already final"
        );
        assert_eq!(
            elapsed,
            Duration::ZERO,
            "the whole resume must cost no time at all; anything else is the \
             readiness ceiling being paid by a lock that is already finished"
        );
        assert_eq!(
            status,
            AssetLockStatus::InstantSendLocked,
            "the row is advanced exactly as a waited-for proof would advance it"
        );
    }

    /// The `Broadcast` twin: the defensive re-broadcast exists to revive a
    /// transaction no node still holds, which an already-final record proves
    /// is not this one.
    #[tokio::test(start_paused = true)]
    async fn a_locally_final_broadcast_row_completes_without_touching_the_transport() {
        let (proof, elapsed, broadcaster, status) =
            locally_final_resume_over_a_down_transport(AssetLockStatus::Broadcast).await;

        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "the proof must come from the record's InstantSend context: {proof:?}"
        );
        assert!(
            broadcaster.readiness_budgets().is_empty(),
            "the defensive re-broadcast is skipped outright, so its transport \
             wait must be skipped with it: readiness was consulted with {:?}",
            broadcaster.readiness_budgets()
        );
        assert!(
            broadcaster.attempts().is_empty(),
            "nothing to revive: the record already holds finality"
        );
        assert_eq!(
            elapsed,
            Duration::ZERO,
            "the whole resume must cost no time at all; anything else is the \
             readiness ceiling being paid by a lock that is already finished"
        );
        assert_eq!(
            status,
            AssetLockStatus::InstantSendLocked,
            "the row is advanced exactly as a waited-for proof would advance it"
        );
    }

    // -----------------------------------------------------------------
    // Input cap on resume (dashpay/platform#5714)
    // -----------------------------------------------------------------

    /// A tracked row whose transaction was built by the build-only API:
    /// `coins` coins of 1 000 000 duffs under a recording broadcaster and
    /// persister, with the lock tracked at `status` the way a row from before
    /// the pre-broadcast check is restored. key-wallet refuses to build an
    /// asset lock over 100 inputs, so `padding` unsigned inputs appended
    /// after the build stand in for a row built before that cap.
    struct SmallCoinRow {
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        manager: AssetLockManager<RecordingBroadcaster>,
        broadcaster: Arc<RecordingBroadcaster>,
        persistence: Arc<RecordingPersistence>,
        transaction: Transaction,
        out_point: OutPoint,
    }

    impl SmallCoinRow {
        async fn tracked(
            coins: usize,
            amount_duffs: u64,
            padding: u8,
            status: AssetLockStatus,
        ) -> Self {
            let (wallet_manager, wallet_id, _generation, signer) =
                crate::test_support::funded_wallet_manager_with_outputs(
                    StandardAccountType::BIP44Account,
                    &vec![1_000_000; coins],
                )
                .await;
            let broadcaster = Arc::new(RecordingBroadcaster::default());
            let persistence = Arc::new(RecordingPersistence::default());
            let sdk = Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .expect("mock sdk"),
            );
            let manager = AssetLockManager::new(
                sdk,
                Arc::clone(&wallet_manager),
                wallet_id,
                Arc::new(Notify::new()),
                Arc::clone(&broadcaster),
                WalletPersister::new(wallet_id, Arc::clone(&persistence) as Arc<_>),
            );
            let (mut transaction, _path) = manager
                .build_asset_lock_transaction(
                    amount_duffs,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    4,
                    &signer,
                )
                .await
                .expect("the lock fits the input cap");
            transaction.input.extend((0..padding).map(|byte| TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([byte; 32]), 0),
                ..Default::default()
            }));
            let out_point = OutPoint::new(transaction.txid(), 0);
            {
                let mut wm = wallet_manager.write().await;
                wm.get_wallet_info_mut(&wallet_id)
                    .expect("wallet must remain registered")
                    .tracked_asset_locks
                    .insert(
                        out_point,
                        TrackedAssetLock {
                            operation_id: None,
                            out_point,
                            transaction: transaction.clone(),
                            account_index: 0,
                            funding_type: AssetLockFundingType::IdentityRegistration,
                            identity_index: 4,
                            amount: amount_duffs,
                            status,
                            proof: None,
                            shielded_recipient: None,
                        },
                    );
            }
            Self {
                wallet_manager,
                wallet_id,
                manager,
                broadcaster,
                persistence,
                transaction,
                out_point,
            }
        }

        /// A row over the cap: a lock of exactly 100 inputs plus two padding
        /// inputs.
        async fn oversized(status: AssetLockStatus) -> Self {
            let row = Self::tracked(100, 98_000_000, 2, status).await;
            assert!(
                row.transaction.input.len() > 100,
                "fixture must exceed the cap"
            );
            row
        }

        async fn file_record(&self, context: TransactionContext) {
            let record = record_for(self.transaction.clone(), context);
            let mut wm = self.wallet_manager.write().await;
            wm.get_wallet_info_mut(&self.wallet_id)
                .expect("wallet must remain registered")
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(record.txid, record);
        }

        async fn status(&self) -> Option<AssetLockStatus> {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&self.out_point)
                .map(|lock| lock.status.clone())
        }

        fn sends(&self) -> usize {
            self.broadcaster
                .transactions
                .lock()
                .expect("recording broadcaster mutex")
                .len()
        }

        fn persisted_removal(&self) -> bool {
            self.persistence
                .stored
                .lock()
                .expect("recording persistence mutex")
                .iter()
                .filter_map(|cs| cs.asset_locks.as_ref())
                .any(|cs| cs.removed.contains(&self.out_point))
        }
    }

    async fn assert_refused_on_resume(status: AssetLockStatus) {
        let row = SmallCoinRow::oversized(status.clone()).await;

        let error = row
            .manager
            .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("an oversized lock must not resume");

        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockTooManyInputs {
                    count,
                    max: 100,
                    resumed: true,
                } if count > 100
            ),
            "{error:?}"
        );
        // An earlier attempt may have sent the row: ambiguous, not `NotSent`.
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(row.sends(), 0, "nothing may be sent: every peer drops it");
        assert_eq!(
            row.status().await,
            Some(status),
            "the row stays: an older node may have mined the lock"
        );
        assert!(!row.persisted_removal(), "nothing is removed");
    }

    /// A `Built` row over the cap, built before the pre-broadcast check
    /// existed, is refused on resume: no send, the row untouched, and the
    /// host gets the typed refusal it can act on.
    #[tokio::test]
    async fn should_refuse_to_resume_an_oversized_built_row_without_sending() {
        assert_refused_on_resume(AssetLockStatus::Built).await;
    }

    /// The `Broadcast` twin: the earlier send was dropped silently, so the
    /// defensive re-broadcast would be too.
    #[tokio::test]
    async fn should_refuse_to_resume_an_oversized_broadcast_row_without_sending() {
        assert_refused_on_resume(AssetLockStatus::Broadcast).await;
    }

    /// Exactly the cap still re-sends: the check is `>`, as on the build.
    #[tokio::test]
    async fn should_still_re_broadcast_a_resumed_lock_of_exactly_100_inputs() {
        let row = SmallCoinRow::tracked(100, 98_000_000, 0, AssetLockStatus::Built).await;
        assert_eq!(row.transaction.input.len(), 100);

        let error = row
            .manager
            .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
            .await
            .expect_err("no proof arrives");

        assert!(
            matches!(error, PlatformWalletError::FinalityTimeout(_)),
            "{error:?}"
        );
        assert_eq!(row.sends(), 1, "a lock that fits is re-sent as before");
        assert_eq!(row.status().await, Some(AssetLockStatus::Broadcast));
    }

    /// A proof outranks the cap: a node from before the relay rule may have
    /// mined the lock, and the record then already proves it. The resume
    /// completes from that proof.
    #[tokio::test]
    async fn should_complete_an_oversized_row_from_a_local_proof() {
        use dashcore::ephemerealdata::instant_lock::InstantLock;

        let row = SmallCoinRow::oversized(AssetLockStatus::Built).await;
        row.file_record(TransactionContext::InstantSend(InstantLock::default()))
            .await;

        let (proof, _path) = row
            .manager
            .resume_asset_lock(&row.out_point, Some(Duration::from_millis(10)))
            .await
            .expect("a locally final lock completes, cap or no cap");

        assert!(
            matches!(proof, dpp::prelude::AssetLockProof::Instant(_)),
            "{proof:?}"
        );
        assert_eq!(row.sends(), 0);
        assert_eq!(row.status().await, Some(AssetLockStatus::InstantSendLocked));
        assert!(!row.persisted_removal());
    }
}
