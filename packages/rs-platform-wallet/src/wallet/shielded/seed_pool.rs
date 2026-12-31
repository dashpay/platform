//! Orchestrated batch seeding of the shielded pool's anonymity set.

use crate::WalletResult;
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
use crate::write_evidence::{WriteEvidence, Written};
use crate::PlatformWalletError;

fn max_actions_per_batch(platform_version: &PlatformVersion) -> u64 {
    u64::from(max_shielded_actions_per_transition(platform_version))
}

/// Default total pool-note target. Matches the consensus 250-note
/// anonymity-set minimum the seeding exists to satisfy.
pub const DEFAULT_SEED_POOL_TARGET_NOTES: u64 = 250;

const REAL_NOTE_VALUE_CREDITS: u64 = 1_000_000;

const SEED_BATCH_FINALITY_RETRIES: u32 = 3;

const SEED_BATCH_RETRY_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);

/// Progress update emitted once per batch (before and after submission).
#[derive(Debug, Clone, Copy)]
pub struct SeedPoolProgress {
    /// 0-based index of the batch about to run / just completed.
    pub batch_index: u64,
    /// Estimated total number of batches needed to reach `target` from
    /// the count observed when the operation started.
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
    /// Seed the shielded pool up to `target_total_notes` by submitting a series of
    /// `ShieldFromAssetLock` (Type 18) batches, each adding up to [`max_actions_per_batch`] notes
    /// (1 real, the others zero-value anonymity-set fillers).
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
    /// Batches run **serially**: each waits for proven execution (the same `broadcast_and_wait` the
    /// single-note fund flow uses) before the next starts. A batch failure aborts the run and
    /// returns the error; notes from already-completed batches stay in the pool.
    ///
    /// # The evidence
    ///
    /// A run sends one `ShieldFromAssetLock` transition per batch, so its evidence has one
    /// step per batch, in the order the batches were sent, and all of them are named
    /// [`WriteStep::ShieldFromAssetLock`](crate::WriteStep::ShieldFromAssetLock). Each is the
    /// evidence [`Self::shielded_fund_from_asset_lock`] returned for that batch, a batch that
    /// resumed its lock after a finality timeout included: the step is of the attempt that
    /// succeeded. Read the list ([`WriteEvidence::steps`]):
    /// [`WriteEvidence::wait_of`] returns the first batch's wait only.
    ///
    /// A run that finds the pool at its target already sends nothing: its outcome says zero
    /// batches and its evidence is empty ([`WriteEvidence::none`]). A run that fails returns
    /// its error and no evidence, as every failed write does, also when earlier batches
    /// succeeded.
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
    ) -> WalletResult<Written<SeedPoolOutcome>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        F: Fn(SeedPoolProgress) + Send + Sync,
    {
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
        let sdk = self.sdk_arc();
        let start_notes = fetch_shielded_notes_count(&sdk).await.map_err(|e| {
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
            // Nothing was sent: the pool holds the target already.
            return Ok(Written {
                value: outcome,
                evidence: WriteEvidence::none(),
            });
        }

        let recipient = self
            .seed_pool_recipient(account)
            .await
            .map_err(|e| seed_refusal(e, false))?;

        let prover: &'static CachedOrchardProver = &CachedOrchardProver;

        let mut pool_notes_now = start_notes;
        let mut batches_submitted = 0u64;
        // One step per batch, in the order the batches were sent.
        let mut steps = Vec::new();

        while pool_notes_now < target_total_notes {
            let remaining = target_total_notes - pool_notes_now;

            let notes_this_batch = std::cmp::min(remaining, max_batch_actions).max(1) as usize;
            let dummy_outputs = notes_this_batch - 1;

            progress(SeedPoolProgress {
                batch_index: batches_submitted,
                batches_total_estimate,
                pool_notes_now,
                target: target_total_notes,
            });

            let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
            let pool_fee = Self::fallback_lock_fee(
                num_actions,
                REAL_NOTE_VALUE_CREDITS,
                None,
                self.core().sdk.version(),
            )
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

            let batch = fund_seed_batch(
                batches_submitted,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs,
                    account_index: funding_account_index,
                    max_fee_duffs: None,
                },
                |funding| {
                    self.shielded_fund_from_asset_lock(
                        coordinator,
                        funding,
                        vec![(recipient, None)],
                        asset_lock_signer,
                        prover,
                        None,
                        dummy_outputs,
                        settings,
                        Some(CL_FALLBACK_TIMEOUT),
                        None,
                    )
                },
            )
            .await?;
            steps.extend(batch.evidence.into_steps());

            batches_submitted += 1;

            pool_notes_now = fetch_shielded_notes_count(&sdk).await.map_err(|e| {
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

        Ok(Written {
            value: SeedPoolOutcome {
                final_pool_notes: pool_notes_now,
                batches_submitted,
                target: target_total_notes,
            },
            evidence: WriteEvidence::new(steps),
        })
    }

    #[cfg(feature = "shielded")]
    async fn seed_pool_recipient(&self, account: u32) -> WalletResult<OrchardAddress> {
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

/// Fund one seed batch, resuming its lock after a finality timeout. The success handed back
/// is the one of the attempt that succeeded, unchanged.
async fn fund_seed_batch<T, F, Fut>(
    batches_submitted: u64,
    mut funding: AssetLockFunding,
    mut fund: F,
) -> WalletResult<T>
where
    F: FnMut(AssetLockFunding) -> Fut,
    Fut: std::future::Future<Output = WalletResult<T>>,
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
            Ok(funded) => return Ok(funded),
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
                tokio::time::sleep(SEED_BATCH_RETRY_PAUSE).await;
            }
            Err((_, e)) => return Err(seed_batch_failure(e, batches_submitted > 0 || attempt > 1)),
        }
    }
}

fn seed_refusal(error: PlatformWalletError, dispatched: bool) -> PlatformWalletError {
    if dispatched {
        seed_batch_failure(error, true)
    } else {
        error.before_dispatch()
    }
}

fn seed_batch_failure(error: PlatformWalletError, dispatched: bool) -> PlatformWalletError {
    use crate::PaymentDelivery;
    match error.payment_delivery() {
        PaymentDelivery::LockHeld(_) => error.without_held_lock(),
        PaymentDelivery::NotSent if dispatched => error.after_dispatch(),
        PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => error,
    }
}

fn estimate_batches(current: u64, target: u64, per_batch: u64) -> u64 {
    let per_batch = per_batch.max(1);
    target.saturating_sub(current).div_ceil(per_batch)
}

#[cfg(test)]
mod tests;
