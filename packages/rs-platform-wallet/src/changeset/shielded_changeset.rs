//! Delta of shielded-wallet state for the persister callback.
//!
//! Buffered into [`PlatformWalletChangeSet::shielded`] from the
//! `FileBackedShieldedStore` whenever a sync pass discovers a new
//! note, marks one spent (via scan-based nullifier matching), or
//! advances a per-subwallet sync watermark. The host persister
//! flushes these to its durable store (SwiftData on iOS) so cold
//! starts can rehydrate the in-memory `SubwalletState` without
//! re-decrypting the chain from genesis.
//!
//! Scope:
//! - **In** this changeset: per-subwallet decrypted notes, spent
//!   marks, sync watermarks.
//! - **Out** of this changeset: the commitment tree itself
//!   (already persisted in `ClientPersistentCommitmentTree`'s
//!   SQLite file at the host-supplied `db_path`).

use std::collections::{BTreeMap, BTreeSet};

use crate::changeset::merge::Merge;
use crate::wallet::shielded::{
    ShieldedActivityEntry, ShieldedNote, ShieldedOutgoingNote, SubwalletId,
};

/// Aggregated delta of shielded state for one persister flush.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedChangeSet {
    /// Notes discovered (or re-saved with updated state) per
    /// subwallet. Keyed by `(wallet_id, account_index)`. Order
    /// inside the `Vec` is insertion order — the persister can
    /// upsert by `(SubwalletId, position)`.
    ///
    /// A saved row never clears a spent flag: the persister keeps
    /// `is_spent` once a row has it, whatever a later row says. A sync
    /// pass can deliver a note unspent after a concurrent send's round
    /// already marked it, and the store itself never un-spends a note,
    /// so overwriting the flag would leave the durable row behind the
    /// store. A confirmed spend's round saves the note itself marked
    /// spent, so this holds even when it reaches the host before the
    /// pass's receipt does.
    pub notes_saved: BTreeMap<SubwalletId, Vec<ShieldedNote>>,
    /// Nullifiers freshly observed as spent on-chain, keyed by
    /// the subwallet that owns the corresponding note. The
    /// persister flips that note's `is_spent` row to true.
    pub nullifiers_spent: BTreeMap<SubwalletId, Vec<[u8; 32]>>,
    /// Outgoing (sent) notes recovered via OVK during the scan, per
    /// subwallet. Keyed by `(wallet_id, account_index)`; the persister
    /// upserts by `(SubwalletId, cmx)` (append-only send history, no
    /// mutation).
    pub outgoing_notes: BTreeMap<SubwalletId, Vec<ShieldedOutgoingNote>>,
    /// Latest per-subwallet `last_synced_note_index`. Last write
    /// wins on merge (sync only ever advances this monotonically).
    pub synced_indices: BTreeMap<SubwalletId, u64>,
    /// Derived activity-log entries to persist, per subwallet. Keyed by
    /// `(wallet_id, account_index)`; the persister upserts by
    /// `entry.id` (sha256 of the visible output cmxs), so a `Pending`
    /// entry's later `Confirmed`/`Failed` re-emit, or a scan-derived
    /// `ShieldedSpend`'s later refinement, overwrites the existing row.
    /// Defaults empty so every pre-activity flow rides the existing
    /// changeset path unchanged.
    pub activity_entries: BTreeMap<SubwalletId, Vec<ShieldedActivityEntry>>,
    /// Per-subwallet Orchard viewing keys to persist, as the raw
    /// 96-byte FVK encoding (stored as `Vec<u8>` — serde-derive only
    /// covers arrays ≤ 32). Emitted once per seed-backed
    /// `bind_shielded` so later launches can rebind viewing-grade
    /// state without resolving the mnemonic. Last write wins on
    /// merge (the FVK for a `(wallet, account, network)` never
    /// legitimately changes).
    pub viewing_keys: BTreeMap<SubwalletId, Vec<u8>>,
    /// Superseded scan rows to retire atomically with their replacements
    /// in `activity_entries`. Hosts delete these rows as given.
    #[cfg_attr(feature = "serde", serde(default))]
    pub removed_activity_ids: BTreeMap<SubwalletId, BTreeSet<[u8; 32]>>,
}

impl ShieldedChangeSet {
    /// `true` iff this changeset carries no shielded deltas.
    pub fn is_empty(&self) -> bool {
        self.notes_saved.is_empty()
            && self.nullifiers_spent.is_empty()
            && self.outgoing_notes.is_empty()
            && self.synced_indices.is_empty()
            && self.activity_entries.is_empty()
            && self.removed_activity_ids.is_empty()
            && self.viewing_keys.is_empty()
    }

    /// Accumulator helper: record a saved note for `id`.
    pub fn record_note(&mut self, id: SubwalletId, note: ShieldedNote) {
        self.notes_saved.entry(id).or_default().push(note);
    }

    /// Accumulator helper: record a nullifier seen as spent on `id`.
    pub fn record_nullifier_spent(&mut self, id: SubwalletId, nullifier: [u8; 32]) {
        self.nullifiers_spent.entry(id).or_default().push(nullifier);
    }

    /// Accumulator helper: record an outgoing (sent) note for `id`.
    pub fn record_outgoing_note(&mut self, id: SubwalletId, note: ShieldedOutgoingNote) {
        self.outgoing_notes.entry(id).or_default().push(note);
    }

    /// Accumulator helper: record a derived activity entry for `id`.
    /// The persister upserts by `entry.id`, so re-recording the same id
    /// with a refined kind / flipped status replaces the prior row.
    pub fn record_activity_entry(&mut self, id: SubwalletId, entry: ShieldedActivityEntry) {
        self.activity_entries.entry(id).or_default().push(entry);
    }

    /// Accumulator helper: advance the per-subwallet sync watermark.
    pub fn record_synced_index(&mut self, id: SubwalletId, index: u64) {
        let entry = self.synced_indices.entry(id).or_insert(index);
        if *entry < index {
            *entry = index;
        }
    }

    /// Accumulator helper: record a subwallet's Orchard viewing key
    /// (raw 96-byte FVK encoding). Last write wins.
    pub fn record_viewing_key(&mut self, id: SubwalletId, fvk_bytes: [u8; 96]) {
        self.viewing_keys.insert(id, fvk_bytes.to_vec());
    }

    /// Drop every delta for a subwallet `keep` rejects.
    pub fn retain_subwallets(&mut self, keep: impl Fn(&SubwalletId) -> bool) {
        let ShieldedChangeSet {
            notes_saved,
            nullifiers_spent,
            outgoing_notes,
            synced_indices,
            activity_entries,
            removed_activity_ids,
            viewing_keys,
        } = self;
        notes_saved.retain(|id, _| keep(id));
        nullifiers_spent.retain(|id, _| keep(id));
        outgoing_notes.retain(|id, _| keep(id));
        synced_indices.retain(|id, _| keep(id));
        activity_entries.retain(|id, _| keep(id));
        removed_activity_ids.retain(|id, _| keep(id));
        viewing_keys.retain(|id, _| keep(id));
    }

    /// Split a consolidated shielded changeset into one
    /// `ShieldedChangeSet` per `WalletId`. Used by the
    /// network-scoped coordinator's sync path: the free
    /// function `sync_notes_across` builds a single
    /// `ShieldedChangeSet` spanning every touched subwallet
    /// (saves, spends, and synced indices); the caller splits it
    /// here so each per-wallet `WalletPersister.store(...)` only
    /// sees its own `wallet_id`'s deltas. Empty per-wallet entries
    /// are skipped so callers don't queue no-op changesets.
    pub fn split_by_wallet_id(
        self,
    ) -> BTreeMap<crate::wallet::platform_wallet::WalletId, ShieldedChangeSet> {
        let ShieldedChangeSet {
            notes_saved,
            nullifiers_spent,
            outgoing_notes,
            synced_indices,
            activity_entries,
            removed_activity_ids,
            viewing_keys,
        } = self;
        let mut out: BTreeMap<crate::wallet::platform_wallet::WalletId, ShieldedChangeSet> =
            BTreeMap::new();
        for (id, notes) in notes_saved {
            out.entry(id.wallet_id)
                .or_default()
                .notes_saved
                .insert(id, notes);
        }
        for (id, nfs) in nullifiers_spent {
            out.entry(id.wallet_id)
                .or_default()
                .nullifiers_spent
                .insert(id, nfs);
        }
        for (id, outs) in outgoing_notes {
            out.entry(id.wallet_id)
                .or_default()
                .outgoing_notes
                .insert(id, outs);
        }
        for (id, idx) in synced_indices {
            out.entry(id.wallet_id)
                .or_default()
                .synced_indices
                .insert(id, idx);
        }
        for (id, entries) in activity_entries {
            out.entry(id.wallet_id)
                .or_default()
                .activity_entries
                .insert(id, entries);
        }
        for (id, removed) in removed_activity_ids {
            out.entry(id.wallet_id)
                .or_default()
                .removed_activity_ids
                .insert(id, removed);
        }
        for (id, fvk) in viewing_keys {
            out.entry(id.wallet_id)
                .or_default()
                .viewing_keys
                .insert(id, fvk);
        }
        // Defensive: drop empty entries so the persister doesn't
        // see noise. `split_by_wallet_id` is called on the result
        // of a sync pass where at least one map is non-empty
        // (otherwise the caller would have short-circuited), but
        // a future caller could legitimately split an
        // already-empty changeset.
        out.retain(|_, cs| !cs.is_empty());
        out
    }
}

impl Merge for ShieldedChangeSet {
    fn merge(&mut self, other: Self) {
        for (id, notes) in other.notes_saved {
            self.notes_saved.entry(id).or_default().extend(notes);
        }
        for (id, nfs) in other.nullifiers_spent {
            self.nullifiers_spent.entry(id).or_default().extend(nfs);
        }
        for (id, outs) in other.outgoing_notes {
            self.outgoing_notes.entry(id).or_default().extend(outs);
        }
        for (id, idx) in other.synced_indices {
            let entry = self.synced_indices.entry(id).or_insert(idx);
            if *entry < idx {
                *entry = idx;
            }
        }
        // A later retirement drops the earlier upserts of the same rows:
        // hosts apply removals before upserts, which would otherwise put a
        // retired row back.
        for (id, removed) in other.removed_activity_ids {
            if let Some(entries) = self.activity_entries.get_mut(&id) {
                entries.retain(|entry| !removed.contains(&entry.id));
            }
            self.removed_activity_ids
                .entry(id)
                .or_default()
                .extend(removed);
        }
        // Activity entries append; the persister upserts by `entry.id`,
        // so a later flip/refinement of the same id (appended after the
        // original) wins at persist time without needing to dedupe here.
        for (id, entries) in other.activity_entries {
            self.activity_entries.entry(id).or_default().extend(entries);
        }
        // Viewing keys: last write wins (the FVK for a subwallet is
        // stable on a given network, so any re-emit is identical).
        for (id, fvk) in other.viewing_keys {
            self.viewing_keys.insert(id, fvk);
        }
    }

    fn is_empty(&self) -> bool {
        ShieldedChangeSet::is_empty(self)
    }
}

#[cfg(test)]
mod activity_changeset_tests {
    use super::*;
    use crate::wallet::shielded::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };

    fn sub(account: u32) -> SubwalletId {
        SubwalletId::new([0xDD; 32], account)
    }

    fn entry(id: u8, status: ShieldedActivityStatus) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id: [id; 32],
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 100,
            fee: Some(1),
            counterparty: None,
            memo: None,
            block_height: None,
            status,
            created_at_ms: 0,
            min_note_position: None,
            note_cmxs: vec![[id; 32]],
            spent_nullifiers: vec![],
        }
    }

    /// A default `ShieldedChangeSet` (no activity) stays empty — the new
    /// field must not perturb the old flush short-circuit.
    #[test]
    fn default_changeset_with_no_activity_is_empty() {
        let cs = ShieldedChangeSet::default();
        assert!(cs.is_empty());
        assert!(crate::changeset::merge::Merge::is_empty(&cs));
    }

    #[test]
    fn should_drop_an_earlier_upsert_of_a_row_a_later_round_retires() {
        let mut earlier = ShieldedChangeSet::default();
        earlier.record_activity_entry(sub(0), entry(7, ShieldedActivityStatus::Confirmed));
        earlier.record_activity_entry(sub(1), entry(7, ShieldedActivityStatus::Confirmed));
        let mut later = ShieldedChangeSet::default();
        later
            .removed_activity_ids
            .insert(sub(0), BTreeSet::from([[7; 32]]));
        later.record_activity_entry(sub(0), entry(8, ShieldedActivityStatus::Confirmed));
        earlier.merge(later);
        let ids = |id| {
            earlier.activity_entries[&id]
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(sub(0)), [[8; 32]]);
        assert_eq!(ids(sub(1)), [[7; 32]]);
        assert_eq!(
            earlier.removed_activity_ids[&sub(0)],
            BTreeSet::from([[7; 32]])
        );
    }

    #[test]
    fn should_route_activity_removals_even_without_upserts() {
        let mut changes = ShieldedChangeSet::default();
        let mut removals = ShieldedChangeSet::default();
        for id in [sub(0), sub(1), SubwalletId::new([0xab; 32], 0)] {
            removals
                .removed_activity_ids
                .insert(id, BTreeSet::from([[7; 32]]));
        }
        changes.merge(removals);
        changes.retain_subwallets(|id| id.account_index == 0);
        assert!(!changes.is_empty());
        let wallets = changes.split_by_wallet_id();
        assert_eq!(wallets.len(), 2);
        let removed = &wallets[&sub(0).wallet_id].removed_activity_ids;
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[&sub(0)], BTreeSet::from([[7; 32]]));
    }

    /// Recording an activity entry makes the changeset non-empty so it
    /// rides the existing flush.
    #[test]
    fn recording_activity_makes_changeset_nonempty() {
        let mut cs = ShieldedChangeSet::default();
        cs.record_activity_entry(sub(0), entry(1, ShieldedActivityStatus::Pending));
        assert!(!cs.is_empty());
        assert_eq!(cs.activity_entries.get(&sub(0)).map(|v| v.len()), Some(1));
    }

    /// Merge appends activity entries; the persister upserts by id, so a
    /// later Confirmed re-emit of the same id appears after the Pending
    /// one and wins at persist time.
    #[test]
    fn merge_appends_activity_entries_in_order() {
        let mut a = ShieldedChangeSet::default();
        a.record_activity_entry(sub(0), entry(7, ShieldedActivityStatus::Pending));
        let mut b = ShieldedChangeSet::default();
        b.record_activity_entry(sub(0), entry(7, ShieldedActivityStatus::Confirmed));

        crate::changeset::merge::Merge::merge(&mut a, b);
        let entries = a.activity_entries.get(&sub(0)).expect("entries present");
        assert_eq!(
            entries.len(),
            2,
            "merge appends both (upsert-by-id at flush)"
        );
        assert_eq!(entries[0].status, ShieldedActivityStatus::Pending);
        assert_eq!(
            entries[1].status,
            ShieldedActivityStatus::Confirmed,
            "the Confirmed re-emit lands after the Pending one"
        );
    }

    /// `split_by_wallet_id` routes activity entries to the owning wallet.
    #[test]
    fn split_by_wallet_id_routes_activity() {
        let wallet_a = [0x01; 32];
        let wallet_b = [0x02; 32];
        let mut cs = ShieldedChangeSet::default();
        cs.record_activity_entry(
            SubwalletId::new(wallet_a, 0),
            entry(1, ShieldedActivityStatus::Confirmed),
        );
        cs.record_activity_entry(
            SubwalletId::new(wallet_b, 0),
            entry(2, ShieldedActivityStatus::Confirmed),
        );

        let split = cs.split_by_wallet_id();
        assert_eq!(split.len(), 2);
        assert!(split[&wallet_a]
            .activity_entries
            .contains_key(&SubwalletId::new(wallet_a, 0)));
        assert!(split[&wallet_b]
            .activity_entries
            .contains_key(&SubwalletId::new(wallet_b, 0)));
        // No cross-leakage.
        assert!(!split[&wallet_a]
            .activity_entries
            .contains_key(&SubwalletId::new(wallet_b, 0)));
    }
}
