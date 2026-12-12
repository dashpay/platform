//! Orchestrated shielded funding from a Core asset lock (Type 18 `ShieldFromAssetLock`).
//!
//! Pipeline:
//! 1. Plan & preflight (`plan_shield_funding`): validate batch size, surplus creditability,
//!    single remainder recipient, resume recipient pin, fee floors, and OVK.
//! 2. Resolve & speculate (`resolve_funding_and_speculate_proof`): resolve L1 lock while
//!    speculatively proving the Orchard bundle once the outpoint is known.
//! 3. Prove, submit & reconcile (`prove_and_submit_funded_shield`): refresh version/fee, upgrade
//!    oversized IS proofs to CL, sign & submit with CL/version retry, settle verdict.
//! 4. Finalize (`finalize_funded_shield`): record confirmed activity and complete/consume lock.

use std::future::Future;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::Sdk;
use dashcore::OutPoint;
use dpp::address_funds::{OrchardAddress, PlatformAddress, ORCHARD_ADDRESS_SIZE};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::{OrchardProver, ProvedShieldFromAssetLockBundle};
use dpp::shielded::{
    compute_minimum_shielded_fee, max_shield_from_asset_lock_actions,
    max_shielded_actions_per_transition, SerializedAction,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::{StateTransition, StateTransitionType};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::OutgoingViewingKey;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::{ExtendedPubKeySigner, Signer};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::task::AbortOnDropHandle;

use super::activity::{ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection};
use super::activity_recorder::{
    build_pending_entry, visible_output_cmxs, with_status, LiveEntryParams,
};
use super::operations::queue_shielded_activity;
use super::{NetworkShieldedCoordinator, SubwalletId};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};
use crate::error::is_asset_lock_already_consumed;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::{AssetLockBuiltObserver, AssetLockOperationState};
use crate::wallet::PlatformWallet;
use crate::PlatformWalletError;

type ProvingHandle = AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>;
type SpeculativeProof = (OutPoint, Credits, ProvingHandle);

fn build_err(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::ShieldedBuildError(msg.into())
}

/// On-wire Orchard action count (`max(1 + dummy_outputs, 2)`) priced by consensus.
pub(crate) fn shield_from_asset_lock_num_actions(dummy_outputs: usize) -> usize {
    dummy_outputs.saturating_add(1).max(2)
}

/// Reject any `ShieldFromAssetLock` action count that exceeds `max_shielded_actions_per_transition`.
pub(crate) fn ensure_shield_batch_fits(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_actions = max_shielded_actions_per_transition(platform_version);
    if num_actions > usize::from(max_actions) {
        let pv = platform_version.protocol_version;
        return Err(build_err(format!(
            "a ShieldFromAssetLock of {num_actions} actions does not fit one transition at \
             protocol version {pv} (at most {max_actions}); request fewer anonymity fillers"
        )));
    }
    Ok(())
}

#[derive(Clone)]
struct ShieldProofSpec<P> {
    recipient: OrchardAddress,
    prover: P,
    sender_ovk: Option<OutgoingViewingKey>,
    dummy_outputs: usize,
    num_actions: usize,
    surplus_output: Option<PlatformAddress>,
    settings: Option<PutSettings>,
    cl_wait: Option<Duration>,
    pv: &'static PlatformVersion,
    fee: Credits,
    fresh_lock: bool,
    #[cfg(test)]
    fail_proof: Arc<AtomicBool>,
}

impl<P: OrchardProver + Copy + Send + 'static> ShieldProofSpec<P> {
    fn spawn(&self, op: OutPoint, amt: Credits, pv: &'static PlatformVersion) -> ProvingHandle {
        let (rcpt, prover, ovk, dummies) = (
            self.recipient,
            self.prover,
            self.sender_ovk.clone(),
            self.dummy_outputs,
        );
        #[cfg(test)]
        let fail_proof = Arc::clone(&self.fail_proof);
        AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if fail_proof.load(Ordering::SeqCst) {
                return Err(ProtocolError::Generic(
                    "simulated Orchard proving failure".into(),
                ));
            }
            ProvedShieldFromAssetLockBundle::prove(
                &rcpt, amt, op, &prover, [0u8; 36], ovk, dummies, pv,
            )
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn submit_with_version_retry<AS: Signer>(
        &self,
        sdk: &Sdk,
        bundle_state: &AsyncMutex<ShieldBundleState>,
        proof: AssetLockProof,
        path: &DerivationPath,
        signer: &AS,
        settings: Option<PutSettings>,
        value_credits: Credits,
    ) -> Result<LandedShield, dash_sdk::Error> {
        let mut retried = false;
        let map_err = |e: PlatformWalletError| dash_sdk::Error::Generic(e.to_string());
        loop {
            let mut st = bundle_state.lock().await;
            let pv = sdk.version();
            let fee = PlatformWallet::shield_from_asset_lock_pool_fee(self.num_actions, pv)
                .map_err(map_err)?;
            if fee != st.pool_fee_credits || !st.bundle.is_bound_to(&proof, pv)? {
                let amt = shield_amount_after_fee(value_credits, fee).map_err(map_err)?;
                let proving = self.spawn(out_point_from_proof(&proof), amt, pv);
                st.bundle = join_proof(proving).await.map_err(map_err)?;
                (st.pool_fee_credits, st.shield_amount) = (fee, amt);
            }
            let st_tx = st
                .bundle
                .build_transition_with_signer(proof.clone(), path, signer, self.surplus_output, pv)
                .await?;
            let actions = match &st_tx {
                StateTransition::ShieldFromAssetLock(t) => t.actions().to_vec(),
                _ => Vec::new(),
            };
            let (cur, priced) = (sdk.version().protocol_version, pv.protocol_version);
            if cur != priced {
                drop(st);
                if !retried {
                    retried = true;
                    continue;
                }
                return Err(dash_sdk::Error::Generic(format!(
                    "protocol version moved from {priced} to {cur} since the shield bundle was priced; resume the asset lock to re-prove it"
                )));
            }
            let shield_amount = st.shield_amount;
            let res = st_tx
                .broadcast_and_wait_for_affected_state::<StateTransitionProofResult>(sdk, settings)
                .await?;
            return Ok(LandedShield {
                actions,
                shield_amount,
                fully_consumed: proof_attests_full_consumption(&res),
            });
        }
    }
}

struct FundedShield {
    landed: LandedShield,
    drain_op_id: Option<[u8; 16]>,
    proof_out_point: OutPoint,
    value_credits: Credits,
    pool_fee_credits: Credits,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Drain-aware submission settlement: exact-outpoint "already consumed" completes a drain
    /// (`Ok(None)`); everything else defers to [`Self::reconcile_asset_lock_submit_result`].
    async fn settle_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        proof: &AssetLockProof,
        cl_wait: Option<Duration>,
        drain_op_id: Option<[u8; 16]>,
    ) -> Result<Option<T>, PlatformWalletError> {
        if let (Err(err), Some(op_id)) = (&result, drain_op_id) {
            if is_asset_lock_already_consumed(err, out_point) {
                self.complete_wallet_drain(*out_point, op_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
                return Ok(None);
            }
        }
        self.reconcile_asset_lock_submit_result(result, out_point, proof, cl_wait)
            .await
            .map(Some)
    }
}

impl PlatformWallet {
    /// Fund the shielded pool from a Core L1 asset lock, signed via external `asset_lock_signer`.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_fund_from_asset_lock<AS, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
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
        AS: ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        let operation = match &funding {
            AssetLockFunding::DrainWalletBalance { operation, .. } => Some(operation.clone()),
            _ => None,
        };
        let _reg = operation
            .as_ref()
            .map(|op| self.register_wallet_drain_operation(op.clone()));
        let _guard = self.shield_guard.lock().await;
        let funding = match &operation {
            Some(op) => match self.asset_locks.begin_wallet_drain(op).await? {
                Some(out_point) => AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                None => funding,
            },
            None => funding,
        };
        let result = async {
            let (funding, spec) = self
                .plan_shield_funding(
                    funding,
                    &recipients,
                    prover,
                    surplus_output,
                    dummy_outputs,
                    settings,
                    cl_wait,
                )
                .await?;
            let (resolved, spec_proof) = self
                .resolve_funding_and_speculate_proof(
                    funding,
                    &spec,
                    asset_lock_signer,
                    on_asset_lock_built,
                )
                .await?;
            let tracked = resolved.tracked_out_point;
            let Some(funded) = self
                .prove_and_submit_funded_shield(resolved, spec_proof, &spec, asset_lock_signer)
                .await?
            else {
                return Ok(());
            };
            self.finalize_funded_shield(coordinator, funded, tracked)
                .await
        }
        .await;
        let Some(op) = operation else {
            return result;
        };
        let snap = op.snapshot();
        match result {
            Ok(()) => {
                op.set(AssetLockOperationState::Completed, snap.out_point);
                Ok(())
            }
            Err(e) if snap.out_point.is_none() => {
                op.set(AssetLockOperationState::NotSent, None);
                Err(e.before_dispatch())
            }
            Err(e) => Err(self.asset_locks.funded_lock_error(e, snap.out_point).await),
        }
    }

    /// Stage 1: preflight batch size, surplus creditability, recipients, resume pin, floors, and OVK.
    #[allow(clippy::too_many_arguments)]
    async fn plan_shield_funding<P>(
        &self,
        funding: AssetLockFunding,
        recipients: &[(OrchardAddress, Option<Credits>)],
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
    ) -> Result<(AssetLockFunding, ShieldProofSpec<P>), PlatformWalletError> {
        let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
        ensure_shield_batch_fits(num_actions, self.sdk.version())
            .map_err(|e| funding.refused_before_funding(e))?;
        let ty = StateTransitionType::ShieldFromAssetLock;
        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(&funding, ty, surplus_output.as_ref())
            .await?;
        let mut pv = self.sdk.version();
        let mut fee = Self::shield_from_asset_lock_pool_fee(num_actions, pv)?;
        validate_shielded_recipients(recipients)?;
        let requested = recipients[0].0;
        let recipient = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                match self.asset_locks.tracked_resume_metadata(out_point).await {
                    Some((_, _, st, rec)) => resume_recipient(*out_point, &st, rec, requested)?,
                    None => requested,
                }
            }
            _ => requested,
        };
        let funding = match funding {
            AssetLockFunding::FromWalletBalance { amount_duffs, .. } => {
                let req = drain_lock_floor(None, fee);
                if amount_duffs < req {
                    return Err(PlatformWalletError::InvalidParameter(format!(
                        "shield amount {amount_duffs} duffs is below the minimum {req} duffs \
                         that covers the ShieldFromAssetLock pool fee"
                    )));
                }
                funding
            }
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => {
                let floor = Some(drain_lock_floor(minimum_lock_duffs, fee));
                AssetLockFunding::DrainAccountBalance {
                    account,
                    minimum_lock_duffs: floor,
                }
            }
            AssetLockFunding::DrainWalletBalance {
                account_index,
                operation,
                minimum_lock_duffs,
            } => {
                let keys_guard = self.shielded_keys.read().await;
                if keys_guard.as_ref().is_none_or(|k| k.is_empty()) {
                    return Err(build_err(
                        "wallet drain requires bound shielded viewing keys before Core funding",
                    ));
                }
                drop(keys_guard);
                pv = self.sdk.version();
                fee = Self::shield_from_asset_lock_pool_fee(num_actions, pv)?;
                let floor = Some(drain_lock_floor(minimum_lock_duffs, fee));
                AssetLockFunding::DrainWalletBalance {
                    account_index,
                    operation,
                    minimum_lock_duffs: floor,
                }
            }
            other => other,
        };
        let sender_ovk = self.shielded_keys.read().await.as_ref().and_then(|keys| {
            keys.values()
                .find(|ks| {
                    ks.incoming_viewing_key
                        .diversifier_index(recipient.inner())
                        .is_some()
                })
                .or_else(|| keys.values().next())
                .map(|ks| ks.outgoing_viewing_key.clone())
        });
        let fresh_lock = !matches!(funding, AssetLockFunding::FromExistingAssetLock { .. });
        let spec = ShieldProofSpec {
            recipient,
            prover,
            sender_ovk,
            dummy_outputs,
            num_actions,
            surplus_output,
            settings,
            cl_wait,
            pv,
            fee,
            fresh_lock,
            #[cfg(test)]
            fail_proof: Arc::clone(&self.shielded.fail_shield_from_asset_lock_proof),
        };
        Ok((funding, spec))
    }

    /// Stage 2: resolve L1 asset lock while speculatively proving once outpoint is known.
    async fn resolve_funding_and_speculate_proof<AS, P>(
        &self,
        funding: AssetLockFunding,
        spec: &ShieldProofSpec<P>,
        asset_lock_signer: &AS,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<(ResolvedFunding, Option<SpeculativeProof>), PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        let (op_tx, op_rx) = tokio::sync::oneshot::channel();
        let speculate = async {
            let op = op_rx.await.ok()?;
            let duffs = tracked_lock_value_duffs(self, &op).await.ok()?;
            let credits = duffs.checked_mul(CREDITS_PER_DUFF)?;
            let amt = shield_amount_after_fee(credits, spec.fee).ok()?;
            Some((op, amt, spec.spawn(op, amt, spec.pv)))
        };
        let topup = AssetLockFundingType::AssetLockShieldedAddressTopUp;
        let rcpt = Some(spec.recipient.to_raw_bytes());
        let resolve = self.asset_locks.resolve_funding_observing_out_point(
            funding,
            topup,
            0,
            rcpt,
            asset_lock_signer,
            on_asset_lock_built,
            move |op| {
                let _ = op_tx.send(op);
            },
        );
        let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;
        let resolved = match resolution? {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock timed out for shielded fund (tx {}); falling back to ChainLock",
                    out_point.txid
                );
                let (proof, path) = self
                    .asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, spec.cl_wait)
                    .await?;
                ResolvedFunding {
                    proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };
        Ok((resolved, speculative))
    }

    /// Stage 3: derive amount, complete/refresh proof, broadcast with CL/version retry, settle.
    async fn prove_and_submit_funded_shield<AS, P>(
        &self,
        resolved: ResolvedFunding,
        speculative: Option<SpeculativeProof>,
        spec: &ShieldProofSpec<P>,
        asset_lock_signer: &AS,
    ) -> Result<Option<FundedShield>, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = resolved;
        let (mut pv, mut fee) = (spec.pv, spec.fee);
        // Boxed so the combined proof/retry/submit future stays off caller stacks.
        let inner = Box::pin(async {
            let value_credits =
                lookup_asset_lock_value_credits(self, &proof, tracked_out_point.as_ref()).await?;
            let cur_pv = self.sdk.version();
            if cur_pv.protocol_version != pv.protocol_version {
                pv = cur_pv;
                fee = Self::shield_from_asset_lock_pool_fee(spec.num_actions, pv)?;
            }
            let proof = if instant_proof_cannot_carry_batch(spec.dummy_outputs, &proof, pv) {
                let op = out_point_from_proof(&proof);
                tracing::warn!(
                    "IS-lock leaves no room for {} actions (tx {}); using ChainLock proof",
                    spec.num_actions,
                    op.txid
                );
                self.asset_locks
                    .upgrade_to_persisted_chain_lock_proof(&op, spec.cl_wait)
                    .await?
            } else {
                proof
            };
            let shield_amount = shield_amount_after_fee(value_credits, fee)?;
            check_surplus_cap(
                value_credits,
                shield_amount,
                fee,
                spec.surplus_output.is_some(),
                pv,
            )?;

            let proof_op = out_point_from_proof(&proof);
            let proving = match speculative {
                Some((op, amt, h)) if op == proof_op && amt == shield_amount => h,
                stale => {
                    drop(stale);
                    spec.spawn(proof_op, shield_amount, pv)
                }
            };
            let bundle = join_initial_proof(proving, spec.fresh_lock).await?;
            let state = Arc::new(AsyncMutex::new(ShieldBundleState {
                bundle,
                pool_fee_credits: fee,
                shield_amount,
            }));
            let (sdk, r_spec, r_state, r_path) =
                (self.sdk.clone(), spec.clone(), Arc::clone(&state), path);
            let (submit_res, eff_proof) = self
                .asset_locks
                .submit_with_chain_lock_fallback(
                    proof,
                    spec.settings,
                    spec.cl_wait,
                    "shielded fund-from-asset-lock",
                    move |proof, s| {
                        let (sdk, st, sp, path) = (
                            sdk.clone(),
                            Arc::clone(&r_state),
                            r_spec.clone(),
                            r_path.clone(),
                        );
                        async move {
                            sp.submit_with_version_retry(
                                &sdk,
                                &st,
                                proof,
                                &path,
                                asset_lock_signer,
                                s,
                                value_credits,
                            )
                            .await
                        }
                    },
                )
                .await?;

            let submitted_fee = state.lock().await.pool_fee_credits;
            let drain_op_id = self.asset_locks.tracked_operation_id(&proof_op).await;
            let Some(landed) = self
                .asset_locks
                .settle_asset_lock_submit_result(
                    submit_res,
                    &proof_op,
                    &eff_proof,
                    spec.cl_wait,
                    drain_op_id,
                )
                .await?
            else {
                tracing::info!(outpoint = %proof_op, "wallet drain completed: lock already consumed");
                return Ok(None);
            };
            if drain_op_id.is_some() && !landed.fully_consumed {
                tracing::warn!(outpoint = %proof_op, "wallet drain left pending: proof does not attest full consumption");
                return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                    "drain shield landed but its proof does not attest full consumption of the asset lock; the operation stays pending".into(),
                ));
            }
            Ok(Some(FundedShield {
                landed,
                drain_op_id,
                proof_out_point: proof_op,
                value_credits,
                pool_fee_credits: submitted_fee,
            }))
        });
        self.asset_locks
            .with_funded_lock(tracked_out_point, inner)
            .await
    }

    /// Stage 4: record confirmed activity and finalize the tracked asset lock.
    async fn finalize_funded_shield(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        funded: FundedShield,
        tracked_out_point: Option<OutPoint>,
    ) -> Result<(), PlatformWalletError> {
        let amt = funded.landed.shield_amount;
        self.record_shield_from_asset_lock_activity(coordinator, &funded.landed.actions, amt)
            .await;
        match (funded.drain_op_id, tracked_out_point) {
            (Some(op_id), _) => {
                self.asset_locks
                    .complete_wallet_drain(funded.proof_out_point, op_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
            }
            (None, Some(op)) => {
                if let Err(e) = self.asset_locks.consume_asset_lock(&op).await {
                    if matches!(e, PlatformWalletError::WalletNotFound(_)) {
                        tracing::warn!(outpoint = %op, error = %e, "consume_asset_lock: wallet handle vanished");
                    } else {
                        tracing::error!(outpoint = %op, error = %e, "consume_asset_lock failed; lock stays non-Consumed");
                    }
                }
            }
            (None, None) => {}
        }
        tracing::info!(
            shield_amount = amt,
            asset_lock_value_credits = funded.value_credits,
            pool_fee_credits = funded.pool_fee_credits,
            "Shielded fund-from-asset-lock succeeded"
        );
        Ok(())
    }

    /// Flat consensus pool fee (`compute_minimum_shielded_fee(num_actions) + asset_lock_base_cost`).
    pub(crate) fn shield_from_asset_lock_pool_fee(
        num_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        ensure_shield_batch_fits(num_actions, platform_version)?;
        let locks = &platform_version
            .dpp
            .state_transitions
            .identities
            .asset_locks;
        let duffs = locks.required_asset_lock_duff_balance_for_processing_start_for_address_funding;
        let albc = duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
            build_err(format!(
                "asset_lock_base_cost overflowed credits ({duffs} * {CREDITS_PER_DUFF})"
            ))
        })?;
        let fee = compute_minimum_shielded_fee(num_actions, platform_version).map_err(|e| {
            build_err(format!(
                "failed to compute minimum shielded fee for ShieldFromAssetLock: {e}"
            ))
        })?;
        fee.checked_add(albc).ok_or_else(|| {
            build_err(format!(
                "ShieldFromAssetLock pool fee overflowed credits ({fee} + {albc})"
            ))
        })
    }

    /// Best-effort recording of a confirmed `ShieldFromAssetLock` activity row for a landed bundle.
    #[cfg(feature = "shielded")]
    pub(super) async fn record_shield_from_asset_lock_activity(
        &self,
        coordinator: &NetworkShieldedCoordinator,
        actions: &[SerializedAction],
        shield_amount: Credits,
    ) {
        let Some((account, pending)) = ({
            let guard = self.shielded_keys.read().await;
            guard.as_ref().and_then(|keys| {
                let (&acct, ks) = keys
                    .iter()
                    .find(|(_, ks)| !visible_output_cmxs(actions, ks).is_empty())
                    .or_else(|| keys.iter().next())?;
                let params = LiveEntryParams {
                    kind: ShieldedActivityKind::ShieldFromAssetLock,
                    direction: ShieldedDirection::In,
                    amount: shield_amount,
                    fee: None,
                    counterparty: None,
                    memo: None,
                    actions,
                    spent_notes: &[],
                };
                Some((acct, build_pending_entry(ks, params)?))
            })
        }) else {
            return;
        };
        let confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, None);
        let wid = self.wallet_id();
        let sub = SubwalletId::new(wid, account);
        let p = Some(self.persister());
        queue_shielded_activity(coordinator.store(), p, wid, sub, confirmed).await;
    }
}

fn check_surplus_cap(
    value_credits: Credits,
    shield_amount: Credits,
    pool_fee_credits: Credits,
    has_surplus_output: bool,
    pv: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    if has_surplus_output {
        return Ok(());
    }
    let surplus = value_credits
        .saturating_sub(shield_amount)
        .saturating_sub(pool_fee_credits);
    let cap = pv
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_implicit_fee_cap;
    if surplus > cap {
        return Err(build_err(format!(
            "ShieldFromAssetLock surplus ({surplus} credits) exceeds implicit fee cap ({cap} credits) without surplus_output"
        )));
    }
    Ok(())
}

async fn lookup_asset_lock_value_credits(
    wallet: &PlatformWallet,
    proof: &AssetLockProof,
    tracked_out_point: Option<&OutPoint>,
) -> Result<Credits, PlatformWalletError> {
    let duffs = match proof {
        AssetLockProof::Instant(is) => {
            let msg = "InstantAssetLockProof has no output at the indicated index";
            is.output()
                .ok_or_else(|| PlatformWalletError::AddressSync(msg.into()))?
                .value
        }
        AssetLockProof::Chain(_) => {
            let msg = "ChainAssetLockProof but no tracked outpoint to look up value";
            let op =
                tracked_out_point.ok_or_else(|| PlatformWalletError::AddressSync(msg.into()))?;
            tracked_lock_value_duffs(wallet, op).await?
        }
    };
    duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
        build_err(format!(
            "asset lock value overflowed credits ({duffs} * {CREDITS_PER_DUFF})"
        ))
    })
}

async fn tracked_lock_value_duffs(
    wallet: &PlatformWallet,
    out_point: &OutPoint,
) -> Result<u64, PlatformWalletError> {
    let amt = wallet.asset_locks.tracked_lock_amount(out_point).await;
    let err =
        || PlatformWalletError::AddressSync(format!("tracked asset lock {out_point} not found"));
    amt.ok_or_else(err)
}

/// Poll `speculate` alongside `resolve`, dropping any unfinished `speculate` when `resolve` finishes.
async fn resolve_while_speculating<R, S>(
    resolve: impl Future<Output = R>,
    speculate: impl Future<Output = Option<S>>,
) -> (R, Option<S>) {
    tokio::pin!(resolve, speculate);
    let (mut speculative, mut speculating) = (None, true);
    loop {
        tokio::select! {
            biased;
            started = &mut speculate, if speculating => {
                speculating = false;
                speculative = started;
            }
            resolution = &mut resolve => return (resolution, speculative),
        }
    }
}

async fn join_proof(
    proving: ProvingHandle,
) -> Result<ProvedShieldFromAssetLockBundle, PlatformWalletError> {
    match proving.await {
        Ok(proved) => proved.map_err(|e| PlatformWalletError::Sdk(e.into())),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err(build_err("Orchard proof generation was cancelled")),
    }
}

async fn join_initial_proof(
    proving: ProvingHandle,
    fresh_lock: bool,
) -> Result<ProvedShieldFromAssetLockBundle, PlatformWalletError> {
    join_proof(proving)
        .await
        .map_err(|e| if fresh_lock { e.before_dispatch() } else { e })
}

struct LandedShield {
    actions: Vec<SerializedAction>,
    shield_amount: Credits,
    fully_consumed: bool,
}

struct ShieldBundleState {
    bundle: ProvedShieldFromAssetLockBundle,
    pool_fee_credits: Credits,
    shield_amount: Credits,
}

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

fn instant_proof_cannot_carry_batch(
    dummy_outputs: usize,
    proof: &AssetLockProof,
    pv: &PlatformVersion,
) -> bool {
    matches!(proof, AssetLockProof::Instant(_))
        && usize::from(max_shield_from_asset_lock_actions(pv, proof))
            < shield_from_asset_lock_num_actions(dummy_outputs)
}

fn drain_lock_floor(caller_minimum: Option<u64>, pool_fee_credits: u64) -> u64 {
    let pool_floor = pool_fee_credits / CREDITS_PER_DUFF + 1;
    caller_minimum.map_or(pool_floor, |minimum| minimum.max(pool_floor))
}

fn shield_amount_after_fee(
    value_credits: Credits,
    pool_fee_credits: Credits,
) -> Result<Credits, PlatformWalletError> {
    let amt = value_credits.checked_sub(pool_fee_credits).ok_or_else(|| {
        build_err(format!(
            "asset lock value ({value_credits} credits) is below the ShieldFromAssetLock pool fee \
             ({pool_fee_credits} credits = shielded fee + asset_lock_base_cost)"
        ))
    })?;
    if amt == 0 {
        return Err(build_err("shield amount after fee is zero"));
    }
    Ok(amt)
}

/// Pin a resumed lock to its recorded recipient; rejects consumed locks and mismatched recipients.
pub(super) fn resume_recipient(
    out_point: OutPoint,
    status: &AssetLockStatus,
    recorded: Option<ShieldedRecipientRaw>,
    requested: OrchardAddress,
) -> Result<OrchardAddress, PlatformWalletError> {
    const _: () = assert!(SHIELDED_RECIPIENT_SIZE == ORCHARD_ADDRESS_SIZE);
    if status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
    }
    let mismatch = match recorded {
        None => return Ok(requested),
        Some(rec) if rec == requested.to_raw_bytes() => return Ok(requested),
        Some(recorded) => PlatformWalletError::AssetLockRecipientMismatch {
            out_point,
            recorded,
            requested: requested.to_raw_bytes(),
        },
    };
    Err(if status.is_resumable() {
        mismatch
    } else {
        mismatch.without_held_lock()
    })
}

/// Preflight check: currently requires exactly one remainder (`None`) recipient.
pub(super) fn validate_shielded_recipients<T>(
    recipients: &[(T, Option<Credits>)],
) -> Result<(), PlatformWalletError> {
    if recipients.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock requires at least one recipient".into(),
        ));
    }
    if recipients.len() != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "shielded_fund_from_asset_lock currently supports exactly one recipient \
             (multi-output Orchard bundles for Type 18 not yet wired through DPP); got {}",
            recipients.len()
        )));
    }
    if recipients[0].1.is_some() {
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock currently ignores explicit recipient credits \
             (the single recipient receives lock_value - min_fee). Pass `None` for the \
             remainder semantics; explicit amounts will be honored once DPP grows \
             multi-output Orchard bundles for Type 18."
                .into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dashcore::{OutPoint, ScriptBuf};
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
    use dpp::asset_lock::StoredAssetLockInfo as Info;
    use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::platform_value::Bytes32;
    use dpp::state_transition::proof_result::StateTransitionProofResult as Pr;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture,
        instant_asset_lock_proof_transaction_fixture_with_inputs,
    };
    use dpp::version::PlatformVersion;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType as Ft;
    use key_wallet_manager::WalletManager;
    use tokio::sync::{Notify, RwLock};

    use super::super::test_kit::mock_testnet_sdk;
    use super::*;
    use crate::changeset::{
        ClientStartState, PersistenceCapabilities as Cap, PersistenceError,
        PersistenceErrorKind as Ek, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::PaymentDelivery as Del;
    use crate::test_support::{
        funded_wallet_manager, orchard_address_fixture, AlwaysRejectedBroadcaster,
    };
    use crate::util::lock_unpoisoned;
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus as St, TrackedAssetLock};
    use crate::wallet::asset_lock::{
        AssetLockOperationContext, AssetLockOperationRegistration, AssetLockOperationState as OpSt,
    };
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
    use crate::PlatformWalletError as E;

    const DRAIN_OP: [u8; 16] = [0x33; 16];

    macro_rules! assert_err {
        ($r:expr, $p:pat $(if $g:expr)?) => {
            assert!(matches!($r, Err($p) $(if $g)?))
        };
    }

    #[derive(Default)]
    struct PersistCfg {
        stored: Vec<PlatformWalletChangeSet>,
        fail_store: bool,
        fail_flush: Option<Ek>,
        inline: bool,
        caps: Option<Cap>,
    }

    #[derive(Default)]
    struct TestPersist(Mutex<PersistCfg>);

    impl TestPersist {
        fn with<R>(&self, f: impl FnOnce(&mut PersistCfg) -> R) -> R {
            f(&mut lock_unpoisoned(&self.0))
        }
    }

    impl PlatformWalletPersistence for TestPersist {
        fn store_commits_inline(&self) -> bool {
            self.with(|c| c.inline)
        }
        fn persistence_capabilities(&self) -> Cap {
            let def = Cap::ATOMIC_CHANGESETS.union(Cap::TRACKED_ASSET_LOCKS);
            self.with(|c| c.caps.unwrap_or(def))
        }
        fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            self.with(|c| {
                if std::mem::take(&mut c.fail_store) {
                    return Err(PersistenceError::backend("store fail"));
                }
                c.stored.push(cs);
                Ok(())
            })
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            match self.with(|c| c.fail_flush.take()) {
                Some(k) => Err(PersistenceError::backend_with_kind(k, "flush fail")),
                None => Ok(()),
            }
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct Ctx {
        mgr: AssetLockManager<AlwaysRejectedBroadcaster>,
        wm: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wid: WalletId,
        op: OutPoint,
        proof: AssetLockProof,
        p: Arc<TestPersist>,
    }

    impl Ctx {
        async fn new(ft: Ft) -> Self {
            let (wm, wid, _, s) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let p = Arc::new(TestPersist::default());
            let wp =
                WalletPersister::new(wid, Arc::clone(&p) as Arc<dyn PlatformWalletPersistence>);
            let sdk = Arc::new(mock_testnet_sdk());
            let (n, bc) = (Arc::new(Notify::new()), Arc::new(AlwaysRejectedBroadcaster));
            let mgr = AssetLockManager::new(sdk, Arc::clone(&wm), wid, n, bc, wp);
            let top = Ft::AssetLockShieldedAddressTopUp;
            let (tx, _) = mgr
                .build_asset_lock_transaction(1_000_000, 0, top, 0, &s)
                .await
                .unwrap();
            let op = OutPoint::new(tx.txid(), 0);
            let cl = ChainAssetLockProof {
                core_chain_locked_height: 42,
                out_point: op,
            };
            let proof = AssetLockProof::Chain(cl);
            let tracked = TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point: op,
                transaction: tx,
                account_index: 0,
                funding_type: ft,
                identity_index: 0,
                amount: 1_000_000,
                status: St::ChainLocked,
                proof: Some(proof.clone()),
            };
            let mut g = wm.write().await;
            g.get_wallet_info_mut(&wid)
                .unwrap()
                .tracked_asset_locks
                .insert(op, tracked);
            drop(g);
            Self {
                mgr,
                wm,
                wid,
                op,
                proof,
                p,
            }
        }
        async fn shielded() -> Self {
            Self::new(Ft::AssetLockShieldedAddressTopUp).await
        }
        async fn set_lock(&self, f: impl FnOnce(&mut TrackedAssetLock)) {
            let mut g = self.wm.write().await;
            let info = g.get_wallet_info_mut(&self.wid).unwrap();
            f(info.tracked_asset_locks.get_mut(&self.op).unwrap());
        }
        async fn drain() -> (
            Self,
            Arc<AssetLockOperationContext>,
            AssetLockOperationRegistration,
        ) {
            let ctx = Self::shielded().await;
            ctx.p
                .with(|c| (c.caps, c.inline) = (Some(Cap::WALLET_DRAIN), true));
            ctx.set_lock(|l| l.operation_id = Some(DRAIN_OP)).await;
            let op = Arc::new(AssetLockOperationContext::new(DRAIN_OP));
            op.set(OpSt::Pending, Some(ctx.op));
            let reg = ctx.mgr.register_wallet_drain_operation(op.clone());
            (ctx, op, reg)
        }
        async fn live(&self) -> TrackedAssetLock {
            let g = self.wm.read().await;
            g.get_wallet_info(&self.wid).unwrap().tracked_asset_locks[&self.op].clone()
        }
        async fn st(&self) -> St {
            self.live().await.status
        }
        fn persisted(&self) -> Vec<St> {
            self.p.with(|c| {
                c.stored
                    .iter()
                    .filter_map(|cs| cs.asset_locks.as_ref()?.asset_locks.get(&self.op))
                    .map(|e| e.status.clone())
                    .collect()
            })
        }
        async fn settle<T>(
            &self,
            r: Result<T, dash_sdk::Error>,
            id: Option<[u8; 16]>,
        ) -> Result<Option<T>, E> {
            self.mgr
                .settle_asset_lock_submit_result(r, &self.op, &self.proof, None, id)
                .await
        }
        async fn reconcile<T>(&self, r: Result<T, dash_sdk::Error>) -> Result<T, E> {
            self.mgr
                .reconcile_asset_lock_submit_result(r, &self.op, &self.proof, None)
                .await
        }
        async fn settle_consumed(&self) -> Result<Option<()>, E> {
            self.settle(Err(consumed_err(self.op)), Some(DRAIN_OP))
                .await
        }
        async fn reconcile_consumed(&self) -> Result<(), E> {
            self.reconcile::<()>(Err(consumed_err(self.op))).await
        }
        async fn complete(&self, id: [u8; 16]) -> Result<(), E> {
            self.mgr.complete_wallet_drain(self.op, id).await
        }
        async fn assert_unchanged(&self, st: St) {
            assert!(self.st().await == st && self.persisted().is_empty());
        }
    }

    fn consumed_err(op: OutPoint) -> dash_sdk::Error {
        let e = IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            op.txid,
            op.vout as usize,
        );
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(e.into())))
    }

    fn failing_proof() -> ProvingHandle {
        AbortOnDropHandle::new(tokio::task::spawn_blocking(|| {
            Err(ProtocolError::Generic("simulated proving failure".into()))
        }))
    }

    #[test]
    fn pure_floor_batch_consumption_recipient_and_validation_invariants() {
        for (min, exp) in [
            (None, 5_001),
            (Some(1), 5_001),
            (Some(5_001), 5_001),
            (Some(250_000), 250_000),
        ] {
            assert_eq!(drain_lock_floor(min, 5_000_000), exp);
        }

        let v15 = PlatformVersion::get(15).unwrap();
        let instant = |inputs: u32| {
            let mut tx =
                instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, inputs);
            tx.input
                .iter_mut()
                .for_each(|i| i.script_sig = ScriptBuf::from_bytes(vec![0x30; 107]));
            let mut lock = instant_asset_lock_is_lock_fixture(tx.txid());
            lock.inputs = tx.input.iter().map(|i| i.previous_output).collect();
            AssetLockProof::Instant(InstantAssetLockProof::new(lock, tx, 0))
        };
        let cl = ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::from([11; 36]),
        };
        assert!(!instant_proof_cannot_carry_batch(
            5,
            &AssetLockProof::Chain(cl),
            v15
        ));
        for (d, n, pv, exp) in [
            (5, 1, v15, false),
            (5, 7, v15, true),
            (2, 7, v15, false),
            (0, 100, v15, true),
            (5, 100, v15, true),
            (15, 100, PlatformVersion::latest(), false),
        ] {
            assert_eq!(instant_proof_cannot_carry_batch(d, &instant(n), pv), exp);
        }
        assert_eq!(shield_from_asset_lock_num_actions(5), 6);

        let pv = PlatformVersion::latest();
        let b32 = vec![Bytes32::new([0x42; 32])];
        let partial = AssetLockValue::new(1_000_000, vec![0xaa, 0xbb], 500_000, b32, pv).unwrap();
        let with_addrs =
            Pr::VerifiedAssetLockConsumedWithAddressInfos(Info::FullyConsumed, BTreeMap::new());
        let cases = [
            (Pr::VerifiedAssetLockConsumed(Info::FullyConsumed), true),
            (with_addrs, true),
            (
                Pr::VerifiedAssetLockConsumed(Info::PartiallyConsumed(partial)),
                false,
            ),
            (Pr::VerifiedAssetLockConsumed(Info::NotPresent), false),
            (Pr::VerifiedShieldedNullifiers(vec![]), false),
        ];
        for (res, exp) in cases {
            assert_eq!(proof_attests_full_consumption(&res), exp);
        }

        let (op, rec, oth) = (
            OutPoint::null(),
            orchard_address_fixture(0x61),
            orchard_address_fixture(0x62),
        );
        let (raw, q_raw) = (rec.to_raw_bytes(), oth.to_raw_bytes());
        assert_eq!(
            resume_recipient(op, &St::ChainLocked, Some(raw), rec).unwrap(),
            rec
        );
        assert_eq!(
            resume_recipient(op, &St::ChainLocked, None, oth).unwrap(),
            oth
        );
        let mm = resume_recipient(op, &St::ChainLocked, Some(raw), oth).unwrap_err();
        assert!(matches!(
            mm,
            E::AssetLockRecipientMismatch { out_point, recorded: r, requested: q }
                if out_point == op && r == raw && q == q_raw
        ));
        assert_eq!(mm.held_asset_lock(), Some(op));
        let bad_rec = Some([0xff; SHIELDED_RECIPIENT_SIZE]);
        assert_err!(
            resume_recipient(op, &St::ChainLocked, bad_rec, oth),
            E::AssetLockRecipientMismatch { .. }
        );
        let consumed = resume_recipient(op, &St::Consumed, Some(raw), oth).unwrap_err();
        assert!(
            matches!(consumed, E::AssetLockAlreadyConsumed(o) if o == op)
                && consumed.held_asset_lock().is_none()
        );
        let unk = resume_recipient(op, &St::RecoveredFromChain, Some(raw), oth).unwrap_err();
        assert!(matches!(
            unk.dispatched_source(),
            E::AssetLockRecipientMismatch { .. }
        ));
        assert_eq!(
            (unk.held_asset_lock(), unk.payment_delivery()),
            (None, Del::MaybeSent)
        );

        let bad_rcpts = [
            (vec![], "at least one recipient"),
            (vec![(1u8, None), (2, Some(100))], "exactly one recipient"),
            (
                vec![(0u8, Some(500_000))],
                "currently ignores explicit recipient credits",
            ),
        ];
        for (input, needle) in bad_rcpts {
            assert!(validate_shielded_recipients(&input)
                .unwrap_err()
                .to_string()
                .contains(needle));
        }
        validate_shielded_recipients(&[(0u8, None)]).unwrap();
    }

    #[tokio::test]
    async fn settle_drain_and_persistence_invariants() {
        let (ctx, op, _reg) = Ctx::drain().await;
        assert!(ctx.settle_consumed().await.unwrap().is_none());
        let lock = ctx.live().await;
        assert!(lock.status == St::DrainCompleted && lock.proof.is_none());
        assert_eq!(ctx.persisted(), vec![St::DrainCompleted]);
        let s = op.snapshot();
        assert_eq!((s.state, s.out_point), (OpSt::Completed, Some(ctx.op)));

        let gen = Ctx::shielded().await;
        let r = gen.settle::<()>(Err(consumed_err(gen.op)), None).await;
        assert_err!(r, E::AssetLockAlreadyConsumed(o) if o == gen.op);
        let lock = gen.live().await;
        assert!(
            lock.status == St::RecoveredFromChain
                && matches!(lock.proof, Some(AssetLockProof::Chain(_)))
        );

        let (ctx, op, _reg) = Ctx::drain().await;
        let foreign = OutPoint::new(ctx.op.txid, ctx.op.vout + 1);
        for err in [
            consumed_err(foreign),
            dash_sdk::Error::Generic("other".into()),
        ] {
            assert_err!(ctx.settle::<()>(Err(err), Some(DRAIN_OP)).await, E::Sdk(_));
            ctx.assert_unchanged(St::ChainLocked).await;
            assert_eq!(op.snapshot().state, OpSt::Pending);
        }
        assert_eq!(
            ctx.settle(Ok(42u64), Some(DRAIN_OP)).await.unwrap(),
            Some(42)
        );
        ctx.assert_unchanged(St::ChainLocked).await;

        ctx.p.with(|c| c.fail_store = true);
        assert_err!(ctx.settle_consumed().await, E::Persistence(_));
        ctx.assert_unchanged(St::ChainLocked).await;
        assert_eq!(op.snapshot().state, OpSt::Pending);

        ctx.p.with(|c| c.inline = false);
        assert_err!(ctx.settle_consumed().await, E::Persistence(m) if m.contains("inline"));
        ctx.assert_unchanged(St::ChainLocked).await;

        ctx.p
            .with(|c| (c.inline, c.fail_flush) = (true, Some(Ek::Transient)));
        assert!(ctx.settle_consumed().await.unwrap().is_none());
        assert_eq!(
            (ctx.st().await, op.snapshot().state),
            (St::DrainCompleted, OpSt::Completed)
        );

        let (ctx, _op, _reg) = Ctx::drain().await;
        assert_err!(ctx.complete([0x44; 16]).await, E::AssetLockNotTracked(_));
        ctx.complete(DRAIN_OP).await.unwrap();
        ctx.complete(DRAIN_OP).await.unwrap();
        assert_eq!(ctx.persisted(), vec![St::DrainCompleted]);

        let adv = ctx
            .mgr
            .advance_asset_lock_status(&ctx.op, St::ChainLocked, Some(ctx.proof.clone()))
            .await;
        assert_err!(adv, E::AssetLockAlreadyConsumed(_));
        assert_err!(ctx.mgr.consume_asset_lock(&ctx.op).await, E::Persistence(_));
        let res = ctx
            .mgr
            .resume_asset_lock(&ctx.op, Some(Duration::from_secs(1)))
            .await;
        assert_err!(res, E::AssetLockAlreadyConsumed(_));
        assert_eq!(ctx.st().await, St::DrainCompleted);

        let (ctx2, _op2, _reg2) = Ctx::drain().await;
        ctx2.p.with(|c| c.caps = None);
        assert_err!(ctx2.complete(DRAIN_OP).await, E::Persistence(_));
        ctx2.assert_unchanged(St::ChainLocked).await;
    }

    #[tokio::test]
    async fn proof_failure_speculation_and_reconciliation_matrix() {
        for (status, fresh, reproof, held) in [
            (St::ChainLocked, true, false, true),
            (St::Consumed, true, false, false),
            (St::ChainLocked, false, false, false),
            (St::ChainLocked, true, true, false),
        ] {
            let ctx = Ctx::shielded().await;
            ctx.set_lock(|l| l.status = status).await;
            let work = async {
                if reproof {
                    let r = join_proof(failing_proof()).await.map(|_| ());
                    r.map_err(|e| E::Sdk(dash_sdk::Error::Generic(e.to_string())))
                } else {
                    join_initial_proof(failing_proof(), fresh).await.map(|_| ())
                }
            };
            let err = ctx
                .mgr
                .with_funded_lock(Some(ctx.op), work)
                .await
                .unwrap_err();
            let exp = if held {
                Del::LockHeld(ctx.op)
            } else {
                Del::MaybeSent
            };
            assert_eq!(err.payment_delivery(), exp);
        }

        let lock = RwLock::new(());
        let held = lock.write().await;
        let ((), spec) = resolve_while_speculating(async move { drop(held) }, async {
            let _r = lock.read().await;
            Some(())
        })
        .await;
        assert!(spec.is_none());
        let _w = tokio::time::timeout(Duration::from_secs(5), lock.write())
            .await
            .unwrap();

        let (stx, srx) = tokio::sync::oneshot::channel();
        let (rtx, rrx) = tokio::sync::oneshot::channel::<()>();
        let (ok, spec) = resolve_while_speculating(async move { srx.await.is_ok() }, async move {
            let h = tokio::spawn(async move { rrx.await.map(|()| 7u8) });
            let _ = stx.send(());
            Some(h)
        })
        .await;
        let h = spec.unwrap();
        assert!(ok && !h.is_finished());
        rtx.send(()).unwrap();
        assert_eq!(h.await.unwrap(), Ok(7));
        let none = resolve_while_speculating(async { 1 }, async { None::<()> }).await;
        assert_eq!(none, (1, None));

        let ctx = Ctx::shielded().await;
        assert_eq!(ctx.reconcile(Ok(42u64)).await.unwrap(), 42);
        ctx.assert_unchanged(St::ChainLocked).await;
        let foreign = OutPoint::new(ctx.op.txid, ctx.op.vout + 1);
        for err in [
            dash_sdk::Error::Generic("other".into()),
            consumed_err(foreign),
        ] {
            assert_err!(ctx.reconcile::<()>(Err(err)).await, E::Sdk(_));
        }
        ctx.assert_unchanged(St::ChainLocked).await;

        let writes = Cap::ATOMIC_CHANGESETS.union(Cap::TRACKED_ASSET_LOCKS);
        let full = Some(writes.union(Cap::WALLET_RESTORE));
        for ft in [
            Ft::IdentityRegistration,
            Ft::IdentityTopUp,
            Ft::IdentityInvitation,
            Ft::AssetLockAddressTopUp,
            Ft::AssetLockShieldedAddressTopUp,
        ] {
            let ctx = Ctx::new(ft).await;
            ctx.p.with(|c| c.caps = full);
            assert_err!(ctx.reconcile_consumed().await, E::AssetLockAlreadyConsumed(o) if o == ctx.op);
            let lock = ctx.live().await;
            assert!(lock.funding_type == ft && lock.status == St::RecoveredFromChain);
            assert_eq!(ctx.persisted().last(), Some(&St::RecoveredFromChain));
        }

        let ctx = Ctx::shielded().await;
        ctx.mgr.consume_asset_lock(&ctx.op).await.unwrap();
        assert_err!(ctx.reconcile_consumed().await, E::AssetLockAlreadyConsumed(o) if o == ctx.op);
        let lock = ctx.live().await;
        assert!(lock.status == St::Consumed && lock.proof.is_none());

        let fail_cases = [
            (Cap::ATOMIC_CHANGESETS, false, false, None, St::ChainLocked),
            (writes, true, false, None, St::ChainLocked),
            (
                writes,
                false,
                false,
                Some(Ek::Transient),
                St::RecoveredFromChain,
            ),
            (writes, false, true, Some(Ek::Fatal), St::RecoveredFromChain),
        ];
        for (cap, fs, inl, ff, exp) in fail_cases {
            let ctx = Ctx::shielded().await;
            ctx.p.with(|c| {
                (c.caps, c.fail_store, c.inline, c.fail_flush) = (Some(cap), fs, inl, ff)
            });
            assert_err!(ctx.reconcile_consumed().await, E::Persistence(_));
            assert_eq!(ctx.st().await, exp);
        }
    }
}
