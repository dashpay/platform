//! The wallet's side of its pending operations: settling an earlier one
//! before a new request is signed, sending a recorded one and waiting for
//! its result, and writing an address top-up's outcome to the wallet's
//! state.

use std::collections::BTreeSet;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::{Fetch, FetchMany};
use dash_sdk::query_types::{AddressInfo, AddressInfos, IdentityBalance};
use dashcore::OutPoint;
use dpp::address_funds::PlatformAddress;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::prelude::{AssetLockProof, Identifier, UserFeeIncrease};
use dpp::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::version::PlatformVersion;
use tokio::sync::RwLockReadGuard;

use super::identity::network::{
    bind_to_submitted_nonces, proved_identity_and_addresses, result_unless_refused, unconfirmed,
    SpendAnswer, WaitedResult,
};
use super::platform_wallet::PlatformWallet;
use crate::broadcast_outcome::BroadcastDelivery;
use crate::error::PlatformWalletError;
use crate::outbox::admission::Admission;
use crate::outbox::kind::{
    AddressTopUp, ApplyError, Attribution, DurablyApplied, Evidence, OperationKind,
};
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{
    Attempt, Gate, LandedBy, OperationId, OperationState, OperationSummary, PendingOperation,
};
use crate::outbox::resolve::{OutcomeSource, Resolution, ResolveError};
use crate::outbox::store::OutboxStoreError;
use crate::outbox::{FurtherAttemptError, Reservation, SendError, Sent, SentDelivery};
use crate::write_evidence::split_wait;

/// Where settling a pending operation left it.
enum Settled {
    /// Its outcome is known and durably in the wallet's state.
    Closed(OperationState),
    /// It is still open: it may still execute, it is not known yet whether it
    /// executed, or its outcome is not in the wallet's state yet.
    Open,
    /// The store no longer holds it.
    Gone,
}

/// An operation that executed.
#[derive(Debug)]
pub(crate) struct LandedOperation {
    pub(crate) id: OperationId,
    /// Its kind, with what it was signed over.
    pub(crate) kind: OperationKind,
    /// The height it is shown at.
    pub(crate) height: u64,
}

/// What this wallet signed over an asset lock before, in the operations the store still holds,
/// closed ones included.
#[derive(Debug, Default)]
pub(crate) struct SignedOverLock {
    /// The highest user fee increase, `None` when nothing that can be read was signed.
    pub(crate) highest_fee_increase: Option<UserFeeIncrease>,
    /// Whether a transition with an InstantSend proof, or one that cannot be read, has no proved
    /// outcome: it may be the proof that nodes refuse.
    pub(crate) may_need_a_chain_lock_proof: bool,
}

impl PlatformWallet {
    /// Settle, before a new request is signed, every operation of this
    /// wallet that was sent with an unknown outcome and that is the same
    /// request (the one `admission` was given for) or holds one of `gates`.
    /// The operations of the request that this call overlapped
    /// ([`Admission::earlier`]) are settled with them, so that one closed
    /// since this call began refuses it as well.
    ///
    /// Each is resolved from proved reads ([`Self::settle`]). One that is
    /// closed without having executed frees the request. One that executed
    /// and is the same request refuses it
    /// ([`PlatformWalletError::EarlierOperationExecuted`]): the caller asked
    /// again without knowing the first went through. One that is still open
    /// refuses the request
    /// ([`PlatformWalletError::PendingOperationInProgress`]), and so does a
    /// record this build cannot read that holds one of `gates`. One whose
    /// outcome cannot be read now (no node reachable) is still open: the
    /// refusal comes from the stored record, not from the failed read.
    ///
    /// One that is the same request and is closed here as
    /// [`OperationState::Unattributed`] (its inputs are used up, and nothing
    /// shows whether it executed) refuses the request, once
    /// ([`PlatformWalletError::EarlierOperationUnattributed`]): it may have
    /// executed, and the caller is told so before the same payment is signed
    /// again. Its record is closed by then, so the same request made again
    /// meets nothing and goes ahead. "Once" is once for each call that found
    /// the record open: two calls for the same request that overlap both
    /// list it, the second reads the state the first left, and each is
    /// refused with nothing signed. What this does not stop:
    ///
    /// - another request that only shares a gate with the record: it is
    ///   another operation, and the gate is free once the record is closed;
    /// - the same request when the record was closed as unattributed before
    ///   this call (by the resume loop, or by another request that shared a
    ///   gate with it): a closed record is neither open nor overlapped.
    ///
    /// Nothing is signed or sent for the new request here. Called outside
    /// the lifecycle gate, which resolving takes itself.
    pub(crate) async fn settle_operations_before(
        &self,
        source: &impl OutcomeSource,
        admission: &Admission,
        gates: &[Gate],
    ) -> Result<(), PlatformWalletError> {
        let overlapped = admission.earlier();
        let open = self
            .outbox()
            .open_operations(self.wallet_id())
            .map_err(store_error)?;
        // Each with whether it is the same request.
        let mut earlier: Vec<(OperationId, bool)> =
            overlapped.iter().map(|id| (*id, true)).collect();
        for record in open {
            let same_request = *admission.intent_key() == record.intent_key;
            if !overlapped.contains(&record.id)
                && (same_request || record.gates.iter().any(|gate| gates.contains(gate)))
            {
                earlier.push((record.id, same_request));
            }
        }
        for (id, same_request) in earlier {
            match self
                .settle(source, id, &ResumePolicy::DEFAULT, now())
                .await?
            {
                Settled::Closed(OperationState::Landed { .. }) if same_request => {
                    return Err(PlatformWalletError::EarlierOperationExecuted {
                        operation: id.to_string(),
                    });
                }
                // It may have executed, and its record is closed now: the caller is told
                // once, and the same request made again is a new one.
                Settled::Closed(OperationState::Unattributed { .. }) if same_request => {
                    return Err(PlatformWalletError::EarlierOperationUnattributed {
                        operation: id.to_string(),
                    });
                }
                Settled::Closed(_) | Settled::Gone => {}
                Settled::Open => {
                    return Err(PlatformWalletError::PendingOperationInProgress {
                        operation: id.to_string(),
                    });
                }
            }
        }
        Ok(self.outbox().ensure_gates_free(self.wallet_id(), gates)?)
    }

    /// Settle, before the asset lock at `out_point` is resumed, the operations of this wallet
    /// that it paid for, and return the one that executed: the resume then has nothing left to
    /// sign, whatever the lock's row says. `None` when none executed and none may still.
    ///
    /// Asked before anything else is asked of the lock. The outcome of an operation that executed
    /// marks the row used, and a resume that read the row first would refuse a lock whose payment
    /// went through. A closed operation is found too, for as long as the store keeps it, by the
    /// lock its kind names.
    ///
    /// An operation still open refuses the resume
    /// ([`PlatformWalletError::PendingOperationInProgress`]), and so does, once, one that this
    /// call closes with nothing to show whether it executed
    /// ([`PlatformWalletError::EarlierOperationUnattributed`]). One closed without having executed
    /// does not. An open record this build cannot read is left to
    /// [`Self::settle_operations_before`], which refuses by the lock's gate.
    pub(crate) async fn settle_operations_of_lock(
        &self,
        source: &impl OutcomeSource,
        out_point: &OutPoint,
    ) -> Result<Option<LandedOperation>, PlatformWalletError> {
        let mut refusal = None;
        for (kind, summary) in self.operations_of_lock(out_point)? {
            let state = if !summary.open {
                summary.state
            } else if !summary.readable {
                None
            } else {
                let settled = self
                    .settle(source, summary.id, &ResumePolicy::DEFAULT, now())
                    .await?;
                match settled {
                    Settled::Closed(state) => {
                        if matches!(state, OperationState::Unattributed { .. }) {
                            refusal = Some(PlatformWalletError::EarlierOperationUnattributed {
                                operation: summary.id.to_string(),
                            });
                        }
                        Some(state)
                    }
                    Settled::Gone => None,
                    // Open with its outcome known when that is not in the wallet's state yet.
                    Settled::Open => {
                        refusal = Some(PlatformWalletError::PendingOperationInProgress {
                            operation: summary.id.to_string(),
                        });
                        let record = self.outbox().store().get(summary.id).map_err(store_error)?;
                        record.map(|record| record.state)
                    }
                }
            };
            if let Some(OperationState::Landed { height, .. }) = state {
                return Ok(Some(LandedOperation {
                    id: summary.id,
                    kind,
                    height,
                }));
            }
        }
        refusal.map_or(Ok(None), Err)
    }

    /// The operations of this wallet that the asset lock at `out_point` pays for, open or closed,
    /// oldest first, each with its kind.
    pub(crate) fn operations_of_lock(
        &self,
        out_point: &OutPoint,
    ) -> Result<Vec<(OperationKind, OperationSummary)>, PlatformWalletError> {
        let listed = self
            .outbox()
            .summaries(self.wallet_id())
            .map_err(store_error)?;
        Ok(listed
            .into_iter()
            .filter_map(|summary| {
                if summary.kind.as_ref()?.asset_lock_out_point() != Some(*out_point) {
                    return None;
                }
                Some((summary.kind.clone()?, summary))
            })
            .collect())
    }

    /// What this wallet signed over the asset lock at `out_point` before.
    ///
    /// A closed operation this build cannot read may have signed anything. That is no reason to
    /// refuse the lock for as long as the store keeps the operation.
    pub(crate) fn signed_over_lock(
        &self,
        out_point: &OutPoint,
    ) -> Result<SignedOverLock, PlatformWalletError> {
        let mut before = SignedOverLock::default();
        for (_, summary) in self.operations_of_lock(out_point)? {
            let record = match self.outbox().store().get(summary.id) {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(OutboxStoreError::Unreadable(_)) if !summary.open => {
                    before.may_need_a_chain_lock_proof = true;
                    continue;
                }
                Err(error) => return Err(store_error(error)),
            };
            let has_a_proved_outcome = match record.state {
                OperationState::Landed { .. }
                | OperationState::FailedPaid { .. }
                | OperationState::CannotLand { .. } => true,
                OperationState::Recorded
                | OperationState::Dispatched
                | OperationState::AttemptFailedPaid { .. }
                | OperationState::Abandoned
                | OperationState::Unattributed { .. } => false,
            };
            for signed in record.attempts.iter().map(Attempt::transition) {
                let is_chain_locked = signed.as_ref().is_some_and(|signed| {
                    matches!(
                        signed.optional_asset_lock_proof(),
                        Some(AssetLockProof::Chain(_))
                    )
                });
                before.may_need_a_chain_lock_proof |= !has_a_proved_outcome && !is_chain_locked;
                before.highest_fee_increase = before
                    .highest_fee_increase
                    .max(signed.map(|signed| signed.user_fee_increase()));
            }
        }
        Ok(before)
    }

    /// Send the signed transition `raw` of a recorded operation
    /// ([`crate::outbox::Outbox::send_recorded`]) and wait for its result. `noun` is what a
    /// message calls the operation, and `failure` the error an SDK error that proves nothing was
    /// sent ends with.
    ///
    /// The transition's exact bytes are stored, and its record marked dispatched, before the
    /// first dispatch; a store that cannot write either sends nothing, and nothing is sent for
    /// a removed wallet. The send takes the wallet generation's lifecycle gate itself, so the
    /// caller must not hold it.
    ///
    /// The operation is returned with what the network answered, which is not judged:
    /// [`crate::outbox::Outbox::resolve`] alone closes the record. A node that refused the
    /// transition is not waited on when its refusal is the reason the send ended
    /// ([`result_unless_refused`]).
    pub(crate) async fn send_recorded_and_wait(
        &self,
        reservation: Reservation,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        noun: &str,
        failure: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
        version: &PlatformVersion,
    ) -> Result<(OperationId, SpendAnswer), PlatformWalletError> {
        let operation = reservation.id();
        let sent = self
            .outbox()
            .send_recorded(self.sdk(), self, reservation, raw, settings, version)
            .await;
        let (delivery, refusal) = match sent {
            Ok(Sent {
                id,
                hash,
                delivery,
                refusal,
            }) => {
                if id != operation || hash != raw.id() {
                    return Err(unconfirmed(dash_sdk::Error::Generic(format!(
                        "the recorded {noun} does not match the submission"
                    ))));
                }
                (delivery, refusal)
            }
            Err(SendError::NeverSent(error)) => return Err(failure(error).before_dispatch()),
            Err(SendError::WalletRemoved) => {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id(),
                )))
            }
            Err(
                error @ (SendError::NotReplayable | SendError::Store(_) | SendError::OtherWallet),
            ) => {
                return Err(
                    PlatformWalletError::PendingOperationStore(error.to_string()).before_dispatch(),
                )
            }
            // Nothing was sent, but the record stays and its bytes may be sent later: not a
            // transition that never left the wallet, and no result to wait for now.
            Err(error @ (SendError::NotWithdrawn { .. } | SendError::NotRetracted { .. })) => {
                tracing::warn!(%operation, %error,
                    "an unsent {noun} stays among the pending operations; it may be sent later");
                return Err(unconfirmed(dash_sdk::Error::Generic(format!(
                    "the {noun} stays pending: {error}"
                ))));
            }
            Err(SendError::StoreAfterDispatch(error)) => (
                SentDelivery::MaybeDelivered(dash_sdk::Error::Generic(error.to_string())),
                None,
            ),
        };
        let answer = self
            .answer_to(operation, raw, settings, noun, delivery, refusal, version)
            .await;
        Ok((operation, answer))
    }

    /// Send `raw` as the next attempt of the dispatched `operation`
    /// ([`crate::outbox::Outbox::send_further_attempt`]) and wait for its result, as
    /// [`Self::send_recorded_and_wait`] does for a first one. `once_recorded` is run when the
    /// attempt is recorded and not sent yet.
    pub(crate) async fn send_further_and_wait(
        &self,
        operation: OperationId,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        noun: &str,
        once_recorded: impl FnOnce() + Send,
        version: &PlatformVersion,
    ) -> Result<SpendAnswer, FurtherAttemptError> {
        let Sent {
            delivery, refusal, ..
        } = self
            .outbox()
            .send_further_attempt(
                self.sdk(),
                self,
                operation,
                raw,
                settings,
                once_recorded,
                version,
            )
            .await?;
        Ok(self
            .answer_to(operation, raw, settings, noun, delivery, refusal, version)
            .await)
    }

    /// What the network answers to `raw`, an attempt of `operation` whose send ended with
    /// `delivery` and `refusal` ([`result_unless_refused`]).
    #[allow(clippy::too_many_arguments)]
    async fn answer_to(
        &self,
        operation: OperationId,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        noun: &str,
        delivery: SentDelivery,
        refusal: Option<Box<ConsensusError>>,
        version: &PlatformVersion,
    ) -> SpendAnswer {
        result_unless_refused(operation, noun, delivery, refusal, || async {
            self.sdk()
                .wait_for_raw_outcome_in_version(
                    raw,
                    StateTransitionProofGuarantee::AffectedState,
                    settings,
                    version,
                )
                .await
                .map(|wait| {
                    let (result, wait) = split_wait(wait);
                    WaitedResult { result, wait }
                })
        })
        .await
    }

    /// Look for the outcome of every operation of this wallet that was sent
    /// with an unknown outcome and is due a look at `now`: what the resume
    /// loop does for each wallet, so a record does not wait for the next
    /// request that meets it, or for the process that sent it.
    ///
    /// `schedule` spaces the looks and `policy` the sends of the same bytes
    /// again; an operation past the send limit is still looked at. Failures
    /// are logged, and the operation is looked at again later. Returns the
    /// operations that are still open, or `None` when the wallet's
    /// operations could not be listed: nothing is known of them then, and
    /// the caller must not take them for closed.
    pub(crate) async fn settle_due_operations(
        &self,
        policy: &ResumePolicy,
        schedule: &ResumeSchedule,
        now: u64,
    ) -> Option<Vec<OperationId>> {
        self.settle_due_operations_from(self.sdk(), policy, schedule, now)
            .await
    }

    /// [`Self::settle_due_operations`], reading outcomes from `source`: a
    /// seam so a test can script the proved reads.
    pub(crate) async fn settle_due_operations_from(
        &self,
        source: &impl OutcomeSource,
        policy: &ResumePolicy,
        schedule: &ResumeSchedule,
        now: u64,
    ) -> Option<Vec<OperationId>> {
        let open = match self.outbox().open_operations(self.wallet_id()) {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(%error, "the wallet's pending operations could not be listed");
                return None;
            }
        };
        let mut still_open = Vec::with_capacity(open.len());
        for record in open {
            // Recorded and not dispatched: a request that is signing now.
            if record.state == OperationState::Recorded
                || !schedule.is_due(policy, record.id, record.last_attempt_at, now)
            {
                still_open.push(record.id);
                continue;
            }
            match self.settle(source, record.id, policy, now).await {
                Ok(Settled::Closed(_) | Settled::Gone) => schedule.forget(record.id),
                Ok(Settled::Open) => {
                    schedule.looked(policy, record.id, now);
                    still_open.push(record.id);
                }
                Err(error) => {
                    tracing::warn!(operation = %record.id, %error,
                        "a pending operation could not be settled");
                    schedule.looked(policy, record.id, now);
                    still_open.push(record.id);
                }
            }
        }
        Some(still_open)
    }

    /// Look for the outcome of every operation of this wallet that was sent
    /// with an unknown outcome, whenever it was last looked at: what a
    /// request does before it picks its inputs itself, so that it does not
    /// pick one a settled operation would have freed. The bytes of one that
    /// may still execute are sent again only when they are due
    /// ([`ResumePolicy`]). Failures are logged.
    pub(crate) async fn settle_open_operations(&self) {
        self.settle_due_operations(
            &ResumePolicy::DEFAULT,
            &ResumeSchedule::looking_at_once(),
            now(),
        )
        .await;
    }

    /// Resolve the operation `id` from proved reads, write its outcome to
    /// the wallet's state, and, while it may still execute and `policy` says
    /// its bytes are due at `now`, send them once more: the same bytes
    /// execute at most once, and whatever the node answers decides nothing.
    /// One of which an attempt failed and was paid for is not sent again.
    async fn settle(
        &self,
        source: &impl OutcomeSource,
        id: OperationId,
        policy: &ResumePolicy,
        now: u64,
    ) -> Result<Settled, PlatformWalletError> {
        let resolved = self.outbox().resolve(source, self, id, None).await;
        match resolved {
            Ok(Resolution::Closed(outcome)) => Ok(Settled::Closed(outcome)),
            Ok(Resolution::StillPossible) => {
                // Judged by when its bytes were last sent, so before they are sent again.
                let free_nonce = self.identity().unadmitted_nonce(id, now);
                let sent = self
                    .outbox()
                    .rebroadcast_if_due(self.sdk(), self, id, policy, now)
                    .await;
                // Offered only now: an operation a node admitted as its bytes were sent again
                // is expected to execute, and keeps its nonce.
                let admitted = match &sent {
                    Ok(Some(BroadcastDelivery::Admitted)) => true,
                    Ok(
                        Some(
                            BroadcastDelivery::MaybeDelivered(_)
                            | BroadcastDelivery::NeverDelivered(_),
                        )
                        | None,
                    )
                    | Err(_) => false,
                };
                if let (Some(free), false) = (free_nonce, admitted) {
                    self.identity().offer_nonce_to_next_transition(free);
                }
                match sent {
                    // Whatever the node answered decides nothing.
                    Ok(_) => Ok(Settled::Open),
                    // Removed, or purged with its wallet, since it was resolved.
                    Err(ResolveError::WalletRemoved(_)) => Err(
                        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id())),
                    ),
                    Err(ResolveError::NotFound(_)) => Ok(Settled::Gone),
                    Err(
                        error @ (ResolveError::OtherWallet(_)
                        | ResolveError::NotDispatched(_)
                        | ResolveError::NotReplayable(_)
                        | ResolveError::Source(_)
                        | ResolveError::Handler(_)
                        | ResolveError::Store(_)),
                    ) => {
                        tracing::warn!(operation = %id, %error,
                            "a pending operation could not be sent again");
                        Ok(Settled::Open)
                    }
                }
            }
            // One of its attempts paid for a failure and another may still execute: sending it
            // again could pay again, so it is only looked for.
            Ok(Resolution::AttemptFailedPaid { height, code }) => {
                tracing::debug!(operation = %id, height, code,
                    "an attempt of a pending operation failed and was paid for, and another may \
                     still execute");
                Ok(Settled::Open)
            }
            // Its nonces are used up, so sending its bytes again does nothing, and nothing
            // shows yet whether it was the top-up that used them. It may have executed: the
            // record keeps its hold, and a later settle asks again.
            Ok(Resolution::NotYetAttributed { consumed_by_height }) => {
                tracing::debug!(operation = %id, consumed_by_height,
                    "a pending operation's inputs are consumed and its outcome is not known yet");
                Ok(Settled::Open)
            }
            Ok(Resolution::NotApplied {
                error: ApplyError::WalletRemoved,
                ..
            }) => Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            ))),
            Ok(Resolution::NotApplied { outcome, error }) => {
                tracing::warn!(operation = %id, ?outcome, %error,
                    "a pending operation's outcome is not in the wallet's state yet");
                Ok(Settled::Open)
            }
            // Closed or purged since it was listed.
            Err(ResolveError::NotFound(_)) => Ok(Settled::Gone),
            Err(ResolveError::WalletRemoved(_)) => Err(
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id())),
            ),
            // Another call recorded it and is signing or sending it now.
            Err(ResolveError::NotDispatched(_)) => Ok(Settled::Open),
            Err(error @ (ResolveError::OtherWallet(_) | ResolveError::NotReplayable(_))) => {
                tracing::error!(operation = %id, %error, "a pending operation cannot be resolved");
                Ok(Settled::Open)
            }
            // The read did not answer (no node reachable, a node that
            // failed): nothing is known of the operation, so it is still
            // open. A request that meets it is told so, with its id, not
            // handed the read's own error.
            Err(ResolveError::Source(error)) => {
                tracing::warn!(operation = %id, %error,
                    "a pending operation's outcome could not be read");
                Ok(Settled::Open)
            }
            Err(ResolveError::Handler(error)) => match *error {
                error @ PlatformWalletError::PendingOperationStore(_) => Err(error),
                // A read of the operation's effect that did not answer, after
                // the read of its nonce did: the same as above.
                error => {
                    tracing::warn!(operation = %id, %error,
                        "whether a pending operation executed could not be read");
                    Ok(Settled::Open)
                }
            },
            Err(ResolveError::Store(error)) => Err(store_error(error)),
        }
    }

    /// Write a confirmed address top-up to the wallet's state: the
    /// identity's proved balance, then the input addresses as the proof
    /// shows them. With the balance the wallet keeps, whether both are
    /// durably stored.
    ///
    /// `lifecycle` is the held lifecycle gate of the wallet's generation.
    pub(crate) async fn apply_confirmed_top_up(
        &self,
        identity_id: &Identifier,
        address_infos: &AddressInfos,
        proof_height: u64,
        new_balance: Credits,
        metadata: ResponseMetadata,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> (Credits, Result<DurablyApplied, ApplyError>) {
        let (kept, balance_stored) = self
            .identity()
            .record_proved_balance(identity_id, new_balance, metadata, lifecycle)
            .await;
        let addresses_stored = self
            .platform()
            .reconcile_address_infos_durably(address_infos, proof_height, "identity top-up")
            .await;
        let applied = if balance_stored && addresses_stored {
            // Both writes answered durable themselves.
            Ok(DurablyApplied::nothing_to_store())
        } else {
            Err(ApplyError::NotStored)
        };
        (kept, applied)
    }

    /// Close the pending operation of a top-up whose proof its sender
    /// holds, or leave it open, with its outcome recorded, when the outcome
    /// is not durably in the wallet's state: the next request that meets it
    /// applies it again ([`Self::settle_operations_before`]).
    ///
    /// A store that fails here leaves the record dispatched, which the same
    /// later request resolves from the network. Logged, never returned: the
    /// top-up is confirmed, and an error would invite a second payment.
    pub(crate) fn close_confirmed_operation(
        &self,
        operation: OperationId,
        height: u64,
        applied: Result<DurablyApplied, ApplyError>,
    ) {
        let landed = OperationState::Landed {
            height,
            by: LandedBy::Handler,
        };
        let stored = match applied {
            Ok(applied) => self.outbox().close_applied(operation, landed, applied),
            Err(error) => {
                tracing::warn!(%operation, %error,
                    "a confirmed top-up is not durably in the wallet's state; \
                     its record stays open");
                self.outbox().record_outcome(operation, landed)
            }
        };
        if let Err(error) = stored {
            tracing::error!(%operation, %error,
                "the outcome of a confirmed top-up could not be recorded");
        }
    }

    /// Whether `evidence` shows that the address top-up `top_up` executed. `record` is its
    /// record, whose signed bytes say how many credits it adds to the identity.
    pub(crate) async fn attribute_address_top_up(
        &self,
        top_up: &AddressTopUp,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        match evidence {
            Evidence::WaitProof { result, metadata } => {
                let bound = proved_identity_and_addresses(
                    top_up.identity_id,
                    top_up.submitted.keys(),
                    result,
                )
                .map_err(PlatformWalletError::from)
                .and_then(|(address_infos, balance)| {
                    bind_to_submitted_nonces(
                        &top_up.submitted,
                        top_up.balance_before,
                        (address_infos, balance, metadata.clone()),
                    )
                });
                Ok(match bound {
                    Ok(_) => Attribution::Landed {
                        height: metadata.height,
                    },
                    Err(error) => {
                        tracing::debug!(identity = %top_up.identity_id, %error,
                            "a result proof does not show the address top-up it was waited for");
                        Attribution::Unknown
                    }
                })
            }
            // The signed nonces are used up, by this transition or by another spend from the
            // same addresses (another device with the same seed), and no block result was found
            // by its hash. The identity's proved balance tells them apart as far as it can: the
            // top-up is taken to have executed only when the balance is exactly what it was
            // before signing plus the credits the signed bytes add to it
            // (`signed_top_up_credits`). Equal, not at least: a rise by another amount is
            // another transition's (the other device's top-up of the same identity), and taking
            // it for this one would report a top-up that never executed.
            //
            // What the rule cannot tell: any other balance decides nothing, though the top-up
            // may have executed. The identity may have paid a fee, received other credits, or
            // owed credits that the top-up repaid first, between the read before signing and
            // this one. A balance that matches is taken for this top-up, though other changes
            // could add up to the same sum.
            Evidence::GatesConsumed { consumed_by_height } => {
                let expected = signed_top_up_credits(&top_up.identity_id, record)
                    .and_then(|credits| top_up.balance_before.checked_add(credits));
                let (balance, metadata) =
                    IdentityBalance::fetch_with_metadata(self.sdk(), top_up.identity_id, None)
                        .await?;
                // A node behind the block that used the nonces up shows a balance from before
                // it, which tells nothing. Not an error, and not an answer the wait for an
                // attribution may end on: the engine asks again, however old the record is.
                if metadata.height < consumed_by_height {
                    tracing::debug!(identity = %top_up.identity_id, consumed_by_height,
                        proved_at = metadata.height,
                        "the identity's balance was proved before the block that used the nonces");
                    return Ok(Attribution::ReadBehind);
                }
                Ok(match balance {
                    Some(balance) if expected == Some(balance) => Attribution::Landed {
                        height: metadata.height,
                    },
                    Some(_) | None => {
                        tracing::debug!(identity = %top_up.identity_id, ?balance, ?expected,
                            "the identity's balance is not the one the address top-up leaves");
                        Attribution::Unknown
                    }
                })
            }
            Evidence::NoGenericAnswer => Ok(Attribution::Unknown),
        }
    }

    /// Write the outcome of the address top-up `top_up` to the wallet's
    /// state, when the wallet did not see its proof: after a restart, or
    /// after a write that did not reach the disk.
    ///
    /// A top-up that executed has the identity's balance and the input
    /// addresses read again, proved, and written as a confirmed one is. So
    /// has one whose outcome is not known, which may have executed: the user
    /// is told to check the balance before topping up again, and must not be
    /// shown the one from before. Any other outcome changes nothing the
    /// wallet tracks from this transition: an address sync shows what the
    /// addresses hold now.
    pub(crate) async fn apply_address_top_up_outcome(
        &self,
        top_up: &AddressTopUp,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match outcome {
            OperationState::Landed { height, .. }
            | OperationState::Unattributed {
                consumed_by_height: height,
            } => {
                let handler = |error: dash_sdk::Error| {
                    ApplyError::Handler(Box::new(PlatformWalletError::from(error)))
                };
                // A node behind the block the top-up landed in, or that used its nonces up,
                // proves the state from before it, and writing that would close the record
                // over stale rows. Asked again later.
                let at_or_past_landing = |metadata: &ResponseMetadata| {
                    if metadata.height < *height {
                        return Err(handler(dash_sdk::Error::StaleNode(
                            StaleNodeError::Height {
                                expected_height: *height,
                                received_height: metadata.height,
                                tolerance_blocks: 0,
                            },
                        )));
                    }
                    Ok(())
                };
                let (balance, balance_metadata) =
                    IdentityBalance::fetch_with_metadata(self.sdk(), top_up.identity_id, None)
                        .await
                        .map_err(handler)?;
                let balance = balance.ok_or_else(|| {
                    ApplyError::Handler(Box::new(PlatformWalletError::IdentityBalanceUnavailable(
                        top_up.identity_id,
                    )))
                })?;
                at_or_past_landing(&balance_metadata)?;
                let addresses: BTreeSet<PlatformAddress> =
                    top_up.submitted.keys().copied().collect();
                let (address_infos, addresses_metadata): (AddressInfos, ResponseMetadata) =
                    AddressInfo::fetch_many_with_metadata(self.sdk(), addresses, None)
                        .await
                        .map_err(handler)?;
                at_or_past_landing(&addresses_metadata)?;
                self.apply_confirmed_top_up(
                    &top_up.identity_id,
                    &address_infos,
                    addresses_metadata.height,
                    balance,
                    balance_metadata,
                    lifecycle,
                )
                .await
                .1
            }
            OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Abandoned => Ok(DurablyApplied::nothing_to_store()),
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => Err(ApplyError::NotStored),
        }
    }
}

/// The credits Drive adds to the balance of `identity_id` when the address top-up `record`
/// holds executes, read from the bytes that were signed, so the amount cannot disagree with
/// them: the sum of the inputs less the output, as Drive works out `topup_amount` in
/// `IdentityTopUpFromAddressesTransitionActionV0::try_from_transition`. This must stay the
/// same sum. The fee is taken from what the input addresses keep and from the output, never
/// from this amount.
///
/// `None` when the record shows no single amount a balance can show: it holds no attempt, the
/// bytes of an attempt do not decode to a top-up of `identity_id`, the sum overflows or is
/// zero, or two attempts differ (a record may hold a split-form attempt and a legacy one,
/// which spend the same nonces, and either may be the one that executed).
pub(crate) fn signed_top_up_credits(
    identity_id: &Identifier,
    record: &PendingOperation,
) -> Option<Credits> {
    let mut credits = record.attempts.iter().map(|attempt| {
        let StateTransition::IdentityTopUpFromAddresses(top_up) = attempt.transition()? else {
            return None;
        };
        if top_up.identity_id() != identity_id {
            return None;
        }
        let inputs = top_up
            .inputs()
            .values()
            .try_fold(0, |sum: Credits, (_, credits)| sum.checked_add(*credits))?;
        match top_up.output() {
            Some((_, output)) => inputs.checked_sub(*output),
            None => Some(inputs),
        }
    });
    let first = credits.next()?.filter(|credits| *credits > 0)?;
    credits.all(|other| other == Some(first)).then_some(first)
}

pub(crate) fn store_error(error: OutboxStoreError) -> PlatformWalletError {
    PlatformWalletError::PendingOperationStore(error.to_string())
}
