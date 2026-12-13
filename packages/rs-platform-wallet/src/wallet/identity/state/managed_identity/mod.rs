//! Managed identity that combines a Platform Identity with wallet-specific metadata

mod contact_requests;
mod contacts;
mod dashpay;
mod identity_ops;
mod key_exchanges;
mod requests_read;
mod sync;
mod unsaved;

#[cfg(feature = "shielded")]
pub(crate) use contact_requests::same_request;
pub(crate) use contact_requests::{freshness, predates, SentContactRequestOutcome};
#[cfg(feature = "shielded")]
pub(crate) use dashpay::HeldPayment;
pub use dashpay::{DashPayState, PrivateContact};
pub(crate) use identity_ops::with_raised_limits;
pub(crate) use key_exchanges::BookIncarnation;
pub use key_exchanges::{
    ExchangeWriter, KeyExchangeBook, KeyExchangeDocumentsRestore, PrivateContactRequestV2Contents,
    StoredKeyExchange, StoredPrivateContactRequestV2, WrappedKeyExchangeSecret,
    WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};
pub(crate) use requests_read::{KeyExchangeRequestsRead, OpenRequests, ReadNote, ReadOf};

pub use crate::wallet::identity::types::block_time::{self, BlockTime};
pub use crate::wallet::identity::types::key_storage::{
    self, DpnsFetch, DpnsNameInfo, IdentityStatus, KeyStorage, PrivateKeyData,
};

use dpp::identity::{Identity, KeyID};
use std::collections::BTreeSet;

/// A managed identity that combines an Identity with wallet-specific metadata.
///
/// Two buckets the manager keeps these in:
///
/// - `IdentityManager.wallet_identities[wallet_id][identity_index]` —
///   wallet-owned, signing-capable. `wallet_id == Some(_)`,
///   `identity_index == Some(_)`.
/// - `IdentityManager.out_of_wallet_identities[identity_id]` —
///   observed read-only. `wallet_id == None`, `identity_index == None`.
///   Cannot sign — not because of an explicit "watched" flag, but because
///   there's no wallet to derive private keys from.
#[derive(Debug, Clone)]
pub struct ManagedIdentity {
    /// The Platform identity
    pub identity: Identity,

    /// The BIP-9 HD identity index used during registration or discovery.
    pub identity_index: Option<u32>,

    /// Last block time when balance was updated for this identity
    pub last_updated_balance_block_time: Option<BlockTime>,

    /// Latest verified balance still owed to persistence. Retained after a
    /// store fails; scalar snapshots must carry it until a successful
    /// retry. Query results are published only after that retry commits.
    pending_balance_snapshot: Option<(u64, BlockTime)>,

    /// Last block time when keys were synced for this identity
    pub last_synced_keys_block_time: Option<BlockTime>,

    /// Identity lifecycle status on Platform.
    pub status: IdentityStatus,

    /// DPNS usernames associated with this identity.
    pub dpns_names: Vec<DpnsNameInfo>,

    /// DPNS labels this identity is currently contending for — names that are still in the
    /// contested-voting period and haven't been resolved (won or locked) yet.
    pub contested_dpns_names: Vec<String>,

    /// Wallet identifier (`SHA256(root_pub_key || chain_code)`) of the wallet that owns this
    /// identity, if known. Set during gap-limit scan and identity recovery.
    pub wallet_id: Option<[u8; 32]>,

    /// The keys a refresh has checked against the wallet's seed since this identity was loaded,
    /// whatever the check found, so that a later refresh reads the seed only for a new key. In
    /// memory only: which stored rows hold a derivation breadcrumb is the host's to know.
    seed_checked_keys: BTreeSet<KeyID>,

    /// The last attempt to store this identity whole, with the breadcrumbs of its keys, failed
    /// ([`Self::store_fetched_identity_keys`]). The registration lock that paid for it is then a
    /// way to store it, so it must stay unconsumed, also when the wallet still owes the store the
    /// identity: the store may yet refuse it for good. In memory only: after a restart an identity
    /// that was not stored is not held, or is held without keys when only its row was stored since.
    unstored_for_its_lock: bool,

    dashpay: DashPayState,

    /// The private key exchanges this identity is part of: its cursors over the key exchange
    /// buckets and the exchanges it opened. Module-private like `dashpay`: reads go through
    /// [`Self::key_exchanges`].
    key_exchanges: KeyExchangeBook,

    unsaved: unsaved::Unsaved,
}

impl ManagedIdentity {
    pub(crate) fn is_unstored_for_its_lock(&self) -> bool {
        self.unstored_for_its_lock
    }

    /// The private key exchanges this identity is part of.
    pub fn key_exchanges(&self) -> &KeyExchangeBook {
        &self.key_exchanges
    }

    /// Mutable access to the key exchange book: the sync that reads the buckets, and the
    /// load that restores what was persisted. Bypasses persistence, as the other `*_mut`
    /// replay surfaces do.
    pub fn key_exchanges_mut(&mut self) -> &mut KeyExchangeBook {
        &mut self.key_exchanges
    }

    /// Read access to this identity's DashPay social state.
    pub fn dashpay(&self) -> &DashPayState {
        &self.dashpay
    }

    /// Mutable access to the DashPay profile cache.
    ///
    /// Replay/restore surface: bypasses persistence on purpose (the changeset being applied is
    /// already durable). Live mutations that must persist go through [`Self::set_dashpay_profile`].
    pub fn dashpay_profile_mut(&mut self) -> &mut Option<crate::wallet::identity::DashPayProfile> {
        &mut self.dashpay.profile
    }

    /// Mutable access to the DashPay payment-history cache.
    ///
    /// Replay/restore surface: bypasses persistence and the rollback-on-persist-failure contract of
    /// [`Self::record_dashpay_payment`], which live mutations must use.
    pub fn dashpay_payments_mut(
        &mut self,
    ) -> &mut std::collections::BTreeMap<String, crate::wallet::identity::PaymentEntry> {
        &mut self.dashpay.payments
    }

    /// Mutable access to the per-contact sent-payment sweep table digests.
    ///
    /// In-memory only — never persisted; see the field docs on
    /// [`DashPayState::sent_payment_reconcile_swept_table`] for why the guard
    /// is a digest of the scanned table rather than a flag or a height.
    pub fn dashpay_sent_payment_reconcile_swept_table_mut(
        &mut self,
    ) -> &mut std::collections::BTreeMap<dpp::prelude::Identifier, [u8; 32]> {
        &mut self.dashpay.sent_payment_reconcile_swept_table
    }

    /// Restore one cached contact profile from persistence, together with
    /// its proof height: an entry that changes the cached profile drops the
    /// height of the one it replaces (its own height is not known, so a later
    /// sweep takes the next answer for that contact); an entry that carries
    /// the cached profile unchanged keeps it, so a lagging node still cannot
    /// revert it, and keeps the later of the two check times, so a replay
    /// never makes the contact due before its refresh window ends.
    ///
    /// Replay/restore surface: bypasses persistence on purpose (the entry is
    /// already durable). The live writer is the profile sync sweep, which
    /// persists a snapshot after writing.
    pub fn restore_dashpay_contact_profile(
        &mut self,
        contact_id: dpp::prelude::Identifier,
        mut entry: crate::wallet::identity::ContactProfileEntry,
    ) {
        let dashpay = &mut self.dashpay;
        match dashpay.contact_profiles.get(&contact_id) {
            Some(cached) if cached.profile == entry.profile => {
                entry.checked_at_ms = entry.checked_at_ms.max(cached.checked_at_ms);
            }
            _ => {
                dashpay.contact_profile_heights.remove(&contact_id);
            }
        }
        dashpay.contact_profiles.insert(contact_id, entry);
    }

    /// Mutable access to the contact-profile sweep's in-memory state: the
    /// cached profiles, the proof height of each, and whether a change still
    /// awaits a durable store.
    pub(crate) fn dashpay_contact_profile_sync_mut(
        &mut self,
    ) -> (
        &mut std::collections::BTreeMap<
            dpp::prelude::Identifier,
            crate::wallet::identity::ContactProfileEntry,
        >,
        &mut std::collections::BTreeMap<dpp::prelude::Identifier, u64>,
        &mut bool,
    ) {
        let dashpay = &mut self.dashpay;
        (
            &mut dashpay.contact_profiles,
            &mut dashpay.contact_profile_heights,
            &mut dashpay.contact_profiles_unsettled,
        )
    }

    /// Record a state transition stream's word that `contact_id`'s profile
    /// changed in the block at `height`, when
    /// [`DashPayState::owes_contact_profile_read`] says a read is owed for
    /// it; see [`DashPayState::contact_profile_changes`]. Of two changes, the
    /// later one is kept. Returns whether a read is owed.
    pub(crate) fn note_dashpay_contact_profile_change(
        &mut self,
        contact_id: dpp::prelude::Identifier,
        height: u64,
    ) -> bool {
        if !self.dashpay.owes_contact_profile_read(&contact_id, height) {
            return false;
        }
        let changed_at = self
            .dashpay
            .contact_profile_changes
            .entry(contact_id)
            .or_insert(height);
        *changed_at = (*changed_at).max(height);
        true
    }

    /// A profile read of `contact_id` was proved at `height`: it has seen
    /// every change a stream reported at or below that height. A change
    /// reported above it stays, and the contact stays due.
    pub(crate) fn settle_dashpay_contact_profile_change(
        &mut self,
        contact_id: &dpp::prelude::Identifier,
        height: u64,
    ) {
        let changes = &mut self.dashpay.contact_profile_changes;
        if changes
            .get(contact_id)
            .is_some_and(|changed_at| height >= *changed_at)
        {
            changes.remove(contact_id);
        }
    }

    /// Mutable access to the per-session contact-rescan guard set.
    ///
    /// In-memory only — never persisted; see the field docs on [`DashPayState::rescan_triggered`]
    /// for how it composes with the wallet's durable backfill record.
    pub fn dashpay_rescan_triggered_mut(
        &mut self,
    ) -> &mut std::collections::BTreeSet<dpp::prelude::Identifier> {
        &mut self.dashpay.rescan_triggered
    }

    /// Mutable access to the deferred contact-crypto queue.
    ///
    /// The queue's dedup invariant (≤ 1 entry per `(owner, contact, kind)`) lives in
    /// [`upsert_pending_contact_crypto`](crate::changeset::upsert_pending_contact_crypto) — callers
    /// inserting entries must go through it.
    pub fn dashpay_pending_contact_crypto_mut(
        &mut self,
    ) -> &mut Vec<crate::changeset::PendingContactCrypto> {
        &mut self.dashpay.pending_contact_crypto
    }
}

#[cfg(test)]
mod tests;
