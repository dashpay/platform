//! Shielded sub-wallet state restored from storage.

use crate::wallet::shielded::{
    ShieldedActivityEntry, ShieldedNote, ShieldedOutgoingNote, SubwalletId,
};
use std::collections::BTreeMap;

/// Per-subwallet snapshot — every note (spent + unspent) the
/// persister has on file plus the sync watermarks.
#[derive(Debug, Default, Clone)]
pub struct ShieldedSubwalletStartState {
    /// All known notes for this subwallet, including spent ones.
    pub notes: Vec<ShieldedNote>,
    /// Outgoing (sent) notes recovered via OVK on prior scans, so the
    /// in-memory store's send history survives a cold start without
    /// re-recovering every note.
    pub outgoing_notes: Vec<ShieldedOutgoingNote>,
    /// Derived activity-log entries persisted on prior sessions (live
    /// recordings + scan derivations).
    pub activity: Vec<ShieldedActivityEntry>,
    /// Sync watermark: count of note positions scanned = the next
    /// global index to scan (exclusive). `0` = nothing scanned yet.
    pub last_synced_index: u64,
    /// Whether persistence supplied an explicit sync-watermark row.
    pub has_sync_state: bool,
}

/// Whole-client shielded restore state, keyed by `SubwalletId`.
#[derive(Debug, Default)]
pub struct ShieldedSyncStartState {
    pub per_subwallet: BTreeMap<SubwalletId, ShieldedSubwalletStartState>,
    /// Persisted per-subwallet Orchard viewing keys, as the raw
    /// 96-byte FVK encoding (`Vec<u8>` for symmetry with the
    /// changeset field).
    pub viewing_keys: BTreeMap<SubwalletId, Vec<u8>>,
}

impl ShieldedSyncStartState {
    /// `true` iff no subwallet snapshot is restored.
    pub fn is_empty(&self) -> bool {
        self.per_subwallet.is_empty() && self.viewing_keys.is_empty()
    }
}
