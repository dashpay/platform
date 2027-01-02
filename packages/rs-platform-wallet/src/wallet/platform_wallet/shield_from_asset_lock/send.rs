//! Sending a shield paid by an asset lock: the pending operation the attempts of a call go into,
//! the attempts, and what the call tells of their outcome. What the shield is made of (its price,
//! its proof, whom it pays) belongs to [`crate::wallet::shielded::fund_from_asset_lock`].

use std::sync::Arc;
use std::time::Duration;

use dashcore::OutPoint;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use futures::future::BoxFuture;
use tokio::sync::OwnedMutexGuard;

use dash_sdk::platform::transition::put_settings::PutSettings;

use super::{nullifiers_of, PlatformWallet};
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::outbox::admission::Admission;
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{AssetLockShield, OperationKind};
use crate::outbox::policy::MAX_ATTEMPTS;
use crate::outbox::record::{
    DispatchState, Gate, IntentKey, LandedBy, OperationId, OperationState, PendingOperation,
};
use crate::outbox::resolve::{OutcomeSource, WaitProof};
use crate::outbox::Reservation;
use crate::wallet::asset_lock::unfinished::OutpointRead;
use crate::wallet::identity::network::{legacy_form, SpendAnswer};
use crate::wallet::pending_operations::store_error;
use crate::wallet::platform_wallet::lock_paid_attempts::{
    bounded_chain_lock_wait, in_progress, is_left_to_the_user, outcome_not_known, paid_failure,
    Judged, LockPaidOutcome, CORE_HEIGHT_CHECKS,
};
use crate::wallet::shielded::operations::{
    shielded_actions, stage_paid_shield_row, StagedShieldRow,
};
use crate::wallet::shielded::{AccountViewingKeys, NetworkShieldedCoordinator, SubwalletId};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};
use crate::WalletResult;

/// What messages call the operation.
const NOUN: &str = "shield";

/// The intent key of a shield paid by the lock at `out_point`. One per lock and not per wallet: a
/// lock that lost on Core keeps its record until the user gives up on it, which must not stop a
/// shield from another lock.
fn shield_intent_key(out_point: &OutPoint) -> IntentKey {
    IntentKey::new(format!("shield-from-asset-lock:{out_point}"))
}

/// What makes the transitions of one shield paid by an asset lock: prices it, proves its Orchard
/// bundle and signs.
///
/// The futures are boxed because hosts spawn the whole call, which has to be `Send`: the compiler
/// cannot prove that of an opaque future of a generic maker.
pub(in crate::wallet) trait LockShieldBundles {
    /// Whether the shield cannot be made over `proof`, an InstantSend one, at `version`, and needs
    /// the ChainLock proof of its lock.
    fn needs_a_chain_lock_proof(&self, proof: &AssetLockProof, version: &PlatformVersion) -> bool;

    /// Refuse a shield over `proof` at `version` that pays its recipient less than the user
    /// confirmed.
    fn check_confirmed_minimum(
        &self,
        proof: &AssetLockProof,
        version: &PlatformVersion,
    ) -> WalletResult<()>;

    /// Have a bundle ready that can be signed over `proof` at `version`. The one made before is
    /// kept while it pays the same amount and is bound to the same lock; otherwise another one is
    /// proved, which takes seconds. Nothing is signed.
    fn make_ready<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<()>>;

    /// The bundle of [`Self::make_ready`], signed over `proof` at `version`. Signing one again
    /// gives a transition of another hash.
    fn sign<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<SignedLockShield>>;
}

/// A signed shield paid by an asset lock.
pub(in crate::wallet) struct SignedLockShield {
    pub(in crate::wallet) transition: StateTransition,
    /// The credits it pays into the pool.
    pub(in crate::wallet) amount: Credits,
}

/// The protocol versions the price of a shield was worked out for, before its call funded, proved
/// or waited for anything ([`PlatformWallet::shield_lock_floor`]).
#[derive(Clone, Copy, Debug)]
pub(in crate::wallet) struct PricedAt {
    /// The SDK's. Every attempt of the call is made, sent and waited for at it.
    pub(in crate::wallet) version: &'static PlatformVersion,
    /// The network's, as a node proved it to this call. It is another one only where the host
    /// pinned the SDK to a version with the same price.
    pub(in crate::wallet) network: u32,
}

/// The pending operation that the attempts of a call belong to.
pub(in crate::wallet) enum LockShieldRecord {
    /// One of its own, not recorded yet.
    New(Admission),
    /// The open one of the shield it resumes.
    Open {
        operation: OperationId,
        /// What the attempts before were signed for, and this call's are.
        shield: AssetLockShield,
        /// See [`Outbox::try_attempts_turn`](crate::outbox::Outbox::try_attempts_turn).
        turn: OwnedMutexGuard<()>,
    },
}

/// What settling the shields a lock paid for before leaves a resume of it to do.
pub(in crate::wallet) enum EarlierLockShields {
    /// Nothing: one of them executed.
    Executed,
    /// To shield, in this record.
    LeaveIt(LockShieldRecord),
}

/// A shield whose asset lock is paid for and proved.
pub(in crate::wallet) struct FundedLockShield<'a, B> {
    pub(in crate::wallet) coordinator: &'a Arc<NetworkShieldedCoordinator>,
    pub(in crate::wallet) out_point: OutPoint,
    pub(in crate::wallet) proof: AssetLockProof,
    pub(in crate::wallet) priced_at: PricedAt,
    pub(in crate::wallet) bundles: &'a mut B,
    /// The shielded account whose keys the bundles are made with, and those keys. Its activity
    /// list has the row of the shield. `None` when no shielded account is bound.
    pub(in crate::wallet) account: Option<(u32, AccountViewingKeys)>,
    pub(in crate::wallet) settings: Option<PutSettings>,
    /// How long a ChainLock of the lock's transaction is waited for; `None` is without a bound,
    /// but for the wait of [`bounded_chain_lock_wait`].
    pub(in crate::wallet) cl_wait: Option<Duration>,
}

/// What the lock of a shield lets a call sign.
enum SettledLock {
    /// A shield over this proof.
    Payable(AssetLockProof),
    /// Nothing: Platform proved the lock used up.
    UsedUp,
}

/// An attempt that is signed and not sent.
struct SignedAttempt {
    raw: RawStateTransition,
    shield: SignedLockShield,
}

impl PlatformWallet {
    /// The admission of a shield paid by the lock at `out_point`, without waiting for anything.
    pub(in crate::wallet) fn admit_lock_shield(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<Admission> {
        self.outbox()
            .try_admit(self.wallet_id(), shield_intent_key(out_point))
            .map_err(store_error)?
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter(format!(
                    "another shield from asset lock {out_point} is being prepared and is not sent \
                     yet; nothing was sent for this one"
                ))
            })
    }

    /// Settle the shields this wallet sent before that the lock at `out_point` pays for, and tell
    /// whether one executed, or else which record the next attempt goes into.
    ///
    /// Before anything else is asked of that lock: its row is marked used once the outcome is
    /// applied, and a resume that read the row first would refuse a shield that went through.
    ///
    /// The record does not say whom the shield pays. So an open one is signed again only where
    /// `recipient_is_recorded`: the row of the lock names the recipient, and the caller refuses
    /// another one.
    pub(in crate::wallet) async fn settle_earlier_lock_shields(
        &self,
        source: &impl OutcomeSource,
        out_point: &OutPoint,
        recipient_is_recorded: bool,
    ) -> WalletResult<EarlierLockShields> {
        let settled = async {
            let admission = self.admit_lock_shield(out_point)?;
            match self.settle_operations_of_lock(source, out_point).await {
                Ok(Some(landed)) => match landed.kind {
                    OperationKind::ShieldFromAssetLock(_) => Ok(EarlierLockShields::Executed),
                    _ => Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point)),
                },
                Ok(None) => {
                    self.settle_operations_before(
                        source,
                        &admission,
                        &[Gate::AssetLockOutPoint(*out_point)],
                    )
                    .await?;
                    Ok(EarlierLockShields::LeaveIt(LockShieldRecord::New(
                        admission,
                    )))
                }
                Err(refusal @ PlatformWalletError::PendingOperationInProgress { .. })
                    if recipient_is_recorded =>
                {
                    self.lock_shield_to_sign_again(out_point)?
                        .map(EarlierLockShields::LeaveIt)
                        .ok_or(refusal)
                }
                Err(error) => Err(error),
            }
        }
        .await;
        match settled {
            Ok(settled) => Ok(settled),
            // The lock was paid for before this call, so while it can be resumed it is named.
            Err(error) => Err(self.asset_locks().resume_error(error, out_point).await),
        }
    }

    /// The open shield paid by the lock at `out_point`, when a resume signs it once more. `None`
    /// leaves it as it is: it may be about to execute, another call is signing it now, or it takes
    /// no other attempt.
    fn lock_shield_to_sign_again(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<Option<LockShieldRecord>> {
        let open = self
            .outbox()
            .open_operations(self.wallet_id())
            .map_err(store_error)?;
        Ok(open
            .into_iter()
            .filter(|record| is_left_to_the_user(record) && takes_another_attempt(record))
            .find_map(|record| match record.kind {
                OperationKind::ShieldFromAssetLock(shield) if shield.out_point == *out_point => {
                    Some((record.id, shield))
                }
                _ => None,
            })
            .and_then(|(operation, shield)| {
                let turn = self.outbox().try_attempts_turn(operation)?;
                Some(LockShieldRecord::Open {
                    operation,
                    shield,
                    turn,
                })
            }))
    }

    /// Complete the wallet drain whose lock, at `out_point`, paid for a shield that is proved
    /// executed. Nothing to do for any other lock.
    ///
    /// Applying the outcome does this too, and leaves the operation pending when the host did not
    /// store it. A drain must not be told to be complete before it is complete on disk.
    pub(in crate::wallet) async fn complete_executed_drain(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<()> {
        let Some(drain) = self.asset_locks().tracked_operation_id(out_point).await else {
            return Ok(());
        };
        self.asset_locks()
            .complete_wallet_drain(*out_point, drain)
            .await
            .map_err(|error| error.after_dispatch().without_held_lock())
    }

    /// Sign the shield `funded`, send it as an attempt of the pending operation `record` says, and
    /// tell its outcome. One refused for its proof is signed again, in the same record, with what
    /// the refusal asks for.
    ///
    /// # Locks
    ///
    /// The caller holds the wallet's shielded funding lock. The lifecycle gate is taken for the
    /// insert of the record and for each write of an activity row, and given back before anything
    /// is signed, sent, waited for or resolved: those take it themselves.
    pub(in crate::wallet) async fn submit_lock_shield<B: LockShieldBundles>(
        &self,
        source: &impl OutcomeSource,
        record: LockShieldRecord,
        funded: FundedLockShield<'_, B>,
    ) -> WalletResult<WriteEvidence> {
        let FundedLockShield {
            coordinator,
            out_point,
            mut proof,
            priced_at,
            bundles,
            account,
            settings,
            cl_wait,
        } = funded;
        let mut waits_left = CORE_HEIGHT_CHECKS - 1;
        let sent_every_attempt = matches!(record, LockShieldRecord::New(_));
        // The nullifiers of the bundle this call staged a row of last. Another attempt of the same
        // bundle has the same row.
        let mut row_of = None;
        // `answer` is what the network said of the last attempt this call sent, which `sent` is the
        // hash of, if it sent one.
        let (operation, _turn, mut answer, mut sent) = match record {
            LockShieldRecord::Open {
                operation, turn, ..
            } => (operation, Some(turn), None, None),
            LockShieldRecord::New(admission) => {
                // Nothing is signed yet, so whatever ends the call here leaves the lock to be
                // resumed.
                let settled = self
                    .settle_shield_proof(
                        &out_point,
                        proof,
                        priced_at.version,
                        bundles,
                        cl_wait,
                        false,
                        &mut waits_left,
                    )
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let SettledLock::Payable(settled) = settled else {
                    return self.ended_by_a_used_lock(&out_point).await;
                };
                // Proved before the operation is recorded: a stop meanwhile leaves the lock alone.
                // The error of a proof keeps its own class: an earlier build may have sent the
                // lock's shield without a record of it.
                bundles.make_ready(&settled, priced_at.version).await?;
                let shield = AssetLockShield {
                    out_point,
                    shielded_account: account.as_ref().map(|(account, _)| *account),
                };
                let mut reservation = self.reserve_lock_shield(admission, shield).await?;
                self.outbox().reached(Stage::Reserved);
                let turn = self.outbox().try_attempts_turn(reservation.id());
                // Nothing reached the network yet: a failure to sign, the user declining included,
                // is a refusal before dispatch, and the reservation withdraws the record as it
                // drops.
                let signed = self
                    .sign_lock_shield(bundles, &settled, priced_at)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let row = self
                    .stage_lock_shield_row(coordinator, account.as_ref(), &signed.shield)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                row_of = Some(nullifiers_of(shielded_actions(&signed.shield.transition)));
                if let Some(row) = row.clone() {
                    let persister = self.persister().clone();
                    reservation.on_dispatch_claimed(move || row.hand_to_host(&persister));
                }
                let answered = self
                    .send_recorded_and_wait(
                        reservation,
                        &signed.raw,
                        settings,
                        NOUN,
                        PlatformWalletError::Sdk,
                        priced_at.version,
                    )
                    .await;
                if let (Err(error), Some(row)) = (&answered, &row) {
                    // A row the host was given is failed already, before the record was withdrawn.
                    // The send may have stopped before that.
                    if error.payment_delivery() == PaymentDelivery::NotSent {
                        self.fail_lock_shield_row(coordinator, row).await;
                    }
                }
                let (operation, answer) = answered?;
                proof = settled;
                (operation, turn, Some(answer), Some(signed.raw.id()))
            }
        };

        loop {
            if let Some(answered) = &answer {
                let needs = self.needs_to_pass(answered, &proof);
                if let (Some(_), Some(sent)) = (&needs, &sent) {
                    // Before anything is waited for: the app may stop, and this call may end with no
                    // other attempt, and the next resume goes by it.
                    self.outbox()
                        .note_delivery(operation, sent, DispatchState::Refused);
                }
                if let SpendAnswer::RefusedOnArrival(refusal) | SpendAnswer::Waited(Err(refusal)) =
                    answered
                {
                    // A resume takes the stored proof as it is, so one Platform refused must not
                    // stay.
                    self.asset_locks()
                        .invalidate_rejected_chain_proof(&out_point, &proof, refusal)
                        .await;
                }
                // The same proved reads a restart resolves the record from.
                let wait_proof = match answered {
                    SpendAnswer::Waited(Ok(waited)) => Some(WaitProof {
                        result: &waited.result,
                        metadata: &waited.wait.metadata,
                        receipt: waited.wait.receipt,
                    }),
                    SpendAnswer::Waited(Err(_)) | SpendAnswer::RefusedOnArrival(_) => None,
                };
                match self
                    .judge_attempts(source, operation, wait_proof, NOUN)
                    .await
                {
                    Judged::Known(outcome) => {
                        return self
                            .ended_lock_shield(outcome, &out_point, answer, sent_every_attempt)
                            .await
                    }
                    Judged::NotKnown {
                        takes_another_attempt: true,
                    } if self
                        .may_pass_signed_again(needs.as_ref(), &mut waits_left, NOUN)
                        .await => {}
                    Judged::NotKnown { .. } => break,
                }
            }

            let settled = self
                .settle_shield_proof(
                    &out_point,
                    proof.clone(),
                    priced_at.version,
                    bundles,
                    cl_wait,
                    answer.is_some(),
                    &mut waits_left,
                )
                .await;
            let settled = match settled {
                Ok(SettledLock::Payable(settled)) => {
                    match bundles.make_ready(&settled, priced_at.version).await {
                        Ok(()) => Ok(Some(settled)),
                        Err(error) => Err(error),
                    }
                }
                Ok(SettledLock::UsedUp) => Ok(None),
                Err(error) => Err(error.before_dispatch()),
            };
            // An earlier attempt may have executed while that waited, or have been charged to the
            // lock: another one could be charged too.
            match self.judge_attempts(source, operation, None, NOUN).await {
                Judged::Known(outcome) => {
                    return self
                        .ended_lock_shield(outcome, &out_point, answer, sent_every_attempt)
                        .await
                }
                Judged::NotKnown {
                    takes_another_attempt: true,
                } => {}
                Judged::NotKnown { .. } => break,
            }
            let settled = match settled {
                Ok(Some(settled)) => settled,
                // Nothing tells yet what used the lock up.
                Ok(None) => break,
                Err(error) if answer.is_none() => return Err(error),
                Err(error) => {
                    tracing::warn!(%operation, %error,
                        "a refused shield cannot be signed again now");
                    break;
                }
            };
            if !self.lock_shield_takes_another_attempt(operation) {
                break;
            }
            // As kind 3: before the first attempt of this call nothing of it was sent, and after
            // one its error must not read as if nothing was.
            let class = |error: PlatformWalletError| match answer {
                Some(_) => error.after_dispatch(),
                None => error.before_dispatch(),
            };
            let signed = self
                .sign_lock_shield(bundles, &settled, priced_at)
                .await
                .map_err(class)?;
            let nullifiers = nullifiers_of(shielded_actions(&signed.shield.transition));
            let row = if row_of.as_ref() == Some(&nullifiers) {
                None
            } else {
                let row = self
                    .stage_lock_shield_row(coordinator, account.as_ref(), &signed.shield)
                    .await
                    .map_err(class)?;
                row_of = Some(nullifiers);
                row
            };
            let mut is_recorded = false;
            let once_recorded = {
                let (row, persister) = (row.clone(), self.persister().clone());
                let is_recorded = &mut is_recorded;
                move || {
                    *is_recorded = true;
                    if let Some(row) = row {
                        row.hand_to_host(&persister);
                    }
                }
            };
            match self
                .send_further_and_wait(
                    operation,
                    &signed.raw,
                    settings,
                    NOUN,
                    once_recorded,
                    priced_at.version,
                )
                .await
            {
                Ok(answered) => {
                    answer = Some(answered);
                    sent = Some(signed.raw.id());
                    proof = settled;
                }
                Err(error) => {
                    tracing::warn!(%operation, %error,
                        "another attempt of a shield was not sent");
                    if let Some(row) = &row {
                        // Once it is recorded, the outcome of the record settles its row.
                        if !is_recorded {
                            self.fail_lock_shield_row(coordinator, row).await;
                        }
                    }
                    // The record refuses an attempt once it is closed.
                    if let Judged::Known(outcome) =
                        self.judge_attempts(source, operation, None, NOUN).await
                    {
                        return self
                            .ended_lock_shield(outcome, &out_point, answer, sent_every_attempt)
                            .await;
                    }
                    if answer.is_none() {
                        return Err(self.attempt_not_sent(operation, error));
                    }
                    break;
                }
            }
        }
        Err(match answer {
            Some(answer) => outcome_not_known(answer, NOUN),
            None => in_progress(operation),
        })
    }

    /// What the call tells of a shield paid by the lock at `out_point` that ended with `outcome`.
    /// `answer` is what the network said of the last attempt this call sent, if it sent one, and
    /// `sent_every_attempt` whether no earlier call sent one.
    async fn ended_lock_shield(
        &self,
        outcome: LockPaidOutcome,
        out_point: &OutPoint,
        answer: Option<SpendAnswer>,
        sent_every_attempt: bool,
    ) -> WalletResult<WriteEvidence> {
        let step = WriteStep::ShieldFromAssetLock;
        match outcome {
            LockPaidOutcome::Executed { by, .. } => {
                self.complete_executed_drain(out_point).await?;
                // A proved block holds one of the attempts, and the record does not say which. Only
                // when this call sent them all is it one of its own.
                let by = if sent_every_attempt {
                    by
                } else {
                    LandedBy::Handler
                };
                Ok(match answer {
                    Some(answer) => answer.into_evidence(step, by),
                    None => WriteEvidence::absent(step, AbsentWait::EarlierResultAdopted),
                })
            }
            LockPaidOutcome::FailedPaid { height, code } => Err(paid_failure(
                out_point,
                height,
                code,
                answer.and_then(SpendAnswer::into_error),
                NOUN,
                "nothing was shielded",
            )),
            LockPaidOutcome::LockUsed if answer.is_none() => {
                self.ended_by_a_used_lock(out_point).await
            }
            LockPaidOutcome::LockUsed => {
                let Some(drain) = self.asset_locks().tracked_operation_id(out_point).await else {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
                };
                self.asset_locks()
                    .settle_reported_drain_consumption(out_point, drain)
                    .await
                    .map_err(|error| error.after_dispatch().without_held_lock())?;
                tracing::info!(outpoint = %out_point,
                    "wallet drain completed: its asset lock is proved consumed by something else \
                     than the shield that was sent");
                Ok(WriteEvidence::absent(
                    step,
                    AbsentWait::EffectProvedByLaterRead,
                ))
            }
        }
    }

    /// What a call that sent nothing tells of a shield whose lock, at `out_point`, is proved used
    /// up. A wallet drain is complete with it, whatever used the lock. Any other lock is stored as
    /// used and reported so.
    async fn ended_by_a_used_lock(&self, out_point: &OutPoint) -> WalletResult<WriteEvidence> {
        let Some(drain) = self.asset_locks().tracked_operation_id(out_point).await else {
            self.asset_locks()
                .reconcile_with_outpoint(out_point)
                .await?;
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        };
        self.asset_locks()
            .settle_reported_drain_consumption(out_point, drain)
            .await?;
        Ok(WriteEvidence::absent(
            WriteStep::ShieldFromAssetLock,
            AbsentWait::EarlierResultAdopted,
        ))
    }

    /// Settle the proof that the shield paid by the lock at `out_point` is signed over at `version`,
    /// so that a node takes the shield as it is: what a node refuses still holds the lock, and may
    /// be taken by another one.
    ///
    /// May wait for a ChainLock of the lock's transaction, for as long as `cl_wait`, and for
    /// Platform to know its height, for as many waits as `waits_left`. Before the call `has_sent`
    /// an attempt, a shield that could be made without the ChainLock waits no longer than
    /// [`bounded_chain_lock_wait`].
    ///
    /// A lock that holds only a rest pays for no shield: Platform charged it for a failed one, and
    /// the amount of a shield is worked out from the whole value of its lock. The rest can fund
    /// Platform addresses. Where the lock cannot be read, the record of the failed shield tells the
    /// same, for as long as the store keeps it: another shield would execute on no node, and its
    /// own record would hold the rest.
    #[allow(clippy::too_many_arguments)]
    async fn settle_shield_proof<B: LockShieldBundles>(
        &self,
        out_point: &OutPoint,
        mut proof: AssetLockProof,
        version: &PlatformVersion,
        bundles: &B,
        cl_wait: Option<Duration>,
        has_sent: bool,
        waits_left: &mut u32,
    ) -> WalletResult<SettledLock> {
        let before = self.signed_over_lock(out_point)?;
        let mut lock = self.asset_locks().read_outpoint(out_point).await;
        let is_instant = matches!(proof, AssetLockProof::Instant(_));
        let needs_it = is_instant && bundles.needs_a_chain_lock_proof(&proof, version);
        // A node refuses an InstantSend proof for good once it is a few minutes old, and the lock's
        // row still holds it.
        if needs_it || (is_instant && before.may_need_a_chain_lock_proof) {
            let cl_wait = if needs_it || has_sent {
                cl_wait
            } else {
                Some(bounded_chain_lock_wait(cl_wait, &lock))
            };
            tracing::info!(outpoint = %out_point, "a {NOUN} waits for the ChainLock proof of its lock");
            proof = self
                .asset_locks()
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;
            // That can take long enough to outdate the first read.
            lock = self.read_lock_again(out_point, lock).await;
        }
        let lock = self
            .wait_for_platform_to_know(&proof, out_point, lock, waits_left, NOUN)
            .await?;
        match lock {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                ..
            } => Ok(SettledLock::UsedUp),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::PartiallyConsumed(rest),
                ..
            } => Err(PlatformWalletError::ShieldedBuildError(format!(
                "Platform charged asset lock {out_point} for a failed shield, and {} credits of it \
                 are left; they can fund a Platform address, not another shield",
                rest.remaining_credit_value()
            ))),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::NotPresent,
                ..
            }
            | OutpointRead::Failed
            | OutpointRead::NotServed => {
                if self.paid_for_a_failed_shield(out_point)? {
                    return Err(PlatformWalletError::ShieldedBuildError(format!(
                        "Platform charged asset lock {out_point} for a failed shield; what is left \
                         of it can fund a Platform address, not another shield"
                    )));
                }
                Ok(SettledLock::Payable(proof))
            }
        }
    }

    /// Whether a shield of this wallet is recorded to have failed and been paid for by the lock at
    /// `out_point`.
    fn paid_for_a_failed_shield(&self, out_point: &OutPoint) -> WalletResult<bool> {
        Ok(self
            .operations_of_lock(out_point)?
            .iter()
            .any(|(kind, summary)| {
                matches!(kind, OperationKind::ShieldFromAssetLock(_))
                    && matches!(summary.state, Some(OperationState::FailedPaid { .. }))
            }))
    }

    /// Record `shield` as a pending operation, which holds its lock.
    ///
    /// The lifecycle gate is held across the liveness check and the insert, and released before
    /// the signer is asked: a removal purges the wallet's records under its teardown gate, and a
    /// record inserted after that purge would hold the lock of a wallet re-created under the same
    /// id.
    async fn reserve_lock_shield(
        &self,
        admission: Admission,
        shield: AssetLockShield,
    ) -> WalletResult<Reservation> {
        let _lifecycle = self.admit_current_generation().await?;
        Ok(self.outbox().reserve_admitted(
            admission,
            OperationKind::ShieldFromAssetLock(shield),
            vec![Gate::AssetLockOutPoint(shield.out_point)],
        )?)
    }

    /// Sign the shield over `proof`.
    ///
    /// Only the shield that was priced and confirmed is signed, whatever the call waited for since:
    ///
    /// - the SDK and the network still run the versions it was priced at, `priced_at`;
    /// - `proof` is one that price holds for;
    /// - the recipient gets what the user confirmed.
    ///
    /// Any other is refused with nothing signed. It could pay less than was confirmed, or so little
    /// of a fee that every node refuses it and its record stays open. A resume prices it anew.
    ///
    /// The signer can ask the user, which takes as long as they like. So the versions are looked at
    /// again afterwards, and what was signed for others is thrown away.
    async fn sign_lock_shield<B: LockShieldBundles>(
        &self,
        bundles: &mut B,
        proof: &AssetLockProof,
        priced_at: PricedAt,
    ) -> WalletResult<SignedAttempt> {
        let version = priced_at.version;
        self.ensure_still_priced_at(priced_at)?;
        if bundles.needs_a_chain_lock_proof(proof, version) {
            return Err(PlatformWalletError::ShieldedBuildError(
                "the shield was priced for the ChainLock proof of its asset lock, which it does \
                 not have; this attempt was not sent"
                    .into(),
            ));
        }
        bundles.check_confirmed_minimum(proof, version)?;
        let shield = bundles.sign(proof, version).await?;
        self.ensure_still_priced_at(priced_at)?;
        let raw = legacy_form(&shield.transition, version).map_err(PlatformWalletError::Sdk)?;
        Ok(SignedAttempt { raw, shield })
    }

    /// Refuse a shield priced at `priced_at` once the SDK, or the network as far as a node proved
    /// it, runs another protocol version. A pinned SDK stays at its own while the network moves on.
    fn ensure_still_priced_at(&self, priced_at: PricedAt) -> WalletResult<()> {
        let version = self.sdk().version().protocol_version;
        let network = self.sdk().query_settings().verified_protocol_version;
        let (whose, from, to) = if network != priced_at.network {
            ("network", priced_at.network, network)
        } else if version != priced_at.version.protocol_version {
            ("SDK", priced_at.version.protocol_version, version)
        } else {
            return Ok(());
        };
        Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(format!(
            "the {whose}'s protocol version moved from {from} to {to} since the shield was priced; \
             this attempt was not sent"
        ))))
    }

    /// Save the Pending activity row of `signed` in memory, in the list of `account`. `None` when
    /// there is no account to keep it, or the account sees no output of the shield.
    ///
    /// Under the lifecycle gate: a removed wallet's rows are purged and must stay so.
    async fn stage_lock_shield_row(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: Option<&(u32, AccountViewingKeys)>,
        signed: &SignedLockShield,
    ) -> WalletResult<Option<StagedShieldRow>> {
        let _lifecycle = self.admit_current_generation().await?;
        let Some((account, keys)) = account else {
            return Ok(None);
        };
        stage_paid_shield_row(
            coordinator.store(),
            SubwalletId::new(self.wallet_id(), *account),
            keys,
            signed.amount,
            &signed.transition,
        )
        .await
    }

    /// The attempt `row` is of was not recorded, or its record is withdrawn: the row reads failed.
    /// A removed wallet has no row to fail.
    async fn fail_lock_shield_row(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        row: &StagedShieldRow,
    ) {
        if let Ok(_lifecycle) = self.admit_current_generation().await {
            row.fail(coordinator.store(), self.persister()).await;
        }
    }

    /// Whether the open shield `operation`, as it is recorded now, takes another attempt.
    fn lock_shield_takes_another_attempt(&self, operation: OperationId) -> bool {
        match self.outbox().store().get(operation) {
            Ok(record) => record.as_ref().is_some_and(takes_another_attempt),
            Err(error) => {
                tracing::warn!(%operation, %error,
                    "the record of a shield could not be read to sign it again");
                false
            }
        }
    }
}

/// Whether the shield `record` takes another attempt. None is taken once one is known to have been
/// paid for. Nothing binds the attempts to one protocol version: whichever of them executes does so
/// at the version of its block, and the lock pays for one.
fn takes_another_attempt(record: &PendingOperation) -> bool {
    record.state == OperationState::Dispatched && record.attempts.len() < MAX_ATTEMPTS
}

#[cfg(test)]
mod tests;
