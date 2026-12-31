//! The hold a shielded transfer of unknown outcome puts on its wallet.
//!
//! A shielded transfer saves its recovery record before its first broadcast
//! ([`ShieldedStore::arm_redrive`]). The record stays while the transfer may have been sent and
//! may still execute, and goes only on proof: a scan reads the transfer's own action, a scan
//! reads another transaction spending one of its notes, its anchor is proven pruned, or the
//! transfer never left the wallet. While such a record is on file the wallet is held:
//!
//! - another shielded transfer from the wallet is refused, whoever it pays;
//! - a payment into the pool (from Platform addresses, an identity or a Core asset lock) is
//!   refused when it pays the address an open transfer pays. One that pays an address of the
//!   wallet itself, or anyone else, goes through.
//!
//! Both refuse with [`PlatformWalletError::ShieldedTransferUnresolved`], before anything is
//! selected, built or sent.
//!
//! The hold is read from the saved records and nothing else, so it needs no state of its own: a
//! restart restores it with the records, and it ends when its record does. A host reads it with
//! [`PlatformWallet::shielded_transfer_hold`] and keeps no copy.
//!
//! # What ends it
//!
//! - The wallet's proof, by itself: the record goes when the transfer is seen executed or is
//!   proven unable to execute, and the hold with it.
//! - The user's release ([`PlatformWallet::release_shielded_transfer_hold`]), for one who
//!   checked and does not wait for the proof. It takes the user's acknowledgement that the
//!   transfer may have executed or may still, and it cancels nothing. The record and the
//!   reservations of its notes stay until the proof arrives, no sync sends the transfer again,
//!   and its history row reads unknown until then. A saved spend that does not read back has no
//!   proof to wait for, so its hold ends only by
//!   [`PlatformWallet::release_unreadable_shielded_transfer_hold`].
//!
//! Nothing else ends it: not a balance, not a restart, not the wallet's removal.
//!
//! # A wallet that is removed
//!
//! Removing a wallet does not cancel a transfer that may have been sent, so the record of an open
//! transfer outlives the removal ([`ShieldedStore::purge_wallet`]), with the reservations of the
//! notes it spends. A wallet added again under the same id is held by it:
//!
//! - its first bind is not refused for the paying account, which it may not know yet. Until that
//!   account is bound nothing reads whom the transfer pays, so it counts as paying anyone;
//! - once the account is bound, the record says whom it pays and how much, a scan finds its notes
//!   reserved, and a shielded sync settles it as any other, sending it again while its anchor
//!   is recorded.
//!
//! While the paying account is not registered, a sync pass drops the record once its anchor is
//! proven pruned (`NetworkShieldedCoordinator::sync`): the transfer can then never execute, and
//! the wallet's own scan shows whether it had. That pass runs with no wallet registered too.
//! The host's history row goes with the wallet, so the record keeps when it was first saved.
//!
//! A saved spend that does not read back (a damaged row, or one whose context this build does not
//! read) holds the wallet too: what it pays is not known, so it is counted as paying anyone.
//!
//! Shielded tips keep their own, narrower rule ([`PlatformWallet::send_shielded_tip`]): a tip is
//! refused when an earlier payment to its recipient is unresolved. A tip's saved transfer is a
//! shielded transfer, so it holds the wallet as any other does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;

use super::activity::compute_activity_id;
use super::activity_recorder::visible_outputs;
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::operations::shielded_actions;
use super::store::{PendingRedrive, ShieldedStore, SubwalletId};
use super::NetworkShieldedCoordinator;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::{PlatformWalletError, WalletResult};

/// A shielded transfer whose recovery record is on file: it is being sent, or it may have been
/// sent and no proof of its outcome has arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedShieldedTransfer {
    /// The shielded account whose notes it spends.
    pub account_index: u32,
    /// The id of its history row
    /// ([`ShieldedActivityEntry::id`](super::ShieldedActivityEntry::id)).
    pub activity_id: [u8; 32],
    /// The raw Orchard address it pays, read back from the saved transition with the paying
    /// account's viewing keys, or from its history row. `None` when neither gives it: the
    /// transfer is then counted as paying anyone.
    pub recipient: Option<[u8; 43]>,
    /// The amount it pays, in credits, from its history row, or read back from the saved
    /// transition as [`Self::recipient`] is. `None` when neither gives it.
    pub amount: Option<u64>,
    /// Its fee, in credits, from its history row. `None` when the row is not on file, as after
    /// its wallet was removed and added again.
    pub fee: Option<u64>,
    /// When the wallet recorded it, in milliseconds since the epoch: the time of its history
    /// row, or, with no row on file, when its record was first saved. `None` when neither
    /// gives it (a record an older build saved, with its row gone).
    pub started_at_ms: Option<u64>,
    /// How many times a shielded sync claimed a re-broadcast of it
    /// ([`PendingRedrive::attempts`]).
    pub rebroadcasts: u32,
}

/// What holds a wallet's shielded transfers ([`PlatformWallet::shielded_transfer_hold`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShieldedTransferHold {
    /// The transfers on file, ordered by account and history id.
    pub transfers: Vec<UnresolvedShieldedTransfer>,
    /// A saved shielded spend of the wallet does not read back, so what it pays is not known.
    /// The wallet is held as by a transfer with no known recipient.
    pub unreadable: bool,
}

impl ShieldedTransferHold {
    /// Whether another shielded transfer from the wallet is refused.
    pub fn is_held(&self) -> bool {
        self.unreadable || !self.transfers.is_empty()
    }

    /// Whether a payment to `recipient` is refused: a transfer on file pays it, or one on file
    /// pays an address that is not known.
    pub fn holds_recipient(&self, recipient: &[u8; 43]) -> bool {
        self.unreadable
            || self
                .transfers
                .iter()
                .any(|transfer| transfer.recipient.is_none_or(|paid| paid == *recipient))
    }
}

/// The transfer a wallet is sending now, from before its record is saved until its call returns:
/// the address it pays. It closes the time between a transfer's admission and its record's save,
/// during which the saved records do not show it yet.
#[derive(Debug, Default)]
pub(crate) struct TransferInFlight(Arc<Mutex<Option<[u8; 43]>>>);

impl TransferInFlight {
    /// Claim the wallet's one transfer in flight, paying `recipient`, or `None` while another
    /// holds it. Never waits: a second transfer queued behind the first would be sent once the
    /// first returned, whatever became of it.
    pub(crate) fn claim(&self, recipient: [u8; 43]) -> Option<TransferInFlightClaim> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return None;
        }
        *slot = Some(recipient);
        Some(TransferInFlightClaim(Arc::clone(&self.0)))
    }

    /// The address the transfer in flight pays, if one is.
    pub(crate) fn recipient(&self) -> Option<[u8; 43]> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A wallet's transfer in flight ([`TransferInFlight::claim`]), given back when dropped: by then
/// the transfer's record is saved, retired or was never made.
#[derive(Debug)]
pub(crate) struct TransferInFlightClaim(Arc<Mutex<Option<[u8; 43]>>>);

impl Drop for TransferInFlightClaim {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The address `record`'s transfer pays and the credits it pays there, as the paying account
/// `views` reads them back from the saved transition: the one address among its outputs that
/// the account's outgoing viewing key recovers, and the sum of the outputs to it. `None` when
/// the outputs the account can read are not the ones the record was saved with, or when they
/// name no such address or more than one.
fn saved_payment(
    record: &PendingRedrive,
    transition: &StateTransition,
    views: &AccountViewingKeys,
) -> Option<([u8; 43], u64)> {
    let outputs = visible_outputs(shielded_actions(transition), views);
    let cmxs: Vec<[u8; 32]> = outputs.iter().map(|output| output.cmx).collect();
    if compute_activity_id(&cmxs) != record.activity_id {
        return None;
    }
    let mut paid = outputs
        .into_iter()
        .filter_map(|output| Some((output.sent_to?.to_raw_address_bytes(), output.value)));
    let (recipient, mut amount) = paid.next()?;
    for (other, value) in paid {
        if other != recipient {
            return None;
        }
        amount = amount.checked_add(value)?;
    }
    Some((recipient, amount))
}

/// The hold on `wallet_id`'s shielded transfers, read from the records `store` has on file.
/// `keys` are the wallet's bound viewing keys, by account, when it has any: without the paying
/// account's keys a transfer's recipient is taken from its history row.
///
/// Fails only when the store cannot list the wallet's records. Nothing is sent by a read, so the
/// failure is one from before any dispatch.
pub(crate) fn transfer_hold(
    store: &FileBackedShieldedStore,
    wallet_id: WalletId,
    keys: Option<&BTreeMap<u32, AccountViewingKeys>>,
) -> WalletResult<ShieldedTransferHold> {
    let mut hold = ShieldedTransferHold {
        transfers: Vec::new(),
        unreadable: store.has_unloaded_note_spends(wallet_id)
            || store.has_quarantined_note_spends(wallet_id),
    };
    let records = store
        .pending_redrives_for_wallet(wallet_id)
        .map_err(|error| PlatformWalletError::from(error).before_dispatch())?;
    for (id, record) in records {
        // A record that does not decode may be a transfer: what it pays is not known.
        let Ok(transition) = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes)
        else {
            hold.unreadable = true;
            continue;
        };
        if !matches!(transition, StateTransition::ShieldedTransfer(_)) {
            continue;
        }
        // A transfer spends notes. One saved with none is damaged, and nothing would ever
        // settle it by its notes: it holds, as a record that does not read.
        if record.nullifiers.is_empty() {
            hold.unreadable = true;
            continue;
        }
        // One the user released holds no more. Its record stays for a proof to settle.
        if store.is_transfer_released(id, &record.activity_id) {
            continue;
        }
        hold.transfers
            .push(unresolved_transfer(store, id, &record, &transition, keys));
    }
    // The user released what does not read back.
    hold.unreadable = hold.unreadable && !store.unreadable_spends_released(wallet_id);
    hold.transfers
        .sort_by_key(|transfer| (transfer.account_index, transfer.activity_id));
    Ok(hold)
}

fn unresolved_transfer(
    store: &FileBackedShieldedStore,
    id: SubwalletId,
    record: &PendingRedrive,
    transition: &StateTransition,
    keys: Option<&BTreeMap<u32, AccountViewingKeys>>,
) -> UnresolvedShieldedTransfer {
    // A row that does not read leaves the details unknown; the transfer holds all the same.
    // After a wallet removal the host has no row left, so the record itself has to say what it
    // can: whom it pays and how much, from its saved transition, and when it was saved.
    let row = store
        .get_activity_by_entry_id(id, &record.activity_id)
        .ok()
        .flatten();
    let saved = keys
        .and_then(|keys| keys.get(&id.account_index))
        .and_then(|views| saved_payment(record, transition, views));
    let recipient = saved.map(|(recipient, _)| recipient).or_else(|| {
        row.as_ref()
            .and_then(|row| row.counterparty.as_deref())
            .and_then(|counterparty| <[u8; 43]>::try_from(counterparty).ok())
    });
    UnresolvedShieldedTransfer {
        account_index: id.account_index,
        activity_id: record.activity_id,
        recipient,
        amount: row
            .as_ref()
            .map(|row| row.amount)
            .or(saved.map(|(_, amount)| amount)),
        fee: row.as_ref().and_then(|row| row.fee),
        started_at_ms: row
            .as_ref()
            .map(|row| row.created_at_ms)
            .filter(|created| *created != 0)
            .or_else(|| store.redrive_started_at_ms(id, &record.activity_id)),
        rebroadcasts: record.attempts,
    }
}

impl PlatformWallet {
    /// What holds this wallet's shielded transfers: each shielded transfer whose outcome is not
    /// known, with what a host shows for it, read from the records the wallet saved before
    /// sending them. See the [module docs](self).
    ///
    /// A transfer being sent now is listed from the moment its record is saved, shortly before
    /// its broadcast, and leaves the list when its call returns with a proved outcome. Nothing
    /// here is kept by the host: read it again after a shielded sync and after every send.
    ///
    /// The wallet need not be bound on `coordinator`: the records are restored when the store is
    /// opened, so the hold reads before the first bind of a session. Without the paying
    /// account's viewing keys a transfer's recipient comes from its history row, once the host
    /// has handed that back.
    pub async fn shielded_transfer_hold(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<ShieldedTransferHold> {
        let keys = self.shielded().keys.read().await.clone();
        let store = coordinator.store().read().await;
        transfer_hold(&store, self.wallet_id(), keys.as_ref())
    }

    /// Whether a shielded transfer from this wallet would be refused now: `Ok` when none is
    /// being sent and nothing holds the wallet, and
    /// [`PlatformWalletError::ShieldedTransferUnresolved`] otherwise. For a host to ask before
    /// it resolves the seed, which may prompt the user. It claims nothing: the transfer itself
    /// is admitted, or refused, when it is sent.
    pub async fn ensure_shielded_transfer_not_held(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        if self.shielded().transfer_in_flight.recipient().is_some()
            || self.shielded_transfer_hold(coordinator).await?.is_held()
        {
            return Err(PlatformWalletError::ShieldedTransferUnresolved);
        }
        Ok(())
    }

    /// Release the hold of the shielded transfer `(account_index, activity_id)`, one of
    /// [`ShieldedTransferHold::transfers`], on the user's word. The proof that settles a
    /// transfer ends its hold by itself; this is for the user who checked and does not want to
    /// wait for it.
    ///
    /// It DOES NOT cancel the transfer: it may have executed, or may still, so a payment made
    /// after the release can pay a second time. `acknowledge_possible_execution` must be `true`
    /// ([`PlatformWalletError::InvalidParameter`] otherwise): the host obtains the user's
    /// informed acknowledgement first, after a shielded sync, since a sync may settle the
    /// transfer and end the hold with no risk.
    ///
    /// After a release the transfer's record and the reservations of its notes stay until a
    /// proof settles it, no sync sends it again, and its history row reads unknown until then.
    /// Refused while a transfer from this wallet is being sent. A transfer that is settled
    /// already is no error.
    pub async fn release_shielded_transfer_hold(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> WalletResult<()> {
        self.ensure_release_acknowledged(acknowledge_possible_execution)?;
        coordinator
            .release_transfer_hold(self.wallet_id(), account_index, activity_id)
            .await
    }

    /// Release the hold that this wallet's saved shielded spends that do not read back put on
    /// it ([`ShieldedTransferHold::unreadable`]), on the user's word. No sync can settle a
    /// record it cannot read, so this is the one way out of that hold.
    ///
    /// What such a record pays is not known: it may be a payment that executed, or one that
    /// still may, so a payment made after the release can pay a second time.
    /// `acknowledge_possible_execution` must be `true`, as for
    /// [`Self::release_shielded_transfer_hold`]. The release lasts until the wallet is removed.
    pub async fn release_unreadable_shielded_transfer_hold(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        acknowledge_possible_execution: bool,
    ) -> WalletResult<()> {
        self.ensure_release_acknowledged(acknowledge_possible_execution)?;
        coordinator
            .release_unreadable_transfer_hold(self.wallet_id())
            .await
    }

    fn ensure_release_acknowledged(&self, acknowledged: bool) -> WalletResult<()> {
        if !acknowledged {
            return Err(PlatformWalletError::InvalidParameter(
                "releasing the hold requires acknowledgement that the earlier shielded transfer \
                 may already have executed or could still execute"
                    .to_owned(),
            ));
        }
        if self.shielded().transfer_in_flight.recipient().is_some() {
            return Err(PlatformWalletError::InvalidParameter(
                "a shielded transfer from this wallet is being sent; its hold can be released \
                 once that call has returned"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Admit one shielded transfer paying `recipient`, or refuse it with
    /// [`PlatformWalletError::ShieldedTransferUnresolved`] while the wallet is held
    /// ([`ShieldedTransferHold::is_held`]) or another transfer from it is being sent. The claim
    /// is held until the transfer's call returns.
    pub(crate) async fn admit_shielded_transfer(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        recipient: &[u8; 43],
    ) -> WalletResult<TransferInFlightClaim> {
        let claim = self.claim_transfer_in_flight(recipient)?;
        let keys = self.shielded().keys.read().await.clone();
        let store = coordinator.store().read().await;
        if transfer_hold(&store, self.wallet_id(), keys.as_ref())?.is_held() {
            return Err(PlatformWalletError::ShieldedTransferUnresolved);
        }
        Ok(claim)
    }

    /// Claim the wallet's one transfer in flight for a transfer paying `recipient`
    /// ([`TransferInFlight::claim`]), or refuse with
    /// [`PlatformWalletError::ShieldedTransferUnresolved`] while another is being sent.
    pub(crate) fn claim_transfer_in_flight(
        &self,
        recipient: &[u8; 43],
    ) -> WalletResult<TransferInFlightClaim> {
        self.shielded()
            .transfer_in_flight
            .claim(*recipient)
            .ok_or(PlatformWalletError::ShieldedTransferUnresolved)
    }

    /// Refuse a payment into the pool for `recipient` with
    /// [`PlatformWalletError::ShieldedTransferUnresolved`] while a shielded transfer of unknown
    /// outcome from this wallet pays that address ([`ShieldedTransferHold::holds_recipient`]),
    /// or one being sent does. A payment to an address of the wallet itself is never refused: it
    /// pays nobody twice.
    pub(crate) async fn ensure_no_unresolved_transfer_to(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        recipient: &[u8; 43],
    ) -> WalletResult<()> {
        let keys = self.shielded().keys.read().await.clone();
        let own = keys
            .as_ref()
            .is_some_and(|keys| keys.values().any(|views| views.is_own_recipient(recipient)));
        if own {
            return Ok(());
        }
        if self.shielded().transfer_in_flight.recipient() == Some(*recipient) {
            return Err(PlatformWalletError::ShieldedTransferUnresolved);
        }
        let store = coordinator.store().read().await;
        if transfer_hold(&store, self.wallet_id(), keys.as_ref())?.holds_recipient(recipient) {
            return Err(PlatformWalletError::ShieldedTransferUnresolved);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
