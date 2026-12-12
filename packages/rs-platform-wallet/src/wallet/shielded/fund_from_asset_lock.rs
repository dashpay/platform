//! Orchestrated shielded funding from a Core asset lock.

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::OutPoint;
use dpp::address_funds::{OrchardAddress, PlatformAddress, ORCHARD_ADDRESS_SIZE};

use crate::changeset::{ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::{build_shield_from_asset_lock_transition_with_signer, OrchardProver};
use dpp::shielded::compute_minimum_shielded_fee;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::asset_lock::AssetLockOperationState;

use std::time::Duration;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::is_asset_lock_already_consumed;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletError;

/// On-wire Orchard action count for a `ShieldFromAssetLock` bundle with
/// `dummy_outputs` anonymity-set fillers appended after the single real
/// output.
pub(crate) fn shield_from_asset_lock_num_actions(dummy_outputs: usize) -> usize {
    (1 + dummy_outputs).max(2)
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    async fn settle_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        effective_proof: &AssetLockProof,
        chain_lock_timeout: Option<Duration>,
        drain_operation_id: Option<[u8; 16]>,
    ) -> Result<Option<T>, PlatformWalletError> {
        if let (Err(error), Some(operation_id)) = (&result, drain_operation_id) {
            if is_asset_lock_already_consumed(error, out_point) {
                self.complete_wallet_drain(*out_point, operation_id).await?;
                return Ok(None);
            }
        }
        self.reconcile_asset_lock_submit_result(
            result,
            out_point,
            effective_proof,
            chain_lock_timeout,
        )
        .await
        .map(Some)
    }
}

impl PlatformWallet {
    /// Fund the shielded pool from a Core L1 asset lock, with the
    /// asset-lock proof signed by an external
    /// `key_wallet::signer::Signer` (atomic derive + sign + zeroise
    /// inside the signer's trust boundary).
    ///
    /// # Arguments
    ///
    /// * `funding` — How to source the asset lock. `FromWalletBalance`
    ///   builds a fresh asset lock from Core UTXOs; `FromExistingAssetLock`
    ///   resumes from a tracked outpoint (after relaunch or a stuck
    ///   broadcast).
    /// * `recipients` — Recipient list, shape
    ///   `Vec<(OrchardAddress, Option<Credits>)>` mirroring the
    ///   platform-address Type 14 API. Today the pre-flight enforces
    ///   exactly one recipient with `None` credits — that recipient
    ///   receives the lock value minus the flat `pool_fee`
    ///   (`compute_minimum_shielded_fee(2) + asset_lock_base_cost`).
    ///
    ///   When DPP grows multi-output Orchard bundles for Type 18,
    ///   `Some(_)` values will be honored (explicit credit amounts
    ///   pass through; the single `None` bucket — if any — receives
    ///   the residual). Keeping the multi-shape signature now means
    ///   no caller migration is needed at that point.
    ///
    ///   Unlike Type 14, Type 18 has no protocol-side
    ///   `AddressFundsFeeStrategy` — the Orchard `value_balance`
    ///   (= recipient credits) is baked into the Halo 2 proof at
    ///   build time. The wallet handles the math here so callers
    ///   don't have to know about protocol-level fee constants.
    /// * `asset_lock_signer` — External signer for the outer ECDSA
    ///   signature on the state transition. The raw key never crosses
    ///   the FFI boundary.
    /// * `prover` — Orchard prover (holds the Halo 2 proving key).
    /// * `surplus_output` — Optional platform address that receives the
    ///   asset-lock surplus (`lock_value − shield_amount − pool_fee`).
    ///
    ///   In this orchestrated single-recipient "remainder" flow the
    ///   surplus is structurally **zero**: `shield_amount` is derived as
    ///   `lock_value − pool_fee` (see Step 3), so the consensus surplus
    ///   `lock_value − shield_amount − pool_fee == 0`. With a zero
    ///   surplus, `None` is always consensus-valid (`0 ≤
    ///   shielded_implicit_fee_cap`) and any `surplus_output` the caller
    ///   supplies simply receives 0 credits.
    ///
    ///   It is threaded through to the DPP builder for API completeness
    ///   and forward-compatibility (multi-output / explicit-amount
    ///   bundles, where a real surplus can arise). Because `shield_amount`
    ///   is re-derived deterministically from the on-chain lock value and
    ///   the versioned fee constants, a fresh build and any subsequent
    ///   resume commit to the same `shield_amount` (hence the same zero
    ///   surplus) regardless of the resume call's `surplus_output` — so
    ///   the surplus destination cannot desync the in-flight operation
    ///   even though each attempt re-signs a freshly-randomized bundle.
    /// * `settings` — Optional `PutSettings`; `user_fee_increase` is
    ///   bumped by the CL-height retry wrapper on consensus 10506.
    /// * `cl_wait` — ChainLock-fallback wait policy (`Option<Duration>`).
    ///   User-facing funding passes `None` to wait for the ChainLock
    ///   **indefinitely** (a broadcast lock is pending, never failed). The
    ///   shielded seed pool passes `Some(CL_FALLBACK_TIMEOUT)` so a
    ///   `FinalityTimeout` surfaces as its unconfirmed-ancestor pacing
    ///   signal (see `seed_pool.rs`).
    /// * `on_asset_lock_built` — Receives the outpoint of a newly built
    ///   asset lock before its row is persisted or it is broadcast; see
    ///   [`AssetLockBuiltObserver`]. Not called on resume.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_fund_from_asset_lock<AS, P>(
        &self,
        coordinator: &std::sync::Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        funding: AssetLockFunding,
        recipients: Vec<(OrchardAddress, Option<Credits>)>,
        asset_lock_signer: &AS,
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<(), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver,
    {
        let operation = match &funding {
            AssetLockFunding::DrainWalletBalance { operation, .. } => Some(operation.clone()),
            _ => None,
        };
        let _operation_registration = operation
            .as_ref()
            .map(|operation| self.register_wallet_drain_operation(operation.clone()));
        let _shield_guard = self.shielded().funding.lock().await;
        let funding = if let Some(operation) = &operation {
            match self.asset_locks().begin_wallet_drain(operation).await? {
                Some(out_point) => AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                None => funding,
            }
        } else {
            funding
        };
        let result = self
            .shielded_fund_from_asset_lock_inner(
                coordinator,
                funding,
                recipients,
                asset_lock_signer,
                prover,
                surplus_output,
                dummy_outputs,
                settings,
                cl_wait,
                on_asset_lock_built,
            )
            .await;
        if let Some(operation) = operation {
            let snapshot = operation.snapshot();
            if result.is_ok() {
                operation.set(AssetLockOperationState::Completed, snapshot.out_point);
            } else if snapshot.out_point.is_none() {
                operation.set(AssetLockOperationState::NotSent, None);
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn shielded_fund_from_asset_lock_inner<AS, P>(
        &self,
        coordinator: &std::sync::Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        funding: AssetLockFunding,
        recipients: Vec<(OrchardAddress, Option<Credits>)>,
        asset_lock_signer: &AS,
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<(), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver,
    {
        let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
        validate_shielded_recipients(&recipients)?;
        let (requested_recipient, _) = *recipients.first().expect("preflight enforces len() == 1");

        // A resume pays the recipient its lock was built for. The row recorded
        // it before dispatch (`TrackedAssetLock::shielded_recipient`), so a
        // host that lost its own marker between the Core broadcast and the
        // Type 18 submit cannot redirect the funds by passing another address.
        // Decided before any funding resolution: a refused resume touches no
        // reservation, waits for no proof and reaches no transport. A row
        // tracked before recipients were recorded carries none and accepts
        // the caller's, as before.
        let recipient = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                let recorded = self
                    .asset_locks()
                    .tracked_shielded_recipient(out_point)
                    .await;
                resume_recipient(*out_point, recorded, requested_recipient)?
            }
            _ => requested_recipient,
        };

        // Pre-broadcast sizing guard for the `FromWalletBalance` path:
        // refuse to build an L1 asset-lock that can't even cover the
        // protocol min-fee for Type 18. Without this check the lock
        // gets broadcast in Step 2, then Step 3's `checked_sub`
        // underflows and we return an error with the L1 outpoint
        // already on-chain — a Resume on the orphaned lock
        // deterministically hits the same underflow, so the funds
        // can't be recovered through this code path.
        //
        // The Step 3 check (after `resolve_funding_*`) is still the
        // authoritative safety net for the `FromExistingAssetLock`
        // resume path, where the lock is already on-chain and the
        // sizing decision was made by a prior caller. Here we only
        // protect the fresh-build path.
        if let AssetLockFunding::FromWalletBalance { amount_duffs, .. } = &funding {
            let lock_credits = (*amount_duffs)
                .checked_mul(CREDITS_PER_DUFF)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "asset lock amount overflows credits conversion ({amount_duffs} duffs * \
                     {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
                    ))
                })?;
            let pool_fee_credits = self.shield_from_asset_lock_pool_fee(num_actions)?;
            if lock_credits <= pool_fee_credits {
                return Err(PlatformWalletError::ShieldedBuildError(format!(
                    "asset lock ({lock_credits} credits, from {amount_duffs} duffs) is at or \
                     below the ShieldFromAssetLock pool fee ({pool_fee_credits} credits = \
                     shielded fee + asset_lock_base_cost) — refusing to broadcast a single-use \
                     L1 outpoint that would be unrecoverable on resume"
                )));
            }
        }

        let funding = match funding {
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs: _,
            } => {
                let pool_fee_credits = self.shield_from_asset_lock_pool_fee(num_actions)?;
                let minimum_lock_duffs = pool_fee_credits / CREDITS_PER_DUFF + 1;
                AssetLockFunding::DrainAccountBalance {
                    account,
                    minimum_lock_duffs: Some(minimum_lock_duffs),
                }
            }
            AssetLockFunding::DrainWalletBalance {
                account_index,
                operation,
                ..
            } => {
                // Live history recording and the recoverable `sender_ovk`
                // ciphertext need bound viewing keys, and Core funds must not
                // be locked into a pool this wallet cannot see. Refuse before
                // Core funding while the funding lock serializes this operation
                // with key binding and removal.
                if self
                    .shielded()
                    .keys
                    .read()
                    .await
                    .as_ref()
                    .is_none_or(|keys| keys.is_empty())
                {
                    return Err(PlatformWalletError::ShieldedBuildError(
                        "wallet drain requires bound shielded viewing keys before Core funding"
                            .into(),
                    ));
                }
                let pool_fee_credits = self.shield_from_asset_lock_pool_fee(num_actions)?;
                AssetLockFunding::DrainWalletBalance {
                    account_index,
                    operation,
                    minimum_lock_duffs: Some(pool_fee_credits / CREDITS_PER_DUFF + 1),
                }
            }
            other => other,
        };

        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks()
            .resolve_funding_with_is_timeout_fallback(
                funding,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                /* destination_index */ 0,
                Some(recipient.to_raw_bytes()),
                asset_lock_signer,
                on_asset_lock_built,
            )
            .await?
        {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for shielded fund-from-asset-lock \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = self
                    .asset_locks()
                    .resolve_chain_proof_after_is_timeout(&out_point, cl_wait)
                    .await?;
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

        let asset_lock_value_credits =
            lookup_asset_lock_value_credits(self, &proof, tracked_out_point.as_ref()).await?;
        let pool_fee_credits = self.shield_from_asset_lock_pool_fee(num_actions)?;
        let shield_amount = asset_lock_value_credits
            .checked_sub(pool_fee_credits)
            .ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "asset lock value ({asset_lock_value_credits} credits) is below the \
                     ShieldFromAssetLock pool fee ({pool_fee_credits} credits = shielded fee + \
                     asset_lock_base_cost)"
                ))
            })?;
        if shield_amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "shield amount after fee is zero".to_string(),
            ));
        }

        // Surplus is structurally zero in this remainder flow (`shield_amount == lock_value −
        // pool_fee`), so `None` is always consensus-valid. Defensively assert the cap invariant
        // and surface a clear error rather than building a transition consensus would reject —
        // this guards future code paths that might leave a non-zero residual.
        let surplus = asset_lock_value_credits
            .checked_sub(shield_amount)
            .and_then(|v| v.checked_sub(pool_fee_credits))
            .unwrap_or(0);
        if surplus_output.is_none() {
            let implicit_fee_cap = self
                .sdk()
                .version()
                .drive_abci
                .validation_and_processing
                .event_constants
                .shielded_implicit_fee_cap;
            if surplus > implicit_fee_cap {
                return Err(PlatformWalletError::ShieldedBuildError(format!(
                    "ShieldFromAssetLock surplus ({surplus} credits) exceeds the implicit fee cap \
                     ({implicit_fee_cap} credits) and no surplus_output address was supplied — \
                     consensus would reject this transition; pass a surplus_output to receive the \
                     remainder"
                )));
            }
        }
        let sender_ovk = {
            let guard = self.shielded().keys.read().await;
            guard.as_ref().and_then(|keys| {
                keys.values()
                    .find(|ks| {
                        ks.incoming_viewing_key
                            .diversifier_index(recipient.inner())
                            .is_some()
                    })
                    .or_else(|| keys.values().next())
                    .map(|ks| ks.outgoing_viewing_key.clone())
            })
        };

        let proof_out_point = out_point_from_proof(&proof);
        let sdk = self.sdk_arc();
        let (submit_result, effective_proof) = self
            .asset_locks()
            .submit_with_chain_lock_fallback(
                proof,
                settings,
                cl_wait,
                "shielded fund-from-asset-lock",
                |proof, s| {
                    build_and_broadcast_shielded(
                        sdk.clone(),
                        recipient,
                        shield_amount,
                        proof,
                        path.clone(),
                        asset_lock_signer,
                        &prover,
                        sender_ovk.clone(),
                        surplus_output,
                        dummy_outputs,
                        s,
                    )
                },
            )
            .await?;

        let drain_operation_id = self
            .asset_locks()
            .tracked_operation_id(&proof_out_point)
            .await;
        let Some(landed) = self
            .asset_locks()
            .settle_asset_lock_submit_result(
                submit_result,
                &proof_out_point,
                &effective_proof,
                cl_wait,
                drain_operation_id,
            )
            .await?
        else {
            tracing::info!(
                outpoint = %proof_out_point,
                "wallet drain completed: Platform reports its asset lock already consumed by an earlier attempt"
            );
            return Ok(());
        };

        // A drain completes only when the verified proof attests the lock
        // was consumed in full. Checked before any history is written: a
        // drain left pending must not carry a Confirmed row for a bundle a
        // later resume may replace. The next resume completes it from
        // Platform's verdict.
        if drain_operation_id.is_some() && !landed.fully_consumed {
            tracing::warn!(
                outpoint = %proof_out_point,
                "wallet drain left pending: the landed shield's proof does not attest \
                 full consumption of its asset lock"
            );
            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                "drain shield landed but its proof does not attest full consumption of \
                 the asset lock; the operation stays pending"
                    .into(),
            ));
        }

        self.record_shield_from_asset_lock_activity(coordinator, &landed.actions, shield_amount)
            .await;

        match (drain_operation_id, tracked_out_point) {
            (Some(operation_id), _) => {
                self.asset_locks()
                    .complete_wallet_drain(proof_out_point, operation_id)
                    .await?;
            }
            (None, Some(out_point)) => {
                if let Err(e) = self.asset_locks().consume_asset_lock(&out_point).await {
                    match &e {
                        PlatformWalletError::WalletNotFound(_) => {
                            tracing::warn!(
                                outpoint = %out_point,
                                error = %e,
                                "consume_asset_lock: wallet handle vanished after successful shielded submit"
                            );
                        }
                        _ => {
                            tracing::error!(
                                outpoint = %out_point,
                                error = %e,
                                "consume_asset_lock failed unexpectedly after successful shielded submit; \
                                 the lock row stays non-Consumed and will surface as Resumable. \
                                 A user Resume on it will be rejected by Platform with 'lock already consumed'."
                            );
                        }
                    }
                }
            }
            (None, None) => {}
        }

        tracing::info!(
            shield_amount,
            asset_lock_value_credits,
            pool_fee_credits,
            "Shielded fund-from-asset-lock succeeded"
        );

        Ok(())
    }

    /// The flat pool fee for a `ShieldFromAssetLock` (Type 18) state
    /// transition, in credits.
    ///
    /// Mirrors the consensus fee (`transform_into_action` Step 3b):
    ///
    /// ```text
    /// pool_fee = compute_minimum_shielded_fee(num_actions)  [Halo2 proof + per-action]
    ///          + asset_lock_base_cost                        [L1 asset-lock processing]
    /// ```
    ///
    /// `num_actions` is the on-wire Orchard action count of the bundle
    /// (`shield_from_asset_lock_num_actions(dummy_outputs)` — `2` for the
    /// classic single-output bundle, up to `6` for a pool-seeding batch
    /// (the 20 KiB `max_state_transition_size` cap, see
    /// `MAX_ACTIONS_PER_BATCH` in `seed_pool.rs`; not the 16-action
    /// consensus cap)).
    /// `asset_lock_base_cost` (`albc`) is the same constant Type 14 (address
    /// funding) uses, read from `dpp.state_transitions.identities.asset_locks`
    /// and converted duffs→credits.
    pub(crate) fn shield_from_asset_lock_pool_fee(
        &self,
        num_actions: usize,
    ) -> Result<Credits, PlatformWalletError> {
        let pv = self.sdk().version();
        let albc_duffs = pv
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .required_asset_lock_duff_balance_for_processing_start_for_address_funding;
        let albc = albc_duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "asset_lock_base_cost constant overflowed credits conversion \
                 ({albc_duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
            ))
        })?;
        let shielded_fee = compute_minimum_shielded_fee(num_actions, pv).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!(
                "failed to compute minimum shielded fee for ShieldFromAssetLock: {e}"
            ))
        })?;
        shielded_fee.checked_add(albc).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "ShieldFromAssetLock pool fee overflowed credits conversion \
                 (shielded_fee {shielded_fee} + asset_lock_base_cost {albc} > u64::MAX)"
            ))
        })
    }

    /// Record a confirmed `ShieldFromAssetLock` (Type 18) activity entry
    /// over the landed bundle's `actions`.
    #[cfg(feature = "shielded")]
    pub(super) async fn record_shield_from_asset_lock_activity(
        &self,
        coordinator: &crate::wallet::shielded::NetworkShieldedCoordinator,
        actions: &[dpp::shielded::SerializedAction],
        shield_amount: Credits,
    ) {
        use crate::wallet::shielded::activity::{
            ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
        };
        use crate::wallet::shielded::activity_recorder::{build_pending_entry, with_status};

        let (account, pending) = {
            let guard = self.shielded().keys.read().await;
            let Some(keys_map) = guard.as_ref() else {
                return;
            };
            let matched = keys_map.iter().find(|(_, ks)| {
                !crate::wallet::shielded::activity_recorder::visible_output_cmxs(actions, ks)
                    .is_empty()
            });
            let Some((&account, keyset)) = matched.or_else(|| keys_map.iter().next()) else {
                return;
            };

            let Some(pending) = build_pending_entry(
                keyset,
                crate::wallet::shielded::activity_recorder::LiveEntryParams {
                    kind: ShieldedActivityKind::ShieldFromAssetLock,
                    direction: ShieldedDirection::In,
                    amount: shield_amount,
                    fee: None,
                    counterparty: None,
                    memo: None,
                    actions,
                    spent_notes: &[],
                },
            ) else {
                return;
            };
            (account, pending)
        };

        let confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, None);
        let id = crate::wallet::shielded::SubwalletId::new(self.wallet_id(), account);
        crate::wallet::shielded::operations::queue_shielded_activity(
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            id,
            confirmed,
        )
        .await;
    }
}

async fn lookup_asset_lock_value_credits(
    wallet: &PlatformWallet,
    proof: &AssetLockProof,
    tracked_out_point: Option<&dashcore::OutPoint>,
) -> Result<Credits, PlatformWalletError> {
    let duffs = match proof {
        AssetLockProof::Instant(is) => {
            let out = is.output().ok_or_else(|| {
                PlatformWalletError::AddressSync(
                    "InstantAssetLockProof has no output at the indicated index".to_string(),
                )
            })?;
            out.value
        }
        AssetLockProof::Chain(_) => {
            let op = tracked_out_point.ok_or_else(|| {
                PlatformWalletError::AddressSync(
                    "ChainAssetLockProof but no tracked outpoint to look up value".to_string(),
                )
            })?;
            let locks: Vec<TrackedAssetLock> = wallet.asset_locks().list_tracked_locks().await;
            locks
                .iter()
                .find(|l| l.out_point == *op)
                .map(|l| l.amount)
                .ok_or_else(|| {
                    PlatformWalletError::AddressSync(format!(
                        "tracked asset lock {} not found in manager",
                        op
                    ))
                })?
        }
    };
    duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "asset lock value ({duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
        ))
    })
}

/// What a landed Type 18 submit returns to the orchestrator.
struct LandedShield {
    actions: Vec<dpp::shielded::SerializedAction>,
    fully_consumed: bool,
}

/// Whether a landed Type 18's verified proof result attests that its asset
/// lock was consumed **in full**.
fn proof_attests_full_consumption(result: &StateTransitionProofResult) -> bool {
    matches!(
        result,
        StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::FullyConsumed)
            | StateTransitionProofResult::VerifiedAssetLockConsumedWithAddressInfos(
                StoredAssetLockInfo::FullyConsumed,
                _
            )
    )
}

#[allow(clippy::too_many_arguments)]
async fn build_and_broadcast_shielded<AS, P>(
    sdk: std::sync::Arc<dash_sdk::Sdk>,
    recipient: OrchardAddress,
    shield_amount: Credits,
    proof: AssetLockProof,
    path: ::key_wallet::bip32::DerivationPath,
    asset_lock_signer: &AS,
    prover: &P,
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    surplus_output: Option<PlatformAddress>,
    dummy_outputs: usize,
    settings: Option<PutSettings>,
) -> Result<LandedShield, dash_sdk::Error>
where
    AS: ::key_wallet::signer::Signer,
    P: OrchardProver,
{
    use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
    use dpp::state_transition::StateTransition;

    let st = build_shield_from_asset_lock_transition_with_signer(
        &recipient,
        shield_amount,
        proof,
        &path,
        asset_lock_signer,
        prover,
        [0u8; 36],
        sender_ovk,
        surplus_output,
        dummy_outputs,
        sdk.version(),
    )
    .await?;

    let actions = match &st {
        StateTransition::ShieldFromAssetLock(transition) => transition.actions().to_vec(),
        _ => Vec::new(),
    };

    let result = st
        .broadcast_and_wait_for_affected_state::<StateTransitionProofResult>(&sdk, settings)
        .await?;
    Ok(LandedShield {
        actions,
        fully_consumed: proof_attests_full_consumption(&result),
    })
}

pub(super) fn resume_recipient(
    out_point: OutPoint,
    recorded: Option<ShieldedRecipientRaw>,
    requested: OrchardAddress,
) -> Result<OrchardAddress, PlatformWalletError> {
    const _: () = assert!(SHIELDED_RECIPIENT_SIZE == ORCHARD_ADDRESS_SIZE);
    match recorded {
        None => Ok(requested),
        Some(recorded) if recorded == requested.to_raw_bytes() => Ok(requested),
        Some(recorded) => Err(PlatformWalletError::AssetLockRecipientMismatch {
            out_point,
            recorded,
            requested: requested.to_raw_bytes(),
        }),
    }
}

pub(super) fn validate_shielded_recipients<T>(
    recipients: &[(T, Option<Credits>)],
) -> Result<(), PlatformWalletError> {
    if recipients.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock requires at least one recipient".to_string(),
        ));
    }
    // TODO(multi-output): when DPP grows multi-output Orchard bundles
    // for Type 18 (`build_output_only_bundle` currently builds a
    // single-output bundle; extending would also affect the Shield
    // Type 15 path that shares it), drop this restriction. The
    // semantics will become: explicit `Some(credits)` flows into
    // its Orchard output; the (exactly one) `None` bucket receives
    // the residual `asset_lock_value − sum(explicit) − fee`.
    if recipients.len() != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "shielded_fund_from_asset_lock currently supports exactly one recipient \
             (multi-output Orchard bundles for Type 18 not yet wired through DPP); got {}",
            recipients.len()
        )));
    }
    if recipients[0].1.is_some() {
        // TODO(multi-output): drop this when the bundle builder honors
        // explicit `Some(_)` values per recipient.
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock currently ignores explicit recipient credits \
             (the single recipient receives lock_value - min_fee). Pass `None` for the \
             remainder semantics; explicit amounts will be honored once DPP grows \
             multi-output Orchard bundles for Type 18."
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
