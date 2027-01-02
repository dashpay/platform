//! The identity nonce of a transition the wallet keeps as a pending operation.
//!
//! Platform executes one transition per identity nonce. The SDK hands the nonces out, and keeps
//! what it handed out in memory only: after a restart it can hand out the number an open
//! operation was signed with. [`IdentityWallet::next_identity_nonce`] passes such a number over.
//! A transition that takes its nonce from the SDK directly (an identity update) does not: Platform
//! then refuses whichever of the two comes second, without a fee.
//! In the other direction, the nonce of an operation no node admitted is offered to the
//! identity's next transition ([`IdentityWallet::offer_nonce_to_next_transition`]), because
//! nothing else ends that operation's hold.

use std::time::Duration;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
#[cfg(feature = "shielded")]
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
#[cfg(feature = "shielded")]
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::StateTransition;

use super::*;
use crate::error::PlatformWalletError;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::record::{DispatchState, OperationId, OperationState, PendingOperation};
use crate::outbox::resolve::latest_transition;
use crate::WalletResult;

/// How long after the bytes of an operation no node admitted were last handed to the network
/// its nonce is left alone, before the identity's next transition may take it
/// ([`IdentityWallet::unadmitted_nonce`]): long enough for a send that is still under way to
/// end, and for a node that takes the bytes after all to put them in a block.
pub(crate) const UNADMITTED_SETTLE_TIME: Duration = Duration::from_secs(60);

/// What is known of the last send of an operation whose nonce the identity's next transition
/// may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastSend {
    /// It is over: a node answered it with a consensus refusal and no dispatch before that one
    /// may have been delivered ([`SpendAnswer::RefusedOnArrival`]), or the nonce was already
    /// found free.
    Over,
    /// Whatever the record says of it, judged at this time, in seconds since the Unix epoch.
    AsRecordedAt(u64),
}

/// The nonce of an open operation no node admitted, found free for the identity's next
/// transition.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnadmittedNonce {
    operation: OperationId,
    identity_id: Identifier,
    nonce: IdentityNonce,
}

impl IdentityWallet {
    /// The identity nonce the next transition of `identity_id` signs, which no open operation
    /// of the wallet still needs. `failure` maps a failed read of Platform's nonce.
    ///
    /// A number passed over is a gap Platform allows. The number of an operation no node
    /// admitted is taken: that is what ends such an operation's hold.
    pub(super) async fn next_identity_nonce(
        &self,
        identity_id: &Identifier,
        settings: Option<PutSettings>,
        failure: impl Fn(dash_sdk::Error) -> PlatformWalletError,
    ) -> WalletResult<IdentityNonce> {
        // Every number the SDK hands out is a new one, apart from one asked back, which it hands
        // out once a minute at most, so this ends once past the numbers held.
        loop {
            let nonce = self
                .core
                .sdk
                .get_identity_nonce(*identity_id, true, settings)
                .await
                .map_err(&failure)?;
            let Some(holder) = self.holder_of_nonce(identity_id, nonce)? else {
                return Ok(nonce);
            };
            tracing::debug!(operation = %holder, identity = %identity_id, nonce,
                "an open operation was signed with this identity nonce; taking the next one");
        }
    }

    /// An open operation signed with `nonce` of `identity_id` that a second transition on that
    /// nonce would compete with.
    fn holder_of_nonce(
        &self,
        identity_id: &Identifier,
        nonce: IdentityNonce,
    ) -> WalletResult<Option<OperationId>> {
        let open = self
            .core
            .outbox
            .open_operations(self.core.wallet_id)
            .map_err(|error| PlatformWalletError::PendingOperationStore(error.to_string()))?;
        Ok(open
            .iter()
            .find(|record| {
                let last_send = if self.core.outbox.is_nonce_offered(record.id) {
                    LastSend::Over
                } else {
                    LastSend::AsRecordedAt(now())
                };
                signed_identity_nonce(record) == Some((*identity_id, nonce))
                    && free_nonce(record, last_send).is_none()
            })
            .map(|record| record.id))
    }

    /// The nonce of the open `operation`, when the identity's next transition may sign over it
    /// ([`Self::offer_nonce_to_next_transition`]): no node admitted the operation, and a proved
    /// read just showed that it may still execute, so its nonce is unused.
    ///
    /// An operation a node refuses when it arrives (a balance that does not cover it) keeps its
    /// record: the refusal is no proof, and the signed bytes could execute later, after a
    /// top-up for one. While the record is open the same request is refused, and the record
    /// closes once proved reads show its nonce used and its effect absent. Left alone the SDK
    /// never hands that nonce out again, so nothing would use it until the identity had made 24
    /// more transitions.
    ///
    /// Nothing is settled here, and nothing is called settled: the record stays as it is.
    /// Platform executes one transition per identity nonce, so of the operation and the
    /// transition that takes its nonce at most one executes, and the same proved reads as
    /// before tell which. The next request is still refused until they have.
    ///
    /// Only for an operation no node admitted. One a node admitted is expected to execute, and
    /// a transition on its nonce would compete with it. The same distance is kept from bytes
    /// that may be on their way: at `now`, they must have been handed to the network
    /// [`UNADMITTED_SETTLE_TIME`] ago or longer. An operation that spends no identity nonce is
    /// left as it is.
    ///
    /// A pass that sends the bytes again asks before it sends, because the send moves the time
    /// they were last handed to the network, and offers the nonce after, unless a node admitted
    /// them.
    pub(crate) fn unadmitted_nonce(
        &self,
        operation: OperationId,
        now: u64,
    ) -> Option<UnadmittedNonce> {
        self.free_nonce_of(operation, LastSend::AsRecordedAt(now))
    }

    /// [`Self::unadmitted_nonce`], right after `operation` was refused on arrival
    /// ([`SpendAnswer::RefusedOnArrival`]): its last send is known to be over.
    pub(crate) fn refused_nonce(&self, operation: OperationId) -> Option<UnadmittedNonce> {
        self.free_nonce_of(operation, LastSend::Over)
    }

    fn free_nonce_of(
        &self,
        operation: OperationId,
        last_send: LastSend,
    ) -> Option<UnadmittedNonce> {
        match self.core.outbox.store().get(operation) {
            Ok(Some(record)) if record.wallet_id == self.core.wallet_id => {
                free_nonce(&record, last_send)
            }
            // Another wallet's, or closed or purged since it was resolved.
            Ok(_) => None,
            // A later look asks again.
            Err(error) => {
                tracing::warn!(%operation, %error,
                    "an open operation could not be read, so its nonce stays unused for now");
                None
            }
        }
    }

    /// Have the identity's next transition sign over `free`
    /// ([`dash_sdk::Sdk::reuse_identity_nonce`]).
    pub(crate) fn offer_nonce_to_next_transition(&self, free: UnadmittedNonce) {
        let UnadmittedNonce {
            operation,
            identity_id,
            nonce,
        } = free;
        tracing::debug!(%operation, identity = %identity_id, nonce,
            "the identity's next transition is offered the nonce of an operation no node admitted");
        self.core.outbox.note_nonce_offered(operation);
        self.core.sdk.reuse_identity_nonce(identity_id, nonce);
    }
}

/// The nonce of `record`, when no node admitted the operation and its last send is over, or was
/// long enough ago.
fn free_nonce(record: &PendingOperation, last_send: LastSend) -> Option<UnadmittedNonce> {
    if !record.is_open()
        || record.state != OperationState::Dispatched
        || record
            .attempts
            .iter()
            .any(|attempt| attempt.dispatch != DispatchState::MaybeSent)
    {
        return None;
    }
    if let LastSend::AsRecordedAt(now) = last_send {
        let last_sent = record.last_attempt_at.unwrap_or(record.created_at);
        if now.saturating_sub(last_sent) < UNADMITTED_SETTLE_TIME.as_secs() {
            return None;
        }
    }
    let (identity_id, nonce) = signed_identity_nonce(record)?;
    Some(UnadmittedNonce {
        operation: record.id,
        identity_id,
        nonce,
    })
}

/// The identity and the identity nonce the operation was signed with, from its stored bytes, or
/// `None` when it spends no identity nonce or has no bytes yet.
pub(crate) fn signed_identity_nonce(
    record: &PendingOperation,
) -> Option<(Identifier, IdentityNonce)> {
    // Recorded, and not signed yet.
    if record.attempts.is_empty() {
        return None;
    }
    let (recorded_for, signed) = match &record.kind {
        OperationKind::IdentityCreditWithdrawal(withdrawal) => (
            withdrawal.identity_id,
            signed_withdrawal(record).map(|signed| (signed.identity_id(), signed.nonce())),
        ),
        OperationKind::IdentityCreditTransfer(transfer) => (
            transfer.identity_id,
            signed_credit_transfer(record).map(|signed| (signed.identity_id(), signed.nonce())),
        ),
        OperationKind::IdentityCreditTransferToAddresses(transfer) => (
            transfer.identity_id,
            signed_credit_transfer_to_addresses(record)
                .map(|signed| (signed.identity_id(), signed.nonce())),
        ),
        #[cfg(feature = "shielded")]
        OperationKind::ShieldFromIdentity(shield) => (
            shield.identity_id,
            signed_identity_shield(record).map(|signed| (signed.identity_id(), signed.nonce())),
        ),
        // They spend address nonces, which their gates hold while the record is open.
        OperationKind::IdentityTopUpFromAddresses(_)
        | OperationKind::AddressFundsTransfer(_)
        | OperationKind::AddressCreditWithdrawal(_) => return None,
        #[cfg(feature = "shielded")]
        OperationKind::ShieldFromAddresses(_) => return None,
        // Its asset lock pays, and it spends no nonce.
        OperationKind::IdentityCreateFromAssetLock(_) => return None,
        #[cfg(feature = "shielded")]
        OperationKind::ShieldFromAssetLock(_) => return None,
        #[cfg(any(test, feature = "test-utils"))]
        OperationKind::Probe(_) => return None,
    };
    match signed {
        Some((identity_id, nonce)) if identity_id == recorded_for => Some((identity_id, nonce)),
        _ => {
            tracing::error!(operation = %record.id, identity = %recorded_for,
                "the stored bytes of an operation are not the transition of its identity it was \
                 recorded for");
            None
        }
    }
}

/// The withdrawal the record's latest attempt was signed as, from its stored bytes.
pub(crate) fn signed_withdrawal(
    record: &PendingOperation,
) -> Option<IdentityCreditWithdrawalTransition> {
    match latest_transition(record).ok()? {
        (_, StateTransition::IdentityCreditWithdrawal(withdrawal), _) => Some(withdrawal),
        _ => None,
    }
}

/// The credit transfer the record's latest attempt was signed as, from its stored bytes.
pub(crate) fn signed_credit_transfer(
    record: &PendingOperation,
) -> Option<IdentityCreditTransferTransition> {
    match latest_transition(record).ok()? {
        (_, StateTransition::IdentityCreditTransfer(transfer), _) => Some(transfer),
        _ => None,
    }
}

/// The credit transfer to Platform addresses the record's latest attempt was signed as, from its
/// stored bytes.
pub(crate) fn signed_credit_transfer_to_addresses(
    record: &PendingOperation,
) -> Option<IdentityCreditTransferToAddressesTransition> {
    match latest_transition(record).ok()? {
        (_, StateTransition::IdentityCreditTransferToAddresses(transfer), _) => Some(transfer),
        _ => None,
    }
}

/// The shield from an identity the record's latest attempt was signed as, from its stored bytes.
#[cfg(feature = "shielded")]
pub(crate) fn signed_identity_shield(
    record: &PendingOperation,
) -> Option<ShieldFromIdentityTransition> {
    match latest_transition(record).ok()? {
        (_, StateTransition::ShieldFromIdentity(shield), _) => Some(shield),
        _ => None,
    }
}
