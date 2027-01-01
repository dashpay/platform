//! Orchestrated shielded funding from a Core asset lock.
use crate::WalletResult;

pub(crate) use crate::wallet::asset_lock::shielded_fee::shield_from_asset_lock_num_actions;
use crate::wallet::asset_lock::shielded_fee::{
    drain_lock_floor, ensure_shield_batch_fits, price_lock,
};
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::OutPoint;
use dpp::address_funds::{OrchardAddress, PlatformAddress, ORCHARD_ADDRESS_SIZE};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::StateTransition;

use crate::changeset::{AssetLockRecipient, ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::{OrchardProver, ProvedShieldFromAssetLockBundle};
use dpp::shielded::max_shield_from_asset_lock_actions;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransitionType;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::unfinished::LockReconciliation;
use crate::wallet::asset_lock::AssetLockOperationState;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::is_asset_lock_already_consumed;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::orchestration::{
    hold_resumable_lock, out_point_from_proof, verified_network_version, AssetLockFunding,
    FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformWallet;
#[cfg(test)]
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::{
    split_typed_wait, AbsentWait, WaitResult, WriteEvidence, WriteStep, Written,
};
use crate::PlatformWalletError;

/// What the funded phase of [`PlatformWallet::shielded_fund_from_asset_lock`]
/// hands to the bookkeeping that follows Platform's acceptance.
struct FundedShield<T> {
    landed: T,
    drain_operation_id: Option<[u8; 16]>,
    proof_out_point: OutPoint,
    asset_lock_value_credits: Credits,
    pool_fee_credits: Credits,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    async fn settle_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        effective_proof: &AssetLockProof,
        chain_lock_timeout: Option<Duration>,
        drain_operation_id: Option<[u8; 16]>,
    ) -> WalletResult<Option<T>> {
        if let (Err(error), Some(operation_id)) = (&result, drain_operation_id) {
            if is_asset_lock_already_consumed(error, out_point) {
                self.settle_reported_drain_consumption(out_point, operation_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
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
    /// Fund one Orchard recipient from a new or tracked Core asset lock. `asset_lock_signer` signs
    /// without exporting the credit-output key and `prover` supplies the Orchard proof. For a new
    /// lock, `on_asset_lock_built` receives its outpoint before persistence or broadcast; resume
    /// does not call it.
    ///
    /// Pass exactly one recipient with `None` credits. The wallet shields the largest amount
    /// that fits after fees. With archive pricing a wider amount encoding can leave a
    /// small residual. It joins the fee within the implicit cap. The optional surplus
    /// address is checked before funding but cannot change this payout on resume.
    /// There is no separate address fee strategy. The ChainLock-height retry bumps
    /// `settings.user_fee_increase` on consensus error 10506.
    ///
    /// `cl_wait = None` waits for the ChainLock fallback until the manager closes, which ends it
    /// with `FinalityWaitCancelled`. A bounded wait can return `FinalityTimeout`. Either way the
    /// broadcast lock is pending, not a failed payment.
    ///
    /// For any supplied surplus address the wallet checks address types at the SDK version. When a
    /// new lock or a `Built` or `Broadcast` resume could send on Core, it also obtains a proved
    /// network version for version-dependent addresses. From version 16, P2PKH and P2SH credits are
    /// refused; post-quantum addresses require at least 16. An invalid type or failed version query
    /// returns [`PlatformWalletError::Sdk`] before funding. A batch that cannot fit in the proof is
    /// also refused before funding.
    ///
    /// For a fresh lock, a preflight refusal is `NotSent` via
    /// [`PlatformWalletError::RefusedBeforeDispatch`]. A resume may already have sent the lock and
    /// does not get that guarantee. Inspect [`PlatformWalletError::dispatched_source`] for
    /// diagnostics, the outer error for delivery and retry.
    ///
    /// # The evidence
    ///
    /// A funding is one state transition, and it comes with what its wait established
    /// ([`WriteStep::ShieldFromAssetLock`]). When the transition was submitted again with a
    /// ChainLock proof, the evidence is of the submission whose wait returned. The proof in
    /// that wait shows the state the transition affects (the lock, consumed), which alone
    /// does not prove that this transition executed; a verified receipt of its success, when
    /// the node sent one, does.
    ///
    /// A wallet drain can complete with no wait of this call, and its step then carries the
    /// reason and no wait:
    ///
    /// - [`AbsentWait::EarlierResultAdopted`]: before anything was priced, proved or sent,
    ///   Platform proved the drain's lock consumed by an earlier attempt. This call sent
    ///   nothing.
    /// - [`AbsentWait::EffectProvedByLaterRead`]: this call submitted the transition, a node
    ///   refused it as spending a lock that is already consumed, and a proved read made
    ///   afterwards showed the lock consumed. That read proves the effect, the lock consumed.
    ///   It does not say which submission consumed it, this call's or an earlier attempt's, so
    ///   it is not proof that the transition this call sent executed.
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
    ) -> WalletResult<Written<()>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        let (operation, confirmed_recipient_minimum) = match &funding {
            AssetLockFunding::DrainWalletBalance {
                operation,
                minimum_recipient_credits,
                ..
            } => (Some(operation.clone()), *minimum_recipient_credits),
            _ => (None, None),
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
        let result = Box::pin(self.shielded_fund_from_asset_lock_inner(
            coordinator,
            funding,
            confirmed_recipient_minimum,
            recipients,
            asset_lock_signer,
            prover,
            surplus_output,
            dummy_outputs,
            settings,
            cl_wait,
            on_asset_lock_built,
        ))
        .await;
        if let Some(operation) = operation {
            let snapshot = operation.snapshot();
            match result {
                Ok(shielded) => {
                    operation.set(AssetLockOperationState::Completed, snapshot.out_point);
                    Ok(shielded)
                }
                Err(error) if snapshot.out_point.is_none() => {
                    operation.set(AssetLockOperationState::NotSent, None);
                    Err(error.before_dispatch())
                }
                Err(error) => Err(self
                    .asset_locks()
                    .funded_lock_error(error, snapshot.out_point)
                    .await),
            }
        } else {
            result
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn shielded_fund_from_asset_lock_inner<AS, P>(
        &self,
        coordinator: &std::sync::Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        funding: AssetLockFunding,
        confirmed_recipient_minimum: Option<Credits>,
        recipients: Vec<(OrchardAddress, Option<Credits>)>,
        asset_lock_signer: &AS,
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<Written<()>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
        // A batch no proof can carry is refused first: on every funding path (wallet balance,
        // account or wallet drain, resume) nothing is funded, reserved or awaited for it.
        // For a fresh lock that proves nothing was sent; a resumed lock may have been used
        // by an earlier attempt, so its refusal keeps the conservative class.
        ensure_shield_batch_fits(num_actions, self.core().sdk.version())
            .map_err(|error| funding.refused_before_funding(error))?;
        // So is a surplus output Platform may not credit at the network's version (of a type
        // that version lacks, such as a post-quantum one before 16, or one dpp's rule refuses,
        // from 16 a P2PKH or a P2SH address), with the same class: Platform's own checks run
        // only after the asset lock is broadcast. Asked at the SDK's version and, when this
        // call may put a Core lock on the network (a fresh lock, or a resume of one still
        // `Built` or `Broadcast`) and the network's version can decide the answer, at the
        // version a verified answer obtained now shows. Before the fee below is priced, which
        // an unpinned SDK then prices at the version it learned.
        self.asset_locks()
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::ShieldFromAssetLock,
                surplus_output.as_ref(),
            )
            .await?;
        validate_shielded_recipients(&recipients)
            .map_err(|error| funding.refused_before_funding(error))?;
        let (requested_recipient, _) = *recipients.first().expect("preflight enforces len() == 1");

        // A resume pays the recipient its lock was built for. The row recorded
        // it before dispatch (`TrackedAssetLock::shielded_recipient`), so a
        // host that lost its own marker between the Core broadcast and the
        // Type 18 submit cannot redirect the funds by passing another address.
        // Decided before any funding resolution: a refused resume touches no
        // reservation, waits for no proof and reaches no transport. A row
        // tracked before recipients were recorded carries none and accepts
        // the caller's, as before.
        let (recipient, finishes_recorded_payment) = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                let status = self
                    .asset_locks()
                    .tracked_resume_metadata(out_point)
                    .await
                    .map(|row| (row.status, row.shielded_recipient));
                match status {
                    Some((status, recorded)) => (
                        resume_recipient(*out_point, &status, recorded, requested_recipient)?,
                        recorded.is_some(),
                    ),
                    None => (requested_recipient, false),
                }
            }
            _ => (requested_recipient, false),
        };

        // A payment to someone else's address is refused while a shielded transfer of unknown
        // outcome pays that address: it could be the same payment made twice. A resume of a lock
        // whose own row names this recipient is let through: it finishes a payment that was
        // started before, and refusing it would leave the lock's funds waiting.
        if !finishes_recorded_payment {
            self.ensure_no_unresolved_transfer_to(coordinator, &recipient.to_raw_bytes())
                .await
                .map_err(|error| funding.refused_before_funding(error))?;
        }

        // A drain whose lock Platform proves used up is complete, and another Type 18 for it could
        // only be refused, so nothing is priced, proved or sent. Asked after the recipient check:
        // a call for another recipient is refused, not told that its transfer is done. Without
        // that proof the drain is resumed.
        if let AssetLockFunding::FromExistingAssetLock { out_point, .. } = &funding {
            if let Some(operation_id) = self.asset_locks().tracked_operation_id(out_point).await {
                let settled = self
                    .asset_locks()
                    .reconcile_wallet_drain(out_point, operation_id)
                    .await
                    .map_err(|error| funding.refused_before_funding(error))?;
                if matches!(settled, LockReconciliation::Consumed { .. }) {
                    tracing::info!(
                        outpoint = %out_point,
                        "wallet drain completed without a new submission: its asset lock is \
                         proved consumed by an earlier attempt"
                    );
                    return Ok(Written {
                        value: (),
                        evidence: drain_proved_consumed(DrainSubmission::NotMade),
                    });
                }
            }
        }

        let (mut platform_version, floor_fee) = self
            .shield_lock_floor(&funding, num_actions, confirmed_recipient_minimum)
            .await?;

        let funding = match funding {
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs: Some(drain_lock_floor(minimum_lock_duffs, floor_fee)),
            },
            AssetLockFunding::DrainWalletBalance {
                account_index,
                operation,
                minimum_recipient_credits,
                minimum_lock_duffs,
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
                let required_duffs = Self::minimum_drain_lock_duffs(
                    num_actions,
                    minimum_recipient_credits.unwrap_or(1),
                    platform_version,
                )?;
                AssetLockFunding::DrainWalletBalance {
                    account_index,
                    operation,
                    minimum_recipient_credits,
                    minimum_lock_duffs: Some(minimum_lock_duffs.unwrap_or(0).max(required_duffs)),
                }
            }
            other => other,
        };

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

        #[cfg(test)]
        let fail_proof = Arc::clone(&self.shielded().fail_proof);
        let spawn_proof = |out_point, shield_amount, platform_version: &'static PlatformVersion| {
            let sender_ovk = sender_ovk.clone();
            #[cfg(test)]
            let fail_proof = Arc::clone(&fail_proof);
            AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
                #[cfg(test)]
                if fail_proof.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(ProtocolError::Generic(
                        "simulated Orchard proving failure".into(),
                    ));
                }
                ProvedShieldFromAssetLockBundle::prove(
                    &recipient,
                    shield_amount,
                    out_point,
                    &prover,
                    [0u8; 36],
                    sender_ovk,
                    dummy_outputs,
                    platform_version,
                )
            }))
        };

        // Step 2: resolve funding. `AssetLockShieldedAddressTopUp`
        // selects the BIP44 funding family dedicated to shielded
        // top-ups (`accounts.asset_lock_shielded_address_topup` —
        // distinct from the platform-address bucket Type 14 uses);
        // see `wallet/asset_lock/build.rs` for the source-account
        // selection, `sync/recovery.rs` for resume-time key re-
        // derivation, and `manager/accessors.rs` for the
        // persistence/UI tag (`fundingTypeRaw == 5`).
        // `destination_index = 0` is unused for this funding type.
        //
        // The bundle commits to the locked outpoint and the shield amount
        // but not to the lock's proof (see `ProvedShieldFromAssetLockBundle`),
        // and both are known once the lock is committed to this call. So the
        // proof starts before dispatch awaits network acceptance (which may
        // itself arrive with InstantSend), and overlaps both waits.
        // Its amount is read from the tracked row, as the lock proof does
        // not exist yet; Step 3 uses the proof only if it was made for the
        // resolved outpoint and amount. A proof nobody uses is detached: it
        // cannot be interrupted, and its result is dropped when it finishes.
        let (out_point_tx, out_point_rx) = tokio::sync::oneshot::channel();
        let speculate = async {
            let out_point = out_point_rx.await.ok()?;
            let value_duffs = tracked_lock_value_duffs(self, &out_point).await.ok()?;
            let value_credits = value_duffs.checked_mul(CREDITS_PER_DUFF)?;
            // Wait for the actual proof when its length determines the amount.
            if platform_version.dpp.methods.archive_fee.is_some() {
                return None;
            }
            let shield_amount = shield_amount_after_fee(value_credits, floor_fee).ok()?;
            Some((
                out_point,
                shield_amount,
                spawn_proof(out_point, shield_amount, platform_version),
            ))
        };
        let fresh_lock = !matches!(funding, AssetLockFunding::FromExistingAssetLock { .. });
        // Boxed: the resolution (a build, or a resume with its authorization
        // and transport wait) is itself a large future, and this one already
        // holds the speculative proof beside it.
        let resolve = Box::pin(self.asset_locks().resolve_funding_observing_out_point(
            funding,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            /* destination_index */ 0,
            Some(AssetLockRecipient::Shielded(recipient.to_raw_bytes())),
            None,
            asset_lock_signer,
            on_asset_lock_built,
            move |out_point| {
                let _ = out_point_tx.send(out_point);
            },
        ));
        // Resolution never waits on speculation: whatever has not started
        // proving by the time the lock resolves is dropped.
        let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match resolution? {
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

        let funded = self
            .asset_locks()
            .with_funded_lock(tracked_out_point, Box::pin(async {
                let asset_lock_value_credits =
                    lookup_asset_lock_value_credits(self, &proof, tracked_out_point.as_ref()).await?;

                let drain_operation_id = self
                    .asset_locks()
                    .tracked_operation_id(&out_point_from_proof(&proof))
                    .await;
                // The SDK can learn a newer protocol version while the lock's
                // InstantSend / ChainLock proof is resolving. The lock is already on
                // chain by this point, so do not strand it by rejecting a bundle
                // priced under the earlier snapshot: refresh the fee schedule before
                // deriving the shield amount. A new fee changes the amount, so the
                // reuse guard below re-proves; a new binding is caught by the first
                // attempt, which re-proves a bundle no longer bound to the lock.
                platform_version = self.core().sdk.version();
                let quote = |proof: &AssetLockProof, pv: &PlatformVersion| {
                    Self::solve_lock(asset_lock_value_credits, num_actions, proof, surplus_output, pv)
                };
                let proof = if requires_chain_proof(dummy_outputs, &proof, drain_operation_id.is_some(), platform_version)
                    || (matches!(proof, AssetLockProof::Instant(_))
                        && platform_version.dpp.methods.archive_fee.is_some()
                        && quote(&proof, platform_version).is_err())
                {
                    tracing::warn!(
                        outpoint = %out_point_from_proof(&proof),
                        num_actions,
                        "Using ChainLock to preserve shield size and payout"
                    );
                    self.asset_locks()
                        .upgrade_to_persisted_chain_lock_proof(&out_point_from_proof(&proof), cl_wait)
                        .await?
                } else {
                    proof
                };
                platform_version = self.core().sdk.version();
                let initial_quote = quote(&proof, platform_version)?;
                let shield_amount = initial_quote.amount;

                let proof_out_point = out_point_from_proof(&proof);
                let proving = match speculative {
                    Some((out_point, amount, proving))
                        if out_point == proof_out_point && amount == shield_amount =>
                    {
                        proving
                    }
                    stale => {
                        drop(stale);
                        spawn_proof(proof_out_point, shield_amount, platform_version)
                    }
                };
                let bundle = join_initial_proof(proving, fresh_lock).await?;
                let bundle_state = Arc::new(tokio::sync::Mutex::new(ShieldBundleState {
                    bundle,
                    platform_version,
                    quote: initial_quote,
                }));
                let sdk = self.core().sdk.clone();
                let prove = &spawn_proof;
                let bundle_state_for_submit = Arc::clone(&bundle_state);
                let path_for_retry = path.clone();
                let (submit_result, effective_proof) = self
                    .asset_locks()
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        cl_wait,
                        "shielded fund-from-asset-lock",
                        asset_lock_signer,
                        move |proof, s, asset_lock_signer| {
                            let bundle_state = Arc::clone(&bundle_state_for_submit);
                            let sdk = sdk.clone();
                            let path = path_for_retry.clone();
                            async move {
                                let mut version_retry = false;
                                loop {
                                    let mut state = bundle_state.lock().await;
                                    state.reprice(
                                        asset_lock_value_credits,
                                        num_actions,
                                        &proof,
                                        surplus_output,
                                        prove,
                                        sdk.version(),
                                    ).await?;
                                    let result = build_and_broadcast_shielded(
                                        sdk.clone(),
                                        &state.bundle,
                                        proof.clone(),
                                        path.clone(),
                                        &*asset_lock_signer,
                                        s,
                                        state.quote,
                                        state.platform_version,
                                    )
                                    .await;
                                    drop(state);
                                    match result {
                                        Err(moved @ ShieldAttemptError::VersionMoved { .. }) => {
                                            asset_lock_signer.last_was_thrown_away();
                                            if version_retry {
                                                return Err(moved.into());
                                            }
                                            version_retry = true;
                                        }
                                        result => return result.map_err(dash_sdk::Error::from),
                                    }
                                }
                            }
                        },
                    )
                    .await?;
                let submitted_pool_fee_credits = bundle_state.lock().await.quote.fee;
                drop(bundle_state);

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
                        "wallet drain completed: its asset lock is proved consumed by an earlier attempt"
                    );
                    return Ok(None);
                };

                // A drain completes only when the verified proof attests the lock
                // was consumed in full. Checked before any history is written: a
                // drain left pending must not carry a Confirmed row for a bundle a
                // later resume may replace. A later resume completes it once
                // Platform proves the lock used up.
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

                Ok(Some(FundedShield {
                    landed,
                    drain_operation_id,
                    proof_out_point,
                    asset_lock_value_credits,
                    pool_fee_credits: submitted_pool_fee_credits,
                }))
            }))
            .await?;
        let Some(FundedShield {
            landed,
            drain_operation_id,
            proof_out_point,
            asset_lock_value_credits,
            pool_fee_credits: submitted_pool_fee_credits,
        }) = funded
        else {
            return Ok(Written {
                value: (),
                evidence: drain_proved_consumed(DrainSubmission::RefusedAsConsumed),
            });
        };

        self.record_shield_from_asset_lock_activity(
            coordinator,
            &landed.actions,
            landed.shield_amount,
        )
        .await;

        match (drain_operation_id, tracked_out_point) {
            (Some(operation_id), _) => {
                self.asset_locks()
                    .complete_wallet_drain(proof_out_point, operation_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
            }
            (None, Some(out_point)) => {
                // Platform DID accept the shield ST — propagating an Err
                // here would misreport the protocol outcome. The lock row
                // stays non-Consumed and surfaces in the Resumable
                // Funding list; a user Resume on it would be
                // deterministically rejected by Platform with "lock
                // already consumed". Log so it's visible.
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
            shield_amount = landed.shield_amount,
            asset_lock_value_credits,
            pool_fee_credits = submitted_pool_fee_credits,
            "Shielded fund-from-asset-lock succeeded"
        );

        Ok(Written {
            value: (),
            evidence: WriteEvidence::waited(WriteStep::ShieldFromAssetLock, landed.wait),
        })
    }

    pub(super) async fn shield_lock_floor(
        &self,
        funding: &AssetLockFunding,
        num_actions: usize,
        confirmed_recipient_minimum: Option<Credits>,
    ) -> WalletResult<(&'static PlatformVersion, Credits)> {
        // A Built or Broadcast row may still need a Core relay. Once finality
        // is proven, allow recovery from the actual proof even below today's
        // conservative floor for a newly broadcast lock.
        let (may_send, amount) = match funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                let amount = self
                    .asset_locks()
                    .amount_of_a_lock_a_resume_would_send(out_point)
                    .await;
                (amount.is_some(), amount)
            }
            AssetLockFunding::FromWalletBalance { amount_duffs, .. } => (true, Some(*amount_duffs)),
            AssetLockFunding::DrainAccountBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. } => (true, None),
        };
        // An empty address list needs no address-version check. The lock fee
        // still depends on the verified schedule, including on a pinned SDK.
        let platform_version = if may_send {
            verified_network_version(|| self.core().sdk.network_protocol_version_now())
                .await
                .map_err(|e| funding.refused_before_funding(e))?
        } else {
            self.core().sdk.version()
        };
        // A restart may supply only the outpoint. Neither that nor a repeated
        // UUID with a lower quote may weaken the original payout before relay.
        if let (AssetLockFunding::FromExistingAssetLock { out_point, .. }, Some(available)) =
            (funding, amount)
        {
            let persisted = self
                .asset_locks()
                .tracked_minimum_recipient_credits(out_point)
                .await;
            Self::check_drain_minimum(
                num_actions,
                available,
                confirmed_recipient_minimum.max(persisted),
                platform_version,
            )
            .map_err(|error| {
                funding.refused_before_funding(hold_resumable_lock(error, Some(*out_point)))
            })?;
        }
        let floor_fee = Self::checked_lock_floor_fee(num_actions, amount, platform_version)
            .map_err(|e| funding.refused_before_funding(e))?;
        let sdk_version = self.core().sdk.version();
        if may_send
            && sdk_version.protocol_version != platform_version.protocol_version
            && (sdk_version.dpp.methods.archive_fee.is_some()
                || platform_version.dpp.methods.archive_fee.is_some()
                || Self::lock_floor_fee(num_actions, None, sdk_version)
                    .map_err(|e| funding.refused_before_funding(e))?
                    != floor_fee)
        {
            return Err(funding.refused_before_funding(
                PlatformWalletError::ShieldedProtocolVersionMismatch {
                    sdk_version: sdk_version.protocol_version,
                    network_version: platform_version.protocol_version,
                },
            ));
        }

        Ok((platform_version, floor_fee))
    }

    /// The encoded amount shrinks as its byte charge grows. Solve within each
    /// bincode varint class so a boundary cannot make the price oscillate.
    pub(super) fn solve_lock(
        value: Credits,
        n: usize,
        proof: &AssetLockProof,
        surplus: Option<PlatformAddress>,
        pv: &PlatformVersion,
    ) -> WalletResult<LockQuote> {
        let flat = Self::shield_from_asset_lock_pool_fee(n, pv)?;
        if pv.dpp.methods.archive_fee.is_none() {
            return Ok(LockQuote {
                amount: shield_amount_after_fee(value, flat)?,
                fee: flat,
                output: surplus,
                tx_bytes: None,
            });
        }
        for (lo, hi) in [
            (1 << 32, u64::MAX),
            (1 << 16, u32::MAX as u64),
            (251, u16::MAX as u64),
            (1, 250),
        ] {
            if value.saturating_sub(flat) < lo {
                continue;
            }
            // Only the Orchard recipient is durable. Never serialize a second
            // destination that the caller could change on a retry.
            let quote = lock_quote(flat, proof, n, lo, None, pv)?;
            let Some(available) = value.checked_sub(quote.fee) else {
                continue;
            };
            let amount = available.min(hi);
            if amount < lo {
                continue;
            }
            let residual = available - amount;
            if residual
                > pv.drive_abci
                    .validation_and_processing
                    .event_constants
                    .shielded_implicit_fee_cap
            {
                return Err(PlatformWalletError::ShieldedBuildError(
                    "shield residual exceeds the implicit fee cap".into(),
                ));
            }
            return Ok(LockQuote {
                amount,
                fee: value - amount,
                output: None,
                tx_bytes: quote.tx_bytes,
            });
        }
        Err(PlatformWalletError::ShieldedBuildError(
            "asset lock cannot fund a positive shield after archive storage".into(),
        ))
    }

    #[cfg(feature = "shielded")]
    pub(super) async fn record_shield_from_asset_lock_activity(
        &self,
        coordinator: &crate::wallet::shielded::NetworkShieldedCoordinator,
        actions: &[dpp::shielded::SerializedAction],
        shield_amount: Credits,
    ) {
        use crate::wallet::shielded::activity::{ShieldedActivityKind, ShieldedActivityStatus};
        use crate::wallet::shielded::activity_recorder::{
            build_pending_entry, classify_paid_shield, with_status, LiveEntryParams,
        };

        let (account, pending) = {
            let guard = self.shielded().keys.read().await;
            let Some(keys_map) = guard.as_ref() else {
                return;
            };
            // A funding paid to another wallet's address is this wallet's send, not a receipt.
            let Some(record) =
                classify_paid_shield(keys_map, actions, ShieldedActivityKind::ShieldFromAssetLock)
            else {
                return;
            };

            let Some(pending) = build_pending_entry(
                record.keys,
                LiveEntryParams {
                    kind: record.kind,
                    direction: record.direction,
                    amount: shield_amount,
                    fee: None,
                    counterparty: record.counterparty,
                    memo: None,
                    actions,
                    spent_notes: &[],
                },
            ) else {
                return;
            };
            (record.account, pending)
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
) -> WalletResult<Credits> {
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
            tracked_lock_value_duffs(wallet, op).await?
        }
    };
    duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "asset lock value ({duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
        ))
    })
}

async fn tracked_lock_value_duffs(
    wallet: &PlatformWallet,
    out_point: &dashcore::OutPoint,
) -> WalletResult<u64> {
    wallet
        .asset_locks()
        .tracked_lock_amount(out_point)
        .await
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "tracked asset lock {} not found in manager",
                out_point
            ))
        })
}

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
    proving: AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
) -> WalletResult<ProvedShieldFromAssetLockBundle> {
    match proving.await {
        Ok(proved) => proved.map_err(|e| PlatformWalletError::Sdk(e.into())),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err(PlatformWalletError::ShieldedBuildError(
            "Orchard proof generation was cancelled".to_string(),
        )),
    }
}

/// Wait for the bundle proof that precedes this call's first submit. Proving is local and signs or
/// sends nothing. For a lock this call built (`fresh_lock`), nothing has ever been submitted for
/// it, so the failure is a refusal before dispatch: the funded-lock seam then names the lock as
/// held while it is resumable. A resumed lock may already have been submitted by an earlier call
/// whose outcome was never confirmed, so its failure keeps `MaybeSent`. A re-proof inside the
/// submit closure never uses this, as an earlier attempt of this call may have been dispatched.
async fn join_initial_proof(
    proving: AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
    fresh_lock: bool,
) -> WalletResult<ProvedShieldFromAssetLockBundle> {
    join_proof(proving).await.map_err(|error| {
        if fresh_lock {
            error.before_dispatch()
        } else {
            error
        }
    })
}

/// What this call did with a wallet drain's transition before Platform proved the drain's lock
/// consumed, with no wait of this call returning a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainSubmission {
    /// Nothing was priced, proved or sent: the proved read came first.
    NotMade,
    /// The transition was submitted, and a node refused it as spending a lock that is already
    /// consumed. The proved read came after.
    RefusedAsConsumed,
}

/// The evidence of a wallet drain that completed because Platform proved its lock consumed:
/// its one step, with the reason it carries no wait.
///
/// - Nothing submitted: an earlier attempt's transition consumed the lock, and this call took
///   that result over ([`AbsentWait::EarlierResultAdopted`]).
/// - Submitted and refused as consumed: this call sent the transition and its wait returned
///   no verified result ([`AbsentWait::EffectProvedByLaterRead`]). The read proves the effect,
///   the lock consumed. It does not say which submission consumed it, this call's or an
///   earlier attempt's.
fn drain_proved_consumed(submission: DrainSubmission) -> WriteEvidence {
    WriteEvidence::absent(
        WriteStep::ShieldFromAssetLock,
        match submission {
            DrainSubmission::NotMade => AbsentWait::EarlierResultAdopted,
            DrainSubmission::RefusedAsConsumed => AbsentWait::EffectProvedByLaterRead,
        },
    )
}

/// What a landed Type 18 submit returns to the orchestrator.
struct LandedShield {
    actions: Vec<dpp::shielded::SerializedAction>,
    shield_amount: Credits,
    fully_consumed: bool,
    /// What the wait of the submission that landed established.
    wait: WaitResult,
}

struct ShieldBundleState {
    bundle: ProvedShieldFromAssetLockBundle,
    platform_version: &'static PlatformVersion,
    quote: LockQuote,
}

impl ShieldBundleState {
    /// A different proof of the same outpoint preserves the Orchard binding but
    /// can change the wire fee. Only reuse a bundle if both still match.
    async fn reprice(
        &mut self,
        lock_value: Credits,
        actions: usize,
        proof: &AssetLockProof,
        surplus: Option<PlatformAddress>,
        prove: impl FnOnce(
            OutPoint,
            Credits,
            &'static PlatformVersion,
        )
            -> AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
        pv: &'static PlatformVersion,
    ) -> Result<(), dash_sdk::Error> {
        let quote = PlatformWallet::solve_lock(lock_value, actions, proof, surplus, pv)
            .map_err(|e| dash_sdk::Error::Generic(e.to_string()))?;
        if quote.amount != self.quote.amount || !self.bundle.is_bound_to(proof, pv)? {
            self.bundle = join_proof(prove(out_point_from_proof(proof), quote.amount, pv))
                .await
                .map_err(|e| dash_sdk::Error::Generic(e.to_string()))?;
        }
        self.quote = quote;
        self.platform_version = pv;
        Ok(())
    }
}

/// Why one Type 18 submission attempt did not land.
enum ShieldAttemptError {
    /// The SDK moved off the protocol version the bundle was priced under
    /// while the attempt was being signed. Nothing was broadcast.
    VersionMoved { priced: u32, current: u32 },
    /// Assembly or broadcast failed.
    Sdk(dash_sdk::Error),
}

impl From<dash_sdk::Error> for ShieldAttemptError {
    fn from(error: dash_sdk::Error) -> Self {
        Self::Sdk(error)
    }
}

impl From<ProtocolError> for ShieldAttemptError {
    fn from(error: ProtocolError) -> Self {
        Self::Sdk(error.into())
    }
}

impl From<ShieldAttemptError> for dash_sdk::Error {
    fn from(error: ShieldAttemptError) -> Self {
        match error {
            ShieldAttemptError::VersionMoved { priced, current } => {
                dash_sdk::Error::Generic(format!(
                    "protocol version moved from {priced} to {current} since the shield bundle \
                     was priced; resume the asset lock to re-prove it"
                ))
            }
            ShieldAttemptError::Sdk(error) => error,
        }
    }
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

#[cfg(test)]
tokio::task_local! {
    // The signed Orchard transition is randomized, so an exact-request mock cannot
    // know its bytes in advance. Scope the response to the submitting test.
    pub(super) static MOCK_SHIELD_BROADCAST: fn(&StateTransition) -> StateTransitionProofResult;
    // A node that refuses the submit as spending a lock that is already consumed, and the
    // state Platform proves for that lock from then on: a read made before the submit has no
    // answer, so the two reads of one outpoint can differ.
    pub(super) static MOCK_SHIELD_REFUSED_AS_CONSUMED: StoredAssetLockInfo;
}

#[allow(clippy::too_many_arguments)]
async fn build_and_broadcast_shielded<AS>(
    sdk: std::sync::Arc<dash_sdk::Sdk>,
    bundle: &ProvedShieldFromAssetLockBundle,
    proof: AssetLockProof,
    path: ::key_wallet::bip32::DerivationPath,
    asset_lock_signer: &AS,
    settings: Option<PutSettings>,
    quote: LockQuote,
    platform_version: &PlatformVersion,
) -> Result<LandedShield, ShieldAttemptError>
where
    AS: ::key_wallet::signer::Signer,
{
    #[cfg(test)]
    let submitted_out_point = out_point_from_proof(&proof);
    let st = bundle
        .build_transition_with_signer(
            proof,
            &path,
            asset_lock_signer,
            quote.output,
            platform_version,
        )
        .await?;

    quote.verify_length(&st)?;

    let actions = match &st {
        StateTransition::ShieldFromAssetLock(transition) => transition.actions().to_vec(),
        _ => Vec::new(),
    };

    let current_version = sdk.version().protocol_version;
    if current_version != platform_version.protocol_version {
        return Err(ShieldAttemptError::VersionMoved {
            priced: platform_version.protocol_version,
            current: current_version,
        });
    }

    let broadcast = st
        .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
            &sdk, settings,
        );
    #[cfg(test)]
    let broadcast = async {
        if let Ok(proved) = MOCK_SHIELD_REFUSED_AS_CONSUMED.try_with(Clone::clone) {
            let mut node = (*sdk).clone();
            node.mock()
                .expect_fetch(submitted_out_point, Some(proved))
                .await?;
            return Err(tests::already_consumed_error(submitted_out_point));
        }
        match MOCK_SHIELD_BROADCAST.try_with(|reply| reply(&st)) {
            Ok(result) => Ok(full_wait(result)),
            Err(_) => broadcast.await,
        }
    };
    let (result, wait) = split_typed_wait(broadcast.await?);
    Ok(LandedShield {
        actions,
        shield_amount: quote.amount,
        fully_consumed: proof_attests_full_consumption(&result),
        wait,
    })
}

/// Drain previews use a ChainLock at the largest encoded height. An
/// InstantSend proof embeds the transaction and would charge the recipient
/// more for storage, even when it fits. Use the preview policy on resume too.
pub(super) fn requires_chain_proof(
    dummy_outputs: usize,
    proof: &AssetLockProof,
    wallet_drain: bool,
    pv: &PlatformVersion,
) -> bool {
    (wallet_drain
        && pv.dpp.methods.archive_fee.is_some()
        && matches!(proof, AssetLockProof::Instant(_)))
        || instant_proof_cannot_carry_batch(dummy_outputs, proof, pv)
}

/// Whether `proof` is an InstantSend proof that leaves no room, under
/// `max_state_transition_size`, for the batch of `dummy_outputs` fillers: it embeds its whole
/// funding transaction, which takes room from the Orchard actions. The batch is never shrunk
/// to fit (that would change the fee, and the payout, with the proof); the lock's ChainLock
/// proof, which names only the outpoint, carries it instead.
fn instant_proof_cannot_carry_batch(
    dummy_outputs: usize,
    proof: &AssetLockProof,
    platform_version: &dpp::version::PlatformVersion,
) -> bool {
    matches!(proof, AssetLockProof::Instant(_))
        && usize::from(max_shield_from_asset_lock_actions(platform_version, proof))
            < shield_from_asset_lock_num_actions(dummy_outputs)
}

#[derive(Clone, Copy)]
pub(super) struct LockQuote {
    pub(super) amount: Credits,
    pub(super) fee: Credits,
    output: Option<PlatformAddress>,
    tx_bytes: Option<u64>,
}

impl LockQuote {
    fn verify_length(self, signed: &StateTransition) -> Result<(), ProtocolError> {
        if let Some(expected) = self.tx_bytes {
            let actual = signed.serialize_to_bytes()?.len() as u64;
            if actual != expected {
                return Err(ProtocolError::ShieldedBuildError(format!(
                    "signed shield has {actual} bytes, priced for {expected}"
                )));
            }
        }
        Ok(())
    }
}

fn lock_quote(
    flat: Credits,
    proof: &AssetLockProof,
    n: usize,
    amount: Credits,
    surplus: Option<PlatformAddress>,
    pv: &PlatformVersion,
) -> WalletResult<LockQuote> {
    let (fee, tx_bytes) = price_lock(flat, proof, n, amount, surplus, pv)?;
    Ok(LockQuote {
        amount,
        fee,
        output: surplus,
        tx_bytes,
    })
}

fn shield_amount_after_fee(
    asset_lock_value_credits: Credits,
    pool_fee_credits: Credits,
) -> WalletResult<Credits> {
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
    Ok(shield_amount)
}

pub(super) fn resume_recipient(
    out_point: OutPoint,
    status: &AssetLockStatus,
    recorded: Option<ShieldedRecipientRaw>,
    requested: OrchardAddress,
) -> WalletResult<OrchardAddress> {
    const _: () = assert!(SHIELDED_RECIPIENT_SIZE == ORCHARD_ADDRESS_SIZE);
    if status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
    }
    let mismatch = match recorded {
        None => return Ok(requested),
        Some(recorded) if recorded == requested.to_raw_bytes() => return Ok(requested),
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

pub(super) fn validate_shielded_recipients<T>(
    recipients: &[(T, Option<Credits>)],
) -> WalletResult<()> {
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
