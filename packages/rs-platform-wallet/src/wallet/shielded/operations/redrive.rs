use super::super::rebroadcast_pace::{claim_next_rebroadcast, rebroadcasts_allowed};
use super::*;
use dash_sdk::platform::dashpay::{
    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME, PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::data_contracts::SystemDataContract;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::system_data_contracts::key_exchange_contract;
use dpp::util::hash::hash_single;

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet::shielded) async fn settle_affected_state_spend<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    selected_notes: &[ShieldedNote],
    execution: Option<ExecutionAmounts>,
    operation: &'static str,
) -> WalletResult<()> {
    let confirmed =
        confirm_unless_proved_failed(store, persister, wallet_id, id, pending_entry, execution)
            .await;
    if let Err(e) =
        finalize_pending(store, persister, wallet_id, id, selected_notes, confirmed).await
    {
        warn!(
            account = id.account_index,
            operation,
            error = %e,
            "Shielded spend result arrived but the local spent-state update failed; will heal \
             on next sync"
        );
    }
    if confirmed == ActivityWrite::ProvedFailed {
        warn!(
            account = id.account_index,
            operation,
            "Shielded spend result arrived for a spend already proved not to have executed; \
             its row stays failed"
        );
        return Err(PlatformWalletError::ShieldedSpendNotExecuted { operation });
    }
    Ok(())
}

/// The bookkeeping of a shielded transfer whose own transition executed (its
/// result was proved): a tip's recipient is confirmed in the write that
/// deletes the transfer's record ([`ShieldedStore::clear_redrive`]), before
/// the notes are marked spent, which would delete the record without deciding
/// the tip; then the notes are marked spent ([`finalize_pending`]). Each
/// failure is logged: the tip's settle confirms its recipient again, and the
/// next sync marks the notes. The record stays when `confirmed` says the
/// transfer's row did not reach the host, as [`finalize_pending`] keeps it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn mark_transfer_executed<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    selected_notes: &[ShieldedNote],
    confirmed: ActivityWrite,
    tip: Option<&TipStage>,
) {
    let settled_entry = pending_entry
        .as_ref()
        .filter(|_| confirmed != ActivityWrite::NotRecorded);
    if let (Some(_), Some(entry)) = (tip, settled_entry) {
        if let Err(e) = store.write().await.clear_redrive(id, &entry.id) {
            warn!(
                account = id.account_index,
                activity_id = %hex::encode(entry.id),
                error = %e,
                "a sent tip's record was not settled with its recipient"
            );
        }
    }
    if let Err(e) =
        finalize_pending(store, persister, wallet_id, id, selected_notes, confirmed).await
    {
        warn!(
            account = id.account_index,
            error = %e,
            "Shielded transfer broadcast succeeded but local spent-state update failed; will \
             heal on next sync"
        );
    }
}

/// Mark an executed spend's notes spent, which drops its saved record, once `confirmed` says its
/// Confirmed row reached the host. While it did not, the record and the reservations stay for the
/// next scan to settle: without them a restart finds the host's Pending row with no record, and
/// the sync pass could fail the row of a spend that executed.
pub(super) async fn finalize_pending<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
    confirmed: ActivityWrite,
) -> WalletResult<()> {
    if confirmed == ActivityWrite::NotRecorded {
        warn!(
            account = id.account_index,
            "an executed spend's row did not reach the host; its saved record is kept until the \
             next scan settles it"
        );
        return Ok(());
    }
    mark_notes_spent(store, persister, wallet_id, id, notes).await
}

pub(super) async fn arm_pending_release<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    anchor: [u8; 32],
    anchor_height: u64,
    pending_entry: &Option<ShieldedActivityEntry>,
    notes: &[ShieldedNote],
) -> WalletResult<bool> {
    let Some(entry) = pending_entry else {
        return Ok(false);
    };
    let mut store = store.write().await;
    for note in notes {
        store
            .set_pending_spend(id, &note.nullifier, anchor, entry.id, Some(anchor_height))
            .map_err(|e| {
                PlatformWalletError::ShieldedStoreError(format!(
                    "the spend's note reservation could not carry its anchor, so it is not \
                     broadcast: {e}"
                ))
            })?;
    }
    Ok(true)
}

/// Save a note spend's record, then hand its Pending row to the host: the one place a note
/// spend's row reaches the persister. The note reservations take the spend's anchor
/// ([`arm_pending_release`]), the record is saved durably ([`arm_redrive_with_context`]), and
/// only then is the row queued, under a read guard downgraded from the write guard the record was
/// saved under, so no writer gets in between: a settlement or the sync pass's sweep that drops the
/// record and fails the row writes the store after the Pending row reached the host, so the host
/// takes the rows in the store's order. A stop at any point before leaves no Pending row on the
/// host, only the in-memory one, which the sync pass fails once nothing holds its notes; a stop
/// after it leaves a record that rehydrates and resolves the row.
/// Returns whether the reservations took the anchor.
#[allow(clippy::too_many_arguments)]
pub(super) async fn arm_spend_record<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    state_transition: &StateTransition,
    operation: &'static str,
    tip: Option<&TipStage>,
    private_contact: Option<PaidContactRequest>,
    payment_started: Option<&PaymentStarted>,
    context: Option<SpendContext>,
) -> WalletResult<bool> {
    let anchored =
        arm_pending_release(store, id, anchor, anchor_height, pending_entry, notes).await?;
    let saved = arm_redrive_with_context(
        store,
        id,
        pending_entry.as_ref().map(|entry| entry.id),
        anchor,
        notes.iter().map(|note| note.nullifier).collect(),
        state_transition,
        operation,
        tip,
        private_contact,
        payment_started,
        anchor_height,
        context,
    )
    .await?;
    // Writers wait while the host persists, which keeps the order. A reader gets in as long as no
    // writer is waiting.
    let _saved = saved.downgrade();
    queue_pending_row(persister, id, pending_entry);
    Ok(anchored)
}

pub(super) struct ProvedSpend {
    pub(super) proof: StateTransitionProofResult,
    pub(super) metadata: ResponseMetadata,
    /// What the wait for the spend's transition established, under the spend's step.
    pub(super) evidence: WriteEvidence,
    pub(super) execution: Option<ExecutionAmounts>,
    /// The [`ShieldedActivityEntry::id`] of the history row this spend was recorded under.
    pub(super) activity_id: [u8; 32],
}

/// The id of the activity row that keys a spend's record. A spend without one is refused before
/// it is broadcast.
fn recorded_activity_id(
    activity_id: Option<[u8; 32]>,
    operation: &'static str,
) -> WalletResult<[u8; 32]> {
    activity_id.ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "{operation}: no activity entry keys the record of this spend, so it is not \
             broadcast"
        ))
    })
}

/// `tip`, for a shielded transfer that pays a tip, is staged with the record
/// ([`ShieldedStore::arm_tip_redrive`]).
#[allow(clippy::too_many_arguments)]
pub(super) async fn broadcast_shielded_spend_with_redrive<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    dispatch_check: &DispatchCheck<'_>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    dispatch: Option<&dyn ShieldedDispatch>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    state_transition: &StateTransition,
    operation: &'static str,
    step: WriteStep,
    wait: SpendResultWait,
    tip: Option<&TipStage>,
) -> Result<ProvedSpend, SpendFailure> {
    let activity_id =
        recorded_activity_id(pending_entry.as_ref().map(|entry| entry.id), operation)?;
    let waited = save_spend_then_broadcast(
        store,
        persister,
        dispatch.map(SpendDispatch::of_credit_spend),
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        reservation,
        state_transition,
        operation,
        tip,
        Some(dispatch_check.spend_context()),
        || dispatch_check.ensure_holds(),
        || {
            broadcast_shielded_spend_waited(sdk, state_transition, operation, wait, || {
                dispatch_check.ensure_holds()
            })
        },
    )
    .await?;
    let (proof, wait) = split_typed_wait(waited);
    let metadata = wait.metadata.clone();
    let execution =
        ExecutionAmounts::from_result(state_transition, dispatch_check.tx_len, &metadata);
    Ok(ProvedSpend {
        proof,
        metadata,
        evidence: WriteEvidence::waited(step, wait),
        execution,
        activity_id,
    })
}

/// A tip's recipient (`tip`) is staged with the record, in the same write
/// ([`ShieldedStore::arm_tip_redrive`]).
///
/// The host's hook, when `dispatch` gives one, is awaited once the record is saved and the notes
/// are handed over to it, and before the broadcast ([`await_dispatch`]). Nothing is awaited
/// between the save and the hand-over.
#[allow(clippy::too_many_arguments)]
pub(super) async fn save_spend_then_broadcast<S, R, B, Fut, T>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    dispatch: Option<SpendDispatch<'_>>,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    anchor: [u8; 32],
    anchor_height: u64,
    notes: &[ShieldedNote],
    reservation: &mut NoteReservation<S>,
    state_transition: &StateTransition,
    operation: &'static str,
    tip: Option<&TipStage>,
    context: Option<SpendContext>,
    still_dispatchable: R,
    broadcast: B,
) -> Result<T, SpendFailure>
where
    S: ShieldedStore,
    R: FnOnce() -> WalletResult<()>,
    B: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, SpendFailure>>,
{
    arm_spend_record(
        store,
        persister,
        id,
        pending_entry,
        anchor,
        anchor_height,
        notes,
        state_transition,
        operation,
        tip,
        None,
        None,
        context,
    )
    .await?;
    if let Err(error) = still_dispatchable() {
        return Err(SpendFailure {
            error,
            never_delivered: true,
        });
    }
    reservation.hand_over();
    if let Some(dispatch) = dispatch {
        let activity_id = pending_entry.as_ref().map(|entry| entry.id);
        await_dispatch(dispatch, id, activity_id, anchor, notes, state_transition).await?;
    }
    broadcast().await
}

/// Show the host's hook the spend `state_transition`, whose record is saved under `activity_id`,
/// and wait for its answer ([`ShieldedDispatch`]). A refusal, or a spend the hook cannot be shown,
/// is a failure that never left the wallet ([`SpendFailure::never_delivered`]): the caller retires
/// the record and releases the notes.
pub(in crate::wallet::shielded) async fn await_dispatch(
    SpendDispatch { hook, token_notes }: SpendDispatch<'_>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    notes: &[ShieldedNote],
    state_transition: &StateTransition,
) -> Result<(), SpendFailure> {
    let payload = activity_id
        .ok_or_else(|| "no activity entry keys its record".to_owned())
        .and_then(|activity_id| {
            ShieldedDispatchPayload::of(
                id,
                activity_id,
                anchor,
                notes,
                token_notes,
                state_transition,
            )
        });
    let answer = match payload {
        Ok(payload) => hook.dispatch(payload).await.map_err(|refusal| {
            PlatformWalletError::ShieldedDispatchRefused {
                reason: refusal.reason,
            }
        }),
        Err(reason) => Err(PlatformWalletError::ShieldedBuildError(format!(
            "the spend could not be shown to the host's hook: {reason}"
        ))
        .before_dispatch()),
    };
    answer.map_err(|error| SpendFailure {
        error,
        never_delivered: true,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn settle_failed_spend<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    mut reservation: NoteReservation<S>,
    operation: &'static str,
    failure: SpendFailure,
) -> PlatformWalletError {
    let SpendFailure {
        error,
        never_delivered,
    } = failure;
    if never_delivered {
        let retired = match pending_entry.as_ref().map(|entry| entry.id) {
            Some(activity_id) => reservation.retire_undelivered(&activity_id, &[]).await,
            None => {
                reservation.hand_over();
                false
            }
        };
        if !retired {
            return PlatformWalletError::ShieldedSpendUnconfirmed {
                operation,
                reason: format!(
                    "its broadcast was refused before delivery ({error}), but its saved \
                     transition was claimed for a re-broadcast or could not be retired"
                ),
                refusal: None,
            };
        }
        record_activity_status(
            store,
            persister,
            wallet_id,
            id,
            pending_entry,
            ShieldedActivityStatus::Failed,
            None,
        )
        .await;
        return error;
    }
    if reservation.handed_over {
        return match error {
            kept @ (PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
            | PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }) => kept,
            other => {
                warn!(
                    account = id.account_index,
                    operation,
                    cause = ?other,
                    "Shielded spend ended with its record saved; reporting it unconfirmed"
                );
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation,
                    reason: other.to_string(),
                    refusal: None,
                }
            }
        };
    }
    record_activity_status(
        store,
        persister,
        wallet_id,
        id,
        pending_entry,
        ShieldedActivityStatus::Failed,
        None,
    )
    .await;
    reservation.cancel().await;
    error
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn arm_redrive_before_broadcast<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    state_transition: &StateTransition,
    operation: &'static str,
    private_contact: Option<PaidContactRequest>,
    payment_started: Option<&PaymentStarted>,
    anchor_recorded_at: u64,
) -> WalletResult<()> {
    arm_redrive_with_context(
        store,
        id,
        activity_id,
        anchor,
        nullifiers,
        state_transition,
        operation,
        None,
        private_contact,
        payment_started,
        anchor_recorded_at,
        None,
    )
    .await
    .map(drop)
}

/// [`arm_redrive_with_context`] for a shielded transfer `state_transition` of
/// `id` paying the tip `tip`, keyed by `activity_id`.
#[cfg(test)]
pub(crate) async fn arm_tip_redrive_before_broadcast<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    state_transition: &StateTransition,
    tip: &TipStage,
) -> WalletResult<()> {
    arm_redrive_with_context(
        store,
        id,
        Some(activity_id),
        [0; 32],
        nullifiers,
        state_transition,
        "transfer",
        Some(tip),
        None,
        None,
        0,
        None,
    )
    .await
    .map(drop)
}

/// A transfer paying a tip stages its recipient `tip` in the record's write
/// ([`ShieldedStore::arm_tip_redrive`]); a spend pays a private contact
/// request or a tip, never both.
///
/// Returns the store write guard the record was saved under, so a caller can hand the spend's
/// row to the host before any other writer sees the record.
#[allow(clippy::too_many_arguments)]
pub(super) async fn arm_redrive_with_context<'a, S: ShieldedStore>(
    store: &'a Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    state_transition: &StateTransition,
    operation: &'static str,
    tip: Option<&TipStage>,
    private_contact: Option<PaidContactRequest>,
    payment_started: Option<&PaymentStarted>,
    anchor_recorded_at: u64,
    spend_context: Option<SpendContext>,
) -> WalletResult<tokio::sync::RwLockWriteGuard<'a, S>> {
    use dpp::serialization::PlatformSerializable;

    let activity_id = recorded_activity_id(activity_id, operation)?;
    let st_bytes = state_transition.serialize_to_bytes().map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!(
            "{operation}: the transition does not serialize for its record, so it is not \
             broadcast: {e}"
        ))
    })?;
    let journaled = match private_contact {
        Some(PaidContactRequest::Private(_)) => private_document_entries(state_transition)
            .ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "{operation}: the entries this private contact request payment appends do \
                     not read, so it is not broadcast"
                ))
            })?,
        Some(PaidContactRequest::ThroughKeyExchange(_)) | None => Vec::new(),
    };
    let redrive = PendingRedrive {
        activity_id,
        anchor,
        nullifiers,
        st_bytes,
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context,
        anchor_height: Some(anchor_recorded_at),
    };
    let mut store = store.write().await;
    match (private_contact, tip) {
        (Some(PaidContactRequest::Private(payment)), None) => store.arm_private_contact_payment(
            id,
            redrive,
            payment,
            &journaled,
            anchor_recorded_at,
            payment_started.and_then(PaymentStarted::store_position),
        ),
        (Some(PaidContactRequest::ThroughKeyExchange(pair)), None) => {
            store.arm_key_exchange_request(id, redrive, pair)
        }
        (None, Some(tip)) => store.arm_tip_redrive(id, redrive, tip),
        (None, None) => store.arm_redrive(id, redrive),
        (Some(_), Some(_)) => {
            return Err(PlatformWalletError::ShieldedBuildError(format!(
                "{operation}: a spend pays a private contact request or a tip, not both, so it \
                 is not broadcast"
            )))
        }
    }
    .map_err(|e| {
        PlatformWalletError::ShieldedStoreError(format!(
            "{operation}: the record of this spend could not be saved, so it is not broadcast: \
             {e}"
        ))
    })?;
    if let Some(payment_started) = payment_started {
        payment_started.mark();
    }
    Ok(store)
}

pub(crate) fn discharge_read_back_private_payments<S: ShieldedStore>(
    store: &mut S,
    persister: &WalletPersister,
    wallet_id: WalletId,
) {
    if !persister.settled_or_logged() {
        return;
    }
    let mut kept = Vec::new();
    let mut discharged = Vec::new();
    for commitment in persister.take_read_back_private_entries() {
        match store.discharge_private_payment(wallet_id, &commitment) {
            Ok(_) => discharged.push(commitment),
            Err(e) => {
                warn!(
                    error = %e,
                    "a read-back private payment's journal record was not discharged; retried \
                     later"
                );
                kept.push(commitment);
            }
        }
    }
    persister.note_discharged_private_entries(discharged);
    if !kept.is_empty() {
        persister.note_read_back_private_entries(kept);
    }
}

/// The entries `transition` appends to DashPay's private contact request type, in the order it
/// appends them: the ones a private contact request payment is journaled for. A transition may
/// append to other stores too, and nothing ever reads those entries back from DashPay's, so a
/// record kept for one would never be discharged.
fn private_contact_request_entries(
    transition: &PrivateDocumentCreateFromShieldedPoolTransition,
) -> Vec<&BinaryData> {
    transition
        .targets()
        .into_iter()
        .filter(|target| {
            target.data_contract_id == SystemDataContract::Dashpay.id()
                && target.document_type_name == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
        })
        .flat_map(|target| target.entries.iter())
        .collect()
}

/// The journal's entries of a private contact request payment
/// ([`private_contact_request_entries`]), or `None` when `state_transition` carries none or one
/// too short to hold its commitment.
pub(crate) fn private_document_entries(
    state_transition: &StateTransition,
) -> Option<Vec<PrivatePaymentEntry>> {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
    else {
        return None;
    };
    let commitments = private_document_commitments(state_transition)?;
    Some(
        commitments
            .into_iter()
            .zip(private_contact_request_entries(transition))
            .map(|(commitment, entry)| PrivatePaymentEntry {
                commitment,
                entry_hash: Sha256::digest(entry.as_slice()).into(),
            })
            .collect(),
    )
}

/// Whether `state_transition` appends a key exchange, or a contact request under one: a payment whose
/// block is kept once it settles ([`ShieldedStore::note_key_exchange_settled`]).
pub(in crate::wallet::shielded) fn pays_for_key_exchange(
    state_transition: &StateTransition,
) -> bool {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
    else {
        return false;
    };
    let dashpay_id = SystemDataContract::Dashpay.id();
    transition.targets().iter().any(|target| {
        let type_name: &str = target.document_type_name;
        (target.data_contract_id == key_exchange_contract::ID
            && type_name == KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            || (target.data_contract_id == dashpay_id
                && type_name == PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
    })
}

/// The commitments of [`private_document_entries`].
pub(crate) fn private_document_commitments(
    state_transition: &StateTransition,
) -> Option<Vec<[u8; 32]>> {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(transition) = state_transition
    else {
        return None;
    };
    let entries = private_contact_request_entries(transition);
    if entries.is_empty() {
        return None;
    }
    entries
        .into_iter()
        .map(|entry| {
            entry
                .as_slice()
                .get(..32)
                .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
        })
        .collect()
}

/// Whether an SDK error is Platform's `NullifierAlreadySpentError` — on a RE-broadcast of our own
/// byte-identical transition this means the ORIGINAL broadcast executed: the nullifiers are
/// consumed by the very spend being re-driven, so it is a success signal (the next scan confirms
/// the notes spent), never a failure.
pub(super) fn is_nullifier_already_spent(e: &dash_sdk::Error) -> bool {
    use dpp::consensus::state::state_error::StateError;

    let consensus: Option<&ConsensusError> = match e {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(c)) => Some(c),
        dash_sdk::Error::StateTransitionBroadcastError(b) => b.cause.as_ref(),
        _ => None,
    };
    matches!(
        consensus,
        Some(ConsensusError::StateError(
            StateError::NullifierAlreadySpentError(_)
        ))
    )
}

/// Pure outcome classification for one re-broadcast attempt. Extracted from the redrive loop so the
/// arm ORDER — `AlreadyExecuted` must win over the generic consensus-rejection check, since
/// `NullifierAlreadySpent` is itself a consensus error — is pinned by unit tests without needing a
/// broadcast-mockable network seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RedriveBroadcastOutcome {
    /// Relay accepted the re-broadcast; the next scan detects a landing.
    Accepted,
    /// `NullifierAlreadySpent`: the ORIGINAL broadcast executed — a
    /// success signal, never a failure.
    AlreadyExecuted,
    /// Any other outcome, a consensus verdict included: the original's broadcast was ambiguous, so
    /// a refusal of the re-broadcast does not prove it can never execute.
    Inconclusive,
}

pub(super) fn classify_redrive_broadcast(
    result: &Result<(), dash_sdk::Error>,
) -> RedriveBroadcastOutcome {
    match result {
        Ok(()) => RedriveBroadcastOutcome::Accepted,
        Err(e) if is_nullifier_already_spent(e) => RedriveBroadcastOutcome::AlreadyExecuted,
        Err(_) => RedriveBroadcastOutcome::Inconclusive,
    }
}

/// Count one more re-broadcast of the identity-funded shield recorded under `activity_id`. The
/// count bounds nothing: these are sent on every pass.
async fn count_identity_redrive<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) {
    let mut store = store.write().await;
    let Some(attempts) = store.redrive_attempts(id, activity_id) else {
        return;
    };
    if let Err(e) = store.set_redrive_attempts(id, activity_id, attempts.saturating_add(1)) {
        warn!(
            error = %e,
            "identity redrive: failed to persist the attempt counter"
        );
    }
}

/// What became of asking the host's hook to admit a re-broadcast ([`admit_re_broadcast`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::shielded) enum ReBroadcastAnswer {
    /// The record may be claimed and sent.
    Admitted,
    /// The record is kept as it is for a later pass.
    Refused,
    /// The pass was stopped meanwhile: it sends nothing more, whatever the hook answered.
    Stopped,
}

/// Ask the host's `hook` to admit a re-broadcast of `st_bytes`, the saved spend of `id` recorded
/// under `activity_id` ([`ShieldedDispatch::admit`]). Await it with no store guard held. A stop of
/// the pass (`cancel`) drops an answer still awaited, so a slow host cannot hold up a shutdown.
pub(in crate::wallet::shielded) async fn admit_re_broadcast(
    hook: &dyn ShieldedDispatch,
    id: SubwalletId,
    activity_id: [u8; 32],
    st_bytes: &[u8],
    cancel: &CancellationToken,
) -> ReBroadcastAnswer {
    let admitted = cancel
        .run_until_cancelled(hook.admit(
            id.wallet_id,
            id.account_index,
            activity_id,
            hash_single(st_bytes),
        ))
        .await;
    match admitted {
        Some(Err(refused)) if !cancel.is_cancelled() => {
            debug!(
                reason = %refused,
                "redrive: the host's hook did not admit the re-broadcast; kept for a later pass"
            );
            ReBroadcastAnswer::Refused
        }
        Some(Ok(())) if !cancel.is_cancelled() => ReBroadcastAnswer::Admitted,
        _ => {
            debug!("redrive: pass cancelled while the host's hook was asked");
            ReBroadcastAnswer::Stopped
        }
    }
}

/// The attempt count of `redrive` once one more re-broadcast is claimed at `proven_height`, a
/// proved height of the chain, or `None` while its pace leaves none
/// ([`rebroadcasts_allowed`]).
fn next_redrive_attempt(redrive: &PendingRedrive, proven_height: u64) -> Option<u32> {
    claim_next_rebroadcast(
        u64::from(redrive.attempts),
        rebroadcasts_allowed(redrive.anchor_height, proven_height),
    )
    .map(|attempts| u32::try_from(attempts).unwrap_or(u32::MAX))
}

/// Claim one re-broadcast of `redrive`, durably, from the record as it is now, under the store
/// write lock a never-delivered spend's retirement takes
/// ([`ShieldedStore::retire_undelivered_spend`]): the attempt is counted before the broadcast
/// starts, so a retirement after the claim sees it and refuses. A record retired, armed again with
/// other bytes, or with no attempt left at `proven_height` ([`next_redrive_attempt`]) since
/// `redrive` was read is not claimed, and not broadcast. Returns the attempt count, or `None` when
/// nothing was claimed: a counter that fails to persist claims nothing.
async fn claim_redrive_attempt<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    redrive: &PendingRedrive,
    proven_height: u64,
    may_send: &(dyn Fn() -> bool + Sync),
) -> Option<u32> {
    let mut store = store.write().await;
    if !may_send() {
        debug!("redrive: the account was removed or a transfer of it released; not re-broadcast");
        return None;
    }
    let live = store.pending_redrives(id).ok().and_then(|current| {
        current.into_iter().find_map(|record| {
            if record.activity_id != redrive.activity_id || record.st_bytes != redrive.st_bytes {
                return None;
            }
            let attempts = next_redrive_attempt(&record, proven_height)?;
            Some((record, attempts))
        })
    });
    let Some((live, attempts)) = live else {
        debug!("redrive: the record was retired or changed since it was read; not re-broadcast");
        return None;
    };
    if let Some(context) = &live.spend_context {
        if !recovery_context_holds(sdk, context, live.nullifiers.len(), live.st_bytes.len()) {
            warn!(
                saved = ?context,
                "redrive: the context the spend was priced in stopped holding while the claim \
                 waited; claiming no attempt and keeping the record"
            );
            return None;
        }
    }
    match store.set_redrive_attempts(id, &redrive.activity_id, attempts) {
        Ok(true) => Some(attempts),
        Ok(false) => None,
        Err(e) => {
            warn!(
                error = %e,
                "redrive: the attempt could not be counted, so it is not re-broadcast; the next \
                 pass retries"
            );
            None
        }
    }
}

/// Re-broadcast every unresolved ShieldFromIdentity transition for `wallet_id`. These records have
/// no nullifiers or spending anchor, so they must not depend on the note-spend stranded-release
/// pass. Exact-byte retries on every pass are safe, without the pace note spends keep:
/// the fixed identity nonce prevents the same transition from debiting twice, while continuing
/// retries lets a wallet recover after switching away from a failing endpoint.
pub(in crate::wallet::shielded) async fn redrive_pending_identity_shields<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    cancel: &CancellationToken,
) {
    use dpp::serialization::PlatformDeserializableTrusted;
    use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;

    let redrives = match store.read().await.pending_redrives_for_wallet(wallet_id) {
        Ok(redrives) => redrives,
        Err(e) => {
            warn!(error = %e, "identity redrive: guard lookup failed");
            return;
        }
    };
    for (id, redrive) in redrives {
        if cancel.is_cancelled() {
            debug!("identity redrive: pass cancelled; remaining guards wait for the next pass");
            return;
        }
        if !redrive.nullifiers.is_empty()
            || redrive.identity_nonce_finalized
            || redrive.identity_user_abandoned
        {
            continue;
        }
        let state_transition =
            match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
                Ok(state_transition @ StateTransition::ShieldFromIdentity(_)) => state_transition,
                _ => {
                    warn!("identity redrive: unreadable debit; retaining its retry guard");
                    continue;
                }
            };
        let StateTransition::ShieldFromIdentity(identity_transition) = &state_transition else {
            continue;
        };
        let Some(fetched) = cancel
            .run_until_cancelled(IdentityNonceFetcher::fetch(
                sdk,
                identity_transition.identity_id(),
            ))
            .await
        else {
            debug!("identity redrive: pass cancelled during the nonce read");
            return;
        };
        if let Ok(fetched) = fetched {
            let result = {
                let mut store = store.write().await;
                reconcile_identity_shield_nonce(
                    &mut *store,
                    id,
                    redrive.activity_id,
                    fetched.map(|fetcher| fetcher.0),
                    identity_transition.nonce(),
                )
            };
            match result {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    warn!(error = %e, "identity redrive: could not persist nonce finality");
                    continue;
                }
            }
        }
        // A refusal by the protocol gate sends nothing: do not count it. Checked
        // before the live-record check below, so a Stop Retrying that lands while
        // the check waits on the network is seen before anything is sent.
        match cancel
            .run_until_cancelled(
                sdk.ensure_protocol_requirement(shield_from_identity_requirement()),
            )
            .await
        {
            None => {
                debug!("identity redrive: pass cancelled during the protocol check");
                return;
            }
            Some(Err(e)) => {
                debug!(
                    error = %e,
                    "identity redrive: cannot be sent at this protocol version; not counted"
                );
                continue;
            }
            Some(Ok(())) => {}
        }

        // A host recovery decision may have archived this snapshot while the
        // nonce request or the protocol check was in flight. Do not initiate a
        // new broadcast from it.
        // Already submitted network requests cannot be cancelled by this check.
        let still_active = store
            .read()
            .await
            .pending_redrives(id)
            .map(|current| {
                current.iter().any(|record| {
                    record.activity_id == redrive.activity_id
                        && record.st_bytes == redrive.st_bytes
                        && !record.identity_user_abandoned
                        && !record.identity_nonce_finalized
                })
            })
            .unwrap_or(false);
        if !still_active {
            continue;
        }
        if cancel.is_cancelled() {
            debug!("identity redrive: pass cancelled before the re-broadcast");
            return;
        }
        if let Err(e) = state_transition.broadcast(sdk, None).await {
            debug!(error = %e, "identity redrive: original payment remains pending");
        }
        count_identity_redrive(store, id, &redrive.activity_id).await;
    }
}

/// After spent-note reconciliation, relay identical saved bytes while `recorded`, the recorded
/// anchor set proved at `proven_height`, holds their anchor: on the first few passes, then once per
/// stretch of blocks ([`rebroadcasts_allowed`]), so that a spend refused for a reason that ends
/// later still lands. Every attempt counts, whatever the node answers; an already-spent nullifier
/// awaits the next scan. Another node's refusal cannot disprove earlier delivery. Neither pruning
/// nor a refusal releases notes here: the prune backstop owns release.
///
/// With a host hook set (`dispatch`), each re-broadcast first awaits [`ShieldedDispatch::admit`],
/// with no store guard held, before its attempt is claimed. A refusal skips the record for this
/// pass: it stays saved, its attempt count is unchanged and its notes stay reserved.
///
/// `may_send` says whether the pass may still send for the account ([`EpochWatch::may_send_again`]).
/// It is asked when an attempt is claimed and right before every sending, so once a removal or a
/// release has returned no sending starts.
///
/// [`EpochWatch::may_send_again`]: super::super::sync::EpochWatch::may_send_again
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet::shielded) async fn redrive_pending_spends<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    dispatch: Option<&dyn ShieldedDispatch>,
    id: SubwalletId,
    recorded: &std::collections::HashSet<[u8; 32]>,
    proven_height: u64,
    may_send: &(dyn Fn() -> bool + Sync),
    cancel: &CancellationToken,
) {
    use dpp::serialization::PlatformDeserializableTrusted;

    let redrives = match store.read().await.pending_redrives(id) {
        Ok(r) => r,
        Err(e) => {
            warn!(
                error = %e,
                "redrive: pending_redrives failed; skipping subwallet"
            );
            return;
        }
    };
    for redrive in redrives {
        if cancel.is_cancelled() {
            debug!("redrive: pass cancelled; remaining records wait for the next pass");
            return;
        }
        if redrive.nullifiers.is_empty() {
            continue;
        }
        // The user released its hold and may have paid again: it is kept for a proof to settle,
        // and not sent again.
        if redrive.is_released() {
            continue;
        }
        if !recorded.contains(&redrive.anchor)
            || next_redrive_attempt(&redrive, proven_height).is_none()
        {
            continue;
        }
        if let Some(context) = &redrive.spend_context {
            if !recovery_context_holds(
                sdk,
                context,
                redrive.nullifiers.len(),
                redrive.st_bytes.len(),
            ) {
                warn!(
                    saved = ?context,
                    "redrive: the context the spend was priced in no longer holds; keeping the \
                     record without re-broadcasting it"
                );
                continue;
            }
        }
        let st = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(st) => st,
            Err(e) => {
                warn!(
                    error = %e,
                    "redrive: stored transition failed to deserialize; keeping the record \
                     without re-broadcasting it (the prune backstop still frees the notes)"
                );
                continue;
            }
        };
        // Older creation records lack the original quote. Keep them for
        // reconciliation or anchor expiry instead of guessing the payout.
        if redrive.spend_context.is_none()
            && matches!(
                &st,
                StateTransition::IdentityCreateFromShieldedPool(_)
                    | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            )
        {
            continue;
        }
        // A kind the network or this SDK does not run yet is refused by the broadcast
        // gate without being sent; check it before claiming an attempt, so local
        // refusals do not use up the record's budget.
        if let Some(requirement) = transition_protocol_requirement(&st) {
            match cancel
                .run_until_cancelled(sdk.ensure_protocol_requirement(requirement))
                .await
            {
                None => {
                    debug!("redrive: pass cancelled during the protocol check");
                    return;
                }
                Some(Err(e)) => {
                    debug!(
                        error = %e,
                        "redrive: the transition cannot be sent at this protocol version; \
                         no attempt claimed"
                    );
                    continue;
                }
                Some(Ok(())) => {}
            }
        }
        if let Some(hook) = dispatch {
            match admit_re_broadcast(hook, id, redrive.activity_id, &redrive.st_bytes, cancel).await
            {
                ReBroadcastAnswer::Admitted => {}
                ReBroadcastAnswer::Refused => continue,
                ReBroadcastAnswer::Stopped => return,
            }
        }
        let Some(attempts) =
            claim_redrive_attempt(sdk, store, id, &redrive, proven_height, may_send).await
        else {
            continue;
        };
        let broadcast_result = match broadcast_tracking_delivery_checked(sdk, &st, None, || {
            // A removal or a release that returned since the claim: nothing more is sent.
            if !may_send() {
                return Err(());
            }
            match &redrive.spend_context {
                Some(context)
                    if !recovery_context_holds(
                        sdk,
                        context,
                        redrive.nullifiers.len(),
                        redrive.st_bytes.len(),
                    ) =>
                {
                    Err(())
                }
                _ => Ok(()),
            }
        })
        .await
        .map(|broadcast| broadcast.delivery)
        {
            Ok(BroadcastDelivery::Admitted) => Ok(()),
            Ok(BroadcastDelivery::MaybeDelivered(e) | BroadcastDelivery::NeverDelivered(e)) => {
                Err(e)
            }
            Err(stopped) => {
                warn!(
                    saved = ?redrive.spend_context,
                    may_have_been_delivered = stopped.may_have_been_delivered,
                    "redrive: the account was removed, a transfer of it released, or the context \
                     the spend was priced in stopped holding before a dispatch; not sending it \
                     again, keeping the record and its notes (an earlier dispatch, if any, may \
                     have been delivered)"
                );
                continue;
            }
        };
        let err_display = broadcast_result
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        match classify_redrive_broadcast(&broadcast_result) {
            RedriveBroadcastOutcome::Accepted => {
                info!(
                    attempts,
                    proven_height,
                    "redrive: re-broadcast accepted; the next scan detects the landing"
                );
            }
            RedriveBroadcastOutcome::AlreadyExecuted => {
                // Success signal, but the attempt still counts: the scan
                // normally confirms the landing and drops the record, and
                // if it lags, this arm must not re-broadcast on every pass.
                // The pace leaves the record to the scan / prune passes to
                // settle.
                info!(
                    attempts,
                    proven_height,
                    "redrive: transition already executed on-chain; the next scan confirms \
                     the notes spent"
                );
            }
            RedriveBroadcastOutcome::Inconclusive => {
                debug!(
                    attempts,
                    proven_height,
                    error = %err_display,
                    "redrive: re-broadcast inconclusive"
                );
            }
        }
    }
}

/// How [`broadcast_shielded_spend_waited`] waits for an already-broadcast
/// spend's result, mirroring the verifier's classification of the family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::shielded) enum SpendResultWait {
    /// The family is classified execution-proving (transfer, unshield,
    /// withdrawal): a snapshot outcome is an error.
    ExecutionProved,
    /// The proof only authenticates the affected keys' state at the proof's block (identity top-up:
    /// the spent nullifiers are shared with any competing spend of the same notes and the credited
    /// identity's balance is a snapshot).
    AffectedState,
}

/// A failed note-consuming spend: the error it reports, and whether its transition never left the
/// wallet. Every failure before the broadcast, except a refusal by the host's hook or a failure to
/// reach it, and every one after a dispatch that may have reached a node, is built from its error
/// alone ([`From`]), with `never_delivered` false.
pub(in crate::wallet::shielded) struct SpendFailure {
    pub(in crate::wallet::shielded) error: PlatformWalletError,
    /// Nothing holds the transition's bytes but the wallet, so the spend can execute only if the
    /// wallet sends it: the broadcast proved nothing was delivered
    /// ([`BroadcastDelivery::NeverDelivered`]), or the host's hook refused the spend before its
    /// broadcast ([`await_dispatch`]).
    pub(in crate::wallet::shielded) never_delivered: bool,
}

impl From<PlatformWalletError> for SpendFailure {
    fn from(error: PlatformWalletError) -> Self {
        Self {
            error,
            never_delivered: false,
        }
    }
}

/// Check dispatch eligibility before each attempt. A refusal before any delivery retires the
/// saved spend and releases its notes. Once a send might have reached a node, even a later
/// rejection or consensus wait error leaves the spend unconfirmed. Keep reservations and the
/// saved transition for scan, redrive or anchor pruning.
///
/// A refusal of the only dispatch ends the call without the result wait and is reported with its
/// consensus error ([`TrackedBroadcast::refusal`]).
///
/// The result comes with what its wait established ([`TypedWaitResult`]).
pub(in crate::wallet::shielded) async fn broadcast_shielded_spend_waited(
    sdk: &Arc<dash_sdk::Sdk>,
    state_transition: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
    still_dispatchable: impl FnMut() -> WalletResult<()>,
) -> Result<TypedWaitResult<StateTransitionProofResult>, SpendFailure> {
    let TrackedBroadcast { delivery, refusal } =
        match broadcast_tracking_delivery_checked(sdk, state_transition, None, still_dispatchable)
            .await
        {
            Ok(broadcast) => broadcast,
            Err(stopped) if !stopped.may_have_been_delivered => {
                return Err(SpendFailure {
                    error: stopped.error,
                    never_delivered: true,
                });
            }
            Err(stopped) => {
                warn!(
                    operation,
                    error = %stopped.error,
                    "Shielded spend not dispatched again: its context no longer holds, and an \
                     earlier dispatch may have been delivered"
                );
                return Err(SpendFailure::from(
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation,
                        reason: format!(
                            "a later dispatch was not sent because its context no longer \
                             holds ({}), and an earlier one may have been delivered",
                            stopped.error
                        ),
                        refusal: None,
                    },
                ));
            }
        };
    let broadcast_answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(SpendFailure {
                error: definite_broadcast_failure(&e),
                never_delivered: true,
            });
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            if let Some(refusal) = refusal {
                warn!(
                    operation,
                    code = refusal.code(),
                    error = %refusal,
                    "Shielded spend refused by the node it was sent to; leaving the note \
                     reservations in place"
                );
                return Err(SpendFailure::from(
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation,
                        reason: node_refusal_reason(&refusal, &refusal),
                        refusal: Some(refusal),
                    },
                ));
            }
            warn!(
                operation,
                error = %e,
                "Shielded spend broadcast may have been delivered; falling through to the \
                 result wait"
            );
            Some(e)
        }
    };

    let waited = match wait {
        SpendResultWait::ExecutionProved => {
            state_transition
                .wait_for_response_with_wait_result::<StateTransitionProofResult>(sdk, None)
                .await
        }
        SpendResultWait::AffectedState => {
            state_transition
                .wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(sdk, None)
                .await
        }
    };
    waited
        .map_err(|wait_err| {
            classify_spend_wait_failure(operation, &wait_err, broadcast_answer.as_ref())
        })
        .map_err(SpendFailure::from)
}

/// The `reason` of an unconfirmed outcome a node's `refusal` explains, `detail` wording it.
pub(super) fn node_refusal_reason(refusal: &ConsensusError, detail: impl Display) -> String {
    format!(
        "the node it was sent to refused it (consensus error {}): {detail}",
        refusal.code()
    )
}

/// The error a spend whose transition never left the wallet ([`BroadcastDelivery::NeverDelivered`],
/// refused before anything was sent) is reported as: a failed broadcast. Its notes are released.
/// Every broadcast that reached an endpoint waits for its result instead, and reads as unconfirmed
/// when that wait fails.
pub(super) fn definite_broadcast_failure(e: &dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::ShieldedBroadcastFailed(e.to_string())
}

/// `broadcast_answer` is what the last dispatch answered when none was admitted.
pub(super) fn classify_spend_wait_failure(
    operation: &'static str,
    wait_err: &dash_sdk::Error,
    broadcast_answer: Option<&dash_sdk::Error>,
) -> PlatformWalletError {
    warn!(
        operation,
        error = %wait_err,
        rejected = carries_consensus_rejection(wait_err),
        "Shielded spend broadcast but its result is unconfirmed; leaving the note reservations \
         in place"
    );
    PlatformWalletError::ShieldedSpendUnconfirmed {
        operation,
        reason: match broadcast_answer {
            Some(answer) => format!("{wait_err}; its broadcast answered: {answer}"),
            None => wait_err.to_string(),
        },
        refusal: None,
    }
}
