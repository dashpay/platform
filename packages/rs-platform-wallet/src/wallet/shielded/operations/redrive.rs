//! Durable redrive arming, classified broadcast, failed-spend settlement,
//! sync-time redrive passes, and private-payment journal helpers.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::broadcast::{
    shield_from_identity_requirement, transition_protocol_requirement, BroadcastStateTransition,
};
use dash_sdk::platform::{Fetch, ProtocolRequirement};
use dash_sdk::query_types::IdentityNonceFetcher;
use dash_sdk::Sdk;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::super::activity::{ShieldedActivityEntry, ShieldedActivityStatus};
use super::super::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, ShieldedNote, ShieldedStore,
    SpendContext, SubwalletId,
};
use super::reservation::{
    arm_pending_release, recovery_context_holds, DispatchCheck, NoteReservation,
};
use super::shield_in::reconcile_identity_shield_nonce;
use super::{extract_consensus_error, record_activity_status, ActivityRef};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery_checked, carries_consensus_rejection, BroadcastDelivery,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::PaymentStarted;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

pub(in crate::wallet::shielded) const MAX_REDRIVE_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::shielded) enum SpendResultWait {
    ExecutionProved,
    AffectedState,
}

pub(in crate::wallet::shielded) struct SpendFailure {
    pub(in crate::wallet::shielded) error: PlatformWalletError,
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

pub(super) struct PendingSpend<'a, S: ShieldedStore> {
    pub(super) store: &'a Arc<RwLock<S>>,
    pub(super) id: SubwalletId,
    pub(super) pending_entry: &'a Option<ShieldedActivityEntry>,
    pub(super) anchor: [u8; 32],
    pub(super) anchor_height: u64,
    pub(super) notes: &'a [ShieldedNote],
}

pub(super) async fn broadcast_shielded_spend_with_redrive_with_metadata<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    check: &DispatchCheck<'_>,
    spend: PendingSpend<'_, S>,
    reservation: &mut NoteReservation<S>,
    st: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
) -> Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure> {
    save_spend_then_broadcast(
        spend,
        reservation,
        st,
        operation,
        Some(check.spend_context()),
        || check.ensure_holds(),
        || broadcast_shielded_spend_classified(sdk, st, operation, wait, || check.ensure_holds()),
    )
    .await
}

pub(super) async fn save_spend_then_broadcast<S: ShieldedStore, R, B, Fut, T>(
    spend: PendingSpend<'_, S>,
    reservation: &mut NoteReservation<S>,
    st: &StateTransition,
    operation: &'static str,
    context: Option<SpendContext>,
    still_dispatchable: R,
    broadcast: B,
) -> Result<T, SpendFailure>
where
    R: FnOnce() -> Result<(), PlatformWalletError>,
    B: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, SpendFailure>>,
{
    arm_pending_release(
        spend.store,
        spend.id,
        spend.anchor,
        spend.anchor_height,
        spend.pending_entry,
        spend.notes,
    )
    .await?;
    let aid = spend.pending_entry.as_ref().map(|e| e.id);
    let nfs = spend.notes.iter().map(|n| n.nullifier).collect();
    arm_redrive_inner(
        spend.store,
        spend.id,
        aid,
        spend.anchor,
        nfs,
        st,
        operation,
        None,
        None,
        spend.anchor_height,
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
    broadcast().await
}

pub(super) async fn retire_undelivered_or_unconfirmed<S: ShieldedStore>(
    pending_entry: &Option<ShieldedActivityEntry>,
    mut reservation: NoteReservation<S>,
    commitments: &[[u8; 32]],
    operation: &'static str,
    error: &PlatformWalletError,
) -> Result<(), PlatformWalletError> {
    let retired = match pending_entry.as_ref().map(|e| e.id) {
        Some(aid) => reservation.retire_undelivered(&aid, commitments).await,
        None => {
            reservation.hand_over();
            false
        }
    };
    if retired {
        return Ok(());
    }
    Err(PlatformWalletError::ShieldedSpendUnconfirmed {
        operation,
        reason: format!(
            "its broadcast was refused before delivery ({error}), but its saved \
             transition was claimed for a re-broadcast or could not be retired"
        ),
    })
}

pub(super) async fn settle_failed_spend<S: ShieldedStore>(
    target: ActivityRef<'_, S>,
    pending_entry: &Option<ShieldedActivityEntry>,
    reservation: NoteReservation<S>,
    operation: &'static str,
    failure: SpendFailure,
) -> PlatformWalletError {
    let SpendFailure {
        error,
        never_delivered,
    } = failure;
    if never_delivered {
        if let Err(u) =
            retire_undelivered_or_unconfirmed(pending_entry, reservation, &[], operation, &error)
                .await
        {
            return u;
        }
        record_activity_status(target, pending_entry, ShieldedActivityStatus::Failed, None).await;
        return error;
    }
    if reservation.handed_over {
        return match error {
            kept @ (PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
            | PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }) => kept,
            other => {
                warn!(account = target.id.account_index, operation, cause = ?other, "spend ended with record saved; reporting unconfirmed");
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation,
                    reason: other.to_string(),
                }
            }
        };
    }
    record_activity_status(target, pending_entry, ShieldedActivityStatus::Failed, None).await;
    reservation.cancel().await;
    error
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn arm_redrive_before_broadcast<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    state_transition: &StateTransition,
    operation: &'static str,
    private_contact: Option<PrivateContactPayment>,
    payment_started: Option<&PaymentStarted>,
    anchor_recorded_at: u64,
) -> Result<(), PlatformWalletError> {
    arm_redrive_inner(
        store,
        id,
        activity_id,
        anchor,
        nullifiers,
        state_transition,
        operation,
        private_contact,
        payment_started,
        anchor_recorded_at,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn arm_redrive_inner<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    activity_id: Option<[u8; 32]>,
    anchor: [u8; 32],
    nullifiers: Vec<[u8; 32]>,
    st: &StateTransition,
    operation: &'static str,
    private_contact: Option<PrivateContactPayment>,
    payment_started: Option<&PaymentStarted>,
    anchor_recorded_at: u64,
    spend_context: Option<SpendContext>,
) -> Result<(), PlatformWalletError> {
    let activity_id = activity_id.ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "{operation}: no activity entry keys the record of this spend, so it is not broadcast"
        ))
    })?;
    let st_bytes = st.serialize_to_bytes().map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("{operation}: the transition does not serialize for its record, so it is not broadcast: {e}"))
    })?;
    let journal = match private_contact {
        Some(pay) => Some((pay, private_document_entries(st).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!("{operation}: the entries this private contact request payment appends do not read, so it is not broadcast"))
        })?)),
        None => None,
    };
    let rec = PendingRedrive {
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
    let mut g = store.write().await;
    let res = match journal {
        Some((pay, entries)) => g.arm_private_contact_payment(
            id,
            rec,
            pay,
            &entries,
            anchor_recorded_at,
            payment_started.and_then(PaymentStarted::store_position),
        ),
        None => g.arm_redrive(id, rec),
    };
    res.map_err(|e| {
        PlatformWalletError::ShieldedStoreError(format!(
            "{operation}: the record of this spend could not be saved, so it is not broadcast: {e}"
        ))
    })?;
    if let Some(ps) = payment_started {
        ps.mark();
    }
    Ok(())
}

pub(crate) fn discharge_read_back_private_payments<S: ShieldedStore>(
    store: &mut S,
    persister: &WalletPersister,
    wallet_id: WalletId,
) {
    let (mut kept, mut discharged) = (Vec::new(), Vec::new());
    for cm in persister.take_read_back_private_entries() {
        match store.discharge_private_payment(wallet_id, &cm) {
            Ok(_) => discharged.push(cm),
            Err(e) => {
                warn!(error = %e, "private payment journal discharge failed; retried later");
                kept.push(cm);
            }
        }
    }
    persister.note_discharged_private_entries(discharged);
    if !kept.is_empty() {
        persister.note_read_back_private_entries(kept);
    }
}

pub(crate) fn private_document_entries(st: &StateTransition) -> Option<Vec<PrivatePaymentEntry>> {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(t) = st else {
        return None;
    };
    let cms = private_document_commitments(st)?;
    Some(
        cms.into_iter()
            .zip(t.entries())
            .map(|(commitment, e)| PrivatePaymentEntry {
                commitment,
                entry_hash: Sha256::digest(e.as_slice()).into(),
            })
            .collect(),
    )
}

pub(crate) fn private_document_commitments(st: &StateTransition) -> Option<Vec<[u8; 32]>> {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(t) = st else {
        return None;
    };
    if t.entries().is_empty() {
        return None;
    }
    t.entries()
        .iter()
        .map(|e| e.as_slice().get(..32).and_then(|c| c.try_into().ok()))
        .collect()
}

fn is_nullifier_already_spent(e: &dash_sdk::Error) -> bool {
    matches!(
        extract_consensus_error(e),
        Some(ConsensusError::StateError(
            StateError::NullifierAlreadySpentError(_)
        ))
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedriveBroadcastOutcome {
    Accepted,
    AlreadyExecuted,
    Inconclusive,
}

fn classify_redrive_broadcast(result: &Result<(), dash_sdk::Error>) -> RedriveBroadcastOutcome {
    match result {
        Ok(()) => RedriveBroadcastOutcome::Accepted,
        Err(e) if is_nullifier_already_spent(e) => RedriveBroadcastOutcome::AlreadyExecuted,
        Err(_) => RedriveBroadcastOutcome::Inconclusive,
    }
}

enum RedriveProtocolGate {
    Allowed,
    Skip,
    Cancelled,
}

async fn check_redrive_protocol(
    sdk: &Arc<Sdk>,
    cancel: &CancellationToken,
    req: ProtocolRequirement,
    label: &str,
) -> RedriveProtocolGate {
    match cancel
        .run_until_cancelled(sdk.ensure_protocol_requirement(req))
        .await
    {
        None => RedriveProtocolGate::Cancelled,
        Some(Err(e)) => {
            debug!(error = %e, "{label}: protocol version unsupported; no attempt counted");
            RedriveProtocolGate::Skip
        }
        Some(Ok(())) => RedriveProtocolGate::Allowed,
    }
}

async fn claim_redrive_attempt<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    redrive: &PendingRedrive,
) -> Option<u32> {
    let mut g = store.write().await;
    let live = g.pending_redrives(id).ok()?.into_iter().find(|r| {
        r.activity_id == redrive.activity_id
            && r.st_bytes == redrive.st_bytes
            && r.attempts < MAX_REDRIVE_ATTEMPTS
    })?;
    if live
        .spend_context
        .as_ref()
        .is_some_and(|c| !recovery_context_holds(sdk, c, live.nullifiers.len()))
    {
        warn!(saved = ?live.spend_context, "redrive: context moved while claim waited; keeping record");
        return None;
    }
    match g.bump_redrive_attempts(id, &redrive.activity_id) {
        Ok(n) if n > 0 => Some(n),
        Ok(_) => None,
        Err(e) => {
            warn!(error = %e, "redrive: attempt count write failed; skipping");
            None
        }
    }
}

pub(in crate::wallet::shielded) async fn redrive_pending_identity_shields<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    wallet_id: WalletId,
    cancel: &CancellationToken,
) {
    let Ok(redrives) = store.read().await.pending_redrives_for_wallet(wallet_id) else {
        warn!("identity redrive: guard lookup failed");
        return;
    };
    for (id, r) in redrives {
        if cancel.is_cancelled() {
            return;
        }
        if !r.nullifiers.is_empty() || r.identity_nonce_finalized || r.identity_user_abandoned {
            continue;
        }
        let Ok(st @ StateTransition::ShieldFromIdentity(_)) =
            StateTransition::deserialize_from_bytes_trusted(&r.st_bytes)
        else {
            warn!("identity redrive: unreadable debit; retaining guard");
            continue;
        };
        let StateTransition::ShieldFromIdentity(t) = &st else {
            continue;
        };
        let Some(fetched) = cancel
            .run_until_cancelled(IdentityNonceFetcher::fetch(sdk, t.identity_id()))
            .await
        else {
            return;
        };
        if let Ok(fetched) = fetched {
            match reconcile_identity_shield_nonce(
                &mut *store.write().await,
                id,
                r.activity_id,
                fetched.map(|f| f.0),
                t.nonce(),
            ) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    warn!(error = %e, "identity redrive: could not persist nonce finality");
                    continue;
                }
            }
        }
        match check_redrive_protocol(
            sdk,
            cancel,
            shield_from_identity_requirement(),
            "identity redrive",
        )
        .await
        {
            RedriveProtocolGate::Cancelled => return,
            RedriveProtocolGate::Skip => continue,
            RedriveProtocolGate::Allowed => {}
        }
        let active = store.read().await.pending_redrives(id).is_ok_and(|cur| {
            cur.iter().any(|x| {
                x.activity_id == r.activity_id
                    && x.st_bytes == r.st_bytes
                    && !x.identity_user_abandoned
                    && !x.identity_nonce_finalized
            })
        });
        if !active {
            continue;
        }
        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = st.broadcast(sdk, None).await {
            debug!(error = %e, "identity redrive: payment remains pending");
        }
        if let Err(e) = store
            .write()
            .await
            .bump_redrive_attempts(id, &r.activity_id)
        {
            warn!(error = %e, "redrive: attempt persist failed");
        }
    }
}

pub(in crate::wallet::shielded) async fn redrive_pending_spends<S: ShieldedStore>(
    sdk: &Arc<Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    recorded: &HashSet<[u8; 32]>,
    cancel: &CancellationToken,
) {
    let Ok(redrives) = store.read().await.pending_redrives(id) else {
        warn!("redrive: pending_redrives failed; skipping subwallet");
        return;
    };
    for r in redrives {
        if cancel.is_cancelled() {
            return;
        }
        if r.nullifiers.is_empty()
            || !recorded.contains(&r.anchor)
            || r.attempts >= MAX_REDRIVE_ATTEMPTS
        {
            continue;
        }
        if r.spend_context
            .as_ref()
            .is_some_and(|c| !recovery_context_holds(sdk, c, r.nullifiers.len()))
        {
            warn!(saved = ?r.spend_context, "redrive: spend context moved; keeping record");
            continue;
        }
        let Ok(st) = StateTransition::deserialize_from_bytes_trusted(&r.st_bytes) else {
            warn!("redrive: stored transition failed to deserialize; keeping record");
            continue;
        };
        if let Some(req) = transition_protocol_requirement(&st) {
            match check_redrive_protocol(sdk, cancel, req, "redrive").await {
                RedriveProtocolGate::Cancelled => return,
                RedriveProtocolGate::Skip => continue,
                RedriveProtocolGate::Allowed => {}
            }
        }
        let Some(attempts) = claim_redrive_attempt(sdk, store, id, &r).await else {
            continue;
        };
        let gate = || match &r.spend_context {
            Some(c) if !recovery_context_holds(sdk, c, r.nullifiers.len()) => Err(()),
            _ => Ok(()),
        };
        let res = match broadcast_tracking_delivery_checked(sdk, &st, None, gate).await {
            Ok(BroadcastDelivery::Admitted) => Ok(()),
            Ok(BroadcastDelivery::MaybeDelivered(e) | BroadcastDelivery::NeverDelivered(e)) => {
                Err(e)
            }
            Err(s) => {
                warn!(saved = ?r.spend_context, may_have_been_delivered = s.may_have_been_delivered, "redrive: context moved before dispatch");
                continue;
            }
        };
        match classify_redrive_broadcast(&res) {
            RedriveBroadcastOutcome::Accepted => {
                info!(attempts, max = MAX_REDRIVE_ATTEMPTS, "redrive: accepted")
            }
            RedriveBroadcastOutcome::AlreadyExecuted => info!(
                attempts,
                max = MAX_REDRIVE_ATTEMPTS,
                "redrive: already executed"
            ),
            RedriveBroadcastOutcome::Inconclusive => {
                debug!(attempts, max = MAX_REDRIVE_ATTEMPTS, error = ?res.err(), "redrive: inconclusive")
            }
        }
    }
}

pub(in crate::wallet::shielded) async fn broadcast_shielded_spend_classified(
    sdk: &Arc<Sdk>,
    state_transition: &StateTransition,
    operation: &'static str,
    wait: SpendResultWait,
    still_dispatchable: impl FnMut() -> Result<(), PlatformWalletError>,
) -> Result<(StateTransitionProofResult, ResponseMetadata), SpendFailure> {
    let delivery = match broadcast_tracking_delivery_checked(
        sdk,
        state_transition,
        None,
        still_dispatchable,
    )
    .await
    {
        Ok(d) => d,
        Err(s) if !s.may_have_been_delivered => {
            return Err(SpendFailure {
                error: s.error,
                never_delivered: true,
            })
        }
        Err(s) => {
            warn!(operation, error = %s.error, "spend not re-dispatched after possible delivery");
            let reason = format!("a later dispatch was not sent because its context no longer holds ({}), and an earlier one may have been delivered", s.error);
            return Err(PlatformWalletError::ShieldedSpendUnconfirmed { operation, reason }.into());
        }
    };
    match delivery {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(SpendFailure {
                error: definite_broadcast_failure(&e),
                never_delivered: true,
            })
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            warn!(operation, error = %e, "spend may have been delivered; waiting")
        }
    }
    let waited = match wait {
        SpendResultWait::ExecutionProved => {
            state_transition
                .wait_for_response_with_metadata::<StateTransitionProofResult>(sdk, None)
                .await
        }
        SpendResultWait::AffectedState => {
            state_transition
                .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(sdk, None)
                .await
        }
    };
    waited
        .map_err(|e| classify_spend_wait_failure(operation, &e))
        .map_err(SpendFailure::from)
}

pub(super) fn definite_broadcast_failure(e: &dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::ShieldedBroadcastFailed(e.to_string())
}

fn classify_spend_wait_failure(
    operation: &'static str,
    e: &dash_sdk::Error,
) -> PlatformWalletError {
    warn!(operation, error = %e, rejected = carries_consensus_rejection(e), "spend unconfirmed; keeping reservations");
    PlatformWalletError::ShieldedSpendUnconfirmed {
        operation,
        reason: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use dash_sdk::dapi_grpc::tonic::Code;
    use dash_sdk::SdkBuilder;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::decode::ProtocolVersionParsingError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::consensus::state::shielded::NullifierAlreadySpentError;
    use dpp::prelude::Identifier;
    use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
    use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
    use dpp::version::feature_initial_protocol_versions::IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
    use dpp::version::PlatformVersion as Pv;
    use dpp::ProtocolError;
    use futures::FutureExt;

    use super::*;
    use crate::broadcast_outcome::test_sdks::sdk_without_addresses;
    use crate::broadcast_outcome::{broadcast_was_refused, spend_broadcast_dispatches};
    use crate::error::PlatformWalletError as E;
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
    use crate::wallet::shielded::activity::ShieldedActivityStatus as St;
    use crate::wallet::shielded::file_store::FileBackedShieldedStore;
    use crate::wallet::shielded::note_selection::{ShieldedFeeKind, SPEND_MIN_ACTIONS};
    use crate::wallet::shielded::operations::spend_out::{
        broadcast_identity_create_with_redrive, identity_create_failure, IDENTITY_CREATE_OPERATION,
    };
    use crate::wallet::shielded::operations::test_helpers::{
        bcast_err, credit_note, disk_redrives, dummy_action, grpc_err, identity_shield_transition,
        nd_fail, pending_spend_entry, redrives, refuse_record_saves, req_count, reserve_base,
        row_status, sdk_at, td, unc, unspent_len, wait_unspent,
    };
    use crate::wallet::shielded::store::InMemoryShieldedStore;
    use crate::wallet::shielded::test_kit::{open_file_store, redrive};

    const ANCHOR: [u8; 32] = [0x6E; 32];
    const ANCHOR_H: u64 = 5;
    const CREATED: [u8; 32] = [0x33; 32];

    fn spend_note() -> ShieldedNote {
        credit_note(0, 1_000_000_000_000, 0x5C)
    }

    #[derive(Clone, Copy)]
    enum PathKind {
        Shared,
        IdentityCreate,
    }

    impl PathKind {
        fn st(self) -> StateTransition {
            let a = dummy_action([1; 32]);
            match self {
                Self::Shared => ShieldedTransferTransitionV0 {
                    actions: vec![a.clone(), a],
                    value_balance: 1_000,
                    anchor: ANCHOR,
                    proof: vec![8; 64],
                    binding_signature: [9; 64],
                }
                .into(),
                Self::IdentityCreate => IdentityCreateFromShieldedPoolTransitionV0 {
                    public_keys: vec![],
                    denomination: 1_000_000,
                    actions: vec![a.clone(), a],
                    anchor: ANCHOR,
                    proof: vec![8; 64],
                    binding_signature: [9; 64],
                    send_to_address_on_creation_failure: PlatformAddress::P2pkh([7; 20]),
                    identity_id: Identifier::from(CREATED),
                }
                .into(),
            }
        }

        async fn broadcast(
            self,
            sdk: &Arc<Sdk>,
            sp: &mut Reserved,
            id: SubwalletId,
        ) -> Result<(), SpendFailure> {
            let st = self.st();
            let fee = ShieldedFeeKind::Base
                .compute(sp.notes.len().max(SPEND_MIN_ACTIONS), sdk.version())
                .unwrap();
            let check = DispatchCheck {
                sdk,
                platform_version: sdk.version(),
                fee_kind: ShieldedFeeKind::Base,
                note_count: sp.notes.len(),
                selected_fee: fee,
                built_fee: fee,
                expected_plan: None,
            };
            let p = PendingSpend {
                store: &sp.store,
                id,
                pending_entry: &sp.entry,
                anchor: ANCHOR,
                anchor_height: ANCHOR_H,
                notes: &sp.notes,
            };
            match self {
                Self::Shared => broadcast_shielded_spend_with_redrive_with_metadata(
                    sdk,
                    &check,
                    p,
                    &mut sp.res,
                    &st,
                    "transfer",
                    SpendResultWait::ExecutionProved,
                )
                .await
                .map(|_| ()),
                Self::IdentityCreate => broadcast_identity_create_with_redrive(
                    sdk,
                    p,
                    &mut sp.res,
                    &st,
                    Identifier::from(CREATED),
                    BTreeMap::new(),
                )
                .await
                .map(|_| ()),
            }
        }

        async fn settle(self, sp: Reserved, wid: WalletId, id: SubwalletId, f: SpendFailure) -> E {
            let t = ActivityRef::new(&sp.store, None, wid, id);
            match self {
                Self::Shared => settle_failed_spend(t, &sp.entry, sp.res, "transfer", f).await,
                Self::IdentityCreate => identity_create_failure(
                    settle_failed_spend(t, &sp.entry, sp.res, IDENTITY_CREATE_OPERATION, f).await,
                    Some(Identifier::from(CREATED)),
                ),
            }
        }

        fn is_unconfirmed(self, err: &E) -> bool {
            match self {
                Self::Shared => matches!(
                    err,
                    E::ShieldedSpendUnconfirmed {
                        operation: "transfer",
                        ..
                    }
                ),
                Self::IdentityCreate => {
                    matches!(err, E::ShieldedBroadcastUnconfirmed { identity_id, .. } if *identity_id == Identifier::from(CREATED))
                }
            }
        }
    }

    struct Reserved {
        store: Arc<RwLock<FileBackedShieldedStore>>,
        notes: Vec<ShieldedNote>,
        res: NoteReservation<FileBackedShieldedStore>,
        entry: Option<ShieldedActivityEntry>,
    }

    impl Reserved {
        async fn at(dir: &Path, id: SubwalletId, aid: [u8; 32]) -> Self {
            let store = Arc::new(RwLock::new(open_file_store(dir)));
            store.write().await.save_note(id, &spend_note()).unwrap();
            let (notes, res) = reserve_base(&store, id).await;
            let e = pending_spend_entry(aid);
            store.write().await.save_activity(id, &e).unwrap();
            Self {
                store,
                notes,
                res,
                entry: Some(e),
            }
        }
    }

    fn reopened_with_note(dir: &Path, id: SubwalletId) -> Arc<RwLock<FileBackedShieldedStore>> {
        let mut s = open_file_store(dir);
        s.save_note(id, &spend_note()).unwrap();
        Arc::new(RwLock::new(s))
    }

    fn ctx_v(v: u32, net: Option<u32>, drift: u64) -> SpendContext {
        let fee = ShieldedFeeKind::Base
            .compute(SPEND_MIN_ACTIONS, Pv::get(v).unwrap())
            .unwrap();
        SpendContext {
            operation_version: v,
            network_version: net,
            fee_kind: ShieldedFeeKind::Base,
            planned_fee: fee + drift,
        }
    }

    async fn arm_mem(
        id: SubwalletId,
        recs: Vec<PendingRedrive>,
    ) -> Arc<RwLock<InMemoryShieldedStore>> {
        let s = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        {
            let mut g = s.write().await;
            for r in recs {
                g.arm_redrive(id, r).unwrap();
            }
        }
        s
    }

    async fn arm_v13(
        id_b: u8,
        attempts: u32,
        ctx: Option<SpendContext>,
    ) -> (
        Sdk,
        Arc<Sdk>,
        Arc<RwLock<InMemoryShieldedStore>>,
        SubwalletId,
        StateTransition,
    ) {
        let sdk = sdk_at(Pv::get(13).unwrap());
        let (h, id, st) = (
            Arc::new(sdk.clone()),
            SubwalletId::new([id_b; 32], 0),
            PathKind::Shared.st(),
        );
        let base = redrive(
            [0x7D; 32],
            ANCHOR,
            vec![spend_note().nullifier],
            st.serialize_to_bytes().unwrap(),
        );
        let store = arm_mem(
            id,
            vec![PendingRedrive {
                attempts,
                spend_context: ctx,
                anchor_height: Some(ANCHOR_H),
                ..base
            }],
        )
        .await;
        (sdk, h, store, id, st)
    }

    #[test]
    fn redrive_and_wait_classification_matrix() {
        let nf_err =
            StateError::NullifierAlreadySpentError(NullifierAlreadySpentError::new([1; 32]));
        let spent = bcast_err(Some(ConsensusError::StateError(nf_err)));
        assert!(is_nullifier_already_spent(&spent) && carries_consensus_rejection(&spent));
        assert_eq!(
            (
                classify_redrive_broadcast(&Ok(())),
                classify_redrive_broadcast(&Err(spent))
            ),
            (
                RedriveBroadcastOutcome::Accepted,
                RedriveBroadcastOutcome::AlreadyExecuted
            )
        );

        let bad_v = ConsensusError::BasicError(BasicError::ProtocolVersionParsingError(
            ProtocolVersionParsingError::new("bad".to_string()),
        ));
        let to = || dash_sdk::Error::TimeoutReached(Duration::from_secs(80), "w".to_string());
        assert!(!is_nullifier_already_spent(&to()));
        for e in [bcast_err(Some(bad_v.clone())), to()] {
            assert_eq!(
                classify_redrive_broadcast(&Err(e)),
                RedriveBroadcastOutcome::Inconclusive
            );
        }

        let mk_meta_rej =
            || dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(bad_v.clone())));
        let no_retry = |e| dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(e));
        let nonce = AddressInvalidNonceError::new(PlatformAddress::P2pkh([9; 20]), 7, 8);
        let wrapped = no_retry(dash_sdk::Error::Protocol(ProtocolError::ConsensusError(
            Box::new(ConsensusError::StateError(
                StateError::AddressInvalidNonceError(nonce),
            )),
        )));
        for e in [
            bcast_err(Some(bad_v.clone())),
            bcast_err(None),
            to(),
            mk_meta_rej(),
            wrapped,
        ] {
            assert!(matches!(
                classify_spend_wait_failure("unshield", &e),
                E::ShieldedSpendUnconfirmed {
                    operation: "unshield",
                    ..
                }
            ));
        }
        for r in [
            mk_meta_rej(),
            grpc_err(Code::Unavailable),
            grpc_err(Code::ResourceExhausted),
            grpc_err(Code::InvalidArgument),
        ] {
            assert!(broadcast_was_refused(&r));
        }
        for i in [
            grpc_err(Code::DeadlineExceeded),
            grpc_err(Code::Internal),
            to(),
            dash_sdk::Error::Generic("reset".to_string()),
            no_retry(grpc_err(Code::DeadlineExceeded)),
            dash_sdk::Error::AlreadyExists("in mempool".to_string()),
        ] {
            assert!(!broadcast_was_refused(&i));
        }
        assert!(
            carries_consensus_rejection(&no_retry(mk_meta_rej()))
                && !carries_consensus_rejection(&no_retry(grpc_err(Code::DeadlineExceeded)))
        );
    }

    #[tokio::test]
    async fn redrive_pass_isolation_skips_version_gate_and_retirement() {
        let sdk = Arc::new(SdkBuilder::new_mock().build().unwrap());
        let (wid, anc, cancel) = ([0x45; 32], [0xAB; 32], CancellationToken::new());
        let id = SubwalletId::new(wid, 7);
        let bytes = identity_shield_transition([0x89; 32], 11)
            .serialize_to_bytes()
            .unwrap();

        let s1 = arm_mem(
            id,
            vec![PendingRedrive {
                attempts: MAX_REDRIVE_ATTEMPTS,
                ..redrive([0x67; 32], anc, vec![], bytes.clone())
            }],
        )
        .await;
        redrive_pending_identity_shields(&sdk, &s1, wid, &cancel).await;
        assert_eq!(
            redrives(&s1, id).await[0].attempts,
            MAX_REDRIVE_ATTEMPTS + 1
        );

        let s2 = arm_mem(id, vec![redrive([0x98; 32], anc, vec![], bytes)]).await;
        redrive_pending_spends(&sdk, &s2, id, &HashSet::from([anc]), &cancel).await;
        assert_eq!(redrives(&s2, id).await[0].attempts, 0);

        let s3 = arm_mem(
            id,
            vec![
                redrive([1; 32], [10; 32], vec![[0xFE; 32]], vec![0xDE, 0xAD]),
                PendingRedrive {
                    attempts: MAX_REDRIVE_ATTEMPTS,
                    ..redrive([2; 32], [11; 32], vec![[0xFD; 32]], vec![0xDE, 0xAD])
                },
                redrive([3; 32], [12; 32], vec![[0xFC; 32]], vec![0xDE, 0xAD]),
            ],
        )
        .await;
        redrive_pending_spends(&sdk, &s3, id, &HashSet::from([[11; 32], [12; 32]]), &cancel).await;
        let left = redrives(&s3, id).await;
        assert_eq!(
            (left.len(), left.iter().map(|r| r.attempts).max()),
            (3, Some(MAX_REDRIVE_ATTEMPTS))
        );

        // Protocol-refused top-up redrives do not consume attempt budget.
        let (id4, a4, act) = (
            SubwalletId::new([0x55; 32], 0),
            [0x78; 32],
            dummy_action([1; 32]),
        );
        let top_up = StateTransition::IdentityTopUpFromShieldedPool(
            IdentityTopUpFromShieldedPoolTransition::V0(
                IdentityTopUpFromShieldedPoolTransitionV0 {
                    identity_id: Identifier::from([0x79; 32]),
                    actions: vec![act.clone(), act],
                    top_up_amount: 1_000,
                    anchor: a4,
                    proof: vec![8; 64],
                    binding_signature: [9; 64],
                },
            ),
        );
        let s4 = arm_mem(
            id4,
            vec![redrive(
                [0x7A; 32],
                a4,
                vec![[1; 32]],
                top_up.serialize_to_bytes().unwrap(),
            )],
        )
        .await;
        let rec4 = HashSet::from([a4]);
        let mut below = sdk_at(
            Pv::get(IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1).unwrap(),
        );
        let below_h = Arc::new(below.clone());
        for _ in 0..=MAX_REDRIVE_ATTEMPTS {
            redrive_pending_spends(&below_h, &s4, id4, &rec4, &cancel).await;
        }
        assert_eq!(
            (
                redrives(&s4, id4).await[0].attempts,
                req_count(&mut below, &top_up).await
            ),
            (0, 0)
        );
        let mut compat = SdkBuilder::new_mock().build().unwrap();
        redrive_pending_spends(&Arc::new(compat.clone()), &s4, id4, &rec4, &cancel).await;
        assert!(
            redrives(&s4, id4).await[0].attempts == 1 && req_count(&mut compat, &top_up).await > 0
        );

        // Retired record after pass read is not re-broadcast.
        let mut sdk5 = SdkBuilder::new_mock().build().unwrap();
        let (id5, a5) = (SubwalletId::new([0x5D; 32], 0), [0x6D; 32]);
        let (t1, t2) = (
            identity_shield_transition([0xA1; 32], 3),
            identity_shield_transition([0xA2; 32], 4),
        );
        let s5 = arm_mem(
            id5,
            vec![
                redrive(
                    [1; 32],
                    a5,
                    vec![[0xFE; 32]],
                    t1.serialize_to_bytes().unwrap(),
                ),
                redrive(
                    [2; 32],
                    a5,
                    vec![[0xFD; 32]],
                    t2.serialize_to_bytes().unwrap(),
                ),
            ],
        )
        .await;
        let (rec5, sdk5_h, mut cx) = (
            HashSet::from([a5]),
            Arc::new(sdk5.clone()),
            Context::from_waker(Waker::noop()),
        );
        let held = s5.read().await;
        let mut pass = Box::pin(redrive_pending_spends(&sdk5_h, &s5, id5, &rec5, &cancel));
        assert!(pass.as_mut().poll(&mut cx).is_pending());
        let mut ret = Box::pin(async {
            s5.write()
                .await
                .retire_undelivered_spend(id5, &[2; 32], &[])
        });
        assert!(ret.as_mut().poll(&mut cx).is_pending());
        drop(held);
        assert!(tokio::join!(pass, ret).1.unwrap());
        let l5 = redrives(&s5, id5).await;
        assert!(
            req_count(&mut sdk5, &t1).await > 0
                && req_count(&mut sdk5, &t2).await == 0
                && (l5.len(), l5[0].activity_id, l5[0].attempts) == (1, [1; 32], 1)
        );
    }

    #[tokio::test]
    async fn arming_and_dropped_reservation_safety_invariants() {
        let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
        let (id, st) = (
            SubwalletId::new([0x61; 32], 0),
            identity_shield_transition([0xBA; 32], 3),
        );
        assert!(matches!(
            arm_redrive_before_broadcast(
                &store,
                id,
                None,
                [7; 32],
                vec![[1; 32]],
                &st,
                "t",
                None,
                None,
                0
            )
            .await,
            Err(E::ShieldedBuildError(_))
        ));
        assert!(redrives(&store, id).await.is_empty());

        let started = PaymentStarted::default();
        let held = store.write().await;
        let arm = || {
            arm_redrive_before_broadcast(
                &store,
                id,
                Some([0x77; 32]),
                [7; 32],
                vec![[1; 32]],
                &st,
                "t",
                None,
                Some(&started),
                0,
            )
        };
        let mut save = Box::pin(arm());
        assert!((&mut save).now_or_never().is_none());
        drop((save, held));
        assert!(!started.is_marked() && redrives(&store, id).await.is_empty());
        arm().await.unwrap();
        assert!(started.is_marked() && redrives(&store, id).await[0].activity_id == [0x77; 32]);

        let id2 = SubwalletId::new([0x64; 32], 0);
        store.write().await.save_note(id2, &spend_note()).unwrap();
        let (_, res) = reserve_base(&store, id2).await;
        assert_eq!(unspent_len(&store, id2).await, 0);
        let held = store.write().await;
        drop((res, held));
        wait_unspent(&store, id2, 1).await;
        let (_, mut kept) = reserve_base(&store, id2).await;
        kept.hand_over();
        drop(kept);
        assert_eq!(unspent_len(&store, id2).await, 0);

        let wid = [0x6A; 32];
        let id3 = SubwalletId::new(wid, 0);
        let pay = PrivateContactPayment {
            sender: [0xB1; 32],
            recipient: [0xA1; 32],
            account_reference: 5,
        };
        for replace_wallet in [false, true] {
            let dir = td();
            let fs = Arc::new(RwLock::new(open_file_store(dir.path())));
            fs.write().await.save_note(id3, &spend_note()).unwrap();
            let (_, stale) = reserve_base(&fs, id3).await;
            let mut h = fs.write().await;
            drop(stale);
            if replace_wallet {
                h.purge_wallet(wid).unwrap();
            } else {
                h.purge_subwallet(id3).unwrap();
            }
            h.save_note(id3, &spend_note()).unwrap();
            assert!(h
                .mark_pending_by(id3, &spend_note().nullifier, u64::MAX)
                .unwrap());
            let rec = redrive(
                [0x79; 32],
                [7; 32],
                vec![spend_note().nullifier],
                vec![0xAB; 96],
            );
            h.arm_private_contact_payment(
                id3,
                rec,
                pay,
                &[PrivatePaymentEntry::for_commitment([0xC4; 32])],
                0,
                None,
            )
            .unwrap();
            drop(h);
            for _ in 0..10 {
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let g = fs.read().await;
            assert_eq!(
                (
                    g.get_unspent_notes(id3).unwrap().len(),
                    g.pending_redrives(id3).unwrap().len(),
                    g.private_contact_redrives_for_wallet(wid).unwrap().len(),
                    g.private_payment_journal(wid).unwrap().len()
                ),
                (0, 1, 1, 1)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn durability_restart_and_settlement_across_both_spend_paths() {
        // 1. Exit mid-wait -> survives restart, redrives, clears on mark_spent.
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        let (sdk_h, id, dir, st) = (
            Arc::new(sdk.clone()),
            SubwalletId::new([0x71; 32], 0),
            td(),
            PathKind::Shared.st(),
        );
        let mut sp = Reserved::at(dir.path(), id, [0x7A; 32]).await;
        let (signed, path) = (
            st.serialize_to_bytes().unwrap(),
            dir.path().join("tree.sqlite"),
        );
        let p = PendingSpend {
            store: &sp.store,
            id,
            pending_entry: &sp.entry,
            anchor: ANCHOR,
            anchor_height: ANCHOR_H,
            notes: &sp.notes,
        };
        let mut fut = Box::pin(save_spend_then_broadcast(
            p,
            &mut sp.res,
            &st,
            "transfer",
            None,
            || Ok(()),
            || {
                let sv = FileBackedShieldedStore::open_file_view(&path, 100)
                    .unwrap()
                    .pending_redrives(id)
                    .unwrap();
                assert_eq!((sv.len(), &sv[0].st_bytes), (1, &signed));
                std::future::pending::<Result<(), SpendFailure>>()
            },
        ));
        assert!(fut
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        drop(fut);
        drop(sp.res);
        assert_eq!(unspent_len(&sp.store, id).await, 0);
        drop(sp.store);

        let re = reopened_with_note(dir.path(), id);
        let sv = redrives(&re, id).await;
        assert_eq!(
            (
                unspent_len(&re, id).await,
                sv.len(),
                sv[0].anchor,
                sv[0].anchor_height,
                sv[0].attempts
            ),
            (0, 1, ANCHOR, Some(ANCHOR_H), 0)
        );
        assert_eq!(
            (&sv[0].st_bytes, &sv[0].nullifiers),
            (&signed, &vec![spend_note().nullifier])
        );
        redrive_pending_spends(
            &sdk_h,
            &re,
            id,
            &HashSet::from([ANCHOR]),
            &CancellationToken::new(),
        )
        .await;
        assert!(
            req_count(&mut sdk, &st).await > 0
                && redrives(&re, id).await[0].attempts == 1
                && re
                    .write()
                    .await
                    .mark_spent(id, &spend_note().nullifier)
                    .unwrap()
        );
        drop(re);
        assert!(disk_redrives(dir.path(), id).is_empty());

        // 2. Outcome matrix on save_spend_then_broadcast + settle_failed_spend.
        let (wid, aid) = ([0x72; 32], [0x7B; 32]);
        let id2 = SubwalletId::new(wid, 0);
        for out in ["never", "claimed", "unconfirmed", "post_save", "save_fail"] {
            let dir = td();
            let mut sp = Reserved::at(dir.path(), id2, aid).await;
            if out == "save_fail" {
                refuse_record_saves(dir.path());
            }
            let (disp, s_ref) = (AtomicBool::new(false), Arc::clone(&sp.store));
            let p = PendingSpend {
                store: &sp.store,
                id: id2,
                pending_entry: &sp.entry,
                anchor: ANCHOR,
                anchor_height: ANCHOR_H,
                notes: &sp.notes,
            };
            let fail = save_spend_then_broadcast(
                p,
                &mut sp.res,
                &st,
                "transfer",
                None,
                || Ok(()),
                || async {
                    disp.store(true, Ordering::SeqCst);
                    Err::<(), _>(match out {
                        "never" => nd_fail(),
                        "claimed" => {
                            s_ref
                                .write()
                                .await
                                .bump_redrive_attempts(id2, &aid)
                                .unwrap();
                            nd_fail()
                        }
                        "unconfirmed" => unc("transfer"),
                        _ => E::ShieldedBuildError("bad".to_string()).into(),
                    })
                },
            )
            .await
            .unwrap_err();
            let settled = PathKind::Shared.settle(sp, wid, id2, fail).await;
            let (u, row) = (
                unspent_len(&s_ref, id2).await,
                row_status(&s_ref, id2, &aid).await,
            );
            drop(s_ref);
            let n_sv = disk_redrives(dir.path(), id2).len();
            match out {
                "never" => assert!(
                    matches!(settled, E::ShieldedBroadcastFailed(_))
                        && (u, n_sv, row) == (1, 0, St::Failed)
                ),
                "save_fail" => assert!(
                    matches!(settled, E::ShieldedStoreError(_))
                        && !disp.load(Ordering::SeqCst)
                        && (u, n_sv, row) == (1, 0, St::Failed)
                ),
                _ => assert!(
                    PathKind::Shared.is_unconfirmed(&settled)
                        && (u, n_sv, row) == (0, 1, St::Pending)
                ),
            }
        }

        // 3. Both SpendPaths (Shared & IdentityCreate): unconfirmed/restart, no-addr, save-fail.
        let (wid3, aid3) = ([0x73; 32], [0x7C; 32]);
        let id3 = SubwalletId::new(wid3, 0);
        for pk in [PathKind::Shared, PathKind::IdentityCreate] {
            let mut sdk = SdkBuilder::new_mock().build().unwrap();
            let (sdk_h, dir, st) = (Arc::new(sdk.clone()), td(), pk.st());
            let mut sp = Reserved::at(dir.path(), id3, aid3).await;
            let f = pk.broadcast(&sdk_h, &mut sp, id3).await.unwrap_err();
            let (disp, sr) = (req_count(&mut sdk, &st).await, Arc::clone(&sp.store));
            assert!(
                !f.never_delivered
                    && disp > 0
                    && pk.is_unconfirmed(&pk.settle(sp, wid3, id3, f).await)
            );
            assert_eq!(
                (
                    unspent_len(&sr, id3).await,
                    row_status(&sr, id3, &aid3).await
                ),
                (0, St::Pending)
            );
            drop(sr);

            let re = reopened_with_note(dir.path(), id3);
            let sv = redrives(&re, id3).await;
            let exp_fee = matches!(pk, PathKind::Shared).then(|| {
                ShieldedFeeKind::Base
                    .compute(SPEND_MIN_ACTIONS, sdk_h.version())
                    .unwrap()
            });
            assert_eq!(
                (
                    unspent_len(&re, id3).await,
                    sv.len(),
                    sv[0].spend_context.map(|c| c.planned_fee)
                ),
                (0, 1, exp_fee)
            );
            assert_eq!(sv[0].st_bytes, st.serialize_to_bytes().unwrap());
            redrive_pending_spends(
                &sdk_h,
                &re,
                id3,
                &HashSet::from([ANCHOR]),
                &CancellationToken::new(),
            )
            .await;
            assert!(
                req_count(&mut sdk, &st).await > disp
                    && re
                        .write()
                        .await
                        .mark_spent(id3, &spend_note().nullifier)
                        .unwrap()
                    && redrives(&re, id3).await.is_empty()
            );

            for fail_save in [false, true] {
                let mut m_sdk = if fail_save {
                    SdkBuilder::new_mock().build().unwrap()
                } else {
                    sdk_without_addresses()
                };
                let dir2 = td();
                let mut sp2 = Reserved::at(dir2.path(), id3, aid3).await;
                if fail_save {
                    refuse_record_saves(dir2.path());
                }
                let f2 = pk
                    .broadcast(&Arc::new(m_sdk.clone()), &mut sp2, id3)
                    .await
                    .unwrap_err();
                let sr2 = Arc::clone(&sp2.store);
                if fail_save {
                    assert!(
                        matches!(f2.error, E::ShieldedStoreError(_))
                            && req_count(&mut m_sdk, &st).await == 0
                    );
                    assert!(matches!(
                        pk.settle(sp2, wid3, id3, f2).await,
                        E::ShieldedStoreError(_)
                    ));
                } else {
                    assert!(f2.never_delivered && redrives(&sr2, id3).await.len() == 1);
                    assert!(matches!(
                        pk.settle(sp2, wid3, id3, f2).await,
                        E::ShieldedBroadcastFailed(_)
                    ));
                }
                assert_eq!(
                    (
                        unspent_len(&sr2, id3).await,
                        row_status(&sr2, id3, &aid3).await
                    ),
                    (1, St::Failed)
                );
                drop(sr2);
                assert!(disk_redrives(dir2.path(), id3).is_empty());
            }
        }
    }

    #[tokio::test]
    async fn should_gate_redrive_and_dispatch_on_captured_spend_context() {
        let (latest, rec, cancel) = (
            Pv::latest().protocol_version,
            HashSet::from([ANCHOR]),
            CancellationToken::new(),
        );
        for (name, ctx, ver, att, want_send) in [
            ("holds", Some(ctx_v(13, None, 0)), None, 0, true),
            (
                "same verified",
                Some(ctx_v(13, Some(13), 0)),
                Some(13),
                0,
                true,
            ),
            ("no context", None, None, 0, true),
            (
                "network moved",
                Some(ctx_v(13, None, 0)),
                Some(latest),
                0,
                false,
            ),
            (
                "claimed moved",
                Some(ctx_v(13, None, 0)),
                Some(latest),
                1,
                false,
            ),
            ("other op ver", Some(ctx_v(14, None, 0)), None, 0, false),
            ("fee drift", Some(ctx_v(13, None, 1)), None, 0, false),
        ] {
            let (mut sdk, h, s, id, st) = arm_v13(0x5E, att, ctx).await;
            if let Some(v) = ver {
                h.mock_verified_protocol_version(v).unwrap();
            }
            redrive_pending_spends(&h, &s, id, &rec, &cancel).await;
            let (sent, left) = (req_count(&mut sdk, &st).await, redrives(&s, id).await);
            assert_eq!(left.len(), 1, "{name}");
            if want_send {
                assert!(sent > 0 && left[0].attempts == att + 1, "{name}");
            } else {
                assert_eq!((sent, left[0].attempts), (0, att), "{name}");
            }
        }

        // Context moves while waiting for claim lock; budget count; version learned mid-dispatch.
        let (mut sdk, h, s, id, st) = arm_v13(0x5F, 0, Some(ctx_v(13, None, 0))).await;
        let (reader, mut cx) = (s.read().await, Context::from_waker(Waker::noop()));
        let mut r = Box::pin(redrive_pending_spends(&h, &s, id, &rec, &cancel));
        assert!(r.as_mut().poll(&mut cx).is_pending());
        h.mock_verified_protocol_version(latest).unwrap();
        drop(reader);
        assert!(matches!(r.as_mut().poll(&mut cx), Poll::Ready(())));
        assert_eq!(
            (
                req_count(&mut sdk, &st).await,
                redrives(&s, id).await[0].attempts
            ),
            (0, 0)
        );

        let (mut sdk, h, s, id, st) = arm_v13(0x60, 0, Some(ctx_v(13, None, 0))).await;
        redrive_pending_spends(&h, &s, id, &rec, &cancel).await;
        assert_eq!(
            (
                req_count(&mut sdk, &st).await,
                redrives(&s, id).await[0].attempts
            ),
            (spend_broadcast_dispatches(&h, None), 1)
        );

        let (mut sdk, h, s, id, st) = arm_v13(0x61, 0, Some(ctx_v(13, None, 0))).await;
        let (learner, done) = (Arc::clone(&h), AtomicBool::new(false));
        let _rec = RecordingGuard::install(RecordedEvents::with_hook(move |m| {
            if m == "mock execute" && !done.swap(true, Ordering::SeqCst) {
                learner.mock_verified_protocol_version(latest).unwrap();
            }
        }));
        redrive_pending_spends(&h, &s, id, &rec, &cancel).await;
        assert_eq!(
            (
                req_count(&mut sdk, &st).await,
                redrives(&s, id).await[0].attempts
            ),
            (1, 1)
        );

        // Refusal before vs after 1st dispatch + across restart.
        let (moved, calls, w) = (
            || E::ShieldedBuildError("context moved".to_string()),
            Cell::new(0usize),
            SpendResultWait::ExecutionProved,
        );
        let f2 = broadcast_shielded_spend_classified(&h, &st, "transfer", w, || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Ok(())
            } else {
                Err(moved())
            }
        })
        .await
        .unwrap_err();
        assert!(
            calls.get() == 2
                && !f2.never_delivered
                && matches!(
                    f2.error,
                    E::ShieldedSpendUnconfirmed {
                        operation: "transfer",
                        ..
                    }
                )
        );
        let f1 = broadcast_shielded_spend_classified(&h, &st, "transfer", w, || Err(moved()))
            .await
            .unwrap_err();
        assert!(f1.never_delivered && matches!(f1.error, E::ShieldedBuildError(_)));

        let (id, dir, context) = (SubwalletId::new([0x74; 32], 0), td(), ctx_v(13, None, 0));
        let Reserved {
            store,
            notes,
            mut res,
            entry,
        } = Reserved::at(dir.path(), id, [0x7E; 32]).await;
        let p = PendingSpend {
            store: &store,
            id,
            pending_entry: &entry,
            anchor: ANCHOR,
            anchor_height: ANCHOR_H,
            notes: &notes,
        };
        let mut fut = Box::pin(save_spend_then_broadcast(
            p,
            &mut res,
            &st,
            "transfer",
            Some(context),
            || {
                Err(E::ShieldedPlanChanged {
                    fresh_selection: None,
                })
            },
            || async {
                Err::<(), SpendFailure>(E::ShieldedBuildError("dispatched".to_string()).into())
            },
        ));
        let Poll::Ready(Err(f)) = fut.as_mut().poll(&mut cx) else {
            panic!("refused")
        };
        assert!(f.never_delivered);
        drop(fut);
        res.hand_over();
        drop((res, store));

        let (mut rsdk, rh, _, _, _) = arm_v13(0x63, 0, None).await;
        rh.mock_verified_protocol_version(latest).unwrap();
        let re = reopened_with_note(dir.path(), id);
        assert_eq!(redrives(&re, id).await[0].spend_context, Some(context));
        redrive_pending_spends(&rh, &re, id, &rec, &cancel).await;
        assert_eq!(
            (
                req_count(&mut rsdk, &st).await,
                redrives(&re, id).await[0].attempts
            ),
            (0, 0)
        );
    }
}
