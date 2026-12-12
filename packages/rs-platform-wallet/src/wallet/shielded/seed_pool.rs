//! Devnet/testnet-only batch seeding of the shielded pool's 250-note anonymity-set minimum
//! via serial `ShieldFromAssetLock` (Type 18) transitions carrying 1 real note + zero-value fillers.
//! Hard-errors on `Network::Mainnet`.

use std::cmp::min;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::types::shielded::fetch_shielded_notes_count;
use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::shielded::max_shielded_actions_per_transition;
use dpp::version::PlatformVersion;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::Network;

use super::fund_from_asset_lock::shield_from_asset_lock_num_actions;
use super::{CachedOrchardProver, NetworkShieldedCoordinator};
use crate::wallet::asset_lock::orchestration::{AssetLockFunding, CL_FALLBACK_TIMEOUT};
use crate::wallet::PlatformWallet;
use crate::{PaymentDelivery, PlatformWalletError};

/// Maximum Orchard actions per seeding batch at `platform_version` (6 on v15, 16 from v16).
fn max_actions_per_batch(platform_version: &PlatformVersion) -> u64 {
    u64::from(max_shielded_actions_per_transition(platform_version))
}

/// Default pool-note target matching consensus minimum anonymity set.
pub const DEFAULT_SEED_POOL_TARGET_NOTES: u64 = 250;

const REAL_NOTE_VALUE_CREDITS: u64 = 1_000_000;
const SEED_BATCH_FINALITY_RETRIES: u32 = 3;
const SEED_BATCH_RETRY_PAUSE: Duration = Duration::from_secs(60);

/// Progress update emitted before and after each seeding batch.
#[derive(Debug, Clone, Copy)]
pub struct SeedPoolProgress {
    pub batch_index: u64,
    pub batches_total_estimate: u64,
    pub pool_notes_now: u64,
    pub target: u64,
}

/// Terminal outcome of a seeding run.
#[derive(Debug, Clone, Copy)]
pub struct SeedPoolOutcome {
    pub final_pool_notes: u64,
    pub batches_submitted: u64,
    pub target: u64,
}

fn build_err(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::ShieldedBuildError(msg.into())
}

impl PlatformWallet {
    /// Serially seed the shielded pool up to `target_total_notes` (devnet/testnet only).
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_seed_pool_notes<AS, F>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        wallet_id: &[u8; 32],
        account: u32,
        target_total_notes: u64,
        funding_account_index: u32,
        asset_lock_signer: &AS,
        progress: F,
        settings: Option<PutSettings>,
    ) -> Result<SeedPoolOutcome, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
        F: Fn(SeedPoolProgress) + Send + Sync,
    {
        if self.network() == Network::Mainnet {
            return Err(seed_refusal(
                build_err(
                    "shielded_seed_pool_notes is a devnet/testnet utility and is disabled on \
                     mainnet (Network::Mainnet) — the mainnet shielded pool is seeded at genesis \
                     via DRIVE_SHIELDED_SNAPSHOT",
                ),
                false,
            ));
        }
        if self.wallet_id() != *wallet_id {
            return Err(seed_refusal(
                build_err(format!(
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
                build_err(format!(
                    "failed to fetch shielded notes count before seeding: {e}"
                )),
                false,
            )
        })?;

        let max_batch_actions = max_actions_per_batch(sdk.version());
        let batches_total_estimate =
            estimate_batches(start_notes, target_total_notes, max_batch_actions);
        let emit = |batch_index, pool_notes_now| {
            progress(SeedPoolProgress {
                batch_index,
                batches_total_estimate,
                pool_notes_now,
                target: target_total_notes,
            });
        };

        if start_notes >= target_total_notes {
            emit(0, start_notes);
            return Ok(SeedPoolOutcome {
                final_pool_notes: start_notes,
                batches_submitted: 0,
                target: target_total_notes,
            });
        }

        let recipient = self
            .seed_pool_recipient(account)
            .await
            .map_err(|e| seed_refusal(e, false))?;
        let prover: &'static CachedOrchardProver = &CachedOrchardProver;
        let (mut pool_notes_now, mut batches_submitted) = (start_notes, 0u64);

        while pool_notes_now < target_total_notes {
            let notes_this_batch =
                min(target_total_notes - pool_notes_now, max_batch_actions).max(1) as usize;
            let dummy_outputs = notes_this_batch - 1;
            emit(batches_submitted, pool_notes_now);

            let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
            let pool_fee = Self::shield_from_asset_lock_pool_fee(num_actions, self.sdk.version())
                .map_err(|e| seed_refusal(e, batches_submitted > 0))?;
            let lock_credits = pool_fee
                .checked_add(REAL_NOTE_VALUE_CREDITS)
                .ok_or_else(|| {
                    seed_refusal(
                        build_err("seed batch lock amount overflowed credits"),
                        batches_submitted > 0,
                    )
                })?;
            let funding = AssetLockFunding::FromWalletBalance {
                amount_duffs: lock_credits.div_ceil(CREDITS_PER_DUFF),
                account_index: funding_account_index,
                max_fee_duffs: None,
            };
            fund_seed_batch(batches_submitted, funding, |funding| {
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
            })
            .await?;

            batches_submitted += 1;
            pool_notes_now = fetch_shielded_notes_count(&sdk)
                .await
                .map_err(|e| build_err(format!("failed to fetch shielded notes count after seed batch {batches_submitted}: {e}")))?;
            emit(batches_submitted, pool_notes_now);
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

    #[cfg(feature = "shielded")]
    async fn seed_pool_recipient(
        &self,
        account: u32,
    ) -> Result<OrchardAddress, PlatformWalletError> {
        let raw = self
            .shielded_default_address(account)
            .await
            .ok_or_else(|| {
                build_err(format!(
                "shielded sub-wallet is not bound for account {account}; call bind_shielded first"
            ))
            })?;
        OrchardAddress::from_raw_bytes(&raw).map_err(|e| {
            build_err(format!(
                "failed to convert default shielded address to OrchardAddress: {e:?}"
            ))
        })
    }
}

/// Submit one seed batch, retrying a held-lock `FinalityTimeout` by resuming that exact lock
/// after `SEED_BATCH_RETRY_PAUSE`. Timeouts without a held lock end the run immediately.
async fn fund_seed_batch<F, Fut>(
    batches_submitted: u64,
    mut funding: AssetLockFunding,
    mut fund: F,
) -> Result<(), PlatformWalletError>
where
    F: FnMut(AssetLockFunding) -> Fut,
    Fut: Future<Output = Result<(), PlatformWalletError>>,
{
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match fund(funding).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                let held_timeout = e
                    .held_asset_lock()
                    .filter(|h| e.instant_lock_timeout() == Some(*h));
                if let (Some(out_point), true) =
                    (held_timeout, attempt < SEED_BATCH_FINALITY_RETRIES)
                {
                    tracing::warn!(batch = batches_submitted, attempt, %out_point, "seed batch finality timed out; pausing then resuming lock");
                    funding = AssetLockFunding::FromExistingAssetLock {
                        out_point,
                        consume_invitation_voucher: false,
                    };
                    tokio::time::sleep(SEED_BATCH_RETRY_PAUSE).await;
                } else {
                    return Err(seed_batch_failure(e, batches_submitted > 0 || attempt > 1));
                }
            }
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

/// Strip held-lock resume offers (generic resume cannot reproduce `dummy_outputs`) and
/// upgrade `NotSent` to `MaybeSent` once any batch or lock has been dispatched.
fn seed_batch_failure(error: PlatformWalletError, dispatched: bool) -> PlatformWalletError {
    match error.payment_delivery() {
        PaymentDelivery::LockHeld(_) => error.without_held_lock(),
        PaymentDelivery::NotSent if dispatched => error.after_dispatch(),
        PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => error,
    }
}

fn estimate_batches(current: u64, target: u64, per_batch: u64) -> u64 {
    target.saturating_sub(current).div_ceil(per_batch.max(1))
}

#[cfg(test)]
mod tests {
    use dashcore::{OutPoint, Txid};

    use super::*;
    use crate::PaymentDelivery as Del;
    use crate::PlatformWalletError as E;

    fn op(byte: u8, vout: u32) -> OutPoint {
        OutPoint::new(Txid::from_byte_array([byte; 32]), vout)
    }

    fn wallet_funding() -> AssetLockFunding {
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        }
    }

    async fn run_with_first(first: E) -> (Result<(), E>, Vec<AssetLockFunding>) {
        let (mut first, mut calls) = (Some(first), Vec::new());
        let res = fund_seed_batch(0, wallet_funding(), |f| {
            calls.push(f);
            let r = first.take().map_or(Ok(()), Err);
            async move { r }
        })
        .await;
        (res, calls)
    }

    #[test]
    fn should_class_seed_failures_and_match_protocol_limits() {
        let refusal = || E::AssetLockInsufficientFunds {
            available: 1,
            required: 2,
        };
        let gate = || E::ShieldedBuildError("mainnet".into());
        let held = || E::FinalityTimeout(op(7, 0));
        let named = || E::PaymentAlreadyDispatched {
            held_lock: Some(op(8, 1)),
            source: Box::new(refusal()),
        };

        let before = seed_refusal(gate(), false);
        assert_eq!(
            (before.payment_delivery(), before.to_string()),
            (Del::NotSent, gate().to_string())
        );
        assert_eq!(
            seed_refusal(gate(), true).payment_delivery(),
            Del::MaybeSent
        );
        assert_eq!(
            seed_batch_failure(refusal(), false).payment_delivery(),
            Del::NotSent
        );
        let after = seed_batch_failure(refusal(), true);
        assert_eq!(
            (
                after.payment_delivery(),
                after.is_retryable(),
                after.to_string()
            ),
            (Del::MaybeSent, false, refusal().to_string())
        );

        for dispatched in [false, true] {
            for err in [
                seed_batch_failure(held(), dispatched),
                seed_batch_failure(named(), dispatched),
            ] {
                assert_eq!(
                    (err.payment_delivery(), err.held_asset_lock()),
                    (Del::MaybeSent, None)
                );
            }
            assert_eq!(
                seed_batch_failure(named(), dispatched).to_string(),
                refusal().to_string()
            );
        }

        for (cur, tgt, per, exp) in [
            (0, 250, 16, 16),
            (0, 32, 16, 2),
            (0, 33, 16, 3),
            (100, 250, 16, 10),
            (250, 250, 16, 0),
            (300, 250, 16, 0),
            (0, 5, 0, 5),
        ] {
            assert_eq!(estimate_batches(cur, tgt, per), exp);
        }
        let (latest, v15) = (PlatformVersion::latest(), PlatformVersion::get(15).unwrap());
        for (pv, rem, exp_notes, exp_actions) in [
            (latest, 250u64, 16usize, 16usize),
            (latest, 16, 16, 16),
            (latest, 4, 4, 4),
            (latest, 2, 2, 2),
            (latest, 1, 1, 2),
            (v15, 250, 6, 6),
            (v15, 6, 6, 6),
        ] {
            let notes = min(rem, max_actions_per_batch(pv)).max(1) as usize;
            assert_eq!(
                (notes, shield_from_asset_lock_num_actions(notes - 1)),
                (exp_notes, exp_actions)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_resume_held_timeout_and_classify_refused_retry_as_dispatched() {
        let p = op(7, 0);
        let refusal = || E::AssetLockNotTracked(p);
        let mut calls = Vec::new();
        let err = fund_seed_batch(0, wallet_funding(), |f| {
            calls.push(f);
            let r = if calls.len() == 1 {
                Err(E::FinalityTimeout(p))
            } else {
                Err(refusal())
            };
            async move { r }
        })
        .await
        .unwrap_err();
        assert_eq!(
            (err.payment_delivery(), err.is_retryable()),
            (Del::MaybeSent, false)
        );
        assert!(matches!(
            calls.as_slice(),
            [AssetLockFunding::FromWalletBalance { .. }, AssetLockFunding::FromExistingAssetLock { out_point, .. }] if *out_point == p
        ));
        assert_eq!(
            fund_seed_batch(0, wallet_funding(), |_| async { Err(refusal()) })
                .await
                .unwrap_err()
                .payment_delivery(),
            Del::NotSent
        );

        let timed_out = |held_lock| E::PaymentAlreadyDispatched {
            held_lock,
            source: Box::new(E::FinalityTimeout(p)),
        };
        let (res, calls) = run_with_first(timed_out(Some(p))).await;
        res.unwrap();
        assert!(matches!(
            calls.as_slice(),
            [AssetLockFunding::FromWalletBalance { .. }, AssetLockFunding::FromExistingAssetLock { out_point, .. }] if *out_point == p
        ));
        let (res, calls) = run_with_first(timed_out(None)).await;
        let err = res.unwrap_err();
        assert_eq!(
            (
                err.payment_delivery(),
                err.instant_lock_timeout(),
                err.held_asset_lock()
            ),
            (Del::MaybeSent, Some(p), None)
        );
        assert!(matches!(
            calls.as_slice(),
            [AssetLockFunding::FromWalletBalance { .. }]
        ));
    }
}
