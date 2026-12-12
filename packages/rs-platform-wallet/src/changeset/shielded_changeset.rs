//! Delta of shielded-wallet state for persistence (notes, spent nullifiers, outgoing notes,
//! activity entries, viewing keys, and per-subwallet sync watermarks).

use std::collections::BTreeMap;

use crate::changeset::merge::{impl_merge_fields, Merge};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::{
    ShieldedActivityEntry, ShieldedNote, ShieldedOutgoingNote, SubwalletId,
};

/// Aggregated delta of shielded state for one persister flush.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedChangeSet {
    /// Notes discovered or updated per subwallet (persister preserves `is_spent = true` once set).
    pub notes_saved: BTreeMap<SubwalletId, Vec<ShieldedNote>>,
    /// Nullifiers observed spent on-chain per subwallet.
    pub nullifiers_spent: BTreeMap<SubwalletId, Vec<[u8; 32]>>,
    /// Outgoing (sent) notes recovered via OVK per subwallet.
    pub outgoing_notes: BTreeMap<SubwalletId, Vec<ShieldedOutgoingNote>>,
    /// Latest per-subwallet `last_synced_note_index` (monotonic-max on merge).
    pub synced_indices: BTreeMap<SubwalletId, u64>,
    /// Derived activity-log entries per subwallet (upserted by `entry.id`).
    pub activity_entries: BTreeMap<SubwalletId, Vec<ShieldedActivityEntry>>,
    /// Per-subwallet 96-byte Orchard FVK encodings (last-write-wins).
    pub viewing_keys: BTreeMap<SubwalletId, Vec<u8>>,
}

impl_merge_fields!(ShieldedChangeSet {
    map_vec: notes_saved,
    map_vec: nullifiers_spent,
    map_vec: outgoing_notes,
    map_max: synced_indices,
    map_vec: activity_entries,
    extend: viewing_keys,
});

impl ShieldedChangeSet {
    /// `true` iff this changeset carries no shielded deltas.
    pub fn is_empty(&self) -> bool {
        <Self as Merge>::is_empty(self)
    }

    pub fn record_note(&mut self, id: SubwalletId, note: ShieldedNote) {
        self.notes_saved.entry(id).or_default().push(note);
    }

    pub fn record_nullifier_spent(&mut self, id: SubwalletId, nullifier: [u8; 32]) {
        self.nullifiers_spent.entry(id).or_default().push(nullifier);
    }

    pub fn record_outgoing_note(&mut self, id: SubwalletId, note: ShieldedOutgoingNote) {
        self.outgoing_notes.entry(id).or_default().push(note);
    }

    pub fn record_activity_entry(&mut self, id: SubwalletId, entry: ShieldedActivityEntry) {
        self.activity_entries.entry(id).or_default().push(entry);
    }

    pub fn record_synced_index(&mut self, id: SubwalletId, index: u64) {
        let entry = self.synced_indices.entry(id).or_insert(index);
        if *entry < index {
            *entry = index;
        }
    }

    pub fn record_viewing_key(&mut self, id: SubwalletId, fvk_bytes: [u8; 96]) {
        self.viewing_keys.insert(id, fvk_bytes.to_vec());
    }

    /// Drop every delta for a subwallet `keep` rejects.
    pub fn retain_subwallets(&mut self, keep: impl Fn(&SubwalletId) -> bool) {
        let Self {
            notes_saved,
            nullifiers_spent,
            outgoing_notes,
            synced_indices,
            activity_entries,
            viewing_keys,
        } = self;
        notes_saved.retain(|id, _| keep(id));
        nullifiers_spent.retain(|id, _| keep(id));
        outgoing_notes.retain(|id, _| keep(id));
        synced_indices.retain(|id, _| keep(id));
        activity_entries.retain(|id, _| keep(id));
        viewing_keys.retain(|id, _| keep(id));
    }

    /// Split a multi-wallet shielded changeset into one non-empty changeset per `WalletId`.
    pub fn split_by_wallet_id(self) -> BTreeMap<WalletId, ShieldedChangeSet> {
        let mut out: BTreeMap<WalletId, ShieldedChangeSet> = BTreeMap::new();
        macro_rules! route {
            ($map:expr, $field:ident) => {
                for (id, val) in $map {
                    out.entry(id.wallet_id).or_default().$field.insert(id, val);
                }
            };
        }
        route!(self.notes_saved, notes_saved);
        route!(self.nullifiers_spent, nullifiers_spent);
        route!(self.outgoing_notes, outgoing_notes);
        route!(self.synced_indices, synced_indices);
        route!(self.activity_entries, activity_entries);
        route!(self.viewing_keys, viewing_keys);
        out.retain(|_, cs| !cs.is_empty());
        out
    }
}

#[cfg(test)]
mod activity_changeset_tests {
    use super::*;
    use crate::wallet::shielded::{
        ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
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

    #[test]
    fn activity_recording_merging_and_splitting_work() {
        let cs = ShieldedChangeSet::default();
        assert!(cs.is_empty() && Merge::is_empty(&cs));

        let mut a = ShieldedChangeSet::default();
        a.record_activity_entry(sub(0), entry(7, ShieldedActivityStatus::Pending));
        assert!(!a.is_empty());

        let mut b = ShieldedChangeSet::default();
        b.record_activity_entry(sub(0), entry(7, ShieldedActivityStatus::Confirmed));
        a.merge(b);
        let entries = &a.activity_entries[&sub(0)];
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].status, entries[1].status),
            (
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Confirmed
            )
        );

        let (wa, wb) = ([0x01; 32], [0x02; 32]);
        let mut multi = ShieldedChangeSet::default();
        multi.record_activity_entry(
            SubwalletId::new(wa, 0),
            entry(1, ShieldedActivityStatus::Confirmed),
        );
        multi.record_activity_entry(
            SubwalletId::new(wb, 0),
            entry(2, ShieldedActivityStatus::Confirmed),
        );
        let split = multi.split_by_wallet_id();
        assert_eq!(split.len(), 2);
        assert!(split[&wa]
            .activity_entries
            .contains_key(&SubwalletId::new(wa, 0)));
        assert!(!split[&wa]
            .activity_entries
            .contains_key(&SubwalletId::new(wb, 0)));
        assert!(split[&wb]
            .activity_entries
            .contains_key(&SubwalletId::new(wb, 0)));
    }
}
