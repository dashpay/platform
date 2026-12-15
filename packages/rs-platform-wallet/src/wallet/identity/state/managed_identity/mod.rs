//! Managed identity that combines a Platform Identity with wallet-specific metadata
//!
//! This module provides the `ManagedIdentity` struct which wraps a Platform Identity
//! with additional metadata for wallet management.

mod contact_requests;
mod contacts;
mod dashpay;
mod identity_ops;
mod key_exchanges;
mod sync;

pub(crate) use contact_requests::{freshness, predates, SentContactRequestOutcome};
pub use dashpay::{DashPayState, PrivateContact};
pub(crate) use identity_ops::with_raised_limits;
pub(crate) use key_exchanges::BookIncarnation;
pub use key_exchanges::{
    ExchangeWriter, KeyExchangeBook, KeyExchangeDocumentsRestore, PrivateContactRequestV2Contents,
    StoredKeyExchange, StoredPrivateContactRequestV2, WrappedKeyExchangeSecret,
    WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};

// `block_time` + `key_storage` moved to `crate::wallet::identity::types`.
// Re-export so every `impl ManagedIdentity` block below keeps working
// unchanged and external users can still reach them through the old
// `state::managed_identity::*` path.
pub use crate::wallet::identity::types::block_time::{self, BlockTime};
pub use crate::wallet::identity::types::key_storage::{
    self, DpnsFetch, DpnsNameInfo, IdentityStatus, KeyStorage, PrivateKeyData,
};

use dpp::identity::Identity;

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
    ///
    /// This is the index in the derivation path
    /// `m/9'/coin'/5'/0'/key_type'/identity_index'/key_id'`.
    /// Recorded during identity registration or gap-limit discovery so that
    /// subsequent operations (signing, ECDH) can derive the correct keys.
    ///
    /// `Some(idx)` when this identity lives in a wallet's bucket — `idx` is
    /// the inner BTreeMap key. `None` for out-of-wallet identities; they
    /// have no HD-derivation context.
    pub identity_index: Option<u32>,

    /// Last block time when balance was updated for this identity
    pub last_updated_balance_block_time: Option<BlockTime>,

    /// Latest verified balance still owed to persistence. Retained after either
    /// store or flush fails; scalar snapshots must carry it until a successful
    /// retry. Query results are published only after that retry commits.
    pending_balance_snapshot: Option<(u64, BlockTime)>,

    /// Last block time when keys were synced for this identity
    pub last_synced_keys_block_time: Option<BlockTime>,

    /// Identity lifecycle status on Platform.
    pub status: IdentityStatus,

    /// DPNS usernames associated with this identity.
    pub dpns_names: Vec<DpnsNameInfo>,

    /// DPNS labels this identity is currently contending for —
    /// names that are still in the contested-voting period and
    /// haven't been resolved (won or locked) yet.
    ///
    /// Caches only the label list. Contest metadata (contenders,
    /// votes, end time) changes throughout the voting period, so
    /// caching it would go stale quickly — the UI queries it fresh
    /// via `Sdk::get_non_resolved_dpns_contests_for_identity` when
    /// it needs the details. Resolved contests (won or locked)
    /// should migrate off this list and onto `dpns_names` on
    /// success.
    pub contested_dpns_names: Vec<String>,

    /// Wallet identifier (`SHA256(root_pub_key || chain_code)`) of
    /// the wallet that owns this identity, if known. Set during
    /// gap-limit scan and identity recovery.
    ///
    /// Denormalized — when the identity lives in the wallet bucket
    /// this is also the outer `BTreeMap` key. `None` means the identity
    /// lives in the out-of-wallet bucket (observed only).
    pub wallet_id: Option<[u8; 32]>,

    /// DashPay social state layered on this identity: contacts, contact
    /// requests, profile, payments, sync cursors, deferred crypto. See
    /// [`DashPayState`] for the per-field contracts.
    ///
    /// Module-private on purpose: reads go through [`Self::dashpay`],
    /// invariant-carrying mutations through the methods on this type,
    /// and open-tier cache writes through the `*_mut` accessors. Keeping
    /// the field sealed also rules out whole-value replacement
    /// (`mem::take` / reassignment), which would silently wipe the
    /// guarded relationship maps and sync cursors.
    dashpay: DashPayState,

    /// The private key exchanges this identity is part of: its cursors over the key exchange
    /// buckets and the exchanges it opened. Module-private like `dashpay`: reads go through
    /// [`Self::key_exchanges`].
    key_exchanges: KeyExchangeBook,
}

impl ManagedIdentity {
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
    /// Replay/restore surface: bypasses persistence on purpose (the
    /// changeset being applied is already durable). Live mutations that
    /// must persist go through [`Self::set_dashpay_profile`].
    pub fn dashpay_profile_mut(&mut self) -> &mut Option<crate::wallet::identity::DashPayProfile> {
        &mut self.dashpay.profile
    }

    /// Mutable access to the DashPay payment-history cache.
    ///
    /// Replay/restore surface: bypasses persistence and the
    /// rollback-on-persist-failure contract of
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

    /// Mutable access to the cached contact profiles.
    ///
    /// Replay/restore surface: bypasses persistence on purpose (the
    /// changeset being applied is already durable). The live writer is
    /// the profile sync sweep, which persists a snapshot after writing.
    pub fn dashpay_contact_profiles_mut(
        &mut self,
    ) -> &mut std::collections::BTreeMap<
        dpp::prelude::Identifier,
        crate::wallet::identity::ContactProfileEntry,
    > {
        &mut self.dashpay.contact_profiles
    }

    /// Mutable access to the per-session contact-rescan guard set.
    ///
    /// In-memory only — never persisted; see the field docs on
    /// [`DashPayState::rescan_triggered`] for how it composes with the
    /// wallet's durable backfill record.
    pub fn dashpay_rescan_triggered_mut(
        &mut self,
    ) -> &mut std::collections::BTreeSet<dpp::prelude::Identifier> {
        &mut self.dashpay.rescan_triggered
    }

    /// Mutable access to the deferred contact-crypto queue.
    ///
    /// The queue's dedup invariant (≤ 1 entry per
    /// `(owner, contact, kind)`) lives in
    /// [`upsert_pending_contact_crypto`](crate::changeset::upsert_pending_contact_crypto) —
    /// callers inserting entries must go through it.
    pub fn dashpay_pending_contact_crypto_mut(
        &mut self,
    ) -> &mut Vec<crate::changeset::PendingContactCrypto> {
        &mut self.dashpay.pending_contact_crypto
    }
}

#[cfg(test)]
mod tests;
