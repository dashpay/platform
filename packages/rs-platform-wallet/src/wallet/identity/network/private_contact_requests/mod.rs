//! DashPay private contact requests (protocol version 15): send, sync, accept.

mod send;
mod sync;

#[cfg(test)]
mod tests;

#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dash_sdk::platform::dashpay::{
    recipient_key_purpose_is_valid, PrivateContactRequest, RejectedPrivateContactRequest,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType};
use dpp::prelude::Identifier;
use key_wallet_manager::WalletManager;
use platform_encryption::{encrypt_account_label, encrypt_extended_public_key};
use secp256k1::PublicKey;
#[cfg(feature = "shielded")]
use tokio::sync::RwLock;

use crate::changeset::{ContactChangeSet, PrivateContactRequestsPosition};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::contact_requests::records_or_supersedes;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// What a contact request from one of the wallet's identities waits for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateContactReadiness {
    /// Whether the wallet's private payment reservations are restored for the identity.
    pub private_payments_restored: bool,
    /// Whether a private sync read DashPay's private store to its end with current keys.
    pub private_store_read: bool,
    /// Whether a private contact request payment for this identity may still be unresolved.
    pub unresolved_private_payment: bool,
    /// Why the last private-payment restoration failed, while `private_payments_restored` is false.
    pub private_payments_restore_failure: Option<String>,
}

/// What a pass over DashPay's private contact request store did.
#[derive(Clone, Debug, Default)]
pub struct PrivateContactSyncReport {
    /// The store pages read.
    pub pages_read: usize,
    /// Requests this pass recorded (received and sent, new and rotations).
    pub requests: Vec<ContactRequest>,
    /// Entries that opened for one of the wallet's identities but were refused.
    pub rejected: Vec<RejectedPrivateContactRequest>,
    /// The store position the pass stopped at.
    pub next_position: u64,
    /// Whether the pass read to the store's last entry with nothing unpersisted.
    pub complete: bool,
    /// Identities whose ingest did not reach disk or whose sent recipient could not be read.
    pub unpersisted_identities: Vec<Identifier>,
    /// Identities this pass read the store to its end for with current keys.
    pub read_to_end: Vec<Identifier>,
}

/// Token handed to a private request's `pay` callback, marked right before any
/// network dispatch so cancelled sends release their reservation while
/// dispatched payments stay held for sync settlement.
#[derive(Clone, Debug, Default)]
pub struct PaymentStarted {
    marked: Arc<AtomicBool>,
    never_delivered: Arc<AtomicBool>,
    account_reference: Option<u32>,
    store_position: Option<u64>,
}

impl PaymentStarted {
    /// The payment may reach the network from now on.
    pub fn mark(&self) {
        self.marked.store(true, Ordering::Release);
    }

    /// Whether [`Self::mark`] was called.
    pub fn is_marked(&self) -> bool {
        self.marked.load(Ordering::Acquire)
    }

    /// The payment's transition provably never left the wallet and its journal
    /// record is discharged, so its reservation may be released.
    #[cfg(feature = "shielded")]
    pub(crate) fn note_never_delivered(&self) {
        self.never_delivered.store(true, Ordering::Release);
    }

    /// Whether the payment may have reached the network.
    pub(crate) fn may_have_reached_network(&self) -> bool {
        self.is_marked() && !self.never_delivered.load(Ordering::Acquire)
    }

    /// The account reference of the private request this payment is for.
    pub fn account_reference(&self) -> Option<u32> {
        self.account_reference
    }

    /// The sender identity's private store read position when the send paid.
    pub fn store_position(&self) -> Option<u64> {
        self.store_position
    }

    pub(super) fn for_request(&self, account_reference: u32, store_position: u64) -> Self {
        Self {
            marked: Arc::clone(&self.marked),
            never_delivered: Arc::clone(&self.never_delivered),
            account_reference: Some(account_reference),
            store_position: Some(store_position),
        }
    }
}

/// Private contact request payment record: `(sender, recipient, account_reference, commitment, store_position)`.
pub(crate) type JournaledPrivatePayment = (Identifier, Identifier, u32, [u8; 32], Option<u64>);

/// Outcome of [`reserve_unresolved_private_payments`].
#[derive(Debug, Default)]
pub(crate) struct ReservedPrivatePayments {
    pub(crate) restored: Vec<(Identifier, Identifier)>,
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) unresolved: Vec<([u8; 32], Identifier, Identifier)>,
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) settled: Vec<[u8; 32]>,
}

/// Reserve unresolved private contact request payments in `info` (generation-fenced).
pub(crate) fn reserve_unresolved_private_payments(
    info: &mut PlatformWalletInfo,
    generation: &Arc<WalletGeneration>,
    wallet_id: WalletId,
    persister: &WalletPersister,
    payments: &[JournaledPrivatePayment],
    paying: Option<(Identifier, Identifier)>,
) -> Result<ReservedPrivatePayments, PlatformWalletError> {
    if !Arc::ptr_eq(&info.generation, generation) {
        return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)));
    }
    let mut reserved = ReservedPrivatePayments::default();
    for &(sender, recipient, account_reference, commitment, _) in payments {
        if persister.private_entry_discharged(&commitment) {
            continue;
        }
        let Some(managed) = info.identity_manager.managed_identity_mut(&sender) else {
            reserved.unresolved.push((commitment, sender, recipient));
            continue;
        };
        if managed
            .dashpay()
            .outgoing_request(&recipient)
            .is_some_and(|tracked| records_or_supersedes(tracked, account_reference))
        {
            reserved.settled.push(commitment);
            continue;
        }
        reserved.unresolved.push((commitment, sender, recipient));
        let first = !reserved.restored.contains(&(sender, recipient));
        if paying == Some((sender, recipient)) {
            if first {
                managed.retarget_private_reply(recipient, commitment);
            }
        } else {
            managed.restore_private_reply(recipient, commitment);
        }
        if first {
            reserved.restored.push((sender, recipient));
        }
    }
    Ok(reserved)
}

/// Restore journaled private payments into the wallet and release identity holds
/// when the journal accounts for them.
#[cfg(feature = "shielded")]
pub(crate) async fn restore_journaled_private_payments(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    generation: &Arc<WalletGeneration>,
    persister: &WalletPersister,
    wallet_id: WalletId,
    payments: &[JournaledPrivatePayment],
    journal_authoritative: bool,
) -> Result<(Vec<(Identifier, Identifier)>, Vec<[u8; 32]>), PlatformWalletError> {
    let mut wm = wallet_manager.write().await;
    let info = wm
        .get_wallet_info_mut(&wallet_id)
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
    let ReservedPrivatePayments {
        restored,
        unresolved,
        settled,
    } = reserve_unresolved_private_payments(
        info, generation, wallet_id, persister, payments, None,
    )?;
    let untracked: BTreeSet<[u8; 32]> = unresolved.iter().map(|(c, _, _)| *c).collect();
    for &(sender, _, _, commitment, store_position) in payments {
        if !untracked.contains(&commitment) {
            continue;
        }
        if let Some(managed) = info.identity_manager.managed_identity_mut(&sender) {
            managed.rewind_private_store_read_to(store_position.unwrap_or(0));
        }
    }
    persister.note_journaled_private_payments(unresolved);

    let identity_ids: Vec<Identifier> = info
        .identity_manager
        .all_identities()
        .iter()
        .map(|identity| identity.id())
        .collect();
    let mut unaccounted = 0usize;
    for identity_id in identity_ids {
        let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
            continue;
        };
        if !managed.dashpay().private_payments_unrestored() {
            continue;
        }
        if !journal_authoritative && !managed.dashpay().private_replies_pending() {
            unaccounted += 1;
            continue;
        }
        if managed.note_private_payments_restored()
            && persister.persists_private_contact_scan_state()
        {
            store_private_position(
                persister,
                identity_id,
                managed.private_contact_requests_position_record(),
            );
        }
    }
    if unaccounted > 0 {
        return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: None,
            reason: format!(
                "{unaccounted} of the wallet's identities were loaded marking a private contact \
                 request payment that may be unresolved, and the shielded store's private \
                 payment journal for the wallet is new, so it cannot show that payment \
                 resolved: their contact requests stay held"
            ),
        });
    }
    Ok((restored, settled))
}

/// Persist `owner`'s updated private-payment marker (flushing buffered backends),
/// fenced to `generation`.
pub(super) fn store_private_payment_marker(
    persister: &WalletPersister,
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    owner: &Identifier,
) {
    if !persister.persists_private_contact_scan_state() {
        return;
    }
    if let Some(managed) = wm
        .get_wallet_info(wallet_id)
        .filter(|info| Arc::ptr_eq(&info.generation, generation))
        .and_then(|info| info.identity_manager.managed_identity(owner))
    {
        store_private_position(
            persister,
            *owner,
            managed.private_contact_requests_position_record(),
        );
        if !persister.store_commits_inline() {
            if let Err(error) = persister.flush() {
                persister.note_private_marker_stored(*owner, None);
                tracing::warn!(
                    owner = %owner,
                    %error,
                    "a private payment marker change is not flushed; the next restoration \
                     clears a stale one"
                );
            }
        }
    }
}

/// Build the changeset for updated/removed private shielded addresses.
pub(super) fn shielded_address_changeset(
    managed: &ManagedIdentity,
    owner: Identifier,
    addresses: &[(ContactRequest, Option<[u8; 43]>)],
) -> ContactChangeSet {
    let mut changeset = ContactChangeSet::default();
    for (record, _) in addresses {
        let key = (owner, record.sender_id);
        match managed
            .dashpay()
            .private_shielded_address(&record.sender_id)
        {
            Some(address) => {
                changeset.private_shielded_addresses.insert(key, address);
            }
            None => {
                changeset.removed_private_shielded_addresses.insert(key);
            }
        }
    }
    changeset
}

/// OR the wallet journal's unresolved flag into `position` so a marker is never
/// stored cleared while a journaled payment may still execute.
pub(in crate::wallet::identity::network) fn with_journaled_marker(
    persister: &WalletPersister,
    owner: Identifier,
    mut position: PrivateContactRequestsPosition,
) -> PrivateContactRequestsPosition {
    position.private_payments_unresolved |= persister.private_sender_journaled(&owner).is_some();
    position
}

/// Persist `owner`'s private read position record.
pub(super) fn store_private_position(
    persister: &WalletPersister,
    owner: Identifier,
    position: PrivateContactRequestsPosition,
) {
    let position = with_journaled_marker(persister, owner, position);
    let mut changeset = ContactChangeSet::default();
    changeset
        .private_contact_requests_positions
        .insert(owner, position);
    if let Err(error) = persister.store_private_marker_record(
        owner,
        position.private_payments_unresolved,
        changeset.into(),
    ) {
        tracing::warn!(
            owner = %owner, position = position.position, %error,
            "private read position not stored; the next launch reads from the last one stored"
        );
    }
}

/// Whether `managed`'s current unresolved marker differs from the one last stored.
pub(super) fn private_marker_stale(
    persister: &WalletPersister,
    owner: Identifier,
    managed: &ManagedIdentity,
) -> bool {
    persister.persists_private_contact_scan_state()
        && persister.private_marker_stored(&owner)
            != Some(
                with_journaled_marker(
                    persister,
                    owner,
                    managed.private_contact_requests_position_record(),
                )
                .private_payments_unresolved,
            )
}

/// Local [`ContactRequest`] representation of a private request (core height 0,
/// deterministic IVs derived from the entry's commitment).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet::identity::network) fn private_request_record(
    sender_id: Identifier,
    recipient_id: Identifier,
    sender_key_index: KeyID,
    recipient_key_index: KeyID,
    request: &PrivateContactRequest,
    commitment: &[u8; 32],
    shared_key: &[u8; 32],
    created_at: u64,
) -> ContactRequest {
    let mut xpub_iv = [0u8; 16];
    let mut label_iv = [0u8; 16];
    xpub_iv.copy_from_slice(&commitment[..16]);
    label_iv.copy_from_slice(&commitment[16..]);
    let mut record = ContactRequest::new(
        sender_id,
        recipient_id,
        sender_key_index,
        recipient_key_index,
        request.account_reference,
        encrypt_extended_public_key(shared_key, &xpub_iv, &request.extended_public_key),
        0,
        created_at,
    );
    record.encrypted_account_label = request
        .account_label
        .as_deref()
        .map(|label| encrypt_account_label(shared_key, &label_iv, label));
    record.auto_accept_proof = request.auto_accept_proof.clone();
    record
}

/// Whether `key` is a valid DashPay ECDSA key for private contact request scanning.
pub(super) fn scanning_key(key: &IdentityPublicKey) -> bool {
    key.key_type() == KeyType::ECDSA_SECP256K1 && recipient_key_purpose_is_valid(key.purpose())
}

/// Whether a private sync reads the store for `managed`.
pub(super) fn scans_private_store(managed: &ManagedIdentity) -> bool {
    managed.identity_index.is_some() && managed.identity.public_keys().values().any(scanning_key)
}

/// Parse `identity`'s secp256k1 public key at `key_id`.
pub(super) fn identity_public_key(
    identity: &Identity,
    key_id: KeyID,
) -> Result<PublicKey, PlatformWalletError> {
    let key = identity.public_keys().get(&key_id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {} has no key {key_id}",
            identity.id()
        ))
    })?;
    PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "key {key_id} of identity {} is not a secp256k1 key: {e}",
            identity.id()
        ))
    })
}
