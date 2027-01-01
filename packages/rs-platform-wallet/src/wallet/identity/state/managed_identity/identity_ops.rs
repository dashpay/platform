//! Core identity operations for ManagedIdentity

use super::key_storage::{DpnsFetch, DpnsNameInfo, IdentityStatus};
use super::ManagedIdentity;
use crate::changeset::{
    IdentityChangeSet, IdentityEntry, IdentityKeyEntry, IdentityKeysChangeSet, KeyWithBreadcrumb,
    PersistenceError, PlatformWalletChangeSet,
};
use crate::wallet::identity::crypto::identity_key_derivation;
use crate::wallet::persister::WalletPersister;
use crate::BlockTime;
use dash_sdk::platform::dpns_usernames::convert_to_homograph_safe_chars;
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

fn pubkey_hash_of(pub_key: &dpp::identity::IdentityPublicKey) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(ripemd160_sha256(pub_key.data().as_slice()).as_slice());
    out
}

impl ManagedIdentity {
    pub(crate) fn snapshot_changeset(&self) -> IdentityChangeSet {
        let mut cs = IdentityChangeSet::default();
        cs.identities
            .insert(self.id(), IdentityEntry::from_managed(self));
        cs
    }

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
    /// identity index.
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
            seed_checked_keys: Default::default(),
            unstored_for_its_lock: false,
            dashpay: Default::default(),
            key_exchanges: Default::default(),
        }
    }

    /// Create a new out-of-wallet managed identity (observed read-only).
    ///
    /// Out-of-wallet identities don't belong to any local wallet, so `identity_index` is `None` and
    /// `wallet_id` is left as `None` — signing / derivation paths must guard on these and reject
    /// the out-of-wallet case explicitly.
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
            seed_checked_keys: Default::default(),
            unstored_for_its_lock: false,
            dashpay: Default::default(),
            key_exchanges: Default::default(),
        }
    }

    /// Set the DashPay profile for this identity.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    /// Pass `None` to clear the profile. The changeset names the new profile, or its removal, in
    /// `dashpay_profiles` too: a store that hands its profile back at a later load must drop a
    /// removed one, and the snapshot alone does not say so. That holds for an observed identity
    /// as well, whose stored profile comes back once the wallet has taken it in.
    ///
    /// This says nothing of the block the profile was proved at, so a sync that was reading before
    /// it can still replace it. For a write confirmed at a known height use
    /// [`Self::take_written_dashpay_profile`].
    ///
    /// TODO: This is `pub` transitionally — evo-tool's backend tasks still fetch/create DashPay
    /// profiles themselves and push results back here. `IdentityWallet::sync_profiles` now covers
    /// the happy path; once evo-tool's `platform_wallet_cache.rs` migrates off the direct setter,
    /// this should drop to `pub(crate)`.
    pub fn set_dashpay_profile(
        &mut self,
        profile: Option<crate::wallet::identity::DashPayProfile>,
        persister: &WalletPersister,
    ) {
        self.dashpay.profile = profile;
        let mut cs: PlatformWalletChangeSet = self.snapshot_changeset().into();
        cs.dashpay_profiles = Some(BTreeMap::from([(self.id(), self.dashpay.profile.clone())]));
        if let Err(e) = persister.store_or_owe(cs) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Take the profile a proof at `height` shows (`None`: none the wallet keeps) from a sync.
    /// One proved below the height already held is refused. A changed profile is stored, and so is
    /// the first answer since the load when there is none: the store may still hold a row the
    /// wallet was not handed back, as for an observed identity.
    pub(crate) fn take_synced_dashpay_profile(
        &mut self,
        profile: Option<crate::wallet::identity::DashPayProfile>,
        height: u64,
        persister: &WalletPersister,
    ) {
        let first_answer = self.dashpay.profile_height.is_none();
        if !self.raise_dashpay_profile_height(height) {
            tracing::debug!(
                identity = %self.id(),
                height,
                "Ignoring an own profile proved below the cached one"
            );
            return;
        }
        if self.dashpay.profile != profile || (first_answer && profile.is_none()) {
            self.set_dashpay_profile(profile, persister);
        }
    }

    /// Take a profile that was just written, confirmed by a proof at block `height`, unless a sync
    /// has already read a later one. An older answer of a sync cannot replace it from then on.
    pub fn take_written_dashpay_profile(
        &mut self,
        profile: Option<crate::wallet::identity::DashPayProfile>,
        height: u64,
        persister: &WalletPersister,
    ) {
        if self.raise_dashpay_profile_height(height) {
            self.set_dashpay_profile(profile, persister);
        }
    }

    /// Whether `height` is not below the one the profile was proved at, which it then becomes.
    fn raise_dashpay_profile_height(&mut self, height: u64) -> bool {
        let held = &mut self.dashpay.profile_height;
        if held.is_some_and(|held| height < held) {
            return false;
        }
        *held = Some(height);
        true
    }

    /// Record a DashPay payment under its transaction id.
    ///
    /// If an entry with the same `tx_id` already exists, it is overwritten (last-write-wins) — the
    /// expected use case is updating the status field from `Pending` to `Confirmed` or `Failed`
    /// after broadcast.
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
    ) -> Result<(), PersistenceError> {
        // Insert, snapshot, persist — but roll the change back if the store
        // fails so in-memory state stays equal to the persisted state.
        // Otherwise a caller's `contains_key` retry guard sees the
        // un-persisted entry and skips the next sweep's re-attempt, permanently
        // dropping a Sent entry + memo that has no on-chain recovery (the
        // self-healing sweep callers re-derive Received from UTXOs next pass).
        // A failed overwrite restores the previous entry rather than deleting
        // it. Either way the persist result is returned, not swallowed.
        self.record_payment(tx_id, entry, |changeset| persister.store(changeset))
    }

    /// [`Self::record_dashpay_payment`] for a payment already on the wire, whose memo exists
    /// nowhere else: one the store refuses for now is kept in memory and stored later
    /// ([`WalletPersister::store_or_owe`]).
    pub(crate) fn record_sent_dashpay_payment(
        &mut self,
        tx_id: String,
        entry: crate::wallet::identity::PaymentEntry,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.record_payment(tx_id, entry, |changeset| {
            match persister.store_or_owe(changeset) {
                Err(error) if error.is_reissuable() => {
                    tracing::warn!(%error, "a sent payment is not stored yet");
                    Ok(())
                }
                stored => stored,
            }
        })
    }

    fn record_payment(
        &mut self,
        tx_id: String,
        entry: crate::wallet::identity::PaymentEntry,
        store: impl FnOnce(PlatformWalletChangeSet) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let previous = self.dashpay.payments.insert(tx_id.clone(), entry.clone());
        let mut cs: PlatformWalletChangeSet = self.snapshot_changeset().into();
        cs.dashpay_payments_overlay = Some(BTreeMap::from([(
            self.id(),
            BTreeMap::from([(tx_id.clone(), entry)]),
        )]));
        if let Err(e) = store(cs) {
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
    /// first.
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
        if let Err(e) = persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Add a DPNS name associated with this identity.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    pub fn add_dpns_name(&mut self, name: DpnsNameInfo, persister: &WalletPersister) {
        self.dpns_names.push(name);
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Merge fetched DPNS names into the list, skipping labels already
    /// present, and persist the result as one snapshot. Returns how many
    /// names were added; nothing is persisted when that is zero.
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
    /// A wallet-owned identity only ever merges new labels ([`Self::merge_dpns_names`]): the DPNS
    /// marketplace sweep discovers its departures from this list and classifies them (sale,
    /// transfer, deletion), so a username fetch must not remove a label first. A
    /// [`DpnsFetch::Partial`] fetch cannot prove that a missing label left, so it only merges too.
    /// Either way one snapshot at most.
    pub fn apply_fetched_dpns_names(
        &mut self,
        names: Vec<DpnsNameInfo>,
        fetch: DpnsFetch,
        persister: &WalletPersister,
    ) -> u32 {
        if fetch == DpnsFetch::Partial || self.wallet_id.is_some() {
            return self.merge_dpns_names(names, persister);
        }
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
    pub fn set_dpns_names(&mut self, names: Vec<DpnsNameInfo>, persister: &WalletPersister) {
        self.dpns_names = names;
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store_or_owe(cs.into()) {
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
        if let Err(e) = persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Append a contested DPNS label (normalized, as a contest is known) this identity is
    /// contending for, and drop the name from [`Self::dpns_names`] as
    /// [`Self::set_contested_dpns_names`] does. No changeset when neither list changes.
    pub fn add_contested_dpns_name(&mut self, label: String, persister: &WalletPersister) {
        let added = !self.contested_dpns_names.contains(&label);
        if added {
            self.contested_dpns_names.push(label);
        }
        let dropped = self.drop_owned_names_in_a_contest();
        if !added && !dropped {
            return;
        }
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Replace the contested-name list wholesale, and drop every name in it from
    /// [`Self::dpns_names`]: nobody owns a name while its contest runs, so a label there is one
    /// an earlier wallet stored when it registered the name, not one the identity owns. Both
    /// lists go in one changeset.
    pub fn set_contested_dpns_names(&mut self, labels: Vec<String>, persister: &WalletPersister) {
        self.contested_dpns_names = labels;
        self.drop_owned_names_in_a_contest();
        let cs = self.snapshot_changeset();
        if let Err(e) = persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Remove from [`Self::dpns_names`] every name whose normalized label is in
    /// [`Self::contested_dpns_names`]; whether any was removed.
    fn drop_owned_names_in_a_contest(&mut self) -> bool {
        let before = self.dpns_names.len();
        let contested = &self.contested_dpns_names;
        self.dpns_names
            .retain(|name| !contested.contains(&convert_to_homograph_safe_chars(&name.label)));
        self.dpns_names.len() != before
    }

    /// Fold an identity fetched from Platform, at `block_time` (its proof's
    /// block), into the cached one.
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

    /// Fold `fetched` (see [`Self::take_fetched_identity`]) and store the row of every key the fold
    /// adds or changes (a disable, a raised limit, a key added at a newer revision, on this device
    /// or another) with the identity's scalar snapshot as one changeset, so the stored key set
    /// matches the stored revision after a restart.
    pub fn store_fetched_identity(
        &mut self,
        fetched: &Identity,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.store_fetched_identity_by(fetched, block_time, |changeset| {
            persister.store_or_owe(changeset)
        })
    }

    /// [`Self::store_fetched_identity`] through `store`.
    pub(crate) fn store_fetched_identity_by(
        &mut self,
        fetched: &Identity,
        block_time: BlockTime,
        store: impl FnOnce(PlatformWalletChangeSet) -> Result<(), PersistenceError>,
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
        self.store_keys_and_balance(keys_cs, store)
    }

    /// Fold `fetched` (see [`Self::take_fetched_identity`]) with the key `decisions` derived for
    /// it, and store the folded keys with their breadcrumbs and the identity's scalar snapshot as
    /// one changeset (see `store_keys_and_balance`).
    ///
    /// A load, a discovery scan and the resume of its registration lock store the identity here,
    /// whole, so this says whether the lock is still needed for that (`is_unstored_for_its_lock`).
    /// A later store of part of it does not.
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
        let stored =
            self.store_keys_and_balance(keys_cs, |changeset| persister.store_or_owe(changeset));
        self.unstored_for_its_lock = stored.is_err();
        stored
    }

    /// The fold of [`Self::store_fetched_identity_keys`] in memory only: the changeset it would
    /// store, for a caller that has to know whether it reached the disk.
    pub(crate) fn fold_fetched_identity_keys(
        &mut self,
        fetched: &Identity,
        decisions: Vec<KeyWithBreadcrumb>,
        block_time: BlockTime,
    ) -> PlatformWalletChangeSet {
        let decisions = self.key_decisions_for_fetch(fetched, decisions);
        self.take_fetched_identity(fetched, block_time);
        let keys_cs = self.layer_keys(decisions);
        PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        }
    }

    /// The key decisions to store for `decisions` built from `fetched`, each key folded as
    /// [`Self::take_fetched_identity`] folds it, so storing its breadcrumb (a key's derivation
    /// never changes) stores what the fold holds: never a raised limit taken back, nor a disable an
    /// older fetch lacks. For a fetch at the cache's revision or above that is the fetched key. For
    /// an older fetch it is the cache's copy, disabled when only the fetch's copy is; either way
    /// each limit is the higher of the two. A key the cache lacks is left out of an older fetch's
    /// decisions, since an older answer cannot show whether a later update disabled it, and a fetch
    /// at least as new will bring it.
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

    /// The keys of a type the wallet derives that [`Self::store_seed_checked_keys`] has not taken
    /// yet: one a fetch added is stored without a derivation breadcrumb, and only the seed shows
    /// whether the wallet derives it.
    pub(crate) fn keys_not_checked_against_seed(&self) -> Vec<IdentityPublicKey> {
        self.identity
            .public_keys()
            .values()
            .filter(|key| {
                identity_key_derivation(key.key_type()).is_some()
                    && !self.seed_checked_keys.contains(&key.id())
            })
            .cloned()
            .collect()
    }

    /// Store the `checked` keys with the breadcrumb of their slot at `identity_index` of
    /// `wallet_id`, except the ones in `not_derived`: the seed does not derive those there, and
    /// their rows stay as they are. A row takes the key as it is held now, since it may have been
    /// disabled or had a limit raised after the check read it; the key data under an id never
    /// changes. When the store fails, none counts as checked, so the next refresh checks them again.
    pub(crate) fn store_seed_checked_keys(
        &mut self,
        wallet_id: [u8; 32],
        identity_index: u32,
        checked: &[IdentityPublicKey],
        not_derived: &[KeyID],
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let derived = checked
            .iter()
            .filter(|key| !not_derived.contains(&key.id()))
            .filter_map(|key| self.identity.public_keys().get(&key.id()))
            .map(|held| KeyWithBreadcrumb {
                key: held.clone(),
                breadcrumb: Some((wallet_id, identity_index, held.id())),
            })
            .collect();
        self.add_keys(derived, persister)?;
        self.seed_checked_keys
            .extend(checked.iter().map(|key| key.id()));
        Ok(())
    }

    /// Layer an `IdentityPublicKey` onto this identity's `public_keys` map and emit a single-key
    /// [`IdentityKeysChangeSet`] upsert carrying the full derivation breadcrumb.
    pub fn add_key(
        &mut self,
        public_key: dpp::identity::IdentityPublicKey,
        derivation_breadcrumb: Option<crate::changeset::KeyDerivationBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.add_keys(
            vec![crate::changeset::KeyWithBreadcrumb {
                key: public_key,
                breadcrumb: derivation_breadcrumb,
            }],
            persister,
        )
    }

    /// Layer several `IdentityPublicKey`s onto this identity and emit ONE batched
    /// [`IdentityKeysChangeSet`] carrying each key's derivation breadcrumb (`Some((wallet_id,
    /// identity_index, key_index))`) or `None` for a watch-only key the wallet can't re-derive.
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

    /// Layer `keys` in memory and store them with the identity's scalar snapshot as one changeset,
    /// even when `keys` is empty (the snapshot alone, e.g. a landed revision).
    pub fn store_keys_with_snapshot(
        &mut self,
        keys: Vec<KeyWithBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let keys_cs = self.layer_keys(keys);
        let cs = PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        persister.store_or_owe(cs)?;
        Ok(())
    }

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
    pub fn replace_key(
        &mut self,
        public_key: dpp::identity::IdentityPublicKey,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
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
        let cs = PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        persister.store_or_owe(cs)?;
        Ok(())
    }

    /// Stamp `disabled_at` on the public keys named by `key_ids` and
    /// emit a single-key [`IdentityKeysChangeSet`] upsert per affected
    /// key — the disable-side counterpart to [`Self::add_key`].
    ///
    /// Mirrors `add_key`'s persistence shape: the matching `IdentityPublicKey` records are mutated
    /// in place on the DPP `Identity` (so every signing / introspection path sees the disabled flag
    /// immediately) and a combined changeset is persisted so the client's
    /// `PersistentPublicKey.disabledAt` rows flip without a network re-fetch. Each emitted entry
    /// carries no derivation breadcrumb: the persisters keep the one the key's row already holds,
    /// so a key the wallet derived keeps its private-key linkage, and a key it did not derive (one
    /// another client added) is never given the coordinates of the identity's wallet slot, which
    /// derive another key.
    pub fn disable_keys(
        &mut self,
        key_ids: &[KeyID],
        disabled_at: TimestampMillis,
        persister: &WalletPersister,
    ) {
        let identity_id = self.id();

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

            keys_cs.upserts.insert(
                (identity_id, key_id),
                IdentityKeyEntry {
                    identity_id,
                    key_id,
                    public_key: public_key.clone(),
                    public_key_hash,
                    wallet_id: None,
                    derivation_indices: None,
                },
            );
        }

        if keys_cs.upserts.is_empty() {
            return;
        }

        self.identity.set_public_keys(keys);

        let cs = PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        };
        if let Err(e) = persister.store_or_owe(cs) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }
}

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

/// `key` with each of its limits raised to `other`'s where that is higher. Consensus only ever
/// raises a key's limits (a budget top-up, a later expiry; anything else is refused as not raising
/// it) and never adds or removes one, so the higher value is the newer one whichever answer carries
/// it, and a delayed answer cannot take a raise back. A limit only one copy has is therefore one
/// the other copy lost, so it is taken from whichever copy has it.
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

fn with_disable_from(cached: &IdentityPublicKey, fetched: &IdentityPublicKey) -> IdentityPublicKey {
    let mut key = cached.clone();
    if let Some(disabled_at) = cached.disabled_at().or(fetched.disabled_at()) {
        key.set_disabled_at(disabled_at);
    }
    key
}

#[cfg(test)]
mod tests;
