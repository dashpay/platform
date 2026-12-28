//! The shielded payments one of the wallet's identities received in its own account, each with the
//! contact its address was given to.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dpp::fee::Credits;
use dpp::prelude::Identifier;
use grovedb_commitment_tree::PaymentAddress;
use platform_encryption::SHIELDED_DIVERSIFIER_INDEX_LEN;

use super::activity::{compute_activity_id, independent_receipts};
use super::keys::AccountViewingKeys;
use super::note_selection::{lone_note_transfer_fee, transferable_amount};
use super::operations::note_recipient;
use super::store::{ShieldedNote, ShieldedStore, SubwalletId};
use super::tip_payment::SHIELDED_IDENTITY_BALANCE_WAIT;
use super::{shielded_identity_account_index, NetworkShieldedCoordinator};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::WalletResult;

/// Whom the identity gave the address a payment was paid to.
///
/// It names who was given the address, not who paid: anyone who has learned an address can pay it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidShieldedAddress {
    /// The address the identity gave this contact in a contact request.
    OfContact(Identifier),
    /// An address the identity gave a contact, and the wallet does not know which one. The contact
    /// requests the identity sent were not all read yet
    /// (`IdentityWallet::sync_private_contact_requests_v2`), or a newer request to the contact has
    /// taken the place of the one that carried it
    /// ([`PlatformWallet::received_shielded_payments`]).
    OfUnknownContact,
    /// Any other address of the account, as the one the identity's profile publishes: a tip.
    Other,
}

/// One payment an identity received in its own shielded account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceivedShieldedPayment {
    /// Whom the address it was paid to was given to.
    pub paid_to: PaidShieldedAddress,
    /// What was paid.
    pub credits: Credits,
    /// The commitment of the note that holds it. The entry of the payment in the shielded activity
    /// lists it (`ShieldedActivityEntry::note_cmxs`).
    pub note_commitment: [u8; 32],
    /// The height the wallet's scan had reached when it found the payment. The payment is in that
    /// block or an earlier one: this is not the height it was made at, and a wallet restored later
    /// gives another one.
    pub seen_at_height: u64,
    /// When the wallet first saw it, in milliseconds since the Unix epoch, as its entry in the
    /// shielded activity has it. `None` where the wallet does not know, as for the payments a
    /// restored wallet's first scan finds.
    pub first_seen_ms: Option<u64>,
    /// Whether the scan saw it spent.
    pub is_spent: bool,
    /// Whether it cannot be spent on its own: a shielded transfer of this payment alone would cost
    /// at least what it holds. Together with others of the account it still can be.
    pub needs_others_to_spend: bool,
}

/// The shielded payments an identity received ([`PlatformWallet::received_shielded_payments`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedShieldedPayments {
    /// Whether the account was scanned or restored. Until it was, an empty list does not mean that
    /// nothing was received.
    pub is_established: bool,
    /// Whether the seed proved in this session that the account is the identity's
    /// ([`PlatformWallet::prepare_shielded_identity_address`]). Until it did, the payments to an
    /// address of a contact are listed, which the address itself proves to be the identity's, and
    /// the others are left out.
    pub is_account_proved: bool,
    /// Whether the wallet can name the contact of every payment it found to an address given to
    /// one. While it cannot, a contact may have paid more than the payments listed as theirs: the
    /// others are listed as [`PaidShieldedAddress::OfUnknownContact`], and left out while the
    /// account is not proved. So do not say then that a contact paid nothing.
    pub is_every_contact_known: bool,
    /// The fee of a shielded transfer that spends one payment, which
    /// [`ReceivedShieldedPayment::needs_others_to_spend`] compares with.
    pub lone_transfer_fee: Credits,
    /// What a shielded transfer of all the account can send now would deliver, its fee taken. 0 when
    /// the fee takes all of it, when pending spends hold the notes, and while the account is not
    /// proved. A plan for that transfer ([`PlatformWallet::shielded_plan_spend`] with
    /// [`ShieldedSpendAmount::Sweep`]) has the exact amount and fee to confirm.
    ///
    /// Priced, as `lone_transfer_fee` is, at the protocol version the SDK builds at. While the
    /// network is verified to run another one (a pinned SDK, or a network newer than this SDK), a
    /// plan or a spend of it is refused with nothing sent.
    ///
    /// [`ShieldedSpendAmount::Sweep`]: super::note_selection::ShieldedSpendAmount::Sweep
    pub movable_credits: Credits,
    /// The credits of the listed payments to an address given to a contact that are not spent.
    pub unspent_from_contacts: Credits,
    /// The payments, the one found last in the note tree first.
    pub payments: Vec<ReceivedShieldedPayment>,
}

/// The contact each address the identity gave is of, by the address's diversifier index.
type ContactIndices = BTreeMap<[u8; SHIELDED_DIVERSIFIER_INDEX_LEN], Identifier>;

impl PlatformWallet {
    /// The shielded payments the wallet identity `identity_id` received in its own account, spent
    /// ones included, each with the contact whose address was paid. Reads local state only, and
    /// changes nothing. The change of the account's own spends is not a payment and is left out.
    ///
    /// What a host has to know about the contact:
    /// - It is whom the address was given to, not who paid ([`PaidShieldedAddress`]).
    /// - It is known for the newest request the identity sent to each contact, which a host
    ///   restores with its contacts, and for every request it sent through a key exchange, once
    ///   those were read in this process (`IdentityWallet::sync_private_contact_requests_v2`). Of
    ///   the older request kinds only the newest one is kept: a payment to the address of an
    ///   earlier one is [`PaidShieldedAddress::OfUnknownContact`].
    ///
    /// Fails with [`PlatformWalletError::IdentityNotFound`] for an identity this wallet does not
    /// hold, with [`PlatformWalletError::IdentityIndexNotSet`] for one with no known slot, with
    /// [`PlatformWalletError::ShieldedNotBound`] for a `coordinator` other than the one the wallet
    /// is bound on, with [`PlatformWalletError::WalletNotFound`] when the wallet was removed
    /// meanwhile, and with [`PlatformWalletError::ShieldedStoreError`] for a stored note that
    /// cannot be read.
    pub async fn received_shielded_payments(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> WalletResult<ReceivedShieldedPayments> {
        let (account, given) = {
            let info = self.ledger().read().await?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .filter(|identity| identity.wallet_id == Some(self.wallet_id()))
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let slot = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*identity_id))?;
            (
                shielded_identity_account_index(slot)?,
                managed.given_address_references(),
            )
        };
        self.ensure_shielded_bound_on(coordinator)?;
        let (is_established, receipts, unspent) = {
            // The notes and whether they are all of them, at one moment
            let (ledger, store) = coordinator.local_ledger(self.wallet_id()).await?;
            let id = SubwalletId::new(self.wallet_id(), account);
            let (receipts, unspent) = match store {
                Some(store) => (
                    receipts_of(&*store, id)?,
                    store
                        .get_unspent_notes(id)
                        .map_err(PlatformWalletError::shielded_store)?,
                ),
                None => (Vec::new(), Vec::new()),
            };
            (
                ledger.established_account(account).is_some(),
                receipts,
                unspent,
            )
        };
        let views = {
            let keys = self.shielded().keys.read().await;
            keys.as_ref().and_then(|keys| keys.get(&account).cloned())
        };
        // Last, so that they stand for the account that was read
        let is_account_proved =
            self.prepared_shielded_identity_account(identity_id).await == Some(account);
        self.ensure_shielded_attached()?;
        let version = self.sdk().version();
        let lone_transfer_fee = lone_note_transfer_fee(version)?;
        let movable_credits = if is_account_proved {
            transferable_amount(&unspent, version)?
        } else {
            0
        };
        // An identity found since the last bind has no account to receive in yet
        let mut payments = Vec::new();
        let mut is_every_contact_known = true;
        if let Some(views) = views {
            let contacts = contact_indices(&views, identity_id, &given);
            // Looking an address up is most of the work, and many payments have few addresses
            let mut looked_up = BTreeMap::new();
            for (note, first_seen_ms) in receipts {
                let address = readable_address(&note)?;
                let paid_to = *looked_up
                    .entry(address.to_raw_address_bytes())
                    .or_insert_with(|| paid_address(&views, &contacts, &address));
                is_every_contact_known &= paid_to != PaidShieldedAddress::OfUnknownContact;
                if is_account_proved || matches!(paid_to, PaidShieldedAddress::OfContact(_)) {
                    payments.push(ReceivedShieldedPayment {
                        paid_to,
                        credits: note.value,
                        note_commitment: note.cmx,
                        seen_at_height: note.block_height,
                        first_seen_ms,
                        is_spent: note.is_spent,
                        needs_others_to_spend: note.value <= lone_transfer_fee,
                    });
                }
            }
        }
        let unspent_from_contacts = payments
            .iter()
            .filter(|payment| !payment.is_spent && payment.paid_to != PaidShieldedAddress::Other)
            .try_fold(0u64, |sum, payment| sum.checked_add(payment.credits))
            .ok_or_else(|| {
                PlatformWalletError::ShieldedStoreError(
                    "the payments received from contacts exceed u64".to_string(),
                )
            })?;
        Ok(ReceivedShieldedPayments {
            is_established,
            is_account_proved,
            is_every_contact_known,
            lone_transfer_fee,
            movable_credits,
            unspent_from_contacts,
            payments,
        })
    }

    /// [`Self::received_shielded_payments`] for a caller that must not wait, as
    /// [`Self::shielded_identity_balance_now`] is for the balance, with the same limit and the same
    /// [`PlatformWalletError::ShieldedBalanceBusy`] when it is reached: keep what was read last, and
    /// read again later.
    pub async fn received_shielded_payments_now(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
    ) -> WalletResult<ReceivedShieldedPayments> {
        tokio::time::timeout(
            SHIELDED_IDENTITY_BALANCE_WAIT,
            self.received_shielded_payments(coordinator, identity_id),
        )
        .await
        .unwrap_or(Err(PlatformWalletError::ShieldedBalanceBusy))
    }
}

/// The notes others paid to `id`, the last in the tree first, each with when the wallet first saw it.
fn receipts_of<S: ShieldedStore>(
    store: &S,
    id: SubwalletId,
) -> WalletResult<Vec<(ShieldedNote, Option<u64>)>> {
    let notes = store
        .get_all_notes(id)
        .map_err(PlatformWalletError::shielded_store)?;
    let outgoing = store
        .get_outgoing_notes(id)
        .map_err(PlatformWalletError::shielded_store)?;
    let mut receipts = independent_receipts(&notes, &outgoing)
        .map(|note| {
            // A receipt is an entry of its own, found by its id
            let entry = store
                .get_activity_by_entry_id(id, &compute_activity_id(&[note.cmx]))
                .map_err(PlatformWalletError::shielded_store)?;
            let first_seen_ms = entry.map(|entry| entry.created_at_ms).filter(|ms| *ms > 0);
            Ok((note.clone(), first_seen_ms))
        })
        .collect::<WalletResult<Vec<_>>>()?;
    receipts.sort_by_key(|(note, _)| std::cmp::Reverse(note.position));
    Ok(receipts)
}

fn contact_indices(
    views: &AccountViewingKeys,
    owner_id: &Identifier,
    given: &BTreeSet<(Identifier, u64)>,
) -> ContactIndices {
    given
        .iter()
        .map(|(contact, reference)| {
            let index = views.contact_index(owner_id.as_bytes(), contact.as_bytes(), *reference);
            (index, *contact)
        })
        .collect()
}

/// The address `note` was paid to. A note without one is refused, as a spend of it is: nobody can be
/// named for it.
fn readable_address(note: &ShieldedNote) -> WalletResult<PaymentAddress> {
    note_recipient(&note.note_data).ok_or_else(|| {
        PlatformWalletError::ShieldedStoreError(format!(
            "the stored note at position {} has no readable address",
            note.position
        ))
    })
}

fn paid_address(
    views: &AccountViewingKeys,
    contacts: &ContactIndices,
    address: &PaymentAddress,
) -> PaidShieldedAddress {
    match views.contact_index_of(address) {
        None => PaidShieldedAddress::Other,
        Some(index) => contacts
            .get(&index)
            .map_or(PaidShieldedAddress::OfUnknownContact, |contact| {
                PaidShieldedAddress::OfContact(*contact)
            }),
    }
}
