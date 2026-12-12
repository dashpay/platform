//! Durable record of the DashPay `coreHeight` backfill (DIP-15 §12.6).
//!
//! Travels with the wallet's changeset round (alongside the lowered `synced_height`) and restores
//! via [`ClientWalletStartState::dashpay_backfill`](crate::changeset::ClientWalletStartState::dashpay_backfill).

use std::cmp::Reverse;

use dpp::prelude::Identifier;

use super::{PersistenceCapabilities, PlatformWalletPersistence};

/// One receival account covered by the backfill and the lowest height covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DashPayBackfillCoveredContact {
    pub owner: Identifier,
    pub contact: Identifier,
    pub account_index: u32,
    pub covered_from: u32,
}

impl DashPayBackfillCoveredContact {
    pub fn key(&self) -> (Identifier, Identifier, u32) {
        (self.owner, self.contact, self.account_index)
    }
}

/// Per-wallet durable record of the DashPay `coreHeight` backfill.
///
/// `covered` is kept canonical (sorted by `(owner, contact, account_index)`, deduplicated keeping
/// the highest `covered_from`). `floor`/`rewound_from` record the widest real rewind extent;
/// completion is read off `synced_height >= rewound_from`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "DashPayBackfillRecordSerde"))]
pub struct DashPayBackfillRecord {
    /// Lowest height a backfill rewound the cursor to (meaningless while `!has_extent()`).
    pub floor: u32,
    /// Highest cursor a backfill rewound from (`0` when no pass has rewound).
    pub rewound_from: u32,
    covered: Vec<DashPayBackfillCoveredContact>,
    /// In-memory only: owed cursor from a failed record round.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub unpersisted_cursor: Option<u32>,
    /// In-memory only: `RewindBarrier` epoch of the latest contribution to `unpersisted_cursor`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub unpersisted_cursor_epoch: Option<u64>,
    /// In-memory only: `(floor, rewound_from)` from a failed record round.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub unpersisted_extent: Option<(u32, u32)>,
    /// In-memory only: set when the backend permanently refused a record round this session.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub store_refused: bool,
}

/// Whether `persister` can durably store a [`DashPayBackfillRecord`] alongside its lowered cursor
/// and receival accounts (`stores_dashpay_backfill`, inline commits, `ATOMIC_CHANGESETS`, and
/// `ACCOUNT_ADDRESS_POOLS`).
pub fn persists_backfill_coverage<P>(persister: &P) -> bool
where
    P: PlatformWalletPersistence + ?Sized,
{
    persister.stores_dashpay_backfill()
        && persister.store_commits_inline()
        && persister.persistence_capabilities().contains(
            PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS),
        )
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
struct DashPayBackfillRecordSerde {
    floor: u32,
    rewound_from: u32,
    covered: Vec<DashPayBackfillCoveredContact>,
}

#[cfg(feature = "serde")]
impl From<DashPayBackfillRecordSerde> for DashPayBackfillRecord {
    fn from(record: DashPayBackfillRecordSerde) -> Self {
        Self::from_entries(record.floor, record.rewound_from, record.covered)
    }
}

impl DashPayBackfillRecord {
    /// Wire size of one [`DashPayBackfillCoveredContact`]: `owner(32) | contact(32) | index(4) | height(4)`.
    pub const COVERED_ENTRY_LEN: usize = 32 + 32 + 4 + 4;

    /// Build a canonical record from persisted entries (sorted by account key; duplicates keep
    /// the highest `covered_from` so ambiguous records fail closed).
    pub fn from_entries(
        floor: u32,
        rewound_from: u32,
        mut covered: Vec<DashPayBackfillCoveredContact>,
    ) -> Self {
        covered.sort_by_key(|e| (e.key(), Reverse(e.covered_from)));
        covered.dedup_by(|a, b| a.key() == b.key());
        Self {
            floor,
            rewound_from,
            covered,
            unpersisted_cursor: None,
            unpersisted_cursor_epoch: None,
            unpersisted_extent: None,
            store_refused: false,
        }
    }

    /// Record an owed cursor lowering (keeps the lower cursor and later epoch).
    pub fn owe_cursor(&mut self, cursor: u32, epoch: u64) {
        self.unpersisted_cursor = Some(self.unpersisted_cursor.map_or(cursor, |c| c.min(cursor)));
        self.unpersisted_cursor_epoch = Some(
            self.unpersisted_cursor_epoch
                .map_or(epoch, |e| e.max(epoch)),
        );
    }

    /// Clear the owed cursor once the host has accepted an advance from its epoch or later.
    pub fn settle_owed_cursor(&mut self, host_advance_epoch: Option<u64>) -> bool {
        let paid = self.unpersisted_cursor.is_some()
            && host_advance_epoch
                .zip(self.unpersisted_cursor_epoch)
                .is_some_and(|(host, owed)| host >= owed);
        if paid {
            self.unpersisted_cursor = None;
            self.unpersisted_cursor_epoch = None;
        }
        paid
    }

    pub fn covered(&self) -> &[DashPayBackfillCoveredContact] {
        &self.covered
    }

    pub fn is_empty(&self) -> bool {
        self.covered.is_empty()
    }

    pub fn covered_from(
        &self,
        owner: &Identifier,
        contact: &Identifier,
        account_index: u32,
    ) -> Option<u32> {
        self.covered
            .binary_search_by(|e| e.key().cmp(&(*owner, *contact, account_index)))
            .ok()
            .map(|i| self.covered[i].covered_from)
    }

    pub fn covers(
        &self,
        owner: &Identifier,
        contact: &Identifier,
        account_index: u32,
        checkpoint: u32,
    ) -> bool {
        self.covered_from(owner, contact, account_index)
            .is_some_and(|from| checkpoint >= from)
    }

    pub fn has_extent(&self) -> bool {
        self.rewound_from > 0
    }

    pub fn is_pending(&self, synced_height: u32) -> bool {
        self.has_extent() && synced_height < self.rewound_from
    }

    pub fn is_complete(&self, synced_height: u32) -> bool {
        self.has_extent() && synced_height >= self.rewound_from
    }

    /// Fold one reconcile pass into the record; returns `true` if the record changed.
    pub fn record_pass(
        &mut self,
        synced_height_before: u32,
        floor: Option<u32>,
        entries: impl IntoIterator<Item = (Identifier, Identifier, u32, u32)>,
    ) -> bool {
        let mut changed = false;
        for (owner, contact, account_index, covered_from) in entries {
            let entry = DashPayBackfillCoveredContact {
                owner,
                contact,
                account_index,
                covered_from,
            };
            match self
                .covered
                .binary_search_by(|existing| existing.key().cmp(&entry.key()))
            {
                Ok(i) if self.covered[i] != entry => {
                    self.covered[i] = entry;
                    changed = true;
                }
                Ok(_) => {}
                Err(i) => {
                    self.covered.insert(i, entry);
                    changed = true;
                }
            }
        }
        let Some(pass_floor) = floor else {
            return changed;
        };
        let (new_floor, new_rewound_from) = if !self.has_extent() {
            (pass_floor, synced_height_before)
        } else {
            (
                self.floor.min(pass_floor),
                self.rewound_from.max(synced_height_before),
            )
        };
        if new_floor != self.floor || new_rewound_from != self.rewound_from {
            self.floor = new_floor;
            self.rewound_from = new_rewound_from;
            changed = true;
        }
        changed
    }

    /// Retain only entries satisfying `keep`; returns `true` if any were dropped.
    pub fn retain(&mut self, mut keep: impl FnMut(&Identifier, &Identifier, u32) -> bool) -> bool {
        let before = self.covered.len();
        self.covered
            .retain(|e| keep(&e.owner, &e.contact, e.account_index));
        before != self.covered.len()
    }

    /// Flat little-endian encoding of [`Self::covered`].
    pub fn covered_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.covered.len() * Self::COVERED_ENTRY_LEN);
        for e in &self.covered {
            out.extend_from_slice(&e.owner.to_buffer());
            out.extend_from_slice(&e.contact.to_buffer());
            out.extend_from_slice(&e.account_index.to_le_bytes());
            out.extend_from_slice(&e.covered_from.to_le_bytes());
        }
        out
    }

    /// Inverse of [`Self::covered_bytes`]; returns `None` on torn/unaligned byte lengths.
    pub fn from_parts(floor: u32, rewound_from: u32, covered_bytes: &[u8]) -> Option<Self> {
        if !covered_bytes.len().is_multiple_of(Self::COVERED_ENTRY_LEN) {
            return None;
        }
        let (chunks, _) = covered_bytes.as_chunks::<{ Self::COVERED_ENTRY_LEN }>();
        let covered = chunks
            .iter()
            .map(|c| DashPayBackfillCoveredContact {
                owner: Identifier::from(<[u8; 32]>::try_from(&c[..32]).unwrap_or([0; 32])),
                contact: Identifier::from(<[u8; 32]>::try_from(&c[32..64]).unwrap_or([0; 32])),
                account_index: u32::from_le_bytes([c[64], c[65], c[66], c[67]]),
                covered_from: u32::from_le_bytes([c[68], c[69], c[70], c[71]]),
            })
            .collect();
        Some(Self::from_entries(floor, rewound_from, covered))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> Identifier {
        Identifier::from([b; 32])
    }

    #[test]
    fn extent_widening_and_forward_only_passes() {
        let mut r = DashPayBackfillRecord::default();
        assert!(r.is_empty() && !r.is_pending(0) && !r.is_complete(u32::MAX));

        // Forward-only pass on empty record invents no extent.
        assert!(r.record_pass(1_251_329, None, [(id(1), id(2), 0, 1_300_000)]));
        assert!(!r.has_extent() && !r.is_pending(1_000) && !r.is_complete(2_000_000));
        assert!(r.covers(&id(1), &id(2), 0, 1_300_000));

        // First real rewind sets extent; shallower rewind keeps it; deeper widens it.
        assert!(r.record_pass(1_000, Some(100), [(id(1), id(3), 0, 100)]));
        assert_eq!((r.floor, r.rewound_from), (100, 1_000));
        assert!(r.is_pending(999) && r.is_complete(1_000));
        assert!(r.record_pass(400, Some(300), [(id(1), id(4), 0, 300)]));
        assert_eq!((r.floor, r.rewound_from), (100, 1_000));
        assert!(r.record_pass(2_000, Some(50), [(id(1), id(5), 0, 50)]));
        assert_eq!((r.floor, r.rewound_from), (50, 2_000));
        assert!(!r.record_pass(1_500, None, [(id(1), id(5), 0, 50)]));

        // Pruning last contact keeps extent for future widening.
        assert!(r.retain(|_, _, _| false));
        assert!(r.is_empty());
        assert_eq!((r.floor, r.rewound_from), (50, 2_000));
        assert!(r.record_pass(500, Some(200), [(id(1), id(6), 0, 200)]));
        assert_eq!((r.floor, r.rewound_from), (50, 2_000));
    }

    #[test]
    fn coverage_is_per_receival_account_and_retain_works() {
        let mut r = DashPayBackfillRecord::default();
        r.record_pass(
            1_000,
            Some(100),
            [(id(1), id(2), 0, 100), (id(1), id(3), 0, 300)],
        );
        assert!(r.covers(&id(1), &id(2), 0, 100));
        assert!(r.covers(&id(1), &id(2), 0, 250));
        assert!(!r.covers(&id(1), &id(2), 0, 99));
        assert!(!r.covers(&id(1), &id(9), 0, 500));
        assert!(!r.covers(&id(7), &id(2), 0, 500));
        assert!(!r.covers(&id(1), &id(2), 1, 100));

        assert!(r.record_pass(
            500,
            Some(40),
            [(id(1), id(2), 0, 40), (id(1), id(2), 1, 100)]
        ));
        assert_eq!(r.covered_from(&id(1), &id(2), 0), Some(40));
        assert!(r.covers(&id(1), &id(2), 1, 100));

        assert!(!r.retain(|_, _, _| true));
        assert!(r.retain(|_, c, idx| *c != id(3) && idx == 0));
        assert_eq!(r.covered_from(&id(1), &id(3), 0), None);
        assert_eq!(r.covered_from(&id(1), &id(2), 1), None);
        assert_eq!(r.covered_from(&id(1), &id(2), 0), Some(40));
    }

    #[test]
    fn flat_encoding_and_canonicalization_round_trip() {
        let mut r = DashPayBackfillRecord::default();
        r.record_pass(
            1_000,
            Some(100),
            [(id(9), id(2), 0, 100), (id(1), id(3), 0, 300)],
        );
        let bytes = r.covered_bytes();
        assert_eq!(bytes.len(), 2 * DashPayBackfillRecord::COVERED_ENTRY_LEN);
        assert_eq!(
            DashPayBackfillRecord::from_parts(r.floor, r.rewound_from, &bytes),
            Some(r)
        );
        assert!(DashPayBackfillRecord::from_parts(100, 1_000, &bytes[..bytes.len() - 1]).is_none());
        assert!(DashPayBackfillRecord::from_parts(0, 0, &[])
            .expect("empty")
            .is_empty());

        // Unsorted + duplicate keeps highest `covered_from`.
        let raw = |o: u8, c: u8, h: u32| {
            let mut v = Vec::new();
            v.extend_from_slice(&[o; 32]);
            v.extend_from_slice(&[c; 32]);
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&h.to_le_bytes());
            v
        };
        let mut blob = raw(5, 6, 700);
        blob.extend(raw(1, 2, 100));
        blob.extend(raw(5, 6, 900));
        let canon = DashPayBackfillRecord::from_parts(100, 1_000, &blob).expect("decodes");
        assert_eq!(canon.covered.len(), 2);
        assert_eq!(canon.covered[0].owner, id(1));
        assert_eq!(canon.covered_from(&id(5), &id(6), 0), Some(900));
        assert!(!canon.covers(&id(5), &id(6), 0, 800));

        #[cfg(feature = "serde")]
        {
            let entry = |o: u8, c: u8, h: u32| DashPayBackfillCoveredContact {
                owner: id(o),
                contact: id(c),
                account_index: 0,
                covered_from: h,
            };
            let stored = DashPayBackfillRecord {
                floor: 100,
                rewound_from: 1_000,
                covered: vec![entry(5, 6, 700), entry(1, 2, 100), entry(5, 6, 900)],
                ..Default::default()
            };
            let json = serde_json::to_string(&stored).expect("serialize");
            let restored: DashPayBackfillRecord = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(restored, canon);
        }
    }

    #[test]
    fn owed_cursor_folds_and_settles_by_epoch() {
        let mut r = DashPayBackfillRecord::default();
        assert!(!r.settle_owed_cursor(Some(9)));
        r.owe_cursor(500, 2);
        r.owe_cursor(300, 1);
        assert_eq!(
            (r.unpersisted_cursor, r.unpersisted_cursor_epoch),
            (Some(300), Some(2))
        );
        assert!(!r.settle_owed_cursor(None));
        assert!(!r.settle_owed_cursor(Some(1)));
        assert!(r.settle_owed_cursor(Some(2)));
        assert_eq!(
            (r.unpersisted_cursor, r.unpersisted_cursor_epoch),
            (None, None)
        );
    }
}
