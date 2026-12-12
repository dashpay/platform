//! Core identity operations for ManagedIdentity

use super::key_storage::{DpnsFetch, DpnsNameInfo, IdentityStatus};
use super::ManagedIdentity;
use crate::changeset::{
    IdentityChangeSet, IdentityEntry, IdentityKeyEntry, IdentityKeysChangeSet, KeyWithBreadcrumb,
    PersistenceError,
};
use crate::wallet::persister::WalletPersister;
use crate::BlockTime;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::identity::{KeyID, TimestampMillis};
use dpp::prelude::Identifier;
use dpp::util::hash::ripemd160_sha256;
use std::collections::BTreeMap;

/// Compute the 20-byte RIPEMD160(SHA256) hash of the DPP public-key
/// bytes. Shared between `keys_snapshot_changeset` so the FFI surface
/// always carries a consistent pre-hashed form.
fn pubkey_hash_of(pub_key: &dpp::identity::IdentityPublicKey) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(ripemd160_sha256(pub_key.data().as_slice()).as_slice());
    out
}

impl ManagedIdentity {
    /// Helper: produce an [`IdentityChangeSet`] containing a scalar-only
    /// [`IdentityEntry`] snapshot of `self`.
    ///
    /// Every scalar mutation method on `ManagedIdentity` calls this
    /// after mutating state so that the returned changeset faithfully
    /// describes the resulting identity. Public keys + private-key
    /// storage are snapshotted separately via
    /// [`Self::keys_snapshot_changeset`] so scalar mutations don't drag
    /// the full key payload through every persist.
    pub(crate) fn snapshot_changeset(&self) -> IdentityChangeSet {
        let mut cs = IdentityChangeSet::default();
        cs.identities
            .insert(self.id(), IdentityEntry::from_managed(self));
        cs
    }

    /// Helper: produce an [`IdentityKeysChangeSet`] containing one
    /// [`IdentityKeyEntry`] upsert per registered public key on this
    /// identity.
    ///
    /// Private-key bytes / derivation breadcrumbs do not ride along
    /// here — `ManagedIdentity` carries no `key_storage`,
    /// so every emitted entry has `wallet_id == None` and
    /// `derivation_indices == None`. Callers that need the
    /// breadcrumb (e.g. registration / discovery) emit a dedicated
    /// `IdentityKeysChangeSet` themselves with the right
    /// `(wallet_id, identity_index, key_index)` pair.
    pub(crate) fn keys_snapshot_changeset(&self) -> IdentityKeysChangeSet {
        let identity_id = self.id();
        let mut upserts = BTreeMap::new();
        for (key_id, pub_key) in self.identity.public_keys() {
            upserts.insert(
                (identity_id, *key_id),
                IdentityKeyEntry {
                    identity_id,
                    key_id: *key_id,
                    public_key: pub_key.clone(),
                    public_key_hash: pubkey_hash_of(pub_key),
                    wallet_id: None,
                    derivation_indices: None,
                },
            );
        }
        IdentityKeysChangeSet {
            upserts,
            removed: Default::default(),
        }
    }

    /// Create a new wallet-owned managed identity with its BIP-9 HD
    /// identity index. The resulting `identity_index` field is
    /// `Some(identity_index)` — use [`Self::new_out_of_wallet`] for
    /// observed identities that have no derivation context.
    pub fn new(identity: Identity, identity_index: u32) -> Self {
        Self {
            identity,
            identity_index: Some(identity_index),
            last_updated_balance_block_time: None,
            pending_balance_snapshot: None,
            last_synced_keys_block_time: None,
            status: Default::default(),
            dpns_names: Vec::new(),
            contested_dpns_names: Vec::new(),
            wallet_id: None,
            dashpay: Default::default(),
        }
    }

    /// Create a new out-of-wallet managed identity (observed read-only).
    ///
    /// Out-of-wallet identities don't belong to any local wallet, so
    /// `identity_index` is `None` and `wallet_id` is left as `None` —
    /// signing / derivation paths must guard on these and reject the
    /// out-of-wallet case explicitly.
    pub fn new_out_of_wallet(identity: Identity) -> Self {
        Self {
            identity,
            identity_index: None,
            last_updated_balance_block_time: None,
            pending_balance_snapshot: None,
            last_synced_keys_block_time: None,
            status: Default::default(),
            dpns_names: Vec::new(),
            contested_dpns_names: Vec::new(),
            wallet_id: None,
            dashpay: Default::default(),
        }
    }

    /// Set the DashPay profile for this identity.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    /// Pass `None` to clear the profile.
    ///
    /// TODO: This is `pub` transitionally — evo-tool's backend tasks
    /// still fetch/create DashPay profiles themselves and push results
    /// back here. `IdentityWallet::sync_profiles` now covers the
    /// happy path; once evo-tool's `platform_wallet_cache.rs` migrates
    /// off the direct setter, this should drop to `pub(crate)`.
    pub fn set_dashpay_profile(
        &mut self,
        profile: Option<crate::wallet::identity::DashPayProfile>,
        persister: &WalletPersister,
    ) {
        self.dashpay.profile = profile;
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Record a DashPay payment under its transaction id.
    ///
    /// If an entry with the same `tx_id` already exists, it is
    /// overwritten (last-write-wins) — the expected use case is
    /// updating the status field from `Pending` to `Confirmed` or
    /// `Failed` after broadcast.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    ///
    /// TODO: Same transitional `pub` as `set_dashpay_profile` — see
    /// that method's doc comment for rationale.
    pub fn record_dashpay_payment(
        &mut self,
        tx_id: String,
        entry: crate::wallet::identity::PaymentEntry,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        // Insert, snapshot, persist — but roll the change back if the store
        // fails so in-memory state stays equal to the persisted state.
        // Otherwise a caller's `contains_key` retry guard sees the
        // un-persisted entry and skips the next sweep's re-attempt, permanently
        // dropping a Sent entry + memo that has no on-chain recovery (the
        // self-healing sweep callers re-derive Received from UTXOs next pass).
        // A failed overwrite restores the previous entry rather than deleting
        // it. Either way the persist result is returned, not swallowed. The
        // send paths log it instead of failing a payment already on the wire;
        // the sent-payment reconstruction rebuilds the entry, without the memo.
        let previous = self.dashpay.payments.insert(tx_id.clone(), entry.clone());
        let mut cs: crate::changeset::PlatformWalletChangeSet = self.snapshot_changeset().into();
        // Ride the changed row on `dashpay_payments_overlay` as well: the
        // identity snapshot above carries the FULL payments map (blob-style
        // persisters overwrite the whole entry), so a delta-style persister
        // projecting the snapshot would replay the identity's complete
        // history on every recorded payment — unbounded per-call work as
        // history grows, against the `PlatformWalletPersistence` bounded-
        // work guidance. The single-row overlay is the bounded carrier
        // those persisters (the FFI vtable) project instead; every payment
        // mutation funnels through this method, so the overlay sees every
        // write.
        cs.dashpay_payments_overlay = Some(BTreeMap::from([(
            self.id(),
            BTreeMap::from([(tx_id.clone(), entry)]),
        )]));
        if let Err(e) = persister.store(cs) {
            match previous {
                Some(prev) => {
                    self.dashpay.payments.insert(tx_id, prev);
                }
                None => {
                    self.dashpay.payments.remove(&tx_id);
                }
            }
            return Err(e);
        }
        Ok(())
    }

    /// All DashPay payments to or from `contact_id` (keyed by txid), newest
    /// first. Both `send_payment` and the receival recorder stamp
    /// `counterparty_id`, so this is the per-contact tx history without a
    /// separate tx→contact reverse-lookup table.
    pub fn payments_for_contact(
        &self,
        contact_id: &Identifier,
    ) -> Vec<(String, crate::wallet::identity::PaymentEntry)> {
        self.dashpay
            .payments
            .iter()
            .filter(|(_, p)| p.counterparty_id == contact_id)
            .map(|(tx_id, p)| (tx_id.clone(), p.clone()))
            .collect()
    }

    /// Get the identity ID
    pub fn id(&self) -> Identifier {
        self.identity.id()
    }

    /// Get the identity's balance
    pub fn balance(&self) -> u64 {
        self.identity.balance()
    }

    /// Get the identity's revision
    pub fn revision(&self) -> u64 {
        self.identity.revision()
    }

    /// Set the identity lifecycle status.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    pub fn set_status(&mut self, status: IdentityStatus, persister: &WalletPersister) {
        self.status = status;
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Add a DPNS name associated with this identity.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    pub fn add_dpns_name(&mut self, name: DpnsNameInfo, persister: &WalletPersister) {
        self.dpns_names.push(name);
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Merge fetched DPNS names into the list, skipping labels already
    /// present, and persist the result as one snapshot. Returns how many
    /// names were added; nothing is persisted when that is zero.
    ///
    /// Use this for a batch instead of calling [`Self::add_dpns_name`] per
    /// name: every persisted snapshot is read downstream as the identity's
    /// complete owned set, so a snapshot per name makes the first one look
    /// like the others were lost. Add-only — DPNS queries are capped by a
    /// limit, so a label missing from a fetch is not proof it left.
    pub fn merge_dpns_names(
        &mut self,
        names: impl IntoIterator<Item = DpnsNameInfo>,
        persister: &WalletPersister,
    ) -> u32 {
        let mut merged = self.dpns_names.clone();
        let mut added = 0u32;
        for name in names {
            if merged.iter().any(|existing| existing.label == name.label) {
                continue;
            }
            merged.push(name);
            added += 1;
        }
        if added > 0 {
            self.set_dpns_names(merged, persister);
        }
        added
    }

    /// Apply one DPNS username fetch for this identity; returns how many
    /// labels are new.
    ///
    /// On a [`DpnsFetch::Complete`] fetch (the identity's whole owned set)
    /// of an identity the wallet only watches (no `wallet_id`) the list is
    /// replaced with it — departed names drop out, an empty result clears
    /// the list — while labels already known keep their `acquired_at`, and
    /// nothing is persisted when the list is unchanged.
    ///
    /// A wallet-owned identity only ever merges new labels
    /// ([`Self::merge_dpns_names`]): the DPNS marketplace sweep discovers its
    /// departures from this list and classifies them (sale, transfer,
    /// deletion), so a username fetch must not remove a label first. A
    /// [`DpnsFetch::Partial`] fetch cannot prove that a missing label left,
    /// so it only merges too. Either way one snapshot at most.
    pub fn apply_fetched_dpns_names(
        &mut self,
        names: Vec<DpnsNameInfo>,
        fetch: DpnsFetch,
        persister: &WalletPersister,
    ) -> u32 {
        if fetch == DpnsFetch::Partial || self.wallet_id.is_some() {
            return self.merge_dpns_names(names, persister);
        }
        // Known labels still owned, in their existing order, then new ones.
        let mut next: Vec<DpnsNameInfo> = self
            .dpns_names
            .iter()
            .filter(|known| names.iter().any(|name| name.label == known.label))
            .cloned()
            .collect();
        let mut added = 0u32;
        for name in names {
            if next.iter().any(|existing| existing.label == name.label) {
                continue;
            }
            next.push(name);
            added += 1;
        }
        if next != self.dpns_names {
            self.set_dpns_names(next, persister);
        }
        added
    }

    /// Replace the DPNS-name list wholesale.
    ///
    /// Use this when a sync round (or a confirmed sale/transfer) has the
    /// canonical set of names owned by this identity. `IdentityChangeSet::merge`
    /// and replay both treat this field as a complete last-write-wins
    /// snapshot, so names that left the identity (sold / transferred
    /// away) are removed, including by an empty snapshot — the same
    /// policy as [`Self::set_contested_dpns_names`].
    pub fn set_dpns_names(&mut self, names: Vec<DpnsNameInfo>, persister: &WalletPersister) {
        self.dpns_names = names;
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Remove one DPNS name by label (the sold / transferred-away case).
    ///
    /// No-op (no changeset emitted) when the label isn't present.
    pub fn remove_dpns_name(&mut self, label: &str, persister: &WalletPersister) {
        let before = self.dpns_names.len();
        self.dpns_names.retain(|n| n.label != label);
        if self.dpns_names.len() == before {
            return;
        }
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Append a contested DPNS label this identity is contending for.
    ///
    /// Dedup is enforced — the same label isn't added twice. When a
    /// contest resolves (won), the caller should move the label from
    /// `contested_dpns_names` onto `dpns_names` via a separate
    /// mutation; on lock / loss, the label just gets dropped. Both
    /// cases are out of scope for this method.
    ///
    /// Persists the resulting snapshot via `persister`.
    pub fn add_contested_dpns_name(&mut self, label: String, persister: &WalletPersister) {
        if self.contested_dpns_names.contains(&label) {
            return;
        }
        self.contested_dpns_names.push(label);
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Replace the contested-name list wholesale.
    ///
    /// Use this when a sync round pulls the canonical set of
    /// contested names from Platform. `IdentityChangeSet::merge` and replay
    /// both treat this field as a complete last-write-wins snapshot so
    /// resolved contests are removed, including by an empty snapshot.
    pub fn set_contested_dpns_names(&mut self, labels: Vec<String>, persister: &WalletPersister) {
        self.contested_dpns_names = labels;
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Fold an identity fetched from Platform, at `block_time` (its proof's
    /// block), into the cached one.
    ///
    /// The balance is ordered by proof height, not by revision (it changes
    /// without a revision bump), as every verified balance is: the fetch's
    /// balance replaces the cache's only when its block is above the cache's
    /// balance watermark, and is then queued for the next store (see
    /// `store_keys_and_balance`).
    ///
    /// A key's limits are not ordered by revision either (a limits update
    /// claims none), but they only ever rise, so each shared key keeps the
    /// higher of the two (see `with_raised_limits`) at any revision.
    ///
    /// A fetch at the cache's revision or above is otherwise taken whole,
    /// key states included: a masternode identity's keys are disabled and
    /// re-enabled by Core at revision 0, so such a fetch may re-enable a key
    /// the cache holds disabled. Revisions only grow on Platform, so a fetch
    /// at a lower revision was answered before an update the cache already
    /// holds (one applied locally after it landed, or a newer refresh, from a
    /// node that lags behind): the cache keeps its revision and key set; it
    /// takes only a disable the fetch shows on a key the cache holds enabled
    /// (an identity update's disable is permanent) and a raised limit.
    /// Returns whether it was taken whole.
    ///
    /// Only the in-memory identity changes here; the caller persists.
    pub fn take_fetched_identity(&mut self, fetched: &Identity, block_time: BlockTime) -> bool {
        let balance = self.identity.balance();
        let cached = self.identity.public_keys().clone();
        let taken = fetched.revision() >= self.identity.revision();
        let mut keys = if taken {
            self.identity = fetched.clone();
            self.identity.set_balance(balance);
            fetched.public_keys().clone()
        } else {
            cached.clone()
        };
        for (key_id, key) in keys.iter_mut() {
            if let Some(fetched_key) = fetched.public_keys().get(key_id) {
                if let Some(folded) = fold_fetched_key(cached.get(key_id), fetched_key, taken) {
                    *key = folded;
                }
            }
        }
        self.identity.set_public_keys(keys);
        self.take_fetched_balance(fetched.balance(), block_time);
        taken
    }

    /// Fold `fetched` (see [`Self::take_fetched_identity`]) and store the row
    /// of every key the fold adds or changes (a disable, a raised limit, a
    /// key added at a newer revision, on this device or another) with the
    /// identity's scalar snapshot as one changeset, so the stored key set
    /// matches the stored revision after a restart.
    ///
    /// Used where a fetch comes without derived breadcrumbs (refresh), so the
    /// rows carry none. Every persister keeps the breadcrumb a row already
    /// holds when an upsert carries none, and a load or discovery, which
    /// verify a key against the seed, give a new key its breadcrumb.
    ///
    /// A failed store is returned; memory holds the fold.
    pub fn store_fetched_identity(
        &mut self,
        fetched: &Identity,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let before = self.identity.public_keys().clone();
        self.take_fetched_identity(fetched, block_time);
        let identity_id = self.id();
        let mut keys_cs = IdentityKeysChangeSet::default();
        for (key_id, key) in self.identity.public_keys() {
            if before.get(key_id) == Some(key) {
                continue;
            }
            keys_cs.upserts.insert(
                (identity_id, *key_id),
                IdentityKeyEntry {
                    identity_id,
                    key_id: *key_id,
                    public_key: key.clone(),
                    public_key_hash: pubkey_hash_of(key),
                    wallet_id: None,
                    derivation_indices: None,
                },
            );
        }
        self.store_keys_and_balance(keys_cs, persister)
    }

    /// Fold `fetched` (see [`Self::take_fetched_identity`]) with the key
    /// `decisions` derived for it, and store the folded keys with their
    /// breadcrumbs and the identity's scalar snapshot as one changeset (see
    /// `store_keys_and_balance`). Used where a fetch comes with derived
    /// breadcrumbs (loading and discovery); an identity added from this
    /// fetch just before (see `IdentityManager::add_identity_unstored`)
    /// reaches the store in the same changeset as its keys. A failed store
    /// is returned; memory holds the fold.
    pub fn store_fetched_identity_keys(
        &mut self,
        fetched: &Identity,
        decisions: Vec<KeyWithBreadcrumb>,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let decisions = self.key_decisions_for_fetch(fetched, decisions);
        self.take_fetched_identity(fetched, block_time);
        let keys_cs = self.layer_keys(decisions);
        self.store_keys_and_balance(keys_cs, persister)
    }

    /// The key decisions to store for `decisions` built from `fetched`, each
    /// key folded as [`Self::take_fetched_identity`] folds it, so storing its
    /// breadcrumb (a key's derivation never changes) stores what the fold
    /// holds: never a raised limit taken back, nor a disable an older fetch
    /// lacks. For a fetch at the cache's
    /// revision or above that is the fetched key. For an older fetch it is
    /// the cache's copy, disabled when only the fetch's copy is; either way
    /// each limit is the higher of the two.
    /// A key the cache lacks is left out of an older fetch's decisions, since
    /// an older answer cannot show whether a later update disabled it, and a
    /// fetch at least as new will bring it.
    fn key_decisions_for_fetch(
        &self,
        fetched: &Identity,
        decisions: Vec<KeyWithBreadcrumb>,
    ) -> Vec<KeyWithBreadcrumb> {
        let taken = fetched.revision() >= self.identity.revision();
        decisions
            .into_iter()
            .filter_map(|mut decision| {
                let cached = self.identity.public_keys().get(&decision.key.id());
                decision.key = fold_fetched_key(cached, &decision.key, taken)?;
                Some(decision)
            })
            .collect()
    }

    /// Layer an `IdentityPublicKey` onto this identity's
    /// `public_keys` map and emit a single-key
    /// [`IdentityKeysChangeSet`] upsert carrying the full derivation
    /// breadcrumb.
    ///
    /// `wallet_id` and `(identity_index, key_index)` together let the
    /// client (iOS Keychain) re-derive the matching private key from
    /// the wallet seed at the DIP-9 identity authentication path.
    /// Pass `None` for a watch-only key the wallet didn't derive.
    pub fn add_key(
        &mut self,
        public_key: dpp::identity::IdentityPublicKey,
        derivation_breadcrumb: Option<crate::changeset::KeyDerivationBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        // Single-key form of [`Self::add_keys`] — one canonical
        // key-layering + changeset path so the two can't drift.
        self.add_keys(
            vec![crate::changeset::KeyWithBreadcrumb {
                key: public_key,
                breadcrumb: derivation_breadcrumb,
            }],
            persister,
        )
    }

    /// Layer several `IdentityPublicKey`s onto this identity and emit ONE
    /// batched [`IdentityKeysChangeSet`] carrying each key's derivation
    /// breadcrumb (`Some((wallet_id, identity_index, key_index))`) or
    /// `None` for a watch-only key the wallet can't re-derive.
    ///
    /// The single-write batch form of [`Self::add_key`], used by discovery
    /// to materialize every re-derivable key of a freshly found identity in
    /// one persist round (rather than one round per key) and to carry the
    /// authoritative per-key breadcrumb set in a single changeset (no
    /// order-dependent watch-only-then-override). No-op on an empty list.
    pub fn add_keys(
        &mut self,
        keys: Vec<KeyWithBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        if keys.is_empty() {
            return Ok(());
        }
        self.store_keys_with_snapshot(keys, persister)
    }

    /// Layer `keys` in memory and store them with the identity's scalar
    /// snapshot as one changeset, even when `keys` is empty (the snapshot
    /// alone, e.g. a landed revision). The store's failure is returned.
    pub fn store_keys_with_snapshot(
        &mut self,
        keys: Vec<KeyWithBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let keys_cs = self.layer_keys(keys);
        let cs = crate::changeset::PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        // Surface the persist failure — these rows carry the per-key
        // derivation breadcrumb + verified scalar that make an imported /
        // restored identity signable. Swallowing a failed store here would
        // leave the keys in memory but absent from the client store, so the
        // identity comes back watch-only after restart with no signal.
        persister.store(cs)?;
        Ok(())
    }

    /// Layer `keys` onto this identity in memory, returning their key rows.
    fn layer_keys(&mut self, keys: Vec<KeyWithBreadcrumb>) -> IdentityKeysChangeSet {
        let identity_id = self.id();
        let mut current = self.identity.public_keys().clone();
        let mut keys_cs = IdentityKeysChangeSet::default();
        for KeyWithBreadcrumb {
            key: public_key,
            breadcrumb,
        } in keys
        {
            let key_id = public_key.id();
            let public_key_hash = pubkey_hash_of(&public_key);
            current.insert(key_id, public_key.clone());
            let (wallet_id, derivation_indices) = match breadcrumb {
                Some((wallet_id, identity_index, key_index)) => (
                    Some(wallet_id),
                    Some(crate::changeset::IdentityKeyDerivationIndices {
                        identity_index,
                        key_index,
                    }),
                ),
                None => (None, None),
            };
            keys_cs.upserts.insert(
                (identity_id, key_id),
                IdentityKeyEntry {
                    identity_id,
                    key_id,
                    public_key,
                    public_key_hash,
                    wallet_id,
                    derivation_indices,
                },
            );
        }
        self.identity.set_public_keys(current);
        keys_cs
    }

    /// Replace one public key of the identity with `public_key`, the key as it is stored
    /// after a key limits update, and emit a single-key [`IdentityKeysChangeSet`] upsert for
    /// it: the limits-side counterpart to [`Self::add_key`] and [`Self::disable_keys`].
    ///
    /// The key is layered by id, so a key the identity did not hold is added. The entry carries
    /// no derivation breadcrumb: a limits update changes nothing about where the key came from,
    /// and the managed identity does not know per key whether it was derived from the wallet
    /// seed or supplied from outside. Every persister keeps the breadcrumb it already holds for
    /// the key when an upsert arrives without one, so the private-key linkage survives the
    /// upsert; inventing coordinates here would overwrite it for an external key.
    ///
    /// Does **not** touch the identity revision: a key limits update claims none.
    pub fn replace_key(
        &mut self,
        public_key: dpp::identity::IdentityPublicKey,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        let identity_id = self.id();
        let key_id = public_key.id();
        let public_key_hash = pubkey_hash_of(&public_key);

        let mut keys = self.identity.public_keys().clone();
        keys.insert(key_id, public_key.clone());
        self.identity.set_public_keys(keys);

        let mut keys_cs = IdentityKeysChangeSet::default();
        keys_cs.upserts.insert(
            (identity_id, key_id),
            IdentityKeyEntry {
                identity_id,
                key_id,
                public_key,
                public_key_hash,
                wallet_id: None,
                derivation_indices: None,
            },
        );
        let cs = crate::changeset::PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        persister.store(cs)?;
        Ok(())
    }

    /// Stamp `disabled_at` on the public keys named by `key_ids` and
    /// emit a single-key [`IdentityKeysChangeSet`] upsert per affected
    /// key — the disable-side counterpart to [`Self::add_key`].
    ///
    /// Mirrors `add_key`'s persistence shape: the matching
    /// `IdentityPublicKey` records are mutated in place on the DPP
    /// `Identity` (so every signing / introspection path sees the
    /// disabled flag immediately) and a combined changeset is persisted
    /// so the client's `PersistentPublicKey.disabledAt` rows flip
    /// without a network re-fetch. Each emitted entry reuses the same
    /// `(wallet_id, identity_index, key_index)` derivation breadcrumb
    /// `add_key` carries, so the client re-derives idempotently and
    /// keeps the key's existing private-key linkage rather than
    /// dropping it on the upsert. Out-of-wallet identities (no
    /// derivation context) emit a breadcrumb-less entry, matching
    /// their watch-only state.
    ///
    /// `key_ids` not present on the identity are skipped (logged) and
    /// no changeset is emitted when nothing matched. `disabled_at` is
    /// the timestamp stamped on every matching key — callers pass the
    /// local broadcast time; the next fetch at the update's revision or
    /// above reconciles it to the authoritative on-chain block time (an
    /// older one keeps it).
    ///
    /// Does **not** touch the identity revision — the caller bumps it
    /// alongside the update transition.
    pub fn disable_keys(
        &mut self,
        key_ids: &[KeyID],
        disabled_at: TimestampMillis,
        persister: &WalletPersister,
    ) {
        let identity_id = self.id();

        // Reconstruct the derivation breadcrumb from the cached
        // wallet/identity slot. Wallet-owned identities carry both
        // halves; out-of-wallet ones have neither (and no private key
        // to preserve), so they fall through to a watch-only entry.
        let breadcrumb = match (self.wallet_id, self.identity_index) {
            (Some(wallet_id), Some(identity_index)) => Some((wallet_id, identity_index)),
            _ => None,
        };

        // Operate on a clone of the key map, mirroring `add_key`, then
        // write it back once all matching keys have been stamped.
        let mut keys = self.identity.public_keys().clone();
        let mut keys_cs = IdentityKeysChangeSet::default();

        for &key_id in key_ids {
            let Some(public_key) = keys.get_mut(&key_id) else {
                tracing::warn!(
                    identity = %identity_id,
                    key_id,
                    "disable_keys: key id not present on identity; skipping",
                );
                continue;
            };

            public_key.set_disabled_at(disabled_at);
            let public_key_hash = pubkey_hash_of(public_key);

            let (wallet_id, derivation_indices) = match breadcrumb {
                Some((wallet_id, identity_index)) => (
                    Some(wallet_id),
                    Some(crate::changeset::IdentityKeyDerivationIndices {
                        identity_index,
                        key_index: key_id,
                    }),
                ),
                None => (None, None),
            };

            keys_cs.upserts.insert(
                (identity_id, key_id),
                IdentityKeyEntry {
                    identity_id,
                    key_id,
                    public_key: public_key.clone(),
                    public_key_hash,
                    wallet_id,
                    derivation_indices,
                },
            );
        }

        // Nothing matched — leave state untouched rather than churning a
        // no-op changeset.
        if keys_cs.upserts.is_empty() {
            return;
        }

        self.identity.set_public_keys(keys);

        let cs = crate::changeset::PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        if let Err(e) = persister.store(cs) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }
}

/// How a fetched key lands in the cache, the one rule the identity fold and
/// its key decisions share. From a fetch taken whole (`taken`) it is the
/// fetched key. From an older fetch it is the cache's copy, disabled when
/// only the fetch's copy is, or nothing for a key the cache lacks. Either
/// way each limit is the higher of the two copies'.
fn fold_fetched_key(
    cached: Option<&IdentityPublicKey>,
    fetched: &IdentityPublicKey,
    taken: bool,
) -> Option<IdentityPublicKey> {
    if !taken {
        return cached
            .map(|cached| with_raised_limits(with_disable_from(cached, fetched), fetched));
    }
    let key = fetched.clone();
    let Some(cached) = cached else {
        return Some(key);
    };
    Some(with_raised_limits(key, cached))
}

/// `key` with each of its limits raised to `other`'s where that is higher.
/// Consensus only ever raises a key's limits (a budget top-up, a later
/// expiry; anything else is refused as not raising it) and never adds or
/// removes one, so the higher value is the newer one whichever answer
/// carries it, and a delayed answer cannot take a raise back. A limit only
/// one copy has is therefore one the other copy lost, so it is taken from
/// whichever copy has it.
pub(crate) fn with_raised_limits(
    key: IdentityPublicKey,
    other: &IdentityPublicKey,
) -> IdentityPublicKey {
    fn higher(own: Option<u64>, other: Option<u64>) -> Option<u64> {
        match (own, other) {
            (Some(own), Some(other)) => Some(own.max(other)),
            (own, other) => own.or(other),
        }
    }
    let total_budget = higher(key.total_budget(), other.total_budget());
    let expires_at = higher(key.expires_at(), other.expires_at());
    if (total_budget, expires_at) == (key.total_budget(), key.expires_at()) {
        return key;
    }
    key.with_limits(total_budget, expires_at)
}

/// The cache's copy of a key, disabled when an older fetch's copy is: an
/// identity update's disable is permanent on Platform. A disable the cache
/// already holds is kept as it is: it is at least as new as the fetch's (a
/// later update may have disabled the key again at a later block).
fn with_disable_from(cached: &IdentityPublicKey, fetched: &IdentityPublicKey) -> IdentityPublicKey {
    let mut key = cached.clone();
    if let Some(disabled_at) = cached.disabled_at().or(fetched.disabled_at()) {
        key.set_disabled_at(disabled_at);
    }
    key
}

#[cfg(test)]
mod tests;
