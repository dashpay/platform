//! Core identity operations for ManagedIdentity.

use std::collections::BTreeMap;

use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;
use dpp::util::hash::ripemd160_sha256;

use super::key_storage::{DpnsFetch, DpnsNameInfo, IdentityStatus};
use super::ManagedIdentity;
use crate::changeset::{
    IdentityChangeSet, IdentityEntry, IdentityKeyDerivationIndices, IdentityKeyEntry,
    IdentityKeysChangeSet, KeyDerivationBreadcrumb, KeyWithBreadcrumb, PersistenceError,
    PlatformWalletChangeSet,
};
use crate::wallet::identity::{DashPayProfile, PaymentEntry};
use crate::wallet::persister::WalletPersister;
use crate::BlockTime;

fn pubkey_hash_of(pub_key: &IdentityPublicKey) -> [u8; 20] {
    ripemd160_sha256(pub_key.data().as_slice())
}

impl ManagedIdentity {
    /// Produce a scalar-only [`IdentityChangeSet`] snapshot of `self`.
    pub(crate) fn snapshot_changeset(&self) -> IdentityChangeSet {
        let mut cs = IdentityChangeSet::default();
        cs.identities
            .insert(self.id(), IdentityEntry::from_managed(self));
        cs
    }

    pub(super) fn persist_snapshot(&self, persister: &WalletPersister) {
        if let Err(e) = persister.store(self.snapshot_changeset().into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }

    /// Produce an [`IdentityKeysChangeSet`] upsert per registered public key (no breadcrumbs).
    pub(crate) fn keys_snapshot_changeset(&self) -> IdentityKeysChangeSet {
        let identity_id = self.id();
        let upserts = self
            .identity
            .public_keys()
            .iter()
            .map(|(key_id, pub_key)| {
                (
                    (identity_id, *key_id),
                    IdentityKeyEntry {
                        identity_id,
                        key_id: *key_id,
                        public_key: pub_key.clone(),
                        public_key_hash: pubkey_hash_of(pub_key),
                        wallet_id: None,
                        derivation_indices: None,
                    },
                )
            })
            .collect();
        IdentityKeysChangeSet {
            upserts,
            removed: Default::default(),
        }
    }

    /// Create a new wallet-owned managed identity with its BIP-9 HD identity index.
    pub fn new(identity: Identity, identity_index: u32) -> Self {
        Self::with_index(identity, Some(identity_index))
    }

    /// Create a new out-of-wallet managed identity (observed read-only).
    pub fn new_out_of_wallet(identity: Identity) -> Self {
        Self::with_index(identity, None)
    }

    fn with_index(identity: Identity, identity_index: Option<u32>) -> Self {
        Self {
            identity,
            identity_index,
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

    /// Set the DashPay profile for this identity and persist.
    pub fn set_dashpay_profile(
        &mut self,
        profile: Option<DashPayProfile>,
        persister: &WalletPersister,
    ) {
        self.dashpay.profile = profile;
        self.persist_snapshot(persister);
    }

    /// Record a DashPay payment under `tx_id`, rolling back in-memory state if persistence fails.
    pub fn record_dashpay_payment(
        &mut self,
        tx_id: String,
        entry: PaymentEntry,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let previous = self.dashpay.payments.insert(tx_id.clone(), entry.clone());
        let mut cs: PlatformWalletChangeSet = self.snapshot_changeset().into();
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

    /// All DashPay payments to or from `contact_id`.
    pub fn payments_for_contact(&self, contact_id: &Identifier) -> Vec<(String, PaymentEntry)> {
        self.dashpay
            .payments
            .iter()
            .filter(|(_, p)| p.counterparty_id == contact_id)
            .map(|(tx_id, p)| (tx_id.clone(), p.clone()))
            .collect()
    }

    pub fn id(&self) -> Identifier {
        self.identity.id()
    }

    pub fn balance(&self) -> u64 {
        self.identity.balance()
    }

    pub fn revision(&self) -> u64 {
        self.identity.revision()
    }

    pub fn set_status(&mut self, status: IdentityStatus, persister: &WalletPersister) {
        self.status = status;
        self.persist_snapshot(persister);
    }

    pub fn add_dpns_name(&mut self, name: DpnsNameInfo, persister: &WalletPersister) {
        self.dpns_names.push(name);
        self.persist_snapshot(persister);
    }

    /// Merge fetched DPNS names without duplicates and persist once if any were added.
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

    /// Apply a DPNS username fetch: wallet-owned identities and partial fetches only merge; a
    /// complete fetch on a watched identity replaces the list while preserving known `acquired_at`.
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
            .filter(|known| names.iter().any(|n| n.label == known.label))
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

    pub fn set_dpns_names(&mut self, names: Vec<DpnsNameInfo>, persister: &WalletPersister) {
        self.dpns_names = names;
        self.persist_snapshot(persister);
    }

    pub fn remove_dpns_name(&mut self, label: &str, persister: &WalletPersister) {
        let before = self.dpns_names.len();
        self.dpns_names.retain(|n| n.label != label);
        if self.dpns_names.len() != before {
            self.persist_snapshot(persister);
        }
    }

    pub fn add_contested_dpns_name(&mut self, label: String, persister: &WalletPersister) {
        if self.contested_dpns_names.contains(&label) {
            return;
        }
        self.contested_dpns_names.push(label);
        self.persist_snapshot(persister);
    }

    pub fn set_contested_dpns_names(&mut self, labels: Vec<String>, persister: &WalletPersister) {
        self.contested_dpns_names = labels;
        self.persist_snapshot(persister);
    }

    /// Fold an identity fetched from Platform at `block_time` into memory; returns whether the
    /// fetch revision was `>=` the cached revision.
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

    /// Fold `fetched` and store all added/changed key rows together with the scalar snapshot.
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

    /// Fold `fetched` with derived `decisions` and store folded keys + scalar snapshot together.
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

    fn key_decisions_for_fetch(
        &self,
        fetched: &Identity,
        decisions: Vec<KeyWithBreadcrumb>,
    ) -> Vec<KeyWithBreadcrumb> {
        let taken = fetched.revision() >= self.identity.revision();
        decisions
            .into_iter()
            .filter_map(|mut d| {
                let cached = self.identity.public_keys().get(&d.key.id());
                d.key = fold_fetched_key(cached, &d.key, taken)?;
                Some(d)
            })
            .collect()
    }

    pub fn add_key(
        &mut self,
        public_key: IdentityPublicKey,
        derivation_breadcrumb: Option<KeyDerivationBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.add_keys(
            vec![KeyWithBreadcrumb {
                key: public_key,
                breadcrumb: derivation_breadcrumb,
            }],
            persister,
        )
    }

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

    pub fn store_keys_with_snapshot(
        &mut self,
        keys: Vec<KeyWithBreadcrumb>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let keys_cs = self.layer_keys(keys);
        persister.store(PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        })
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
                    Some(IdentityKeyDerivationIndices {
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

    /// Replace one public key in memory and emit a breadcrumb-less key upsert + scalar snapshot.
    pub fn replace_key(
        &mut self,
        public_key: IdentityPublicKey,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.store_keys_with_snapshot(
            vec![KeyWithBreadcrumb {
                key: public_key,
                breadcrumb: None,
            }],
            persister,
        )
    }

    /// Stamp `disabled_at` on each matching key id and persist a combined changeset.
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
        if let Err(e) = persister.store(PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        }) {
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
        return cached.map(|c| with_raised_limits(with_disable_from(c, fetched), fetched));
    }
    let key = fetched.clone();
    match cached {
        Some(cached) => Some(with_raised_limits(key, cached)),
        None => Some(key),
    }
}

/// Keep the higher of each limit (`total_budget`, `expires_at`) between `key` and `other`.
pub(crate) fn with_raised_limits(
    key: IdentityPublicKey,
    other: &IdentityPublicKey,
) -> IdentityPublicKey {
    fn higher(own: Option<u64>, other: Option<u64>) -> Option<u64> {
        match (own, other) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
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
mod tests {
    use std::sync::Arc;

    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    use super::*;
    use crate::changeset::PersistenceErrorKind;
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::identity::PaymentStatus;
    use crate::wallet::platform_wallet::WalletId;

    const WALLET_ID: WalletId = [0xAB; 32];

    fn key(id: KeyID) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(vec![0x02; 33]),
            ..Default::default()
        }
        .into()
    }

    fn blank_identity() -> (ManagedIdentity, Arc<RecordingPersister>, WalletPersister) {
        let identity = IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        }
        .into();
        let backend = Arc::new(RecordingPersister::new());
        let p = WalletPersister::new(WALLET_ID, Arc::clone(&backend) as _);
        (ManagedIdentity::new(identity, 0), backend, p)
    }

    fn dpns_name(label: &str, acquired_at: Option<u64>) -> DpnsNameInfo {
        DpnsNameInfo {
            label: label.to_string(),
            acquired_at,
        }
    }

    #[test]
    fn should_take_fetched_identity_raise_limits_and_store_key_deltas() {
        let limited = |id: KeyID, budget: u64, disabled_at: Option<u64>| -> IdentityPublicKey {
            IdentityPublicKey::V1(IdentityPublicKeyV1 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(vec![id as u8; 33]),
                disabled_at,
                total_budget: Some(budget),
                expires_at: None,
            })
        };
        let block = |h: u64| BlockTime::new(h, 1, h);
        let id = Identifier::from([1u8; 32]);
        let at = |revision, balance, keys: Vec<IdentityPublicKey>| -> Identity {
            IdentityV0 {
                id,
                public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
                balance,
                revision,
            }
            .into()
        };

        let cache = at(6, 10, vec![limited(3, 100, Some(9))]);
        let older = at(5, 20, vec![limited(3, 50, None), limited(4, 1, None)]);
        let mut managed = ManagedIdentity::new(cache.clone(), 0);
        managed.last_updated_balance_block_time = Some(block(9));
        for h in [8, 9] {
            assert!(!managed.take_fetched_identity(&older, block(h)) && managed.identity == cache);
        }
        assert!(!managed.take_fetched_identity(&older, block(10)));
        assert!(
            managed.identity == at(6, 20, vec![limited(3, 100, Some(9))])
                && managed.last_updated_balance_block_time == Some(block(10))
        );

        let mut live = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, None)]), 0);
        live.last_updated_balance_block_time = Some(block(9));
        assert!(!live.take_fetched_identity(&at(5, 20, vec![limited(3, 500, Some(4))]), block(9)));
        assert_eq!(live.identity, at(6, 10, vec![limited(3, 500, Some(4))]));

        let mut stamped = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, Some(99))]), 0);
        for _ in 0..2 {
            assert!(!stamped
                .take_fetched_identity(&at(5, 10, vec![limited(3, 100, Some(4))]), block(9)));
            assert_eq!(stamped.identity, at(6, 10, vec![limited(3, 100, Some(99))]));
        }

        let same = at(6, 30, vec![limited(3, 600, Some(7)), limited(4, 1, None)]);
        assert!(
            managed.take_fetched_identity(&same, block(11))
                && managed.identity == same
                && managed.last_updated_balance_block_time == Some(block(11))
        );
        let newer = at(7, 40, vec![limited(3, 600, Some(7))]);
        assert!(managed.take_fetched_identity(&newer, block(12)) && managed.identity == newer);

        let delayed = at(7, 35, vec![limited(3, 550, None)]);
        for h in [11, 12] {
            assert!(managed.take_fetched_identity(&delayed, block(h)));
            assert!(
                managed.identity == at(7, 40, vec![limited(3, 600, None)])
                    && managed.last_updated_balance_block_time == Some(block(12))
            );
        }

        // Raised limits & key_decisions_for_fetch
        let lim = |b, e| key(3).with_limits(b, e);
        assert_eq!(
            with_raised_limits(lim(Some(100), Some(10)), &lim(Some(50), Some(20))),
            lim(Some(100), Some(20))
        );
        assert_eq!(
            with_raised_limits(lim(Some(100), None), &lim(Some(50), Some(20))),
            lim(Some(100), Some(20))
        );
        assert_eq!(
            with_raised_limits(key(3), &lim(Some(50), Some(20))),
            lim(Some(50), Some(20))
        );
        assert_eq!(with_raised_limits(key(3), &key(3)), key(3));

        let mut disabled = key(3);
        disabled.set_disabled_at(9);
        let m_dis = ManagedIdentity::new(at(6, 0, vec![disabled.clone()]), 0);
        let dec = || {
            vec![
                KeyWithBreadcrumb {
                    key: key(3),
                    breadcrumb: None,
                },
                KeyWithBreadcrumb {
                    key: key(4),
                    breadcrumb: None,
                },
            ]
        };
        let folded = m_dis.key_decisions_for_fetch(&at(5, 0, vec![key(3), key(4)]), dec());
        assert!(folded.len() == 1 && folded[0].key == disabled);
        assert_eq!(
            m_dis
                .key_decisions_for_fetch(&at(6, 0, vec![key(3), key(4)]), dec())
                .len(),
            2
        );

        let m_lim = ManagedIdentity::new(at(6, 0, vec![key(3).with_limits(Some(500), None)]), 0);
        for rev in [5, 6, 7] {
            let folded = m_lim.key_decisions_for_fetch(
                &at(rev, 0, vec![key(3).with_limits(Some(100), None)]),
                vec![KeyWithBreadcrumb {
                    key: key(3).with_limits(Some(100), None),
                    breadcrumb: None,
                }],
            );
            assert_eq!(folded[0].key.total_budget(), Some(500), "at {rev}");
        }

        // store_fetched_identity writes only added/changed keys
        let backend = Arc::new(RecordingPersister::new());
        let p = WalletPersister::new(WALLET_ID, Arc::clone(&backend) as _);
        let mut m = ManagedIdentity::new(at(6, 0, vec![key(1), key(2)]), 0);
        m.wallet_id = Some(WALLET_ID);
        let mut dis2 = key(2);
        dis2.set_disabled_at(5);
        m.store_fetched_identity(&at(7, 0, vec![key(1), dis2.clone(), key(4)]), block(1), &p)
            .unwrap();
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 1);
        assert_eq!(
            stores[0].identities.as_ref().unwrap().identities[&id].revision,
            7
        );
        let rows = &stores[0].identity_keys.as_ref().unwrap().upserts;
        assert_eq!(rows.keys().map(|(_, k)| *k).collect::<Vec<_>>(), vec![2, 4]);
        assert!(
            rows[&(id, 2)].public_key == dis2
                && rows
                    .values()
                    .all(|r| r.derivation_indices.is_none() && r.wallet_id.is_none())
        );

        m.store_fetched_identity(&at(6, 0, vec![key(1), key(2)]), block(2), &p)
            .unwrap();
        let stores = backend.buffered(&WALLET_ID);
        assert!(stores.len() == 2 && stores[1].identity_keys.as_ref().unwrap().upserts.is_empty());
        assert!(m.identity.revision() == 7 && m.identity.public_keys()[&2] == dis2);
    }

    #[test]
    fn dpns_names_keys_and_dashpay_payment_overlay_rules() {
        let (mut managed, backend, p) = blank_identity();
        managed.add_dpns_name(dpns_name("alice", None), &p);
        assert_eq!(
            managed.merge_dpns_names(
                [
                    dpns_name("alice", None),
                    dpns_name("bob", None),
                    dpns_name("carol", None)
                ],
                &p
            ),
            2
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 2);
        let labels: Vec<_> = stores[1]
            .identities
            .as_ref()
            .unwrap()
            .identities
            .values()
            .next()
            .unwrap()
            .dpns_names
            .iter()
            .map(|n| n.label.as_str())
            .collect();
        assert_eq!(labels, ["alice", "bob", "carol"]);
        assert!(
            managed.merge_dpns_names([dpns_name("bob", None)], &p) == 0
                && backend.buffered(&WALLET_ID).len() == 2
        );

        let (mut m, b, p) = blank_identity();
        m.set_dpns_names(
            vec![dpns_name("alice", Some(10)), dpns_name("bob", Some(20))],
            &p,
        );
        let n0 = b.buffered(&WALLET_ID).len();
        assert!(
            m.apply_fetched_dpns_names(
                vec![dpns_name("bob", Some(99)), dpns_name("alice", Some(99))],
                DpnsFetch::Complete,
                &p
            ) == 0
                && b.buffered(&WALLET_ID).len() == n0
                && m.dpns_names[0] == dpns_name("alice", Some(10))
        );
        assert!(
            m.apply_fetched_dpns_names(
                vec![dpns_name("bob", Some(99)), dpns_name("carol", Some(99))],
                DpnsFetch::Complete,
                &p
            ) == 1
                && m.dpns_names == vec![dpns_name("bob", Some(20)), dpns_name("carol", Some(99))]
                && b.buffered(&WALLET_ID).len() == n0 + 1
        );
        assert!(
            m.apply_fetched_dpns_names(Vec::new(), DpnsFetch::Complete, &p) == 0
                && m.dpns_names.is_empty()
                && b.buffered(&WALLET_ID).len() == n0 + 2
        );

        let (mut m, _, p) = blank_identity();
        m.set_dpns_names(vec![dpns_name("alice", Some(10))], &p);
        assert!(
            m.apply_fetched_dpns_names(vec![dpns_name("bob", None)], DpnsFetch::Partial, &p) == 1
                && m.dpns_names == vec![dpns_name("alice", Some(10)), dpns_name("bob", None)]
        );

        let (mut m, _, p) = blank_identity();
        m.wallet_id = Some(WALLET_ID);
        m.set_dpns_names(
            vec![dpns_name("alice", Some(10)), dpns_name("bob", Some(20))],
            &p,
        );
        assert!(
            m.apply_fetched_dpns_names(vec![dpns_name("carol", None)], DpnsFetch::Complete, &p)
                == 1
                && m.dpns_names
                    .iter()
                    .map(|n| n.label.as_str())
                    .collect::<Vec<_>>()
                    == ["alice", "bob", "carol"]
        );
        assert!(
            m.apply_fetched_dpns_names(Vec::new(), DpnsFetch::Complete, &p) == 0
                && m.dpns_names.len() == 3
        );

        // add_keys & replace_key persistence and breadcrumbs
        let (mut managed, backend, p) = blank_identity();
        managed.add_keys(Vec::new(), &p).unwrap();
        assert!(backend.buffered(&WALLET_ID).is_empty());
        managed
            .add_keys(
                vec![
                    KeyWithBreadcrumb {
                        key: key(0),
                        breadcrumb: Some((WALLET_ID, 7, 0)),
                    },
                    KeyWithBreadcrumb {
                        key: key(1),
                        breadcrumb: None,
                    },
                ],
                &p,
            )
            .unwrap();
        let id = managed.id();
        let buffered = backend.buffered(&WALLET_ID);
        let upserts = &buffered
            .last()
            .unwrap()
            .identity_keys
            .as_ref()
            .unwrap()
            .upserts;
        assert!(
            managed.identity.public_keys().len() == 2
                && upserts[&(id, 0)].derivation_indices
                    == Some(IdentityKeyDerivationIndices {
                        identity_index: 7,
                        key_index: 0
                    })
                && upserts[&(id, 0)].wallet_id == Some(WALLET_ID)
                && (
                    upserts[&(id, 1)].derivation_indices,
                    upserts[&(id, 1)].wallet_id
                ) == (None, None)
        );
        managed.wallet_id = Some(WALLET_ID);
        managed
            .replace_key(key(1).with_limits(Some(1_000), None), &p)
            .unwrap();
        let stores = backend.buffered(&WALLET_ID);
        let cs = stores.last().unwrap();
        let entry = &cs.identity_keys.as_ref().unwrap().upserts[&(id, 1)];
        assert!(
            (
                entry.public_key.total_budget(),
                entry.derivation_indices,
                entry.wallet_id
            ) == (Some(1_000), None, None)
                && cs.identities.is_some()
                && managed.identity.public_keys()[&1].total_budget() == Some(1_000)
        );
        backend.fail_next_store(PersistenceErrorKind::Fatal);
        assert!(managed
            .add_keys(
                vec![KeyWithBreadcrumb {
                    key: key(2),
                    breadcrumb: Some((WALLET_ID, 7, 2))
                }],
                &p
            )
            .is_err());

        // DashPay payment overlay, rollback, and counterparty filter
        let (mut managed, backend, p) = blank_identity();
        let (owner_id, alice, bob) = (
            managed.id(),
            Identifier::from([0xAA; 32]),
            Identifier::from([0xBB; 32]),
        );
        managed
            .record_dashpay_payment(
                "tx1".into(),
                PaymentEntry::new_sent(alice, 100, Some("rent".into())),
                &p,
            )
            .unwrap();
        managed
            .record_dashpay_payment("tx2".into(), PaymentEntry::new_received(bob, 250, None), &p)
            .unwrap();
        let stores = backend.buffered(&WALLET_ID);
        assert!(
            stores.len() == 2
                && stores[1].identities.as_ref().unwrap().identities[&owner_id]
                    .dashpay_payments
                    .len()
                    == 2
        );
        let ov = &stores[1].dashpay_payments_overlay.as_ref().unwrap()[&owner_id];
        assert!(ov.len() == 1 && ov["tx2"].amount_duffs == 250);

        let mut confirmed = PaymentEntry::new_sent(alice, 100, Some("rent".into()));
        confirmed.status = PaymentStatus::Confirmed;
        managed
            .record_dashpay_payment("tx1".into(), confirmed.clone(), &p)
            .unwrap();
        let buffered = backend.buffered(&WALLET_ID);
        let ov = &buffered[2].dashpay_payments_overlay.as_ref().unwrap()[&owner_id];
        assert!(ov.len() == 1 && ov.get("tx1") == Some(&confirmed));

        backend.fail_next_store(PersistenceErrorKind::Fatal);
        assert!(
            managed
                .record_dashpay_payment("tx3".into(), PaymentEntry::new_sent(alice, 50, None), &p)
                .is_err()
                && !managed.dashpay.payments.contains_key("tx3")
        );
        backend.fail_next_store(PersistenceErrorKind::Fatal);
        assert!(
            managed
                .record_dashpay_payment(
                    "tx1".into(),
                    PaymentEntry::new_sent(alice, 999, Some("changed".into())),
                    &p
                )
                .is_err()
                && managed.dashpay.payments["tx1"].amount_duffs == 100
        );

        managed
            .record_dashpay_payment("tx4".into(), PaymentEntry::new_sent(alice, 300, None), &p)
            .unwrap();
        let for_alice = managed.payments_for_contact(&alice);
        assert!(
            for_alice.len() == 2
                && for_alice.iter().all(|(_, e)| e.counterparty_id == alice)
                && managed.payments_for_contact(&bob).len() == 1
                && managed
                    .payments_for_contact(&Identifier::from([0xCC; 32]))
                    .is_empty()
        );
    }
}
