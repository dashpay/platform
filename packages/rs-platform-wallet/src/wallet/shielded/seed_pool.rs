//! Orchestrated batch seeding of the shielded pool's anonymity set.
//!
//! Dash Platform's shielded pool enforces a 250-note anonymity-set
//! minimum on every *outgoing* shielded transition (transfer / unshield
//! / withdrawal / identity-create-from-pool): `validate_minimum_pool_notes`
//! in rs-drive-abci rejects them with "pool has N notes but minimum 250
//! required". After a devnet reset *without* the `DRIVE_SHIELDED_SNAPSHOT`
//! genesis ingest, the pool starts empty and the whole shielded feature
//! set is unusable until enough notes exist.
//!
//! This module seeds the pool from the example app in one user action:
//! it submits a series of `ShieldFromAssetLock` (Type 18) transitions,
//! each carrying one real note to the wallet's own default shielded
//! address plus **zero-value anonymity-set filler** outputs
//! (`dummy_outputs`). Each batch publishes as many Orchard actions as one
//! transition carries at the network's protocol version: the 16 of the
//! consensus cap (`max_shielded_transition_actions`) from protocol version
//! 16, and before it the 6 that fit the 20 KiB transaction-size limit; see
//! [`max_actions_per_batch`]. Inbound transitions (Type 15 Shield, Type
//! 18 ShieldFromAssetLock) are NOT subject to the 250-note minimum, so
//! seeding runs against an empty pool.
//!
//! ## Why this is a devnet/testnet-only utility
//!
//! Seeding burns real asset-lock value (one L1 lock + the per-action
//! shielded fee per batch) purely to inflate the note count. It is a
//! development/testing convenience; the mainnet pool is seeded at genesis
//! via `DRIVE_SHIELDED_SNAPSHOT`. [`shielded_seed_pool_notes`] therefore
//! hard-errors on `Network::Mainnet`.

use std::future::Future;

use dashcore::OutPoint;
use tokio_util::sync::CancellationToken;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::types::shielded::fetch_shielded_notes_count;
use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::shielded::max_shielded_actions_per_transition;
use dpp::version::PlatformVersion;

use crate::wallet::asset_lock::orchestration::{AssetLockFunding, CL_FALLBACK_TIMEOUT};
use crate::wallet::shielded::fund_from_asset_lock::shield_from_asset_lock_num_actions;
use crate::wallet::shielded::CachedOrchardProver;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletError;

/// Maximum Orchard actions per seeding batch: the most actions one shielded transition carries
/// on `platform_version`. Through protocol version 15 that is bounded by the transition size
/// limit (`system_limits.max_state_transition_size`, 20,480 bytes there) and not by the
/// consensus action cap, because the Halo 2 proof grows with the action count; from protocol
/// version 16 the limit is 65,535 bytes and the cap is the bound. See
/// [`max_shielded_actions_per_transition`] for the measured sizes. Where the size binds, a lock
/// whose InstantSend proof is large (many funding inputs) carries a smaller batch, sized once
/// its proof is known (`shielded_fund_from_asset_lock`).
fn max_actions_per_batch(platform_version: &PlatformVersion) -> u64 {
    u64::from(max_shielded_actions_per_transition(platform_version))
}

/// Default total pool-note target. Matches the consensus 250-note
/// anonymity-set minimum the seeding exists to satisfy.
pub const DEFAULT_SEED_POOL_TARGET_NOTES: u64 = 250;

/// Value (in credits) of the single *real* note each batch shields to the
/// wallet's own default address. Kept small — the point of seeding is the
/// note count, not the balance — but non-zero so the real output is a
/// spendable, recoverable note for the seeding wallet (the fillers are
/// zero-value and unrecoverable).
const REAL_NOTE_VALUE_CREDITS: u64 = 1_000_000;

/// Attempts per batch before a `FinalityTimeout` is treated as fatal.
/// Each retry pauses [`SEED_BATCH_RETRY_PAUSE`] first, long enough for a
/// core block to confirm the chained asset-lock change outputs that
/// caused the IS/CL proofs to stall (observed around ~25-30 rapid
/// back-to-back batches, core's unconfirmed-ancestor depth limit).
const SEED_BATCH_FINALITY_RETRIES: u32 = 3;

/// Pause before retrying a batch whose finality proof timed out.
const SEED_BATCH_RETRY_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);

/// Progress update emitted once per batch (before and after submission).
#[derive(Debug, Clone, Copy)]
pub struct SeedPoolProgress {
    /// 0-based index of the batch about to run / just completed.
    pub batch_index: u64,
    /// Estimated total number of batches needed to reach `target` from
    /// the count observed when the operation started. An estimate only —
    /// concurrent activity on the pool can shift the real count.
    pub batches_total_estimate: u64,
    /// Pool note count observed at this checkpoint.
    pub pool_notes_now: u64,
    /// The target total note count the operation is driving toward.
    pub target: u64,
}

/// Terminal outcome of a seeding run.
#[derive(Debug, Clone, Copy)]
pub struct SeedPoolOutcome {
    /// Pool note count observed after the final batch (and the
    /// already-satisfied early-return case).
    pub final_pool_notes: u64,
    /// Number of `ShieldFromAssetLock` batches actually submitted.
    pub batches_submitted: u64,
    /// The target the run was driving toward.
    pub target: u64,
}

impl PlatformWallet {
    /// Seed the shielded pool up to `target_total_notes` by submitting a
    /// series of `ShieldFromAssetLock` (Type 18) batches, each adding up
    /// to [`max_actions_per_batch`] notes (1 real, the others zero-value
    /// anonymity-set fillers).
    ///
    /// Devnet/testnet-only: hard-errors on `Network::Mainnet` (the mainnet
    /// pool is seeded at genesis via `DRIVE_SHIELDED_SNAPSHOT`).
    ///
    /// # Arguments
    ///
    /// * `wallet_id` — the 32-byte id of the wallet that funds the seeding
    ///   and owns the real notes (and whose default shielded address at
    ///   `account` receives them).
    /// * `account` — BIP44 account index whose default Orchard address
    ///   receives each batch's real note. Must be bound (`bind_shielded`).
    /// * `target_total_notes` — drive the on-chain pool note count up to
    ///   (at least) this value. If the pool already has at least this
    ///   many notes, the run is a no-op that returns the current count.
    /// * `funding_account_index` — BIP44 Core account whose UTXOs fund
    ///   each per-batch asset lock.
    /// * `asset_lock_signer` — external signer for each batch's asset-lock
    ///   proof signature (the raw key never crosses the FFI boundary).
    /// * `progress` — invoked before each batch (with the count observed
    ///   so far) and after each batch's proven execution. Lets the host
    ///   render a live "batch i/~n, M/target notes" counter during the
    ///   ~20–40 min run.
    /// * `settings` — optional `PutSettings` forwarded to each batch's
    ///   broadcast.
    ///
    /// Batches run **serially**: each waits for proven execution (the
    /// same `broadcast_and_wait` the single-note fund flow uses) before
    /// the next starts. A batch failure aborts the run and returns the
    /// error; notes from already-completed batches stay in the pool.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_seed_pool_notes<AS, F>(
        &self,
        coordinator: &std::sync::Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        wallet_id: &[u8; 32],
        account: u32,
        target_total_notes: u64,
        funding_account_index: u32,
        asset_lock_signer: &AS,
        progress: F,
        settings: Option<PutSettings>,
    ) -> Result<SeedPoolOutcome, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        F: Fn(SeedPoolProgress) + Send + Sync,
    {
        // HARD GATE: this is a devnet/testnet seeding utility. The mainnet
        // pool is seeded at genesis (DRIVE_SHIELDED_SNAPSHOT); seeding it
        // from a client would burn real value to no purpose.
        if self.network() == key_wallet::Network::Mainnet {
            return Err(seed_refusal(
                PlatformWalletError::ShieldedBuildError(
                    "shielded_seed_pool_notes is a devnet/testnet utility and is disabled on \
                     mainnet (Network::Mainnet) — the mainnet shielded pool is seeded at genesis \
                     via DRIVE_SHIELDED_SNAPSHOT"
                        .to_string(),
                ),
                false,
            ));
        }

        // The wallet must own this id and have its shielded sub-wallet
        // bound, or there's no default address to send the real notes to.
        if self.wallet_id() != *wallet_id {
            return Err(seed_refusal(
                PlatformWalletError::ShieldedBuildError(format!(
                    "shielded_seed_pool_notes called with wallet_id {} but this wallet is {}",
                    hex::encode(wallet_id),
                    hex::encode(self.wallet_id())
                )),
                false,
            ));
        }
        // Snapshot the starting count so the batch-total estimate is
        // stable for the whole run.
        let sdk = self.sdk_arc();
        let start_notes = seed_batch_checkpoint(
            &self.asset_locks.finality_cancel,
            None,
            fetch_shielded_notes_count(&sdk),
        )
        .await
        .map_err(|e| seed_refusal(e, false))?
        .map_err(|e| {
            seed_refusal(
                PlatformWalletError::ShieldedBuildError(format!(
                    "failed to fetch shielded notes count before seeding: {e}"
                )),
                false,
            )
        })?;

        let max_batch_actions = max_actions_per_batch(sdk.version());
        let batches_total_estimate =
            estimate_batches(start_notes, target_total_notes, max_batch_actions);

        // Already satisfied — nothing to do.
        if start_notes >= target_total_notes {
            let outcome = SeedPoolOutcome {
                final_pool_notes: start_notes,
                batches_submitted: 0,
                target: target_total_notes,
            };
            progress(SeedPoolProgress {
                batch_index: 0,
                batches_total_estimate,
                pool_notes_now: start_notes,
                target: target_total_notes,
            });
            return Ok(outcome);
        }

        // Resolved only once seeding is actually needed, so the
        // already-satisfied no-op path above works even when the
        // shielded sub-wallet isn't bound.
        let recipient = seed_batch_checkpoint(
            &self.asset_locks.finality_cancel,
            None,
            self.seed_pool_recipient(account),
        )
        .await
        .and_then(|recipient| recipient)
        .map_err(|e| seed_refusal(e, false))?;

        // One prover handle for the whole run (zero-sized; shares the
        // process-global cached proving key).
        let prover: &'static CachedOrchardProver = &CachedOrchardProver;

        let mut pool_notes_now = start_notes;
        let mut batches_submitted = 0u64;

        while pool_notes_now < target_total_notes {
            seed_batch_checkpoint(&self.asset_locks.finality_cancel, None, async {})
                .await
                .map_err(|e| seed_refusal(e, batches_submitted > 0))?;
            let remaining = target_total_notes - pool_notes_now;

            // Notes this batch adds: 1 real + `dummy_outputs` fillers,
            // capped at the per-transition action limit. On the final
            // stretch, only add as many as still needed.
            let notes_this_batch = std::cmp::min(remaining, max_batch_actions).max(1) as usize;
            // `notes_this_batch` includes the real note; the rest are
            // fillers. (`max(1, ..)` above guarantees `>= 1`.)
            let dummy_outputs = notes_this_batch - 1;

            progress(SeedPoolProgress {
                batch_index: batches_submitted,
                batches_total_estimate,
                pool_notes_now,
                target: target_total_notes,
            });

            // Size the per-batch asset lock: pool_fee (priced from the
            // SAME on-wire action count consensus charges) + the real
            // note's value. `shielded_fund_from_asset_lock` re-derives
            // `shield_amount = lock_value − pool_fee` internally, so the
            // real note lands at ~REAL_NOTE_VALUE_CREDITS and the surplus
            // is structurally zero.
            let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
            let pool_fee = Self::shield_from_asset_lock_pool_fee(num_actions, self.sdk.version())
                .map_err(|e| seed_refusal(e, batches_submitted > 0))?;
            let lock_credits = pool_fee
                .checked_add(REAL_NOTE_VALUE_CREDITS)
                .ok_or_else(|| {
                    seed_refusal(
                        PlatformWalletError::ShieldedBuildError(
                            "seed batch lock amount overflowed credits".to_string(),
                        ),
                        batches_submitted > 0,
                    )
                })?;
            let amount_duffs = lock_credits.div_ceil(CREDITS_PER_DUFF);

            // Retries a finality timeout by resuming the batch's own lock.
            fund_seed_batch(
                &self.asset_locks.finality_cancel,
                batches_submitted,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs,
                    account_index: funding_account_index,
                    max_fee_duffs: None,
                },
                |funding| async move {
                    let out_point = match &funding {
                        AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                            Some(*out_point)
                        }
                        _ => None,
                    };
                    let token = &self.asset_locks.finality_cancel;
                    let _shield_guard = tokio::select! {
                        biased;
                        _ = token.cancelled() => return Err(PlatformWalletError::FinalityCancelled(out_point)),
                        guard = self.shield_guard.lock() => guard,
                    };
                    if token.is_cancelled() {
                        return Err(PlatformWalletError::FinalityCancelled(out_point));
                    }
                    self.shielded_fund_from_asset_lock_inner(
                        coordinator,
                        funding,
                        vec![(recipient, None)],
                        asset_lock_signer,
                        prover,
                        None,
                        dummy_outputs,
                        settings,
                        // Bounded: a ChainLock timeout here is the deliberate
                        // unconfirmed-ancestor pacing signal the batch retries on.
                        Some(CL_FALLBACK_TIMEOUT),
                        None,
                    )
                    .await
                },
            )
            .await?;

            batches_submitted += 1;

            // Re-poll the on-chain count: this is the authoritative loop
            // condition (the proven batch's notes are now committed) and
            // the number the host shows. A poll failure here is fatal —
            // we can't tell whether to keep going.
            pool_notes_now = seed_batch_checkpoint(
                &self.asset_locks.finality_cancel,
                None,
                fetch_shielded_notes_count(&sdk),
            )
            .await
            .map_err(|e| seed_refusal(e, true))?
            .map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "failed to fetch shielded notes count after seed batch {batches_submitted}: {e}"
                ))
            })?;

            progress(SeedPoolProgress {
                batch_index: batches_submitted,
                batches_total_estimate,
                pool_notes_now,
                target: target_total_notes,
            });

            tracing::info!(
                batch = batches_submitted,
                notes_this_batch,
                dummy_outputs,
                pool_notes_now,
                target = target_total_notes,
                "shielded seed-pool batch committed"
            );
        }

        Ok(SeedPoolOutcome {
            final_pool_notes: pool_notes_now,
            batches_submitted,
            target: target_total_notes,
        })
    }

    /// The wallet's own default Orchard address for `account`, as an
    /// `OrchardAddress` ready for the bundle builder. Errors if the
    /// shielded sub-wallet isn't bound for `account`.
    #[cfg(feature = "shielded")]
    async fn seed_pool_recipient(
        &self,
        account: u32,
    ) -> Result<OrchardAddress, PlatformWalletError> {
        let raw = self
            .shielded_default_address(account)
            .await
            .ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                "shielded sub-wallet is not bound for account {account}; call bind_shielded first"
            ))
            })?;
        OrchardAddress::from_raw_bytes(&raw).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!(
                "failed to convert default shielded address to OrchardAddress: {e:?}"
            ))
        })
    }
}

async fn seed_batch_checkpoint<T>(
    token: &CancellationToken,
    out_point: Option<OutPoint>,
    read: impl Future<Output = T>,
) -> Result<T, PlatformWalletError> {
    tokio::select! {
        biased;
        _ = token.cancelled() => Err(PlatformWalletError::FinalityCancelled(out_point)),
        result = async {
            if out_point.is_some() {
                tokio::time::sleep(SEED_BATCH_RETRY_PAUSE).await;
            }
            read.await
        } => Ok(result),
    }
}

/// Fund one seed batch with `fund`, starting from `funding`, and class its
/// failure for the whole run ([`seed_batch_failure`]).
///
/// Rapid back-to-back batches chain unconfirmed L1 change outputs; around
/// core's unconfirmed-ancestor depth limit (~25 chained txs) InstantSend /
/// ChainLock proofs stop arriving until a core block confirms the chain, and
/// the funding resolution surfaces `FinalityTimeout`. That's a transient
/// pacing condition, not a failure — retry the batch a few times with a pause
/// to let a block land instead of aborting the whole run.
///
/// The timed-out lock is already broadcast and tracked, so the retry MUST
/// resume it (`FromExistingAssetLock` with the outpoint from the error) rather
/// than build a fresh lock: re-funding from wallet balance would strand the
/// original lock, burn another UTXO per attempt, and chain the new lock on top
/// of the very unconfirmed-ancestor depth that caused the stall. A failure of
/// that retry follows this batch's own broadcast, so it is classed as
/// dispatched even in the run's first batch.
///
/// Only a timeout that names its lock as held is retried: that class proves
/// no Platform submission of the batch happened, so the retry is the batch's
/// first. A timeout that names no held lock (the ChainLock upgrade after an
/// InstantSend submission that may have reached a node) ends the run, since
/// the retry would sign and submit a new shield transition for the batch.
/// The retry pause ends early when `cancel` fires.
async fn fund_seed_batch<F, Fut>(
    cancel: &CancellationToken,
    batches_submitted: u64,
    mut funding: AssetLockFunding,
    mut fund: F,
) -> Result<(), PlatformWalletError>
where
    F: FnMut(AssetLockFunding) -> Fut,
    Fut: std::future::Future<Output = Result<(), PlatformWalletError>>,
{
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match fund(funding).await.map_err(|e| {
            let held_timeout = e
                .held_asset_lock()
                .filter(|held| e.instant_lock_timeout() == Some(*held));
            (held_timeout, e)
        }) {
            Ok(()) => return Ok(()),
            Err((Some(out_point), _)) if attempt < SEED_BATCH_FINALITY_RETRIES => {
                tracing::warn!(
                    batch = batches_submitted,
                    attempt,
                    %out_point,
                    "seed batch finality timed out; pausing for a core block then \
                     resuming the tracked lock"
                );
                funding = AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                };
                seed_batch_checkpoint(cancel, Some(out_point), async {})
                    .await
                    .map_err(|e| seed_batch_failure(e, true))?;
            }
            // A retry resumes the lock this batch already broadcast, so the
            // batch dispatched even when the resume is refused.
            Err((_, e)) => return Err(seed_batch_failure(e, batches_submitted > 0 || attempt > 1)),
        }
    }
}

/// A refusal of the seed run raised before its next batch builds a lock:
/// `NotSent` while no batch has dispatched, the run's failure after an
/// earlier batch ([`seed_batch_failure`]).
fn seed_refusal(error: PlatformWalletError, dispatched: bool) -> PlatformWalletError {
    if dispatched {
        seed_batch_failure(error, true)
    } else {
        error.before_dispatch()
    }
}

/// The error a seed run ends with, classed for the whole run rather than the
/// last batch alone. `dispatched` says the run already moved Core funds: a
/// committed batch, or this batch's own lock broadcast (a finality retry that
/// resumes it). After that a refusal is not `NotSent`.
///
/// A held batch lock is not offered for resume either, and becomes
/// `MaybeSent` with no held lock, keeping its diagnostic: the batch carried
/// `dummy_outputs` fillers that the generic resume (a single-note shield)
/// cannot reproduce, so resuming it would not complete the batch the run was
/// building. The lock stays tracked, so the wallet's resumable-lock list still
/// lists it.
fn seed_batch_failure(error: PlatformWalletError, dispatched: bool) -> PlatformWalletError {
    use crate::PaymentDelivery;
    match error.payment_delivery() {
        PaymentDelivery::LockHeld(_) => error.without_held_lock(),
        PaymentDelivery::NotSent if dispatched => error.after_dispatch(),
        PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => error,
    }
}

/// Estimate the number of [`max_actions_per_batch`]-note batches needed to
/// move the pool count from `current` to `target`, given `per_batch` notes
/// per batch. Returns `0` when already at/above target. Pure arithmetic so
/// it can be unit-tested without a wallet/SDK.
fn estimate_batches(current: u64, target: u64, per_batch: u64) -> u64 {
    let per_batch = per_batch.max(1);
    target.saturating_sub(current).div_ceil(per_batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::shielded::OrchardKeySet;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::test_support::{fund_test_platform_wallet, test_platform_wallet_manager};
    use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
    use drive_proof_verifier::types::{NoParamQuery, ShieldedNotesCount};

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_during_notes_count_read_before_funding() {
        assert_seed_read_cancelled(true, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_during_recipient_read_before_funding() {
        assert_seed_read_cancelled(false, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_before_notes_count_read_before_funding() {
        assert_seed_read_cancelled(true, true).await;
    }

    async fn assert_seed_read_cancelled(stall_count: bool, cancel_before: bool) {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 1_000_000).await;
        let dir = tempfile::tempdir().expect("coordinator directory");
        let coordinator = coordinator_at(dir.path());
        let mut sdk = wallet.sdk().clone();
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedNotesCount(0)))
            .await
            .expect("notes count");
        let _count_guard = stall_count.then(|| sdk.mock());
        let _recipient_guard = wallet.shielded_keys.write().await;
        let token = &wallet.asset_locks.finality_cancel;
        if cancel_before {
            token.cancel();
        }
        let seed = wallet.shielded_seed_pool_notes(
            &coordinator,
            &wallet_id,
            0,
            1,
            0,
            &signer,
            |_| panic!("funding batch must not start"),
            None,
        );
        tokio::pin!(seed);
        let started = tokio::time::Instant::now();
        if !cancel_before {
            assert!(futures::poll!(&mut seed).is_pending());
            token.cancel();
        }
        assert!(matches!(
            futures::poll!(&mut seed),
            std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(None)))
        ));
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
        let wm = wallet.wallet_manager().read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_at_shield_guard_before_building() {
        for cancel_in_progress in [false, true] {
            for hold_guard in [false, true] {
                if !cancel_in_progress && !hold_guard {
                    continue;
                }
                let (manager, wallet_id) = test_platform_wallet_manager().await;
                let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
                let signer =
                    fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 1_000_000).await;
                let dir = tempfile::tempdir().unwrap();
                let coordinator = coordinator_at(dir.path());
                let keys = OrchardKeySet::from_seed(&[42; 64], wallet.sdk().network, 0)
                    .unwrap()
                    .viewing_keys();
                *wallet.shielded_keys.write().await = Some([(0, keys)].into());
                let mut sdk = wallet.sdk().clone();
                sdk.mock()
                    .expect_fetch(NoParamQuery {}, Some(ShieldedNotesCount(0)))
                    .await
                    .unwrap();
                let _guard = if hold_guard {
                    Some(wallet.shield_guard.lock().await)
                } else {
                    None
                };
                let token = &wallet.asset_locks.finality_cancel;
                let progress_calls = AtomicU32::new(0);
                let seed = wallet.shielded_seed_pool_notes(
                    &coordinator,
                    &wallet_id,
                    0,
                    1,
                    0,
                    &signer,
                    |_| {
                        progress_calls.fetch_add(1, Ordering::SeqCst);
                        if cancel_in_progress {
                            token.cancel();
                        }
                    },
                    None,
                );
                tokio::pin!(seed);
                if !cancel_in_progress {
                    assert!(futures::poll!(&mut seed).is_pending());
                    assert_eq!(progress_calls.load(Ordering::SeqCst), 1);
                    token.cancel();
                }
                assert!(matches!(
                    futures::poll!(&mut seed),
                    std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(None)))
                ));
                let wm = wallet.wallet_manager().read().await;
                assert!(wm
                    .get_wallet_info(&wallet_id)
                    .unwrap()
                    .tracked_asset_locks
                    .is_empty());
                assert_eq!(progress_calls.load(Ordering::SeqCst), 1);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_before_first_batch() {
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        assert!(matches!(
            seed_batch_checkpoint(&token, None, async {}).await,
            Err(PlatformWalletError::FinalityCancelled(None))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_seed_retry_pause_immediately() {
        let token = tokio_util::sync::CancellationToken::new();
        let op = dashcore::OutPoint::null();
        let start = tokio::time::Instant::now();
        let pause = seed_batch_checkpoint(&token, Some(op), async {});
        tokio::pin!(pause);
        assert!(futures::poll!(&mut pause).is_pending());
        token.cancel();
        assert!(matches!(futures::poll!(&mut pause),
            std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(actual))))
                if actual == op));
        assert_eq!(tokio::time::Instant::now(), start);
    }

    /// A refusal after the run dispatched (a committed batch, or this batch's
    /// own lock) is not `NotSent`, a held batch lock is not offered for the
    /// generic resume, and a refusal before any dispatch keeps its own class.
    #[test]
    fn should_class_a_seed_failure_for_the_whole_run() {
        use crate::PaymentDelivery;
        let refusal = || PlatformWalletError::AssetLockInsufficientFunds {
            available: 1,
            required: 2,
        };
        let held = || {
            PlatformWalletError::FinalityTimeout(dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([7; 32]),
                0,
            ))
        };

        // A refusal before any batch builds a lock (mainnet gate, wallet id,
        // starting count, recipient, batch-0 fee) never sent anything.
        let gate = || PlatformWalletError::ShieldedBuildError("mainnet".to_string());
        let before_any = seed_refusal(gate(), false);
        assert_eq!(before_any.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(before_any.to_string(), gate().to_string());
        let after_a_batch = seed_refusal(gate(), true);
        assert_eq!(after_a_batch.payment_delivery(), PaymentDelivery::MaybeSent);

        let first = seed_batch_failure(refusal(), false);
        assert_eq!(first.payment_delivery(), PaymentDelivery::NotSent);

        let after_dispatch = seed_batch_failure(refusal(), true);
        assert_eq!(
            after_dispatch.payment_delivery(),
            PaymentDelivery::MaybeSent
        );
        assert!(!after_dispatch.is_retryable());
        assert_eq!(after_dispatch.to_string(), refusal().to_string());

        // A lock the funded-lock seam named as held, or a bare held lock.
        let named = || PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: Some(dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([8; 32]),
                1,
            )),
            source: Box::new(refusal()),
        };
        for dispatched in [false, true] {
            for error in [
                seed_batch_failure(held(), dispatched),
                seed_batch_failure(named(), dispatched),
            ] {
                assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
                assert_eq!(error.held_asset_lock(), None);
            }
            assert_eq!(
                seed_batch_failure(named(), dispatched).to_string(),
                refusal().to_string()
            );
        }
    }

    /// A batch whose own lock timed out is retried by resuming that lock, so
    /// a refusal of the retry follows a broadcast: even in the run's first
    /// batch it is not `NotSent`. A first attempt refused before anything was
    /// broadcast keeps its own class.
    #[tokio::test(start_paused = true)]
    async fn should_class_a_refused_retry_of_the_first_batch_as_dispatched() {
        use crate::PaymentDelivery;
        let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0);
        let refusal = || PlatformWalletError::AssetLockNotTracked(out_point);
        let first_funding = || AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        };

        let mut calls = Vec::new();
        let error = fund_seed_batch(&CancellationToken::new(), 0, first_funding(), |funding| {
            calls.push(funding);
            let result = if calls.len() == 1 {
                Err(PlatformWalletError::FinalityTimeout(out_point))
            } else {
                Err(refusal())
            };
            async move { result }
        })
        .await
        .expect_err("the resume is refused");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
        assert!(matches!(
            calls.as_slice(),
            [
                AssetLockFunding::FromWalletBalance { .. },
                AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
            ] if *resumed == out_point
        ));

        let first = fund_seed_batch(&CancellationToken::new(), 0, first_funding(), |_| async {
            Err(refusal())
        })
        .await
        .expect_err("the first attempt is refused");
        assert_eq!(first.payment_delivery(), PaymentDelivery::NotSent);
    }

    /// Run one batch whose first funding fails with `first` and whose next
    /// one succeeds; the batch's result and the fundings it was called with.
    async fn seed_batch_calls(
        first: PlatformWalletError,
    ) -> (Result<(), PlatformWalletError>, Vec<AssetLockFunding>) {
        let mut first = Some(first);
        let mut calls = Vec::new();
        let result = fund_seed_batch(
            &CancellationToken::new(),
            0,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1,
                account_index: 0,
                max_fee_duffs: None,
            },
            |funding| {
                calls.push(funding);
                let result = first.take().map_or(Ok(()), Err);
                async move { result }
            },
        )
        .await;
        (result, calls)
    }

    fn timed_out(held_lock: Option<dashcore::OutPoint>) -> PlatformWalletError {
        PlatformWalletError::PaymentAlreadyDispatched {
            held_lock,
            source: Box::new(PlatformWalletError::FinalityTimeout(seed_out_point())),
        }
    }

    fn seed_out_point() -> dashcore::OutPoint {
        dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0)
    }

    /// A timeout that names its lock as held, the proof that no Platform
    /// submission of the batch happened, resumes that lock.
    #[tokio::test(start_paused = true)]
    async fn should_resume_a_batch_whose_timeout_holds_its_lock() {
        let (result, calls) = seed_batch_calls(timed_out(Some(seed_out_point()))).await;
        result.expect("the resumed batch is submitted");
        assert!(matches!(
            calls.as_slice(),
            [
                AssetLockFunding::FromWalletBalance { .. },
                AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
            ] if *resumed == seed_out_point()
        ));
    }

    /// A timeout that names no held lock may follow a submission of the
    /// batch, so the run ends with it instead of signing the batch again: the
    /// batch fails as possibly sent, keeps the timeout's diagnostic and names
    /// no lock to resume.
    #[tokio::test(start_paused = true)]
    async fn should_not_retry_a_batch_whose_timeout_names_no_held_lock() {
        let (result, calls) = seed_batch_calls(timed_out(None)).await;
        let error = result.expect_err("the unresolved batch is not counted as submitted");
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(error.instant_lock_timeout(), Some(seed_out_point()));
        assert_eq!(error.held_asset_lock(), None);
        assert!(matches!(
            calls.as_slice(),
            [AssetLockFunding::FromWalletBalance { .. }]
        ));
    }

    #[test]
    fn estimate_batches_rounds_up_and_floors_at_zero() {
        // 16 notes/batch: 250 from empty -> ceil(250/16) = 16 batches.
        assert_eq!(estimate_batches(0, 250, 16), 16);
        // Exactly divisible.
        assert_eq!(estimate_batches(0, 32, 16), 2);
        // One past a boundary needs an extra batch.
        assert_eq!(estimate_batches(0, 33, 16), 3);
        // Partway there.
        assert_eq!(estimate_batches(100, 250, 16), 10); // ceil(150/16)
                                                        // Already satisfied.
        assert_eq!(estimate_batches(250, 250, 16), 0);
        assert_eq!(estimate_batches(300, 250, 16), 0);
        // Degenerate per_batch is clamped to 1 (no div-by-zero).
        assert_eq!(estimate_batches(0, 5, 0), 5);
    }

    #[test]
    fn batch_size_math_matches_action_count() {
        // The loop computes notes_this_batch =
        // min(remaining, max_actions_per_batch).max(1), dummy_outputs =
        // notes_this_batch - 1, and the on-wire action count must equal
        // max(1 + dummy_outputs, 2). Verify the coupling across the
        // boundary cases the loop hits: a full batch is 16 notes from
        // protocol version 16 and 6 at protocol version 15.
        let latest = PlatformVersion::latest();
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for (platform_version, remaining, expected_notes, expected_actions) in [
            (latest, 250u64, 16usize, 16usize), // full batch
            (latest, 16, 16, 16),               // exactly a full batch
            (latest, 4, 4, 4),                  // partial batch, > 2 actions
            (latest, 2, 2, 2),                  // 1 real + 1 filler -> 2 actions
            (latest, 1, 1, 2),                  // 1 real, 0 fillers -> Orchard MIN_ACTIONS=2
            (version_15, 250, 6, 6),            // full batch under the 20 KiB limit
            (version_15, 6, 6, 6),              // exactly a full batch there
        ] {
            let notes_this_batch =
                std::cmp::min(remaining, max_actions_per_batch(platform_version)).max(1) as usize;
            assert_eq!(notes_this_batch, expected_notes, "remaining={remaining}");
            let dummy_outputs = notes_this_batch - 1;
            assert_eq!(
                shield_from_asset_lock_num_actions(dummy_outputs),
                expected_actions,
                "remaining={remaining}"
            );
        }
    }
}
