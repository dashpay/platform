//! Derived shielded-activity log: a user-facing history of shielded operations.
//!
//! Combines two paths under one deduplication key (`id = sha256(sorted visible
//! output cmxs)` via [`compute_activity_id`]):
//! - **Live recorder** ([`super::activity_recorder`]): records rich operation
//!   entries at execution time.
//! - **Scan deriver** ([`derive_activity_from_scan_data`]): reconstructs
//!   best-effort history client-side from persisted notes and OVK-recovered
//!   sends clustered by batch proof-anchor height. Overlap dedupe ensures live
//!   entries are never clobbered by coarser scan-derived rows.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use dpp::dashcore::hashes::{sha256, HashEngine};

use super::store::{ShieldedNote, ShieldedOutgoingNote};
use crate::util::now_ms;

/// Net direction of a shielded activity entry relative to the wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedDirection {
    /// Value entered the wallet's shielded pool.
    In,
    /// Value left the wallet's shielded pool to another party.
    Out,
    /// Wallet-internal move with no net party change (e.g. self-change residual).
    SelfTransfer,
}

/// Confirmation status of a recorded activity entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedActivityStatus {
    /// Built and broadcast, not yet confirmed on chain.
    Pending,
    /// Observed confirmed on chain.
    Confirmed,
    /// Operation definitively failed.
    Failed,
    /// Automatic recovery stopped without proof of success or failure.
    Unknown,
}

/// Classified kind of a shielded operation.
///
/// Upgradeable in place via upsert-by-id. Variants are append-only so persisted
/// numeric tags ([`Self::tag`] / [`Self::from_tag`]) never shift; unknown tags
/// decode as the residual [`Self::ShieldedSpend`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedActivityKind {
    /// Type 15: transparent platform addresses → shielded pool.
    Shield,
    /// Type 18: Core L1 asset lock → shielded pool.
    ShieldFromAssetLock,
    /// Inbound shielded note(s) with no own spend in the cluster.
    Received,
    /// Type 16: shielded pool → another Orchard address.
    Sent,
    /// Type 17: shielded pool → transparent platform address.
    Unshield,
    /// Type 19: shielded pool → Core L1 address.
    Withdrawal,
    /// Type 20: shielded pool → new Platform identity.
    IdentityCreate {
        /// Created identity id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Type 21: Platform identity balance → shielded pool.
    ShieldFromIdentity {
        /// Funding identity id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Type 22: shielded pool → existing Platform identity balance.
    IdentityTopUp {
        /// Credited identity id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Unclassified own spend residual on the restore path (`fee: None`).
    ShieldedSpend,
    /// Type 28: shielded pool → token bought into a token shielded pool.
    TokenPurchase,
    /// Type 26: token shielded pool transfer, fee paid from the credit pool.
    TokenShieldedTransfer,
    /// Type 27: token shielded pool unshield to an identity, fee paid from credit pool.
    TokenUnshield {
        /// Credited identity id, or `None` when restored without one.
        identity_id: Option<[u8; 32]>,
    },
    /// Type 29: private document create paid from the shielded pool (`amount == fee`).
    PrivateDocumentCreate,
    /// Type 29: DashPay private contact request paid from the shielded pool (`amount == fee`).
    PrivateContactRequest,
}

impl ShieldedActivityKind {
    /// Stable discriminant byte for FFI / host persistence.
    pub fn tag(&self) -> u8 {
        match self {
            Self::Shield => 0,
            Self::ShieldFromAssetLock => 1,
            Self::Received => 2,
            Self::Sent => 3,
            Self::Unshield => 4,
            Self::Withdrawal => 5,
            Self::IdentityCreate { .. } => 6,
            Self::ShieldedSpend => 7,
            Self::ShieldFromIdentity { .. } => 8,
            Self::IdentityTopUp { .. } => 9,
            Self::TokenPurchase => 10,
            Self::TokenShieldedTransfer => 11,
            Self::TokenUnshield { .. } => 12,
            Self::PrivateDocumentCreate => 13,
            Self::PrivateContactRequest => 14,
        }
    }

    /// Inverse of [`Self::tag`]. Unknown tags decode as [`Self::ShieldedSpend`];
    /// tag 12 attaches `identity_id` only when `has_identity` is true.
    pub fn from_tag(tag: u8, identity_id: [u8; 32], has_identity: bool) -> Self {
        match tag {
            0 => Self::Shield,
            1 => Self::ShieldFromAssetLock,
            2 => Self::Received,
            3 => Self::Sent,
            4 => Self::Unshield,
            5 => Self::Withdrawal,
            6 => Self::IdentityCreate { identity_id },
            8 => Self::ShieldFromIdentity { identity_id },
            9 => Self::IdentityTopUp { identity_id },
            10 => Self::TokenPurchase,
            11 => Self::TokenShieldedTransfer,
            12 => Self::TokenUnshield {
                identity_id: has_identity.then_some(identity_id),
            },
            13 => Self::PrivateDocumentCreate,
            14 => Self::PrivateContactRequest,
            _ => Self::ShieldedSpend,
        }
    }
}

/// One shielded operation as a user-facing activity record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedActivityEntry {
    /// `sha256(sorted visible output cmxs)` dedupe key shared by live and scan paths.
    pub id: [u8; 32],
    /// Classified operation kind.
    pub kind: ShieldedActivityKind,
    /// Net direction relative to the wallet.
    pub direction: ShieldedDirection,
    /// Principal amount in credits (or tokens for token sends/unshields, or fee
    /// for fee-only private document creates).
    pub amount: u64,
    /// Exact fee in credits when derivable, or `None`.
    pub fee: Option<u64>,
    /// Kind-dependent counterparty bytes (43B Orchard, 21B PlatformAddress, Core
    /// script, 32B token/contract/recipient id), or `None`.
    pub counterparty: Option<Vec<u8>>,
    /// 36-byte `DashMemo` when present and non-zero.
    pub memo: Option<Vec<u8>>,
    /// Confirmation block height; permanently `None` on scan-derived restored rows.
    pub block_height: Option<u64>,
    /// Confirmation status.
    pub status: ShieldedActivityStatus,
    /// Wall-clock record timestamp in ms since epoch; `0` means unknown (scan-derived).
    pub created_at_ms: u64,
    /// Smallest commitment-tree position among own received notes (chain-order
    /// sort key for undated scan-derived rows); `None` on live rows.
    #[cfg_attr(feature = "serde", serde(default))]
    pub min_note_position: Option<u64>,
    /// Visible output cmxs that fed [`Self::id`].
    pub note_cmxs: Vec<[u8; 32]>,
    /// Nullifiers of notes spent by this operation.
    pub spent_nullifiers: Vec<[u8; 32]>,
}

impl ShieldedActivityEntry {
    /// Current wall-clock time in milliseconds since the Unix epoch.
    pub fn now_ms() -> u64 {
        now_ms()
    }
}

/// Compute the deterministic dedupe id `sha256(sorted unique cmxs)`.
pub fn compute_activity_id(cmxs: &[[u8; 32]]) -> [u8; 32] {
    let mut sorted = cmxs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut engine = sha256::Hash::engine();
    for cmx in &sorted {
        engine.input(cmx);
    }
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// Pure inputs for [`derive_activity_from_scan_data`].
#[derive(Debug, Clone, Default)]
pub struct ScanDeriveInput {
    /// All known notes (spent + unspent) for the subwallet.
    pub notes: Vec<ShieldedNote>,
    /// OVK-recovered outgoing notes for the subwallet.
    pub outgoing: Vec<ShieldedOutgoingNote>,
    /// Own Orchard addresses (43-byte raw bytes) to distinguish self-change from sends.
    pub own_addresses: Vec<Vec<u8>>,
}

/// Output of [`derive_activity_from_scan_data`].
#[derive(Debug, Clone, Default)]
pub struct DerivedActivity {
    /// Entries for clusters not overlapped by any existing row.
    pub new_entries: Vec<ShieldedActivityEntry>,
    /// `(entry_id, observed_at_height)` sightings for existing rows whose cmxs
    /// overlap an on-chain cluster.
    pub confirmations: Vec<([u8; 32], u64)>,
}

#[derive(Default)]
struct HeightCluster<'a> {
    received: Vec<&'a ShieldedNote>,
    outgoing: Vec<&'a ShieldedOutgoingNote>,
}

fn is_own_recipient(recipient: &[u8], own_addresses: &[Vec<u8>]) -> bool {
    own_addresses.iter().any(|a| a.as_slice() == recipient)
}

/// Extract `rho` from 115-byte `note_data` (`recipient(43) || value(8) || rho(32) || rseed(32)`).
/// When a new note's `rho` matches an own spent note's nullifier, it is provably change.
fn note_rho(note_data: &[u8]) -> Option<[u8; 32]> {
    if note_data.len() != 115 {
        return None;
    }
    let mut rho = [0u8; 32];
    rho.copy_from_slice(&note_data[51..83]);
    Some(rho)
}

fn cluster_events(input: &ScanDeriveInput) -> BTreeMap<u64, HeightCluster<'_>> {
    let mut clusters: BTreeMap<u64, HeightCluster<'_>> = BTreeMap::new();
    for note in &input.notes {
        clusters
            .entry(note.block_height)
            .or_default()
            .received
            .push(note);
    }
    for out in &input.outgoing {
        clusters
            .entry(out.block_height)
            .or_default()
            .outgoing
            .push(out);
    }
    clusters
}

/// Reconstruct activity entries best-effort from persisted scan data.
///
/// Clusters by batch proof-anchor height, deduplicates by cmx overlap against
/// `existing_cmxs` (emitting `confirmations` for overlapped ids so live pending
/// rows upgrade without clobbering), and classifies remaining clusters as:
/// 1. `Sent` (external outgoing recipient; fee recovered if rho-linked),
/// 2. `ShieldedSpend` / `Out` (rho-linked spend with no external recipient),
/// 3. `Received` / `In` (no OVK pairing, or self-pay in a wallet with no spends),
/// 4. `ShieldedSpend` / `SelfTransfer` (unlinked self-pay in a wallet with spends).
///
/// Restored rows carry `block_height: None` and `created_at_ms: 0` so derivation
/// is device-independent and deterministic.
pub fn derive_activity_from_scan_data(
    input: &ScanDeriveInput,
    existing_cmxs: &BTreeMap<[u8; 32], [u8; 32]>,
) -> DerivedActivity {
    let clusters = cluster_events(input);
    let mut out = DerivedActivity::default();

    let own_nullifiers: BTreeMap<[u8; 32], (u64, [u8; 32])> = input
        .notes
        .iter()
        .map(|n| (n.nullifier, (n.value, n.cmx)))
        .collect();
    let wallet_has_any_spend = input.notes.iter().any(|n| n.is_spent);

    for (height, cluster) in clusters {
        let visible_cmxs: Vec<[u8; 32]> = cluster
            .received
            .iter()
            .map(|n| n.cmx)
            .chain(cluster.outgoing.iter().map(|o| o.cmx))
            .collect();
        if visible_cmxs.is_empty() {
            continue;
        }
        let overlapping: BTreeSet<[u8; 32]> = visible_cmxs
            .iter()
            .filter_map(|c| existing_cmxs.get(c))
            .copied()
            .collect();
        if !overlapping.is_empty() {
            out.confirmations
                .extend(overlapping.into_iter().map(|id| (id, height)));
            continue;
        }

        let id = compute_activity_id(&visible_cmxs);
        let min_note_position = cluster.received.iter().map(|n| n.position).min();
        let external: Vec<&ShieldedOutgoingNote> = cluster
            .outgoing
            .iter()
            .copied()
            .filter(|o| !is_own_recipient(&o.recipient, &input.own_addresses))
            .collect();

        let mut linked_spent_total = 0u64;
        let mut linked_nullifiers = Vec::new();
        for n in &cluster.received {
            if let Some(rho) = note_rho(&n.note_data) {
                if let Some(&(spent_value, spent_cmx)) = own_nullifiers.get(&rho) {
                    if spent_cmx != n.cmx {
                        linked_spent_total = linked_spent_total.saturating_add(spent_value);
                        linked_nullifiers.push(rho);
                    }
                }
            }
        }
        let change_total: u64 = cluster.received.iter().map(|n| n.value).sum();

        let (kind, direction, amount, fee, counterparty, memo, spent_nullifiers) =
            if let Some(send) = external.first() {
                let amount: u64 = external.iter().map(|o| o.value).sum();
                let fee = (!linked_nullifiers.is_empty())
                    .then(|| {
                        linked_spent_total
                            .checked_sub(amount)
                            .and_then(|r| r.checked_sub(change_total))
                    })
                    .flatten();
                (
                    ShieldedActivityKind::Sent,
                    ShieldedDirection::Out,
                    amount,
                    fee,
                    Some(send.recipient.clone()),
                    non_zero_memo(&send.memo),
                    linked_nullifiers,
                )
            } else if !linked_nullifiers.is_empty() {
                (
                    ShieldedActivityKind::ShieldedSpend,
                    ShieldedDirection::Out,
                    linked_spent_total.saturating_sub(change_total),
                    None,
                    None,
                    None,
                    linked_nullifiers,
                )
            } else if cluster.outgoing.is_empty() || !wallet_has_any_spend {
                (
                    ShieldedActivityKind::Received,
                    ShieldedDirection::In,
                    change_total,
                    None,
                    None,
                    None,
                    Vec::new(),
                )
            } else {
                (
                    ShieldedActivityKind::ShieldedSpend,
                    ShieldedDirection::SelfTransfer,
                    change_total,
                    None,
                    None,
                    None,
                    Vec::new(),
                )
            };

        out.new_entries.push(ShieldedActivityEntry {
            id,
            kind,
            direction,
            amount,
            fee,
            counterparty,
            memo,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position,
            note_cmxs: visible_cmxs,
            spent_nullifiers,
        });
    }

    out
}

/// Return `Some(memo)` when non-empty and not all-zero; `None` otherwise.
pub(crate) fn non_zero_memo(memo: &[u8]) -> Option<Vec<u8>> {
    (!memo.is_empty() && memo.iter().any(|&b| b != 0)).then(|| memo.to_vec())
}

/// Sort entries in place into four display bands:
/// 1. `Pending` status rows,
/// 2. height-less rows with `created_at_ms > 0` (newest first),
/// 3. heighted rows (`block_height` desc, `created_at_ms` desc),
/// 4. undated scan-derived rows (`created_at_ms == 0`, `min_note_position` desc,
///    position-less last),
/// with `id` ascending as final deterministic tiebreak.
pub fn sort_activity_for_display(entries: &mut [ShieldedActivityEntry]) {
    fn band(e: &ShieldedActivityEntry) -> u8 {
        if e.status == ShieldedActivityStatus::Pending {
            0
        } else if e.block_height.is_some() {
            2
        } else if e.created_at_ms > 0 {
            1
        } else {
            3
        }
    }
    entries.sort_by(|a, b| {
        band(a)
            .cmp(&band(b))
            .then_with(|| match (a.block_height, b.block_height) {
                (Some(ah), Some(bh)) => bh.cmp(&ah),
                _ => Ordering::Equal,
            })
            .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
            .then_with(|| match (a.min_note_position, b.min_note_position) {
                (Some(ap), Some(bp)) => bp.cmp(&ap),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::shielded::test_kit::activity;

    const FIXTURE_IDENTITY: [u8; 32] = [0x5A; 32];

    fn own_note(cmx: u8, nullifier: u8, height: u64, value: u64, spent: bool) -> ShieldedNote {
        ShieldedNote {
            position: 0,
            cmx: [cmx; 32],
            nullifier: [nullifier; 32],
            block_height: height,
            is_spent: spent,
            value,
            note_data: vec![0u8; 115],
        }
    }

    fn own_note_with_rho(
        cmx: u8,
        nullifier: u8,
        height: u64,
        value: u64,
        rho: [u8; 32],
    ) -> ShieldedNote {
        let mut n = own_note(cmx, nullifier, height, value, false);
        n.note_data[51..83].copy_from_slice(&rho);
        n
    }

    fn outgoing(
        cmx: u8,
        recipient: Vec<u8>,
        height: u64,
        value: u64,
        memo: Vec<u8>,
    ) -> ShieldedOutgoingNote {
        ShieldedOutgoingNote {
            cmx: [cmx; 32],
            recipient,
            value,
            memo,
            block_height: height,
        }
    }

    fn addr(b: u8) -> Vec<u8> {
        vec![b; 43]
    }

    #[test]
    fn id_is_order_independent_and_dedupes_duplicates() {
        let (a, b, c) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        assert_eq!(
            compute_activity_id(&[a, b, c]),
            compute_activity_id(&[c, a, b])
        );
        assert_eq!(
            compute_activity_id(&[a, b]),
            compute_activity_id(&[a, b, a])
        );
        assert_ne!(compute_activity_id(&[a, b]), compute_activity_id(&[a, c]));
    }

    #[test]
    fn dedupe_confirms_existing_single_and_merged_live_clusters() {
        let cmx = [7u8; 32];
        let live_id = compute_activity_id(&[cmx]);
        let input = ScanDeriveInput {
            notes: vec![],
            outgoing: vec![outgoing(7, addr(0xEE), 100, 500, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let derived = derive_activity_from_scan_data(&input, &BTreeMap::from([(cmx, live_id)]));
        assert!(derived.new_entries.is_empty());
        assert_eq!(derived.confirmations, vec![(live_id, 100)]);

        let fresh = derive_activity_from_scan_data(&input, &BTreeMap::new());
        assert_eq!(fresh.new_entries.len(), 1);
        assert_eq!(fresh.new_entries[0].id, live_id);
        assert!(fresh.confirmations.is_empty());

        // Same-block merge of two live entries confirms both without synthesizing an aggregate.
        let (a, b) = ([0xA1u8; 32], [0xB2u8; 32]);
        let (id_a, id_b) = (compute_activity_id(&[a]), compute_activity_id(&[b]));
        let merged_input = ScanDeriveInput {
            notes: vec![
                own_note(0xA1, 0x10, 500, 1_000, false),
                own_note(0xB2, 0x11, 500, 2_000, false),
            ],
            outgoing: vec![],
            own_addresses: vec![addr(0x01)],
        };
        let merged =
            derive_activity_from_scan_data(&merged_input, &BTreeMap::from([(a, id_a), (b, id_b)]));
        assert!(merged.new_entries.is_empty());
        assert_eq!(merged.confirmations.len(), 2);
        assert!(merged.confirmations.contains(&(id_a, 500)));
        assert!(merged.confirmations.contains(&(id_b, 500)));
    }

    #[test]
    fn classifies_scan_clusters_and_rho_linkages() {
        let (own, foreign) = (addr(0xAA), addr(0xEE));
        let derive_new = |notes, outgoing| {
            let input = ScanDeriveInput {
                notes,
                outgoing,
                own_addresses: vec![own.clone()],
            };
            derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries
        };
        assert!(derive_new(vec![], vec![]).is_empty());

        let mut memo = vec![0u8; 36];
        (memo[0], memo[4]) = (1, b'h');

        // 1. Third-party receive: Received / In, no height/time, keeps position.
        let d = derive_new(vec![own_note(0x10, 0x20, 50, 1_000, false)], vec![]);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Received);
        assert_eq!(d[0].direction, ShieldedDirection::In);
        assert_eq!(d[0].amount, 1_000);
        assert_eq!(
            (
                d[0].block_height,
                d[0].created_at_ms,
                d[0].min_note_position
            ),
            (None, 0, Some(0))
        );

        // 2. External send with memo, zero-memo stripping, and change exclusion.
        let d = derive_new(
            vec![own_note(0x40, 0x41, 300, 9_999, false)],
            vec![
                outgoing(0x30, foreign.clone(), 200, 750, memo.clone()),
                outgoing(0x42, foreign.clone(), 300, 600, vec![0u8; 36]),
            ],
        );
        assert_eq!(d.len(), 2);
        let s1 = d.iter().find(|e| e.amount == 750).unwrap();
        assert_eq!(s1.kind, ShieldedActivityKind::Sent);
        assert_eq!(s1.direction, ShieldedDirection::Out);
        assert_eq!(s1.counterparty.as_deref(), Some(foreign.as_slice()));
        assert_eq!(s1.memo, Some(memo));
        let s2 = d.iter().find(|e| e.amount == 600).unwrap();
        assert_eq!((&s2.kind, &s2.memo), (&ShieldedActivityKind::Sent, &None));

        // 3. Rho-linked change -> ShieldedSpend / Out with exact amount (spent - change).
        let d = derive_new(
            vec![
                own_note(1, 7, 13, 49_787_148_800, true),
                own_note_with_rho(2, 8, 113, 39_787_148_800, [7u8; 32]),
            ],
            vec![outgoing(2, own.clone(), 113, 39_787_148_800, vec![0u8; 36])],
        );
        let spend = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
            .unwrap();
        assert_eq!(
            (spend.direction, spend.amount),
            (ShieldedDirection::Out, 10_000_000_000)
        );
        assert_eq!(spend.spent_nullifiers, vec![[7u8; 32]]);

        // 4. Rho-linked external send recovers exact fee (spent - sent - change).
        let d = derive_new(
            vec![
                own_note(1, 7, 10, 50_000_000_000, true),
                own_note_with_rho(2, 8, 20, 39_900_000_000, [7u8; 32]),
            ],
            vec![
                outgoing(3, foreign.clone(), 20, 10_000_000_000, vec![0u8; 36]),
                outgoing(2, own.clone(), 20, 39_900_000_000, vec![0u8; 36]),
            ],
        );
        let sent = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::Sent)
            .unwrap();
        assert_eq!((sent.amount, sent.fee), (10_000_000_000, Some(100_000_000)));
        assert_eq!(sent.counterparty.as_deref(), Some(foreign.as_slice()));

        // 5. Unlinked self-pay: SelfTransfer when wallet has spends, Received when never spent.
        for (has_prior, exp_kind, exp_dir) in [
            (
                true,
                ShieldedActivityKind::ShieldedSpend,
                ShieldedDirection::SelfTransfer,
            ),
            (false, ShieldedActivityKind::Received, ShieldedDirection::In),
        ] {
            let mut notes = vec![own_note(1, 7, 30, 1_000_000, false)];
            if has_prior {
                notes.push(own_note(9, 0x99, 5, 7_000, true));
            }
            let d = derive_new(
                notes,
                vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
            );
            let e = d.iter().find(|e| e.amount == 1_000_000).unwrap();
            assert_eq!((&e.kind, e.direction, e.fee), (&exp_kind, exp_dir, None));
        }
    }

    #[test]
    fn backfill_is_deterministic_and_skips_recorded_clusters() {
        let input = ScanDeriveInput {
            notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
            outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let a = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let b = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(a, b);
        assert_eq!(a.len(), 2);
        assert!(a
            .iter()
            .all(|e| e.block_height.is_none() && e.created_at_ms == 0));

        let live_id = compute_activity_id(&[[0x70u8; 32]]);
        let partial =
            derive_activity_from_scan_data(&input, &BTreeMap::from([([0x70; 32], live_id)]));
        assert_eq!(partial.new_entries.len(), 1);
        assert_eq!(partial.new_entries[0].kind, ShieldedActivityKind::Sent);
        assert_eq!(partial.confirmations, vec![(live_id, 10)]);
    }

    #[test]
    fn display_sort_orders_four_bands_and_chain_order_positions() {
        let mk = |status, height, created, pos, id: u8| {
            let mut e = activity(
                [id; 32],
                ShieldedDirection::Out,
                ShieldedActivityKind::Sent,
                1,
                status,
            );
            e.block_height = height;
            e.created_at_ms = created;
            e.min_note_position = pos;
            e.note_cmxs = vec![[id; 32]];
            e
        };
        let mut v = vec![
            mk(ShieldedActivityStatus::Confirmed, Some(100), 1, None, 1),
            mk(ShieldedActivityStatus::Pending, None, 5, None, 2),
            mk(ShieldedActivityStatus::Confirmed, Some(300), 2, None, 3),
            mk(ShieldedActivityStatus::Confirmed, Some(200), 3, None, 4),
            mk(ShieldedActivityStatus::Confirmed, None, 4, None, 5),
            mk(ShieldedActivityStatus::Confirmed, None, 0, Some(7), 9),
            mk(ShieldedActivityStatus::Confirmed, None, 0, Some(41), 8),
            mk(ShieldedActivityStatus::Confirmed, None, 0, None, 6),
        ];
        sort_activity_for_display(&mut v);
        let ids: Vec<u8> = v.iter().map(|e| e.id[0]).collect();
        assert_eq!(ids, vec![2, 5, 3, 4, 1, 8, 9, 6]);
    }

    #[test]
    fn should_roundtrip_all_stored_tags_and_default_unknown_tags() {
        use ShieldedActivityKind as K;
        let id = FIXTURE_IDENTITY;
        let stored = [
            (0, K::Shield),
            (1, K::ShieldFromAssetLock),
            (2, K::Received),
            (3, K::Sent),
            (4, K::Unshield),
            (5, K::Withdrawal),
            (6, K::IdentityCreate { identity_id: id }),
            (7, K::ShieldedSpend),
            (8, K::ShieldFromIdentity { identity_id: id }),
            (9, K::IdentityTopUp { identity_id: id }),
            (10, K::TokenPurchase),
            (11, K::TokenShieldedTransfer),
            (
                12,
                K::TokenUnshield {
                    identity_id: Some(id),
                },
            ),
            (12, K::TokenUnshield { identity_id: None }),
            (13, K::PrivateDocumentCreate),
            (14, K::PrivateContactRequest),
        ];
        for (stored_tag, kind) in &stored {
            assert_eq!(kind.tag(), *stored_tag, "{kind:?}");
            let (identity_id, has_identity) = match kind {
                K::IdentityCreate { identity_id }
                | K::ShieldFromIdentity { identity_id }
                | K::IdentityTopUp { identity_id }
                | K::TokenUnshield {
                    identity_id: Some(identity_id),
                } => (*identity_id, true),
                K::Shield
                | K::ShieldFromAssetLock
                | K::Received
                | K::Sent
                | K::Unshield
                | K::Withdrawal
                | K::ShieldedSpend
                | K::TokenPurchase
                | K::TokenShieldedTransfer
                | K::TokenUnshield { identity_id: None }
                | K::PrivateDocumentCreate
                | K::PrivateContactRequest => ([0u8; 32], false),
            };
            assert_eq!(&K::from_tag(*stored_tag, identity_id, has_identity), kind);
        }
        for tag in (0..=u8::MAX).filter(|t| !stored.iter().any(|(s, _)| s == t)) {
            for has_id in [false, true] {
                assert_eq!(K::from_tag(tag, id, has_id), K::ShieldedSpend, "tag {tag}");
            }
        }
        assert_eq!(
            K::from_tag(12, [9; 32], false),
            K::TokenUnshield { identity_id: None }
        );
    }
}
