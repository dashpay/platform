//! Orchestrated shielded funding from a Core asset lock.
use crate::WalletResult;

pub(crate) use crate::wallet::asset_lock::shielded_fee::shield_from_asset_lock_num_actions;
use crate::wallet::asset_lock::shielded_fee::{
    drain_lock_floor, ensure_shield_batch_fits, price_lock,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::OutPoint;
use dpp::address_funds::{OrchardAddress, PlatformAddress, ORCHARD_ADDRESS_SIZE};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::StateTransition;

use crate::changeset::{AssetLockRecipient, ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::{OrchardProver, ProvedShieldFromAssetLockBundle};
use dpp::shielded::max_shield_from_asset_lock_actions;
use dpp::state_transition::StateTransitionType;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::Signer;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::unfinished::LockReconciliation;
use crate::wallet::asset_lock::AssetLockOperationState;

use futures::future::BoxFuture;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;

use crate::outbox::crash_point::Stage;
use crate::outbox::resolve::OutcomeSource;
use crate::wallet::asset_lock::orchestration::{
    hold_resumable_lock, out_point_from_proof, verified_network_version, AssetLockFunding,
    FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::platform_wallet::{
    EarlierLockShields, FundedLockShield, LockShieldBundles, LockShieldRecord, PricedAt,
    SignedLockShield,
};
use crate::wallet::shielded::AccountViewingKeys;
use crate::wallet::PlatformWallet;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};
use crate::PlatformWalletError;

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
    /// There is no separate address fee strategy.
    ///
    /// # The pending operation
    ///
    /// Once the lock is proved, the shield is a pending operation: its signed bytes are stored
    /// before they are first sent, the same bytes are what is sent again after a restart, and its
    /// record is closed only once proved reads show what became of it and the wallet's state holds
    /// that durably. One that a node refuses for its proof is signed again in the same record, with
    /// a ChainLock proof or once Platform knows the Core height of the one it has.
    ///
    /// The payer's activity row of the shield reads Pending from the first send until the shielded
    /// scan confirms it, and Failed or Unknown when the record closes as that.
    ///
    /// A resume first settles the shields its lock paid for. One that executed is the success of
    /// the resume, which then signs and sends nothing. One that may still execute refuses it with
    /// [`PlatformWalletError::PendingOperationInProgress`], unless nothing but a new attempt moves
    /// it: the resume then signs that one again. One that closes with nothing to show whether it
    /// executed refuses it once, with [`PlatformWalletError::EarlierOperationUnattributed`].
    ///
    /// `cl_wait = None` waits for the ChainLock fallback until the manager closes, which ends it
    /// with `FinalityWaitCancelled`. A bounded wait can return `FinalityTimeout`. Either way the
    /// broadcast lock is pending, not a failed payment. A resume that waits only because nodes may
    /// refuse the InstantSend proof of an earlier shield is bounded whatever `cl_wait` is, and has
    /// signed and sent nothing when it returns `FinalityTimeout`.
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
    /// ([`WriteStep::ShieldFromAssetLock`]). When the transition was signed again, the evidence is
    /// of the attempt whose wait returned. The proof in that wait shows the state the transition
    /// affects (the lock, consumed), which alone does not prove that this transition executed; a
    /// verified receipt of its success, when the node sent one, does.
    ///
    /// Success without a wait of this call carries the reason and no wait:
    ///
    /// - [`AbsentWait::EarlierResultAdopted`]: this call sent nothing. A shield sent before is
    ///   proved executed, or Platform proved the lock of a wallet drain consumed.
    /// - [`AbsentWait::ProvedByLaterRead`]: this call sent the transition, its wait returned no
    ///   verified result, and a proved block holds it.
    /// - [`AbsentWait::EffectProvedByLaterRead`]: as above, and only its effect is proved: its
    ///   nullifiers are recorded, or the block holds an attempt that an earlier call may have sent.
    ///   So it is for a wallet drain whose lock is proved consumed by something else than what this
    ///   call sent.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_fund_from_asset_lock<AS, P>(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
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
        self.shielded_fund_from_asset_lock_from(
            self.sdk(),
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
        .await
    }

    /// [`Self::shielded_fund_from_asset_lock`], with the lookups of an operation's outcome coming
    /// from `source`: a seam, so that a test can script them.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::wallet) async fn shielded_fund_from_asset_lock_from<AS, P>(
        &self,
        source: &impl OutcomeSource,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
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
            source,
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
        source: &impl OutcomeSource,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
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
        validate_shielded_recipients(&recipients)
            .map_err(|error| funding.refused_before_funding(error))?;
        // The rows of a shield are kept in the store of the coordinator the wallet is bound on. In
        // another one nothing would settle them.
        self.ensure_not_bound_elsewhere(coordinator)
            .map_err(|error| funding.refused_before_funding(error))?;
        let (requested_recipient, _) = *recipients.first().expect("preflight enforces len() == 1");
        // What the lock of a resume paid for before comes before anything else that is asked of
        // the lock: a shield that executed marks the lock used, and there is nothing left to do.
        let mut record = None;
        if let AssetLockFunding::FromExistingAssetLock { out_point, .. } = &funding {
            let recorded = self
                .asset_locks()
                .tracked_resume_metadata(out_point)
                .await
                .and_then(|row| row.shielded_recipient);
            match self
                .settle_earlier_lock_shields(source, out_point, recorded.is_some())
                .await?
            {
                EarlierLockShields::Executed => {
                    // Only a call for the recipient that was paid is told that its shield is done.
                    // The record does not say whom that was. Where the row of the lock does not
                    // either, as of one restored from the chain, this call may be for somebody
                    // else. A drain is one payment under its own id, whatever its row says.
                    let is_this_payment = match recorded {
                        Some(paid) => paid == requested_recipient.to_raw_bytes(),
                        None => self
                            .asset_locks()
                            .tracked_operation_id(out_point)
                            .await
                            .is_some(),
                    };
                    if !is_this_payment {
                        return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
                    }
                    self.complete_executed_drain(out_point).await?;
                    tracing::info!(outpoint = %out_point,
                        "the shield of a resumed asset lock is proved executed; nothing is sent");
                    return Ok(Written {
                        value: (),
                        evidence: earlier_result_adopted(),
                    });
                }
                EarlierLockShields::LeaveIt(earlier) => record = Some(earlier),
            }
        }
        // A surplus output Platform may not credit at the network's version is refused before
        // funding too (one of a type that version lacks, such as a post-quantum one before 16, or
        // one dpp's rule refuses, from 16 a P2PKH or a P2SH address): Platform's own checks run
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
                        evidence: earlier_result_adopted(),
                    });
                }
            }
        }

        let (priced_at, floor_fee) = self
            .shield_lock_floor(&funding, num_actions, confirmed_recipient_minimum)
            .await?;
        let platform_version = priced_at.version;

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

        // The account whose outgoing viewing key the output is encrypted to keeps the row of the
        // shield. Every attempt of one record is of one account.
        let account = match &record {
            Some(LockShieldRecord::Open { shield, .. }) => match shield.shielded_account {
                Some(account) => Some((
                    account,
                    self.bound_account_keys(account)
                        .await
                        .map_err(|error| funding.refused_before_funding(error))?,
                )),
                None => None,
            },
            Some(LockShieldRecord::New(_)) | None => self.account_shielding_to(&recipient).await,
        };
        let sender_ovk = account
            .as_ref()
            .map(|(_, keys)| keys.outgoing_viewing_key.clone());

        #[cfg(test)]
        let fail_proof = Arc::clone(&self.shielded().fail_proof);
        let spawn_proof =
            move |out_point, shield_amount, platform_version: &'static PlatformVersion| {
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

        self.outbox().reached(Stage::LockProved);

        let out_point = out_point_from_proof(&proof);
        let evidence = self
            .asset_locks()
            .with_funded_lock(
                tracked_out_point,
                Box::pin(async {
                    // The bundle is priced again over the proof the shield is signed over: where
                    // that changes the amount, the one proved meanwhile is not used.
                    let confirmed_minimum = confirmed_recipient_minimum.max(
                        self.asset_locks()
                            .tracked_minimum_recipient_credits(&out_point)
                            .await,
                    );
                    let mut bundles = PricedBundles {
                        lock_value: lookup_asset_lock_value_credits(
                            self,
                            &proof,
                            tracked_out_point.as_ref(),
                        )
                        .await?,
                        dummy_outputs,
                        wallet_drain: self
                            .asset_locks()
                            .tracked_operation_id(&out_point)
                            .await
                            .is_some(),
                        confirmed_minimum,
                        surplus_output,
                        fresh_lock,
                        prove: spawn_proof,
                        begun: speculative,
                        ready: None,
                        path,
                        signer: asset_lock_signer,
                    };
                    // The outpoint of a new lock is known from here on.
                    let record = match record {
                        Some(record) => record,
                        None => LockShieldRecord::New(
                            self.admit_lock_shield(&out_point)
                                .map_err(PlatformWalletError::before_dispatch)?,
                        ),
                    };
                    let evidence = self
                        .submit_lock_shield(
                            source,
                            record,
                            FundedLockShield {
                                coordinator,
                                out_point,
                                proof,
                                priced_at,
                                bundles: &mut bundles,
                                account,
                                settings,
                                cl_wait,
                            },
                        )
                        .await?;
                    if let Some(ReadyBundle { quote, .. }) = &bundles.ready {
                        tracing::info!(
                            shield_amount = quote.amount,
                            asset_lock_value_credits = bundles.lock_value,
                            pool_fee_credits = quote.fee,
                            "Shielded fund-from-asset-lock succeeded"
                        );
                    }
                    Ok(evidence)
                }),
            )
            .await?;
        Ok(Written {
            value: (),
            evidence,
        })
    }

    /// The bound shielded account that keeps the row of a shield to `recipient`, and its keys: the
    /// one whose address `recipient` is, or else the lowest. `None` when none is bound.
    async fn account_shielding_to(
        &self,
        recipient: &OrchardAddress,
    ) -> Option<(u32, AccountViewingKeys)> {
        let guard = self.shielded().keys.read().await;
        let accounts = guard.as_ref()?;
        accounts
            .iter()
            .find(|(_, keys)| {
                keys.incoming_viewing_key
                    .diversifier_index(recipient.inner())
                    .is_some()
            })
            .or_else(|| accounts.iter().next())
            .map(|(&account, keys)| (account, keys.clone()))
    }

    /// The versions a shield of `num_actions` actions paid from `funding` is priced at, and the
    /// least fee its lock has to cover. Nothing else is signed afterwards
    /// (`PlatformWallet::sign_lock_shield`).
    ///
    /// Asks the network for its protocol version, for a lock that is final already too: an SDK
    /// starts at an older one and learns the network's from proved answers. Fails while no node
    /// answers, and for an SDK pinned to a version with another price.
    pub(in crate::wallet) async fn shield_lock_floor(
        &self,
        funding: &AssetLockFunding,
        num_actions: usize,
        confirmed_recipient_minimum: Option<Credits>,
    ) -> WalletResult<(PricedAt, Credits)> {
        // A Built or Broadcast row may still need a Core relay. Once finality
        // is proven, allow recovery from the actual proof even below today's
        // conservative floor for a newly broadcast lock.
        let amount = match funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                self.asset_locks()
                    .amount_of_a_lock_a_resume_would_send(out_point)
                    .await
            }
            AssetLockFunding::FromWalletBalance { amount_duffs, .. } => Some(*amount_duffs),
            AssetLockFunding::DrainAccountBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. } => None,
        };
        // An empty address list needs no address-version check. The lock fee
        // still depends on the verified schedule, including on a pinned SDK.
        let platform_version =
            match verified_network_version(|| self.core().sdk.network_protocol_version_now()).await
            {
                Ok(version) => version,
                Err(error) => return Err(self.version_refusal(funding, error).await),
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
        if sdk_version.protocol_version != platform_version.protocol_version
            && (sdk_version.dpp.methods.archive_fee.is_some()
                || platform_version.dpp.methods.archive_fee.is_some()
                || Self::lock_floor_fee(num_actions, None, sdk_version)
                    .map_err(|e| funding.refused_before_funding(e))?
                    != floor_fee)
        {
            let mismatch = PlatformWalletError::ShieldedProtocolVersionMismatch {
                sdk_version: sdk_version.protocol_version,
                network_version: platform_version.protocol_version,
            };
            return Err(self.version_refusal(funding, mismatch).await);
        }

        let priced_at = PricedAt {
            version: sdk_version,
            network: platform_version.protocol_version,
        };
        Ok((priced_at, floor_fee))
    }

    /// `error` said that a shield from `funding` cannot be priced now. The lock of a resume is
    /// named while it can be resumed: this call sent nothing for it.
    async fn version_refusal(
        &self,
        funding: &AssetLockFunding,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        let error = error.before_dispatch();
        match funding.resumed_lock() {
            Some(out_point) => {
                self.asset_locks()
                    .funded_lock_error(error, Some(out_point))
                    .await
            }
            None => error,
        }
    }

    /// The most a shield from a lock of `value` credits can pay at `version`: one with no fillers,
    /// over a ChainLock proof.
    ///
    /// Takes nothing that a caller asks for. A shield is held to the minimum the user confirmed or,
    /// where that is out of reach, to this. Worked out from the fillers or the address of a resume,
    /// it would let the resume lower what its shield is held to.
    fn most_a_lock_can_pay(value: Credits, version: &PlatformVersion) -> Credits {
        Self::solve_lock(
            value,
            shield_from_asset_lock_num_actions(0),
            &Self::fallback_proof(),
            None,
            version,
        )
        .map_or(0, |quote| quote.amount)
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

/// The evidence of a shield this call sent nothing of and waited for nothing.
fn earlier_result_adopted() -> WriteEvidence {
    WriteEvidence::absent(
        WriteStep::ShieldFromAssetLock,
        AbsentWait::EarlierResultAdopted,
    )
}

/// A bundle proof that was begun for a lock before the lock was proved.
type BegunProof = (
    OutPoint,
    Credits,
    AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
);

/// A proved bundle, with the price it was made at.
struct ReadyBundle {
    bundle: ProvedShieldFromAssetLockBundle,
    quote: LockQuote,
}

/// The Orchard bundles of one shield, paid by one lock to one recipient.
struct PricedBundles<'a, F, AS> {
    lock_value: Credits,
    dummy_outputs: usize,
    wallet_drain: bool,
    /// The credits a wallet drain was confirmed to pay at least.
    confirmed_minimum: Option<Credits>,
    surplus_output: Option<PlatformAddress>,
    /// Whether this call built the lock.
    fresh_lock: bool,
    prove: F,
    begun: Option<BegunProof>,
    /// The one made last.
    ready: Option<ReadyBundle>,
    /// The path of the lock's key.
    path: DerivationPath,
    signer: &'a AS,
}

impl<F, AS> PricedBundles<'_, F, AS>
where
    F: Fn(
        OutPoint,
        Credits,
        &'static PlatformVersion,
    ) -> AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
{
    fn quote(&self, proof: &AssetLockProof, version: &PlatformVersion) -> WalletResult<LockQuote> {
        PlatformWallet::solve_lock(
            self.lock_value,
            shield_from_asset_lock_num_actions(self.dummy_outputs),
            proof,
            self.surplus_output,
            version,
        )
    }

    /// The bundle to sign over `proof` at `version`. A different proof of the same outpoint keeps
    /// the binding of a bundle but can change the fee, so one is kept only if both still match.
    async fn ready_for(
        &mut self,
        proof: &AssetLockProof,
        version: &'static PlatformVersion,
    ) -> WalletResult<&ReadyBundle> {
        let quote = self.quote(proof, version)?;
        let out_point = out_point_from_proof(proof);
        let is_first = self.ready.is_none();
        let made = match (self.ready.take(), self.begun.take()) {
            (Some(ready), _) if ready.quote.amount == quote.amount => Some(ready.bundle),
            (None, Some((begun_for, amount, proving)))
                if begun_for == out_point && amount == quote.amount =>
            {
                Some(join_initial_proof(proving, self.fresh_lock).await?)
            }
            _ => None,
        };
        let bundle = match made {
            Some(bundle) if bundle.is_bound_to(proof, version).map_err(sdk_error)? => bundle,
            _ => {
                let proving = (self.prove)(out_point, quote.amount, version);
                if is_first {
                    join_initial_proof(proving, self.fresh_lock).await?
                } else {
                    join_proof(proving).await?
                }
            }
        };
        Ok(self.ready.insert(ReadyBundle { bundle, quote }))
    }
}

impl<F, AS> LockShieldBundles for PricedBundles<'_, F, AS>
where
    F: Fn(
            OutPoint,
            Credits,
            &'static PlatformVersion,
        ) -> AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>
        + Send,
    AS: Signer + Sync,
{
    fn needs_a_chain_lock_proof(&self, proof: &AssetLockProof, version: &PlatformVersion) -> bool {
        requires_chain_proof(self.dummy_outputs, proof, self.wallet_drain, version)
            || (matches!(proof, AssetLockProof::Instant(_))
                && version.dpp.methods.archive_fee.is_some()
                && self.quote(proof, version).is_err())
    }

    fn check_confirmed_minimum(
        &self,
        proof: &AssetLockProof,
        version: &PlatformVersion,
    ) -> WalletResult<()> {
        let Some(confirmed) = self.confirmed_minimum else {
            return Ok(());
        };
        // Prices can have risen since the user confirmed, and a lock that is final pays no more
        // later. So no more is asked of it than it can still pay.
        let least = confirmed.min(PlatformWallet::most_a_lock_can_pay(
            self.lock_value,
            version,
        ));
        let amount = self.quote(proof, version)?.amount;
        if amount < least {
            return Err(PlatformWalletError::ShieldedBuildError(format!(
                "the shield would pay {amount} credits, less than the {least} its asset lock is \
                 held to; this attempt was not sent. A resume with no fillers pays that much"
            )));
        }
        Ok(())
    }

    fn make_ready<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<()>> {
        Box::pin(async move { self.ready_for(proof, version).await.map(|_| ()) })
    }

    fn sign<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<SignedLockShield>> {
        Box::pin(async move {
            let (path, signer) = (self.path.clone(), self.signer);
            let ReadyBundle { bundle, quote } = self.ready_for(proof, version).await?;
            let transition = bundle
                .build_transition_with_signer(proof.clone(), &path, signer, quote.output, version)
                .await
                .map_err(sdk_error)?;
            quote.verify_length(&transition).map_err(sdk_error)?;
            Ok(SignedLockShield {
                transition,
                amount: quote.amount,
            })
        })
    }
}

fn sdk_error(error: ProtocolError) -> PlatformWalletError {
    PlatformWalletError::Sdk(error.into())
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
