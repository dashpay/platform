//! Derived shielded-activity log: a user-facing history of shielded
//! operations.
//!
//! The wallet already persists the *raw* shielded materials — own
//! received notes ([`ShieldedNote`]) and OVK-recovered sends
//! ([`ShieldedOutgoingNote`]) — but nothing that reads as an
//! operation-level activity feed ("you sent 0.5 DASH", "you created an
//! identity"). This module derives that feed:
//!
//! - **Live recorder** (the rich path): each of the six shielded
//!   operation call sites records a [`ShieldedActivityEntry`] at
//!   execution time, when the operation type, amounts, fee, recipient,
//!   memo, spent notes, and created-identity id are all known exactly.
//!   See `operations.rs` / `fund_from_asset_lock.rs`.
//! - **Scan deriver** (the restore path): on a wallet that upgraded
//!   with existing note/outgoing-note state (or whose live entries were
//!   lost), [`derive_activity_from_scan_data`] reconstructs entries
//!   best-effort from the data the wallet already holds — separating
//!   receipts from groups of sends and change. Classification is
//!   100% client-side (Option B): it queries nothing new (no node/DAPI,
//!   no note→transition index).
//!
//! # The dedupe contract (READ THIS BEFORE TOUCHING [`ShieldedActivityEntry::id`])
//!
//! Both paths key an entry by [`ShieldedActivityEntry::id`] =
//! `sha256(sorted visible output cmxs)`. "Visible output cmxs" means the
//! commitments of the outputs the WALLET CAN SEE for that bundle:
//! - the wallet's own received notes ([`ShieldedNote::cmx`]), AND
//! - the wallet's OVK-recovered sends ([`ShieldedOutgoingNote::cmx`]).
//!
//! Dummy / unrecoverable anonymity-set fillers are excluded (the wallet
//! can't see their cmx as a note or an outgoing note). The live recorder
//! computes the id over exactly this same set (own note cmxs of the
//! built bundle + the recovered/known output cmxs), so when a later
//! rescan re-derives the same cluster it produces the *same* id and the
//! persister upsert collapses them into one row — the live entry's rich
//! classification wins, the scan entry is dropped.
//!
//! Compute the id ONLY via [`compute_activity_id`] on both sides so the
//! sort-then-hash stays identical.

use std::collections::{BTreeMap, BTreeSet};

use crate::wallet::shielded::store::{ShieldedNote, ShieldedOutgoingNote, SubwalletState};

/// How an entry's net direction reads relative to the wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedDirection {
    /// Value entered the wallet's shielded pool (Shield / Received).
    In,
    /// Value left the wallet's shielded pool to another party
    /// (Sent / Unshield / Withdrawal / IdentityCreate).
    Out,
    /// A wallet-internal move with no net party change (e.g. a residual
    /// spend whose outputs are all self-change).
    SelfTransfer,
}

/// Confirmation status of a recorded activity entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedActivityStatus {
    /// Built + broadcast, not yet confirmed on chain.
    Pending,
    /// Observed confirmed (the live flip after `broadcast_and_wait`, or
    /// a scan that matched the cluster).
    Confirmed,
    /// The operation definitively failed (broadcast rejected on merits).
    Failed,
    /// The user stopped automatic recovery without proof of success or failure.
    /// A later scan may still confirm the original payment.
    Unknown,
}

/// The classified kind of a shielded operation.
///
/// Designed to be **upgradeable in place**: a rescan or a later
/// correlation pass may refine [`ShieldedActivityKind::ShieldedSpend`]
/// (the unclassified residual) into a specific kind. The persister
/// upserts by [`ShieldedActivityEntry::id`], so re-emitting the same id
/// with a sharper `kind` updates the existing row rather than
/// duplicating it.
///
/// Kinds are only ever appended. What a build that predates a kind does
/// with a stored row of that kind depends on how the host stores it:
/// - by the numeric tag ([`Self::tag`] / [`Self::from_tag`], the FFI's way):
///   the older build loads the row as [`Self::ShieldedSpend`], and the next
///   time it re-emits the row (a status change) the host stores that tag
///   over the original one. The kind is then lost for good, as the scan
///   cannot recover it;
/// - by this enum's `serde` derive (the `serde` feature): the older build
///   does not deserialize a row of a kind it does not know.
///
/// The enum is not `non_exhaustive`: an exhaustive `match` outside this
/// crate needs an arm for every kind added.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedActivityKind {
    /// Type 15: transparent platform addresses → shielded pool.
    Shield,
    /// Type 18: Core L1 asset lock → shielded pool.
    ShieldFromAssetLock,
    /// Inbound shielded note(s) with no own spend in the cluster. On the
    /// restore path a Shield is indistinguishable from a third-party
    /// receive, so both surface as `Received` (honest by construction).
    Received,
    /// Type 16: shielded pool → another Orchard address (a private send).
    Sent,
    /// Type 17: shielded pool → transparent platform address.
    Unshield,
    /// Type 19: shielded pool → Core L1 address.
    Withdrawal,
    /// Type 20: shielded pool → a brand-new Platform identity.
    IdentityCreate {
        /// The created identity's id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Type 21: a Platform identity's balance → shielded pool.
    ShieldFromIdentity {
        /// The funding identity's id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Type 22: shielded pool → an existing Platform identity's balance.
    IdentityTopUp {
        /// The credited identity's id (32 bytes).
        identity_id: [u8; 32],
    },
    /// Own spend whose outputs are all self-change and which no
    /// correlation arm could refine. The honest residual on the restore
    /// path. Carries `fee: None` because the exact fee is underivable
    /// from scan data alone.
    ShieldedSpend,
    /// Type 28: shielded pool → a token bought at its direct purchase
    /// price, minted as a note in the token's shielded pool. The amount is
    /// the price paid; the entry's counterparty is the 32-byte token id.
    /// Recorded only by the live path: the scan sees the credit pool
    /// change alone and derives [`Self::ShieldedSpend`].
    TokenPurchase,
    /// Type 26: tokens sent from the wallet's notes in a token's shielded
    /// pool to an Orchard address there, the fee paid from the credit pool.
    /// The amount is the tokens sent, in the token's smallest unit; the
    /// entry's counterparty is the 32-byte token id. Recorded only by the
    /// live path, keyed by the fee bundle's credit pool change, as
    /// [`Self::TokenPurchase`] is.
    TokenShieldedTransfer,
    /// Type 27: tokens moved from the wallet's notes in a token's shielded
    /// pool into an identity's token balance, the fee paid from the credit
    /// pool. The amount is the tokens moved; the entry's counterparty is the
    /// 32-byte token id. Recorded only by the live path, as
    /// [`Self::TokenPurchase`] is.
    TokenUnshield {
        /// The credited identity's id (32 bytes); `None` for a row restored
        /// without it, which is still a token unshield, settled from its
        /// token notes, with its recipient unknown.
        identity_id: Option<[u8; 32]>,
    },
    /// Type 29: an entry appended to a private document type's store, paid
    /// for from the shielded pool. Nothing but the fee leaves the pool, so
    /// the amount is the fee, the same number as the entry's `fee`; the
    /// entry's counterparty is the 32-byte data contract id. Recorded only
    /// by the live path: the scan sees the credit pool change alone and
    /// derives [`Self::ShieldedSpend`].
    PrivateDocumentCreate,
    /// Type 29 for a DashPay private contact request, or the request sent
    /// back to accept one. The amount is the fee, as for
    /// [`Self::PrivateDocumentCreate`]; the entry's counterparty is the
    /// 32-byte id of the identity the request is to. Recorded only by the
    /// live path, as [`Self::PrivateDocumentCreate`] is.
    ///
    /// The entry is recorded before the payment is broadcast, so it stands
    /// for an attempt: one that is refused keeps its entry, as `Failed`,
    /// with the recipient's id, even though no contact request to that
    /// identity was sent or stored. `Confirmed` says the payment's notes
    /// read spent on chain, not that the request was read back: the send
    /// reports that on its own.
    PrivateContactRequest,
}

impl ShieldedActivityKind {
    /// A stable discriminant byte for the FFI / persistence layer.
    ///
    /// Kept explicit (rather than relying on `as u8`) so adding a
    /// variant in the middle can't silently renumber a persisted kind.
    pub fn tag(&self) -> u8 {
        match self {
            ShieldedActivityKind::Shield => 0,
            ShieldedActivityKind::ShieldFromAssetLock => 1,
            ShieldedActivityKind::Received => 2,
            ShieldedActivityKind::Sent => 3,
            ShieldedActivityKind::Unshield => 4,
            ShieldedActivityKind::Withdrawal => 5,
            ShieldedActivityKind::IdentityCreate { .. } => 6,
            ShieldedActivityKind::ShieldedSpend => 7,
            ShieldedActivityKind::ShieldFromIdentity { .. } => 8,
            ShieldedActivityKind::IdentityTopUp { .. } => 9,
            ShieldedActivityKind::TokenPurchase => 10,
            ShieldedActivityKind::TokenShieldedTransfer => 11,
            ShieldedActivityKind::TokenUnshield { .. } => 12,
            ShieldedActivityKind::PrivateDocumentCreate => 13,
            ShieldedActivityKind::PrivateContactRequest => 14,
        }
    }

    /// The kind a stored [`Self::tag`] stands for, the inverse of
    /// [`Self::tag`], for a host handing its rows back.
    ///
    /// `identity_id` is the identity the row names, read only for the kinds
    /// that carry one. A token unshield (tag 12) takes it only when
    /// `has_identity` says the row carries one: without it the row is still
    /// a token unshield, with its recipient unknown, never an unshield to an
    /// all-zero identity that would read as a real one.
    ///
    /// Tag 7 and any tag this build does not know are the residual
    /// [`Self::ShieldedSpend`]: a row written by a newer build still loads
    /// rather than being dropped (see the type's docs for what that costs).
    pub fn from_tag(tag: u8, identity_id: [u8; 32], has_identity: bool) -> Self {
        match tag {
            0 => ShieldedActivityKind::Shield,
            1 => ShieldedActivityKind::ShieldFromAssetLock,
            2 => ShieldedActivityKind::Received,
            3 => ShieldedActivityKind::Sent,
            4 => ShieldedActivityKind::Unshield,
            5 => ShieldedActivityKind::Withdrawal,
            6 => ShieldedActivityKind::IdentityCreate { identity_id },
            8 => ShieldedActivityKind::ShieldFromIdentity { identity_id },
            9 => ShieldedActivityKind::IdentityTopUp { identity_id },
            10 => ShieldedActivityKind::TokenPurchase,
            11 => ShieldedActivityKind::TokenShieldedTransfer,
            12 => ShieldedActivityKind::TokenUnshield {
                identity_id: has_identity.then_some(identity_id),
            },
            13 => ShieldedActivityKind::PrivateDocumentCreate,
            14 => ShieldedActivityKind::PrivateContactRequest,
            _ => ShieldedActivityKind::ShieldedSpend,
        }
    }
}

/// One shielded operation, as a user-facing activity record.
///
/// See the module docs for the [`Self::id`] dedupe contract and the
/// live-vs-scan recording split.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedActivityEntry {
    /// `sha256(sorted visible output cmxs)` — the dedupe key shared by
    /// the live recorder and the scan deriver. See the module docs.
    pub id: [u8; 32],
    /// The classified operation kind. Upgradeable in place (see
    /// [`ShieldedActivityKind`]).
    pub kind: ShieldedActivityKind,
    /// Net direction relative to the wallet.
    pub direction: ShieldedDirection,
    /// Display amount in credits: the operation principal, excluding
    /// self-change outputs and zero-value fillers. For a send this is the
    /// value paid to the counterparty; for a receive/shield the value
    /// received. A spend that moves nothing but its fee (a private document
    /// create or a private contact request) has no principal: its amount is
    /// the fee, so a host that shows the amount shows what left the pool.
    pub amount: u64,
    /// Exact fee in credits when derivable (live entries:
    /// `spent − outputs − change`); `None` when underivable (restored
    /// `Sent` or `ShieldedSpend`).
    pub fee: Option<u64>,
    /// Counterparty bytes, kind-dependent:
    /// - `Sent`: 43-byte raw Orchard address.
    /// - `Unshield`: 21-byte serialized `PlatformAddress`.
    /// - `Withdrawal`: Core output script / address bytes.
    /// - `TokenPurchase` / `TokenShieldedTransfer` / `TokenUnshield`: the
    ///   32-byte token id.
    /// - `PrivateDocumentCreate`: the 32-byte data contract id.
    /// - `PrivateContactRequest`: the 32-byte id of the recipient identity.
    ///
    /// `None` for self / receive / shield kinds.
    pub counterparty: Option<Vec<u8>>,
    /// 36-byte `DashMemo` when present and non-zero; `None` otherwise.
    pub memo: Option<Vec<u8>>,
    /// Block height the operation confirmed at. `None` while pending,
    /// when the live confirm couldn't read it from the proof metadata,
    /// or — permanently — on scan-derived (restored) entries: the
    /// note-fetch proof carries no per-note inclusion height, so the
    /// real height is unknowable client-side and is modeled as absent
    /// rather than stamped with the discovering batch's proof-anchor
    /// (scan-tip) height, which two devices would disagree on.
    /// **Canonical sort key** (desc) — see [`sort_activity_for_display`]
    /// for how the `None` bands order.
    pub block_height: Option<u64>,
    /// Confirmation status.
    pub status: ShieldedActivityStatus,
    /// `SystemTime` (ms since epoch) at record time for live-recorded
    /// entries. **`0` = unknown**: scan-derived (restored) entries have
    /// no wall-clock provenance — the chain data carries no per-note
    /// block time — so they carry the honest sentinel instead of the
    /// scan moment (which dated weeks-old restored history "today" and
    /// differed between devices). Display-only and a sort tiebreak;
    /// never the primary sort key. Hosts must render `0` as an unknown
    /// date, never as the epoch.
    pub created_at_ms: u64,
    /// Chain-order key for scan-derived (restored) entries whose date
    /// and height are unknowable: the smallest commitment-tree position
    /// among the entry's own received notes. Tree positions are
    /// append-only chain order, so sorting by this reproduces the exact
    /// on-chain sequence of otherwise-undatable history — identically
    /// on every device. `None` on live-recorded entries (which carry a
    /// real record time instead) and on the rare outgoing-only cluster
    /// (OVK-recovered sends don't persist a position).
    #[cfg_attr(feature = "serde", serde(default))]
    pub min_note_position: Option<u64>,
    /// cmxs of the visible outputs that fed [`Self::id`] (own notes +
    /// recovered sends). Linkage for status confirmation and dedupe.
    /// Stored as `Vec<[u8;32]>` (serde derive covers `[u8;32]`).
    pub note_cmxs: Vec<[u8; 32]>,
    /// Nullifiers of the notes this operation spent (empty for inbound
    /// kinds). Linkage for confirmation and dedupe.
    pub spent_nullifiers: Vec<[u8; 32]>,
}

impl ShieldedActivityEntry {
    /// Current wall-clock time in milliseconds since the Unix epoch.
    ///
    /// Display-only (`created_at_ms`); a clock that's briefly behind
    /// only perturbs the sort tiebreak, never the `block_height`-first
    /// ordering, so a non-monotonic read is harmless here.
    pub fn now_ms() -> u64 {
        crate::util::now_ms()
    }
}

/// Compute the dedupe id over a set of visible output cmxs.
///
/// **The single source of truth for [`ShieldedActivityEntry::id`].** Both
/// the live recorder and the scan deriver MUST call this so the
/// sort-then-hash is byte-identical and a later rescan dedupes against
/// the live entry. Duplicate cmxs are de-duplicated before hashing so a
/// note that appears as both a received note and (defensively) an
/// outgoing note can't perturb the id.
///
/// An empty set hashes to `sha256("")` — a degenerate but stable id;
/// callers that could produce an empty visible set (a fully-dummy
/// bundle) should not record an entry at all.
pub fn compute_activity_id(cmxs: &[[u8; 32]]) -> [u8; 32] {
    use dpp::dashcore::hashes::{sha256, HashEngine};

    let mut sorted: Vec<[u8; 32]> = cmxs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut engine = sha256::Hash::engine();
    for cmx in &sorted {
        engine.input(cmx);
    }
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// The set of events the scan deriver clusters by block height for one
/// subwallet, gathered from the data the wallet already persists.
///
/// Pure inputs — built from [`ShieldedStore::get_all_notes`] and
/// [`ShieldedStore::get_outgoing_notes`] by the caller — so the
/// clustering + classification logic stays unit-testable without a live
/// store or network.
///
/// [`ShieldedStore::get_all_notes`]: crate::wallet::shielded::ShieldedStore::get_all_notes
/// [`ShieldedStore::get_outgoing_notes`]: crate::wallet::shielded::ShieldedStore::get_outgoing_notes
#[derive(Debug, Clone, Default)]
pub struct ScanDeriveInput {
    /// All known notes (spent + unspent) for the subwallet.
    pub notes: Vec<ShieldedNote>,
    /// OVK-recovered outgoing (sent) notes for the subwallet.
    pub outgoing: Vec<ShieldedOutgoingNote>,
    /// The wallet's own Orchard addresses (43-byte raw bytes), used to
    /// tell "sent to someone else" from "sent to self / change". Pass
    /// every diversified address the subwallet can recognize; an
    /// outgoing note whose recipient is in this set is self-change.
    pub own_addresses: Vec<Vec<u8>>,
}

/// Output of [`derive_activity_from_scan_data`].
#[derive(Debug, Clone, Default)]
pub struct DerivedActivity {
    /// Entries for clusters with no existing row — new history.
    pub new_entries: Vec<ShieldedActivityEntry>,
    /// `(entry_id, observed_at_height)` sightings for clusters whose id
    /// already has a row: the cluster was observed on-chain **at or
    /// before** that height (the discovering batch's proof-anchor
    /// height — an upper bound, not the inclusion height, which the
    /// note-fetch proof doesn't carry). The caller upgrades a
    /// still-`Pending` (or height-less) stored row to `Confirmed` at
    /// the height — preserving the live entry's richer fields — and
    /// ignores sightings for rows that are already confirmed. For the
    /// live flows this band serves, the pass runs near-tip so the bound
    /// is within a few blocks of inclusion; scan-derived NEW entries
    /// never carry it (see [`derive_activity_from_scan_data`]).
    pub confirmations: Vec<([u8; 32], u64)>,
}

/// Each independent receipt has its own key. `None` groups the remaining
/// outputs (outgoing payments and change) at the same batch anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ClusterKey {
    height: u64,
    receipt: Option<[u8; 32]>,
}

/// One cluster of a subwallet's shielded events.
///
/// The key is NOT a per-note mined height — the proven note data carries
/// none. It is the fetch chunk's proof anchor height (the chain tip the
/// response was proven at), stamped per-batch on incoming and outgoing
/// notes alike, so "same height" really means "surfaced by the same
/// fetch batch".
///
/// Remaining limitation: outgoing operations that share a batch
/// merge into one cluster — the anchor height is the only join key
/// available client-side without a note→transition index (which Option B
/// forbids). For live syncing this approximates "same block" well (a
/// near-tip pass fetches few new notes per chunk), but on a cold restore
/// one chunk can span many historical blocks of unrelated operations,
/// which then merge into a single synthetic entry with combined
/// amount/kind/memo. Live-recorded entries are protected from this by
/// the cmx-overlap dedupe; only restore-derived history aggregates. The
/// real fix needs a per-note mined height in the note-fetch proof
/// (node-side change).
#[derive(Debug, Clone, Default)]
struct HeightCluster<'a> {
    /// Own new notes that first appeared at this height.
    received: Vec<&'a ShieldedNote>,
    /// OVK-recovered sends at this height.
    outgoing: Vec<&'a ShieldedOutgoingNote>,
    linked_nullifiers: Vec<[u8; 32]>,
    linked_spent_total: u64,
    // NOTE: no `spent` field. A note's stored `block_height` is its
    // *receipt* height; scan-based spend detection flips `is_spent`
    // without recording the spend's height (Option B forbids querying
    // it), so spends can't be height-clustered from note data alone.
    // See [`cluster_events`] for how that bounds classification.
}

impl HeightCluster<'_> {
    fn commitments(&self) -> impl Iterator<Item = [u8; 32]> + '_ {
        self.received
            .iter()
            .map(|note| note.cmx)
            .chain(self.outgoing.iter().map(|note| note.cmx))
    }
}

/// Whether an outgoing note's recipient is one of the wallet's own
/// addresses (i.e. self-change rather than a payment out).
fn is_own_recipient(recipient: &[u8], own_addresses: &[Vec<u8>]) -> bool {
    own_addresses.iter().any(|a| a.as_slice() == recipient)
}

/// Extract a note's `rho` from its serialized `note_data`
/// (`recipient(43) || value(8 LE) || rho(32) || rseed(32)`, 115 bytes —
/// the layout documented on [`ShieldedNote::note_data`]).
///
/// `rho` is the nullifier of the ACTION that created the note: when one
/// of our new notes has `rho` equal to the nullifier of one of our own
/// (now spent) notes, that new note is provably the change of our own
/// spend — the strongest classification signal available client-side.
///
/// The link is zero-false-positive but PROBABILISTIC in recall: Orchard's
/// builder shuffles spends and outputs independently before pairing them
/// into actions (`indexed_spends.shuffle` / `indexed_outputs.shuffle` in
/// `orchard::builder`), so in a 2-action bundle the change output sits in
/// the same action as the real spend only ~half the time. OVK recovery
/// keeps change with the outgoing cluster even when this link is missed.
fn note_rho(note_data: &[u8]) -> Option<[u8; 32]> {
    if note_data.len() != 115 {
        return None;
    }
    let mut rho = [0u8; 32];
    rho.copy_from_slice(&note_data[51..83]);
    Some(rho)
}

/// Group outgoing events by batch anchor and independently received
/// notes by commitment. Multiple keys can share a `block_height`.
///
/// Receipts and sends carry a `block_height` from the scan — the fetch
/// chunk's proof ANCHOR height, not a per-note mined height (none
/// exists in the proven data), stamped per-batch on BOTH sides (see
/// `ShieldedNote::block_height`) so a bundle's incoming change and
/// OVK-recovered send agree on the key and cluster together. "Same
/// height" therefore means "same fetch batch"; see [`HeightCluster`]
/// for the cold-restore aggregation this implies. Spends are the hard
/// case: a note's stored
/// `block_height` is its *receipt* height, and scan-based spend
/// detection flips `is_spent` without recording *when* it was spent
/// (the spend height isn't persisted anywhere the wallet layer can read
/// — Option B forbids querying it). So a spent own note can only be
/// attributed to its own receipt-height cluster, which is wrong for the
/// spend. We therefore DO NOT try to height-attribute spends here; the
/// classifier uses the per-cluster receive/send shape plus the global
/// "did this subwallet spend anything" signal. This is the v1
/// limitation called out in the task: spend-only residuals can't be
/// height-correlated client-side, so they fall to `ShieldedSpend`.
fn cluster_events<'a>(
    notes: &'a [ShieldedNote],
    outgoing: &'a [ShieldedOutgoingNote],
) -> BTreeMap<ClusterKey, HeightCluster<'a>> {
    let own_nullifiers: BTreeMap<_, _> = notes.iter().map(|note| (note.nullifier, note)).collect();
    let recovered: BTreeSet<_> = outgoing.iter().map(|note| note.cmx).collect();
    let mut clusters = BTreeMap::new();
    for note in notes {
        let spent = note_rho(&note.note_data)
            .and_then(|rho| own_nullifiers.get(&rho))
            .filter(|parent| parent.cmx != note.cmx);
        let key = ClusterKey {
            height: note.block_height,
            receipt: (spent.is_none() && !recovered.contains(&note.cmx)).then_some(note.cmx),
        };
        let cluster = clusters.entry(key).or_insert_with(HeightCluster::default);
        cluster.received.push(note);
        if let Some(parent) = spent {
            cluster.linked_nullifiers.push(parent.nullifier);
            cluster.linked_spent_total = cluster.linked_spent_total.saturating_add(parent.value);
        }
    }
    for out in outgoing {
        clusters
            .entry(ClusterKey {
                height: out.block_height,
                receipt: None,
            })
            .or_default()
            .outgoing
            .push(out);
    }
    clusters
}

#[derive(Default)]
pub(super) struct ActivityCorrections {
    pub removed: BTreeSet<[u8; 32]>,
    pub upserts: Vec<ShieldedActivityEntry>,
    /// A legacy aggregate was kept because notes it needs are missing;
    /// a later restore may complete the split.
    pub deferred: bool,
}

fn is_scan(row: &ShieldedActivityEntry) -> bool {
    row.created_at_ms == 0
        && row.block_height.is_none()
        && row.status == ShieldedActivityStatus::Confirmed
        && matches!(
            row.kind,
            ShieldedActivityKind::Sent
                | ShieldedActivityKind::Received
                | ShieldedActivityKind::ShieldedSpend
        )
}

/// Reconcile the host snapshot with any earlier restore before assigning
/// ownership. A superseded aggregate must not suppress its own replacements.
pub(super) fn restore_activity(
    state: &mut SubwalletState,
    snapshot: &[ShieldedActivityEntry],
    is_own: impl Fn(&[u8]) -> bool,
) -> ActivityCorrections {
    let mut changes = ActivityCorrections::default();
    let persisted: BTreeMap<_, _> = snapshot.iter().map(|row| (row.id, row)).collect();
    for row in snapshot {
        let current = state.activity.entry(row.id).or_insert_with(|| row.clone());
        if is_scan(current) && !is_scan(row) {
            current.clone_from(row);
        }
        if current.status != ShieldedActivityStatus::Confirmed
            && state
                .redrives
                .get(&row.id)
                .is_some_and(|record| record.identity_user_abandoned)
        {
            current.status = ShieldedActivityStatus::Unknown;
        }
    }
    let affected = split_legacy_rows(state, is_own, &mut changes);
    for row in state.activity.values_mut() {
        let scanned_send = is_scan(row) && row.kind == ShieldedActivityKind::Sent;
        if scanned_send {
            row.fee = None;
        }
        let correct = match persisted.get(&row.id) {
            Some(old) => scanned_send && old.fee.is_some(),
            None => is_scan(row) && row.note_cmxs.iter().any(|cmx| affected.contains(cmx)),
        };
        if correct {
            changes.upserts.push(row.clone());
        }
    }
    changes
}

fn split_legacy_rows(
    state: &mut SubwalletState,
    is_own: impl Fn(&[u8]) -> bool,
    changes: &mut ActivityCorrections,
) -> BTreeSet<[u8; 32]> {
    let mut affected = BTreeSet::new();
    let rows = &mut state.activity;
    let candidate = |row: &ShieldedActivityEntry| is_scan(row) && row.note_cmxs.len() > 1;
    if !rows.values().any(candidate) {
        return affected;
    }

    let clusters = cluster_events(&state.notes, &state.outgoing_notes);
    let by_cmx: BTreeMap<_, _> = clusters
        .iter()
        .flat_map(|(key, cluster)| cluster.commitments().map(|cmx| (cmx, *key)))
        .collect();
    let mut owners: BTreeMap<[u8; 32], BTreeSet<[u8; 32]>> = BTreeMap::new();
    for row in rows.values() {
        for cmx in &row.note_cmxs {
            owners.entry(*cmx).or_default().insert(row.id);
        }
    }
    let unconfirmed: BTreeSet<[u8; 32]> = rows
        .values()
        .filter(|row| row.status != ShieldedActivityStatus::Confirmed)
        .map(|row| row.id)
        .collect();
    let mut rebuild = BTreeMap::new();
    rows.retain(|_, row| {
        if !candidate(row) {
            return true;
        }
        let Some(keys) = row
            .note_cmxs
            .iter()
            .map(|cmx| by_cmx.get(cmx).copied())
            .collect::<Option<BTreeSet<_>>>()
        else {
            changes.deferred = true;
            return true;
        };
        if keys.len() < 2 || !keys.iter().any(|key| key.receipt.is_some()) {
            return true;
        }
        let mut commitments: Vec<_> = keys
            .iter()
            .flat_map(|key| clusters[key].commitments())
            .collect();
        let mut expected = row.note_cmxs.clone();
        commitments.sort_unstable();
        expected.sort_unstable();
        let mut linked: Vec<_> = keys
            .iter()
            .flat_map(|key| clusters[key].linked_nullifiers.iter().copied())
            .collect();
        let mut recorded = row.spent_nullifiers.clone();
        linked.sort_unstable();
        recorded.sort_unstable();
        if commitments != expected || linked != recorded {
            changes.deferred = true;
            return true;
        }
        // Another row owning only part of a cluster would suppress the
        // whole replacement and lose the rest of it. One not yet confirmed
        // would leave the batch without a confirmed record, so the split
        // waits for it to settle.
        let mut unconfirmed_owner = false;
        // Every cluster is checked: a later one may have an unconfirmed owner.
        let partly_owned = keys.iter().fold(false, |partly_owned, key| {
            let (mut owned, mut unowned) = (false, false);
            for cmx in clusters[key].commitments() {
                let mut others = owners
                    .get(&cmx)
                    .into_iter()
                    .flatten()
                    .filter(|owner| **owner != row.id)
                    .peekable();
                if others.peek().is_none() {
                    unowned = true;
                } else {
                    owned = true;
                    unconfirmed_owner |= others.any(|owner| unconfirmed.contains(owner));
                }
            }
            partly_owned || (owned && unowned)
        });
        if unconfirmed_owner {
            changes.deferred = true;
            return true;
        }
        if partly_owned || compute_activity_id(&commitments) != row.id {
            return true;
        }
        // One aggregate covers one batch, so its kind records how the old
        // classifier read an unlinked self-payment: income only while the
        // wallet had never spent. The split keeps that reading rather than
        // the store's spend evidence, which may have lost a spent note.
        let had_spent =
            !(row.kind == ShieldedActivityKind::Received && row.direction == ShieldedDirection::In);
        rebuild.extend(keys.into_iter().map(|key| (key, had_spent)));
        changes.removed.insert(row.id);
        affected.extend(commitments);
        false
    });
    if !rebuild.is_empty() {
        let owners = rows
            .values()
            .flat_map(|row| row.note_cmxs.iter().map(|cmx| (*cmx, row.id)))
            .collect();
        for had_spent in [false, true] {
            let batch: BTreeMap<_, _> = clusters
                .iter()
                .filter(|(key, _)| rebuild.get(*key) == Some(&had_spent))
                .map(|(key, cluster)| (*key, cluster.clone()))
                .collect();
            let derived = derive_clusters(batch, had_spent, &is_own, &owners);
            rows.extend(derived.new_entries.into_iter().map(|row| (row.id, row)));
        }
    }
    affected
}

/// Reconstruct activity entries best-effort from a subwallet's persisted
/// scan data. The restore-path counterpart to the live recorder.
///
/// Classification (client-side only — Option B), in priority order:
/// - cluster has OVK outgoing note(s) to a NON-own address → [`Sent`]
///   (counterparty / value / memo from the outgoing notes; own receipts
///   are the change and excluded from the amount). A rho link proves a
///   spend, not which external payment it funded. The batch may also
///   contain an unshield, so the residual is not a known payment fee.
/// - rho-linked cluster with no external recipient → [`ShieldedSpend`]
///   with direction `Out` and the exact amount that left the pool
///   (spent − change). This is provably our own spend (unshield /
///   withdrawal / identity-create — the type itself isn't recoverable
///   client-side).
/// - own new note(s) with NO OVK pairing at all → [`Received`]. A true
///   third-party receive has exactly this shape (we never hold the
///   sender's OVK), so this arm is reliable.
/// - self-pay cluster without a rho link → [`ShieldedSpend`] with
///   direction `SelfTransfer`: a shield-to-self and an unlinked change
///   (the ~50% shuffle miss) are indistinguishable, and labeling either
///   `Received` would misrepresent a spend as money arriving.
///
/// **Correlation arms a/b/c are NOT implemented here** — see the crate
/// report. The data they'd need (per-identity registration height,
/// per-height platform-address credits, locally-indexed withdrawal docs)
/// is not reachable in `rs-platform-wallet` today, and Option B forbids
/// adding node queries to get it. Those arms remain TODOs; the residual
/// stays `ShieldedSpend`, which a later live entry (or a future
/// correlation pass) can upgrade in place via the shared id.
///
/// `existing_cmxs` maps every stored entry's visible output cmx to the
/// id of the entry that owns it (live entries win). Dedupe is by cmx
/// OVERLAP, not exact-id equality: a cluster whose visible cmxs intersect
/// any stored entry's cmx set produces no NEW entry (so a live
/// `IdentityCreate` / `Unshield` / `Withdrawal` is never clobbered by a
/// coarser scan-derived `Sent` / `ShieldedSpend`), and instead emits a
/// [`DerivedActivity::confirmations`] observation for EACH overlapped id.
/// The ambiguous post-broadcast paths leave their live row `Pending` with
/// the explicit promise that a later scan finding the cluster on-chain
/// flips it to `Confirmed` at the observed height (the caller performs
/// that upgrade against the stored row so the live entry's richer fields
/// survive).
///
/// Overlap subsumes the exact-id case AND handles the same-block merge
/// hazard: when one cluster merges two live ops (cmx sets A and B) its
/// computed id `H(A∪B)` matches neither live id, but the overlap catches
/// both and forgoes synthesizing a spurious aggregate row. Each note
/// without an OVK match or a link to our own spend forms its own cluster
/// before deduplication: the batch height cannot tie it to another payment.
///
/// [`Sent`]: ShieldedActivityKind::Sent
/// [`Received`]: ShieldedActivityKind::Received
/// [`ShieldedSpend`]: ShieldedActivityKind::ShieldedSpend
pub fn derive_activity_from_scan_data(
    input: &ScanDeriveInput,
    existing_cmxs: &std::collections::BTreeMap<[u8; 32], [u8; 32]>,
) -> DerivedActivity {
    derive_clusters(
        cluster_events(&input.notes, &input.outgoing),
        input.notes.iter().any(|note| note.is_spent),
        |recipient| is_own_recipient(recipient, &input.own_addresses),
        existing_cmxs,
    )
}

fn derive_clusters(
    clusters: BTreeMap<ClusterKey, HeightCluster<'_>>,
    wallet_has_any_spend: bool,
    is_own: impl Fn(&[u8]) -> bool,
    existing_cmxs: &BTreeMap<[u8; 32], [u8; 32]>,
) -> DerivedActivity {
    let mut out = DerivedActivity::default();
    // Scan-derived entries deliberately carry NO height and NO
    // timestamp (dashwallet-ios restored-history acceptance criteria):
    //
    // - `block_height: None` — the cluster key is the discovering
    //   batch's proof-anchor height (the tip the response was proven
    //   at), NOT the operation's inclusion height. The note-fetch proof
    //   carries no per-note mined height, nullifier items are stored
    //   with empty values, and the on-chain anchors-by-height index is
    //   pruned to a recent window — so for restored history the real
    //   height is unknowable client-side. Stamping the anchor height
    //   dated the same entry at two different heights on two devices
    //   restoring the same wallet; absence is the honest value.
    // - `created_at_ms: 0` (unknown) — chain data carries no per-note
    //   block time either, and stamping the scan clock grouped
    //   weeks-old restored transfers under "today". Live-recorded
    //   entries keep their genuine record time; only this
    //   reconstruction path uses the sentinel.
    //
    // Both values are device-independent, so two restores of the same
    // wallet produce byte-identical entries for the same id. The
    // cluster height is still used ABOVE as the batch grouping key and
    // in `confirmations` (an "observed at-or-before" bound for
    // upgrading live pending rows) — it just never masquerades as an
    // inclusion height on a derived entry.

    // Several commitments or clusters can sight the same entry at one height.
    let mut sightings = BTreeSet::new();
    for (key, cluster) in clusters {
        // Visible output cmxs for this cluster: own received-note cmxs +
        // recovered-send cmxs. This is exactly the set the live recorder
        // hashes, so the ids line up for dedupe.
        let visible_cmxs: Vec<_> = cluster.commitments().collect();
        if visible_cmxs.is_empty() {
            continue;
        }
        let id = compute_activity_id(&visible_cmxs);
        // Exact chain-order key: tree positions are append-only chain
        // order, and the received notes carry theirs. Outgoing-only
        // clusters (no persisted position on OVK-recovered sends)
        // honestly report None.
        let min_note_position = cluster.received.iter().map(|n| n.position).min();
        // Overlap-based dedupe: any stored entry whose visible cmx set
        // intersects this cluster's cmxs already owns (part of) the
        // cluster.
        let mut overlapping = visible_cmxs
            .iter()
            .filter_map(|c| existing_cmxs.get(c))
            .copied()
            .peekable();
        if overlapping.peek().is_some() {
            // A live entry (or an earlier scan) already owns this cluster
            // (exactly, or as one of a same-block merge). Don't synthesize
            // a (coarser, or spuriously aggregate) duplicate — but DO
            // report the on-chain sighting for EACH overlapped id so the
            // caller can flip a still-`Pending` row (the ambiguous
            // post-broadcast paths) to Confirmed at this height.
            sightings.extend(overlapping.map(|entry_id| (key.height, entry_id)));
            continue;
        }

        // Partition outgoing notes into external payments vs self-change.
        let external: Vec<_> = cluster
            .outgoing
            .iter()
            .filter(|note| !is_own(&note.recipient))
            .collect();
        let linked_nullifiers = cluster.linked_nullifiers;
        let change_total: u64 = cluster.received.iter().map(|n| n.value).sum();

        let entry = if let Some(send) = external.first() {
            // SENT: at least one outgoing note to an address we don't own.
            // Amount = sum of external sends; own receipts in the cluster
            // are the change and are excluded.
            let amount: u64 = external.iter().map(|o| o.value).sum();
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::Sent,
                direction: ShieldedDirection::Out,
                amount,
                fee: None,
                counterparty: Some(send.recipient.clone()),
                memo: non_zero_memo(&send.memo),
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: linked_nullifiers,
            }
        } else if !linked_nullifiers.is_empty() {
            // LINKED SPEND: no external recipient, but the rho linkage
            // proves our own note(s) were consumed and this cluster's
            // notes are the change. Amount = value that left the pool
            // (spent − change; includes the fee, which can't be split out
            // without knowing the transition type). An unshield /
            // withdrawal / identity-create on a restored wallet surfaces
            // here; a later correlation or live entry can refine the kind.
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::ShieldedSpend,
                direction: ShieldedDirection::Out,
                amount: cluster.linked_spent_total.saturating_sub(change_total),
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: linked_nullifiers,
            }
        } else if cluster.outgoing.is_empty() {
            if change_total == 0 {
                continue;
            }
            // RECEIVED: own new notes with no OVK pairing at all. A true
            // third-party receive has exactly this shape (we never hold
            // the sender's OVK), so `Received` is reliable here.
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::Received,
                direction: ShieldedDirection::In,
                amount: change_total,
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: Vec::new(),
            }
        } else if !wallet_has_any_spend {
            // SELF-PAY in a subwallet that has NEVER spent a note: change
            // from a spend is impossible, so this is necessarily a shield
            // to self — surface it as the inbound value it is.
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::Received,
                direction: ShieldedDirection::In,
                amount: change_total,
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: Vec::new(),
            }
        } else {
            // SELF-PAY, UNLINKED, in a wallet that HAS spends: two
            // indistinguishable possibilities — a shield to self (Type
            // 15/18) or change from our own spend whose output landed in a
            // different action than the real spend (the ~50% shuffle miss;
            // see `note_rho`). Calling it `Received` would show a spend as
            // money arriving, so this is surfaced as a self-transfer
            // instead — honest for both readings and upgradeable in place
            // by a live entry.
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::ShieldedSpend,
                direction: ShieldedDirection::SelfTransfer,
                amount: change_total,
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: Vec::new(),
            }
        };
        out.new_entries.push(entry);
    }

    out.confirmations = sightings
        .into_iter()
        .map(|(height, id)| (id, height))
        .collect();
    out
}

/// Return `Some(memo)` when `memo` is non-empty and not all-zero;
/// `None` otherwise. A zero-filled 36-byte `DashMemo` is the "no memo"
/// sentinel and shouldn't surface as an attached memo.
pub(crate) fn non_zero_memo(memo: &[u8]) -> Option<Vec<u8>> {
    if memo.is_empty() || memo.iter().all(|&b| b == 0) {
        None
    } else {
        Some(memo.to_vec())
    }
}

/// Sort entries for display, in four bands. Mutates in place.
///
/// 1. `Pending` STATUS rows float to the very top. Pending is a status,
///    not "missing height": the live recorder flips successful ops to
///    `Confirmed` with `block_height: None`, so keying this band on
///    height would misfile the common success shape (the Swift UI
///    partitions by status for the same reason).
/// 2. Height-less rows **with a record time** — live successes whose
///    height the scan hasn't backfilled yet — newest first. They sit
///    above heighted rows because they are by construction the freshest
///    operations.
/// 3. Heighted rows, by `block_height` descending, tiebroken by
///    `created_at_ms` descending.
/// 4. Height-less rows with **no record time** (`created_at_ms == 0`) —
///    scan-derived restored history, whose real height and time are
///    unknowable client-side (see [`ShieldedActivityEntry::block_height`]).
///    Unknown age must not read as "newest", so they sink below every
///    dated/heighted row — ordered by [`min_note_position`] descending
///    (tree positions are exact chain order, so the band reads
///    newest-first like the rest of the list, identically on every
///    device), position-less entries last.
///
/// A final `id` tiebreak makes the whole order total and deterministic.
///
/// [`min_note_position`]: ShieldedActivityEntry::min_note_position
pub fn sort_activity_for_display(entries: &mut [ShieldedActivityEntry]) {
    // Band rank per the doc above; lower sorts first.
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
                _ => std::cmp::Ordering::Equal,
            })
            // Tiebreak: more recent record time first.
            .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
            // Chain order (band 4's primary key; a no-op elsewhere,
            // where heights/record times already decided): later tree
            // position first, position-less entries last.
            .then_with(|| match (a.min_note_position, b.min_note_position) {
                (Some(ap), Some(bp)) => bp.cmp(&ap),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            // Final total order so the sort is deterministic.
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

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

    // ── id / dedupe ────────────────────────────────────────────────

    #[test]
    fn id_is_order_independent_and_dedupes_duplicates() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let c = [3u8; 32];
        // Same set, different order → same id.
        assert_eq!(
            compute_activity_id(&[a, b, c]),
            compute_activity_id(&[c, a, b])
        );
        // A duplicated cmx doesn't change the id.
        assert_eq!(
            compute_activity_id(&[a, b]),
            compute_activity_id(&[a, b, a])
        );
        // A different set → different id.
        assert_ne!(compute_activity_id(&[a, b]), compute_activity_id(&[a, c]));
    }

    #[test]
    fn live_entry_then_scan_of_same_cluster_yields_one_entry() {
        // Live recorder recorded a Sent for a bundle whose single visible
        // output cmx is `7`. The scan later sees the same cluster (one
        // outgoing note with cmx `7`). Because the cluster's cmx overlaps
        // the stored entry's cmx (mapped to `live_id` in `existing_cmxs`),
        // the scan produces NOTHING for it.
        let cmx = [7u8; 32];
        let live_id = compute_activity_id(&[cmx]);
        let mut existing = BTreeMap::new();
        existing.insert(cmx, live_id);

        let input = ScanDeriveInput {
            notes: vec![],
            outgoing: vec![outgoing(7, addr(0xEE), 100, 500, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let derived = derive_activity_from_scan_data(&input, &existing);
        assert!(
            derived.new_entries.is_empty(),
            "scan must not re-emit a cluster a live entry already owns"
        );
        assert_eq!(
            derived.confirmations,
            vec![(live_id, 100)],
            "...but it must report the on-chain sighting so a Pending \
             live row can be confirmed at the observed height"
        );

        // With no live entry on file, the same scan DOES produce one entry,
        // and its id equals the live id (the dedupe contract).
        let derived2 = derive_activity_from_scan_data(&input, &BTreeMap::new());
        assert_eq!(derived2.new_entries.len(), 1);
        assert_eq!(derived2.new_entries[0].id, live_id);
        assert!(derived2.confirmations.is_empty());
    }

    #[test]
    fn same_block_merge_of_two_live_ops_confirms_both_without_new_entries() {
        // Two existing live entries own cmxs {A} and {B} respectively. A
        // later scan sees a single same-block cluster whose visible cmxs
        // are {A, B} (the documented same-block merge). The merged
        // cluster's own id `H(A∪B)` matches NEITHER live id, but overlap
        // dedupe catches both: no new (spuriously aggregate) entry, and a
        // confirmation for each overlapped id at the observed height.
        let a = [0xA1u8; 32];
        let b = [0xB2u8; 32];
        let id_a = compute_activity_id(&[a]);
        let id_b = compute_activity_id(&[b]);
        let mut existing = BTreeMap::new();
        existing.insert(a, id_a);
        existing.insert(b, id_b);

        // Cluster at height H carrying both cmxs as own received notes.
        let height = 500u64;
        let input = ScanDeriveInput {
            notes: vec![
                own_note(0xA1, 0x10, height, 1_000, false),
                own_note(0xB2, 0x11, height, 2_000, false),
            ],
            outgoing: vec![],
            own_addresses: vec![addr(0x01)],
        };
        let derived = derive_activity_from_scan_data(&input, &existing);
        assert!(
            derived.new_entries.is_empty(),
            "a same-block merge of two owned ops must not synthesize an aggregate row"
        );
        // `confirmations` carries both overlapped ids at H (BTreeSet order:
        // id_a sorts before id_b since 0xA1.. < 0xB2.. when hashed? — assert
        // membership rather than order to stay robust).
        assert_eq!(derived.confirmations.len(), 2);
        assert!(derived.confirmations.contains(&(id_a, height)));
        assert!(derived.confirmations.contains(&(id_b, height)));
    }

    // ── classification table (scan path) ───────────────────────────

    #[test]
    fn classifies_received_when_only_own_notes() {
        let input = ScanDeriveInput {
            notes: vec![own_note(0x10, 0x20, 50, 1_000, false)],
            outgoing: vec![],
            own_addresses: vec![addr(0x01)],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Received);
        assert_eq!(d[0].direction, ShieldedDirection::In);
        assert_eq!(d[0].amount, 1_000);
        // Scan-derived entries carry NO height and NO record time — the
        // note's stored height is the discovering batch's proof-anchor
        // (scan-tip) height, not an inclusion height, and there is no
        // wall-clock provenance for restored history. Both sentinels
        // are device-independent (restored-history acceptance criteria).
        assert_eq!(d[0].block_height, None);
        assert_eq!(d[0].created_at_ms, 0);
        // What they DO carry is the exact chain-order key: the received
        // note's tree position.
        assert_eq!(d[0].min_note_position, Some(0));
    }

    #[test]
    fn classifies_sent_when_outgoing_to_external_address() {
        let memo = {
            let mut m = vec![0u8; 36];
            m[0] = 1; // kind tag
            m[4] = b'h';
            m
        };
        let input = ScanDeriveInput {
            notes: vec![],
            outgoing: vec![outgoing(0x30, addr(0xEE), 200, 750, memo.clone())],
            own_addresses: vec![addr(0x01)],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
        assert_eq!(d[0].direction, ShieldedDirection::Out);
        assert_eq!(d[0].amount, 750);
        assert_eq!(d[0].counterparty.as_deref(), Some(addr(0xEE).as_slice()));
        assert_eq!(d[0].memo, Some(memo));
    }

    #[test]
    fn should_preserve_receipts_beside_recorded_and_reconstructed_sends() {
        let own = addr(1);
        let input = ScanDeriveInput {
            notes: vec![
                own_note(1, 11, 100, 7000, true),
                own_note(2, 12, 100, 3000, false),
                own_note_with_rho(3, 13, 100, 1900, [11; 32]),
            ],
            outgoing: vec![
                outgoing(4, addr(2), 100, 5000, vec![]),
                outgoing(3, own.clone(), 100, 1900, vec![]),
            ],
            own_addresses: vec![own],
        };
        let send_id = compute_activity_id(&[[3; 32], [4; 32]]);
        let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(rows.len(), 3);
        let send = rows.iter().find(|row| row.id == send_id).unwrap();
        assert_eq!(send.kind, ShieldedActivityKind::Sent);
        assert_eq!((send.amount, send.fee), (5000, None));

        let mut existing = BTreeMap::from([([3; 32], send_id), ([4; 32], send_id)]);
        let derived = derive_activity_from_scan_data(&input, &existing);
        assert_eq!(derived.confirmations, [(send_id, 100)]);
        assert_eq!(derived.new_entries.len(), 2);
        for receipt in &derived.new_entries {
            let note = input
                .notes
                .iter()
                .find(|note| receipt.note_cmxs == [note.cmx])
                .expect("receipt note");
            assert_eq!(receipt.kind, ShieldedActivityKind::Received);
            assert_eq!(receipt.id, compute_activity_id(&[note.cmx]));
            assert_eq!(receipt.amount, note.value);
            assert!(rows.contains(receipt));
            existing.insert(note.cmx, receipt.id);
        }
        assert!(derive_activity_from_scan_data(&input, &existing)
            .new_entries
            .is_empty());
    }

    #[test]
    fn should_exclude_padding_and_rho_linked_change_even_without_ovk_recovery() {
        let input = ScanDeriveInput {
            notes: vec![
                own_note(1, 11, 100, 7000, true),
                own_note(2, 12, 100, 0, false),
                own_note_with_rho(3, 13, 100, 1900, [11; 32]),
            ],
            ..Default::default()
        };
        let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .any(|row| row.kind == ShieldedActivityKind::ShieldedSpend && row.amount == 5100));
        assert!(rows
            .iter()
            .any(|row| row.kind == ShieldedActivityKind::Received && row.amount == 7000));
    }

    #[test]
    fn should_split_a_cached_receipt_total_only_when_all_notes_are_available() {
        let first = own_note(1, 11, 100, 7000, false);
        let second = own_note(2, 12, 100, 3000, false);
        let cmxs = vec![first.cmx, second.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Received,
            direction: ShieldedDirection::In,
            amount: first.value + second.value,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let mut state = SubwalletState::default();
        state.save_note(&first);
        let snapshot = std::slice::from_ref(&aggregate);
        let partial = restore_activity(&mut state, snapshot, |_| false);
        assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
        assert_eq!(state.activity[&aggregate.id], aggregate);
        state.save_note(&second);
        let complete = restore_activity(&mut state, snapshot, |_| false);
        assert!(!complete.deferred);
        let retry = restore_activity(&mut state, snapshot, |_| false);
        assert_eq!(retry.removed, complete.removed);
        assert_eq!(retry.upserts, complete.upserts);
        let rows = complete.upserts;
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter().map(|row| row.amount).sum::<u64>(),
            aggregate.amount
        );
        for note in &state.notes {
            assert!(rows
                .iter()
                .any(|row| row.note_cmxs == [note.cmx] && row.amount == note.value));
        }
    }

    #[test]
    fn should_wait_for_outgoing_recovery_before_splitting_a_change_commitment_seen_twice() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let change = own_note(2, 12, 100, 3000, false);
        let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::ShieldedSpend,
            direction: ShieldedDirection::SelfTransfer,
            amount: receipt.value + change.value,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let mut state = SubwalletState::default();
        state.save_note(&own_note(3, 13, 99, 5000, true));
        state.save_note(&receipt);
        state.save_note(&change);
        let snapshot = std::slice::from_ref(&aggregate);
        let partial = restore_activity(&mut state, snapshot, |_| true);
        assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
        assert_eq!(state.activity[&aggregate.id], aggregate);

        state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
        let complete = restore_activity(&mut state, snapshot, |_| true);
        assert!(!complete.deferred);
        assert_eq!(complete.removed, BTreeSet::from([aggregate.id]));
        assert_eq!(complete.upserts.len(), 2);
        let received: Vec<_> = complete
            .upserts
            .iter()
            .filter(|row| row.kind == ShieldedActivityKind::Received)
            .map(|row| row.amount)
            .collect();
        assert_eq!(received, [receipt.value]);
    }

    #[test]
    fn should_keep_an_aggregate_until_its_spent_parent_is_restored() {
        let parent = own_note(3, 13, 99, 5000, true);
        let receipt = own_note(1, 11, 100, 7000, false);
        let change = own_note_with_rho(2, 12, 100, 3000, parent.nullifier);
        let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::ShieldedSpend,
            direction: ShieldedDirection::Out,
            amount: 0,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![parent.nullifier],
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.save_note(&change);
        state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
        let snapshot = std::slice::from_ref(&aggregate);
        let partial = restore_activity(&mut state, snapshot, |_| true);
        assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
        assert_eq!(state.activity.len(), 1);
        assert_eq!(state.activity[&aggregate.id], aggregate);

        state.save_note(&parent);
        let complete = restore_activity(&mut state, snapshot, |_| true);
        assert!(!complete.deferred);
        assert_eq!(complete.removed, BTreeSet::from([aggregate.id]));
        assert_eq!(complete.upserts.len(), 2);
        let received: Vec<_> = state
            .activity
            .values()
            .filter(|row| row.kind == ShieldedActivityKind::Received)
            .map(|row| row.note_cmxs.clone())
            .collect();
        assert_eq!(received, [vec![receipt.cmx]]);
        let spend = state
            .activity
            .values()
            .find(|row| row.note_cmxs.contains(&change.cmx))
            .expect("change row");
        assert_eq!(spend.kind, ShieldedActivityKind::ShieldedSpend);
        assert_eq!(spend.spent_nullifiers, [parent.nullifier]);
    }

    #[test]
    fn should_not_split_own_change_into_a_receipt_without_spend_evidence() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let change = own_note(2, 12, 100, 3000, false);
        let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::ShieldedSpend,
            direction: ShieldedDirection::SelfTransfer,
            amount: receipt.value + change.value,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.save_note(&change);
        state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
        let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| true);
        assert_eq!(changes.removed, BTreeSet::from([aggregate.id]));
        let received: Vec<_> = state
            .activity
            .values()
            .filter(|row| row.direction == ShieldedDirection::In)
            .map(|row| (row.note_cmxs.clone(), row.amount))
            .collect();
        assert_eq!(received, [(vec![receipt.cmx], receipt.value)]);
        let own = state
            .activity
            .values()
            .find(|row| row.note_cmxs.contains(&change.cmx))
            .expect("change row");
        assert_eq!(own.kind, ShieldedActivityKind::ShieldedSpend);
        assert_eq!(own.direction, ShieldedDirection::SelfTransfer);
    }

    #[test]
    fn should_keep_a_self_shield_as_income_when_the_legacy_row_read_it_so() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let shield = own_note(2, 12, 100, 3000, false);
        let cmxs = vec![receipt.cmx, shield.cmx, shield.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Received,
            direction: ShieldedDirection::In,
            amount: receipt.value + shield.value,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.save_note(&shield);
        state.save_note(&own_note(3, 13, 101, 500, true));
        state.record_outgoing_note(&outgoing(2, addr(1), 100, shield.value, vec![]));
        let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| true);
        assert_eq!(changes.removed, BTreeSet::from([aggregate.id]));
        let mut received: Vec<_> = state
            .activity
            .values()
            .filter(|row| row.kind == ShieldedActivityKind::Received)
            .map(|row| row.amount)
            .collect();
        received.sort_unstable();
        assert_eq!(received, [shield.value, receipt.value]);
    }

    #[test]
    fn should_defer_an_aggregate_when_a_recovered_send_has_no_row() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let first = outgoing(2, addr(1), 100, 500, vec![]);
        let cmxs = vec![receipt.cmx, first.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: first.value,
            fee: None,
            counterparty: Some(addr(1)),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.record_outgoing_note(&first);
        state.record_outgoing_note(&outgoing(3, addr(2), 100, 600, vec![]));
        let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| false);
        assert!(changes.removed.is_empty() && changes.upserts.is_empty() && changes.deferred);
        assert_eq!(state.activity[&aggregate.id], aggregate);
    }

    #[test]
    fn should_keep_a_confirmed_aggregate_while_its_send_row_is_unconfirmed() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let send = outgoing(2, addr(1), 100, 500, vec![]);
        let cmxs = vec![receipt.cmx, send.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: send.value,
            fee: None,
            counterparty: Some(addr(1)),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let live = ShieldedActivityEntry {
            id: compute_activity_id(&[send.cmx]),
            note_cmxs: vec![send.cmx],
            created_at_ms: 123,
            status: ShieldedActivityStatus::Failed,
            ..aggregate.clone()
        };
        for (status, splits) in [
            (ShieldedActivityStatus::Failed, false),
            (ShieldedActivityStatus::Pending, false),
            (ShieldedActivityStatus::Confirmed, true),
        ] {
            let owned = ShieldedActivityEntry {
                status,
                ..live.clone()
            };
            let mut state = SubwalletState::default();
            state.save_note(&receipt);
            state.record_outgoing_note(&send);
            let snapshot = [aggregate.clone(), owned.clone()];
            let changes = restore_activity(&mut state, &snapshot, |_| false);
            assert_eq!(changes.removed.contains(&aggregate.id), splits);
            assert_eq!(changes.deferred, !splits);
            assert_eq!(state.activity[&owned.id], owned);
        }
    }

    #[test]
    fn should_defer_an_aggregate_whose_later_cluster_has_an_unconfirmed_owner() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let first = outgoing(2, addr(1), 100, 500, vec![]);
        let second = outgoing(3, addr(2), 100, 600, vec![]);
        let cmxs = vec![receipt.cmx, first.cmx, second.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 1100,
            fee: None,
            counterparty: Some(addr(1)),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let live = |cmx: [u8; 32], status| ShieldedActivityEntry {
            id: compute_activity_id(&[cmx]),
            note_cmxs: vec![cmx],
            created_at_ms: 123,
            status,
            ..aggregate.clone()
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.record_outgoing_note(&first);
        state.record_outgoing_note(&second);
        let snapshot = [
            aggregate.clone(),
            live(first.cmx, ShieldedActivityStatus::Confirmed),
            live(receipt.cmx, ShieldedActivityStatus::Pending),
        ];
        let changes = restore_activity(&mut state, &snapshot, |_| false);
        assert!(changes.removed.is_empty() && changes.upserts.is_empty());
        assert!(changes.deferred);
        assert_eq!(state.activity[&aggregate.id], aggregate);
    }

    #[test]
    fn should_keep_an_aggregate_while_another_row_owns_part_of_a_send() {
        let receipt = own_note(1, 11, 100, 7000, false);
        let first = outgoing(2, addr(1), 100, 500, vec![]);
        let second = outgoing(3, addr(2), 100, 600, vec![]);
        let cmxs = vec![receipt.cmx, first.cmx, second.cmx];
        let aggregate = ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 1100,
            fee: None,
            counterparty: Some(addr(1)),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: 0,
            min_note_position: Some(0),
            note_cmxs: cmxs,
            spent_nullifiers: vec![],
        };
        let live = |sends: &[&ShieldedOutgoingNote]| {
            let cmxs: Vec<_> = sends.iter().map(|send| send.cmx).collect();
            ShieldedActivityEntry {
                id: compute_activity_id(&cmxs),
                note_cmxs: cmxs,
                created_at_ms: 123,
                block_height: Some(99),
                ..aggregate.clone()
            }
        };
        for (owned, splits) in [(live(&[&first]), false), (live(&[&first, &second]), true)] {
            let mut state = SubwalletState::default();
            state.save_note(&receipt);
            state.record_outgoing_note(&first);
            state.record_outgoing_note(&second);
            let snapshot = [aggregate.clone(), owned.clone()];
            let changes = restore_activity(&mut state, &snapshot, |_| false);
            assert_eq!(changes.removed.contains(&aggregate.id), splits);
            assert_eq!(state.activity.contains_key(&aggregate.id), !splits);
            assert_eq!(state.activity[&owned.id], owned);
            if splits {
                assert_eq!(changes.upserts.len(), 1);
                assert_eq!(changes.upserts[0].note_cmxs, [receipt.cmx]);
            } else {
                assert!(changes.upserts.is_empty());
            }
        }
    }

    #[test]
    fn should_preserve_a_new_receipt_at_an_already_seen_height() {
        let input = ScanDeriveInput {
            notes: vec![
                own_note(1, 11, 100, 7000, false),
                own_note(2, 12, 100, 3000, false),
            ],
            ..Default::default()
        };
        let first = compute_activity_id(&[[1; 32]]);
        let derived = derive_activity_from_scan_data(&input, &BTreeMap::from([([1; 32], first)]));
        assert_eq!(derived.confirmations, [(first, 100)]);
        assert_eq!(derived.new_entries.len(), 1);
        assert_eq!(derived.new_entries[0].amount, 3000);
        assert_eq!(derived.new_entries[0].id, compute_activity_id(&[[2; 32]]));
        let existing = BTreeMap::from([([1; 32], first), ([2; 32], first)]);
        let both = derive_activity_from_scan_data(&input, &existing);
        assert!(both.new_entries.is_empty());
        assert_eq!(both.confirmations, [(first, 100)]);
    }

    #[test]
    fn sent_with_own_change_in_same_cluster_excludes_change_from_amount() {
        // A send that also produced an own change note at the same height:
        // the change receipt must NOT inflate the amount, and the cluster
        // classifies as Sent (not Received).
        let input = ScanDeriveInput {
            notes: vec![own_note(0x40, 0x41, 300, 9_999, false)], // change
            outgoing: vec![
                outgoing(0x42, addr(0xEE), 300, 600, vec![]),
                outgoing(0x40, addr(0x01), 300, 9_999, vec![]),
            ],
            own_addresses: vec![addr(0x01)],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
        assert_eq!(d[0].amount, 600, "amount is the payment, not the change");
    }

    #[test]
    fn self_change_only_cluster_is_shielded_spend() {
        // An outgoing note paying one of our OWN addresses, nothing else,
        // in a wallet that HAS spent notes: a spend whose output is all
        // self-change → residual ShieldedSpend. (In a never-spent wallet
        // the same shape collapses to Received — see
        // `self_pay_in_never_spent_wallet_is_received`.)
        let own = addr(0x01);
        let spent_elsewhere = own_note(9, 0x99, 5, 7_000, true);
        let input = ScanDeriveInput {
            notes: vec![spent_elsewhere],
            outgoing: vec![outgoing(0x50, own.clone(), 400, 0, vec![])],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let e = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
            .expect("self-change cluster entry");
        assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
        assert!(e.fee.is_none());
    }

    // ── zero-value filler / memo exclusion ─────────────────────────

    #[test]
    fn zero_memo_is_not_attached() {
        let input = ScanDeriveInput {
            notes: vec![],
            outgoing: vec![outgoing(0x60, addr(0xEE), 100, 500, vec![0u8; 36])],
            own_addresses: vec![addr(0x01)],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert!(d[0].memo.is_none(), "an all-zero memo must surface as None");
    }

    #[test]
    fn empty_cluster_visible_set_is_skipped() {
        // No notes, no outgoing → no clusters → no entries.
        let input = ScanDeriveInput::default();
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert!(d.is_empty());
    }

    // ── backfill over existing store (multiple heights) ────────────

    #[test]
    fn backfill_over_existing_notes_produces_one_entry_per_cluster() {
        // A wallet that upgraded with existing state: receives at h=10,
        // a send at h=20. Backfill (existing_ids empty) yields exactly two
        // entries, one per height cluster.
        let input = ScanDeriveInput {
            notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
            outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 2);
        // One entry per batch cluster; both carry the honest unknown
        // sentinels (no inclusion height / record time is recoverable).
        let sent = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::Sent)
            .expect("send cluster entry");
        let received = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::Received)
            .expect("receive cluster entry");
        assert_eq!(sent.block_height, None);
        assert_eq!(received.block_height, None);
        assert_eq!(sent.created_at_ms, 0);
        assert_eq!(received.created_at_ms, 0);
    }

    #[test]
    fn backfill_skips_clusters_already_recorded() {
        // h=10 already has a live entry; only h=20 should be derived.
        let input = ScanDeriveInput {
            notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
            outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let live_id = compute_activity_id(&[[0x70u8; 32]]);
        let mut existing = BTreeMap::new();
        existing.insert([0x70u8; 32], live_id);
        let d = derive_activity_from_scan_data(&input, &existing);
        assert_eq!(d.new_entries.len(), 1);
        assert_eq!(d.new_entries[0].kind, ShieldedActivityKind::Sent);
        assert_eq!(
            d.confirmations,
            vec![(live_id, 10)],
            "clusters overlapping an existing entry's cmxs must be reported \
             as on-chain sightings with their observed height (the \
             Pending->Confirmed promise the ambiguous post-broadcast paths \
             rely on)"
        );
    }

    // ── ordering ───────────────────────────────────────────────────

    #[test]
    fn display_sort_floats_pendings_then_height_desc() {
        let mk = |height: Option<u64>, created: u64, id: u8| ShieldedActivityEntry {
            id: [id; 32],
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 1,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: height,
            status: if height.is_none() {
                ShieldedActivityStatus::Pending
            } else {
                ShieldedActivityStatus::Confirmed
            },
            created_at_ms: created,
            min_note_position: None,
            note_cmxs: vec![[id; 32]],
            spent_nullifiers: vec![],
        };
        // A live success: Confirmed but the scan hasn't backfilled the
        // height yet. Must NOT land in the pending band (status is the
        // discriminator), but sorts above heighted settled rows.
        let mut confirmed_no_height = mk(None, 4, 5);
        confirmed_no_height.status = ShieldedActivityStatus::Confirmed;

        let mut v = vec![
            mk(Some(100), 1, 1),
            mk(None, 5, 2), // pending — must float to top
            mk(Some(300), 2, 3),
            mk(Some(200), 3, 4),
            confirmed_no_height,
        ];
        sort_activity_for_display(&mut v);
        assert_eq!(v[0].status, ShieldedActivityStatus::Pending);
        assert_eq!(v[0].block_height, None, "pending floats to top");
        assert_eq!(
            (v[1].status, v[1].block_height),
            (ShieldedActivityStatus::Confirmed, None),
            "confirmed-without-height sorts at the top of the settled band, not as pending"
        );
        assert_eq!(v[2].block_height, Some(300));
        assert_eq!(v[3].block_height, Some(200));
        assert_eq!(v[4].block_height, Some(100));
    }

    /// Scan-derived restored rows (no height AND no record time) must
    /// sink below every dated/heighted row: unknown age must never read
    /// as "newest". Within the band they order by `min_note_position`
    /// descending — tree positions are exact chain order — so restored
    /// history reads newest-first like the rest of the list, and
    /// identically on every device restoring the same wallet.
    #[test]
    fn display_sort_sinks_unknown_age_scan_derived_rows_in_chain_order() {
        let mk = |height: Option<u64>, created: u64, position: Option<u64>, id: u8| {
            ShieldedActivityEntry {
                id: [id; 32],
                kind: ShieldedActivityKind::Sent,
                direction: ShieldedDirection::Out,
                amount: 1,
                fee: None,
                counterparty: None,
                memo: None,
                block_height: height,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: created,
                min_note_position: position,
                note_cmxs: vec![[id; 32]],
                spent_nullifiers: vec![],
            }
        };
        let mut v = vec![
            // Scan-derived rows with positions deliberately out of id
            // order: id 9 holds the EARLIER position, so chain order
            // (position desc) must place id 2 first — proving the sort
            // keys on position, not id.
            mk(None, 0, Some(7), 9),
            mk(Some(100), 1, None, 1), // settled
            mk(None, 0, Some(41), 2),  // scan-derived, later in chain
            mk(None, 0, None, 6),      // scan-derived, position-less (send-only cluster)
            mk(None, 5, None, 3),      // fresh live success, height not yet backfilled
        ];
        sort_activity_for_display(&mut v);
        assert_eq!(
            (v[0].block_height, v[0].created_at_ms),
            (None, 5),
            "fresh live success stays on top of the settled bands"
        );
        assert_eq!(v[1].block_height, Some(100));
        assert_eq!(
            (v[2].id[0], v[3].id[0], v[4].id[0]),
            (2, 9, 6),
            "unknown-age rows sink to the bottom in chain order (position \
             desc), position-less rows last"
        );
    }

    /// The restored-history determinism criterion: deriving the same
    /// wallet data twice (two devices restoring the same seed) must
    /// produce byte-identical entries — same ids, same (absent) heights,
    /// same (unknown) timestamps — with no scan-moment dependence.
    #[test]
    fn scan_derivation_is_deterministic_across_devices() {
        let input = ScanDeriveInput {
            notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
            outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
            own_addresses: vec![addr(0x01)],
        };
        let device_a = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        // "Second device": same persisted chain data, different scan
        // moment — nothing in the derivation may read a clock.
        let device_b = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(device_a, device_b);
        for e in &device_a {
            assert_eq!(e.block_height, None);
            assert_eq!(e.created_at_ms, 0);
        }
    }

    /// The identity the identity-bearing fixtures carry.
    const FIXTURE_IDENTITY: [u8; 32] = [0x5A; 32];

    /// Every kind with the tag hosts have stored for it, written out as
    /// literals: the tags are persisted, so the table is the record of what
    /// each stored byte means, not something to derive from `tag()`. A token
    /// unshield is listed with and without its identity; both store tag 12.
    ///
    /// The `match` below has no wildcard arm, so adding a kind to the enum
    /// stops this compiling: it is a reminder to add the kind's row here,
    /// not a guarantee that the row was added. What does enforce it is
    /// `should_read_every_stored_tag_as_the_kind_it_was_written_for`, which
    /// fails for a tag the decoder knows and this table does not list.
    fn stored_kinds() -> Vec<(u8, ShieldedActivityKind)> {
        let identity_id = FIXTURE_IDENTITY;
        let kinds = vec![
            (0, ShieldedActivityKind::Shield),
            (1, ShieldedActivityKind::ShieldFromAssetLock),
            (2, ShieldedActivityKind::Received),
            (3, ShieldedActivityKind::Sent),
            (4, ShieldedActivityKind::Unshield),
            (5, ShieldedActivityKind::Withdrawal),
            (6, ShieldedActivityKind::IdentityCreate { identity_id }),
            (7, ShieldedActivityKind::ShieldedSpend),
            (8, ShieldedActivityKind::ShieldFromIdentity { identity_id }),
            (9, ShieldedActivityKind::IdentityTopUp { identity_id }),
            (10, ShieldedActivityKind::TokenPurchase),
            (11, ShieldedActivityKind::TokenShieldedTransfer),
            (
                12,
                ShieldedActivityKind::TokenUnshield {
                    identity_id: Some(identity_id),
                },
            ),
            (
                12,
                ShieldedActivityKind::TokenUnshield { identity_id: None },
            ),
            (13, ShieldedActivityKind::PrivateDocumentCreate),
            (14, ShieldedActivityKind::PrivateContactRequest),
        ];
        for (_, kind) in &kinds {
            match kind {
                ShieldedActivityKind::Shield
                | ShieldedActivityKind::ShieldFromAssetLock
                | ShieldedActivityKind::Received
                | ShieldedActivityKind::Sent
                | ShieldedActivityKind::Unshield
                | ShieldedActivityKind::Withdrawal
                | ShieldedActivityKind::IdentityCreate { .. }
                | ShieldedActivityKind::ShieldFromIdentity { .. }
                | ShieldedActivityKind::IdentityTopUp { .. }
                | ShieldedActivityKind::ShieldedSpend
                | ShieldedActivityKind::TokenPurchase
                | ShieldedActivityKind::TokenShieldedTransfer
                | ShieldedActivityKind::TokenUnshield { .. }
                | ShieldedActivityKind::PrivateDocumentCreate
                | ShieldedActivityKind::PrivateContactRequest => {}
            }
        }
        kinds
    }

    /// The identity a kind carries and whether it carries one, as a host
    /// stores them beside the tag.
    fn stored_identity(kind: &ShieldedActivityKind) -> ([u8; 32], bool) {
        match kind {
            ShieldedActivityKind::IdentityCreate { identity_id }
            | ShieldedActivityKind::ShieldFromIdentity { identity_id }
            | ShieldedActivityKind::IdentityTopUp { identity_id }
            | ShieldedActivityKind::TokenUnshield {
                identity_id: Some(identity_id),
            } => (*identity_id, true),
            _ => ([0u8; 32], false),
        }
    }

    /// Each kind writes the tag hosts already store for it: a kind that
    /// changed its tag, or two that swapped theirs, would hand existing rows
    /// back as another operation.
    #[test]
    fn should_write_the_stored_tag_of_every_kind() {
        for (stored_tag, kind) in stored_kinds() {
            assert_eq!(kind.tag(), stored_tag, "{kind:?}");
        }
    }

    /// Every one of the 256 possible stored bytes reads as the kind it was
    /// written for. A tag the table lists reads as that kind, so a row a host
    /// hands back keeps its kind and a status change does not store the
    /// residual kind over it. A tag the table does not list reads as the
    /// residual kind instead of being dropped; a decoder that knows a tag the
    /// table does not list fails here until the table lists it.
    #[test]
    fn should_read_every_stored_tag_as_the_kind_it_was_written_for() {
        let stored = stored_kinds();
        for (stored_tag, kind) in &stored {
            let (identity_id, has_identity) = stored_identity(kind);
            assert_eq!(
                &ShieldedActivityKind::from_tag(*stored_tag, identity_id, has_identity),
                kind,
                "tag {stored_tag}"
            );
        }
        for tag in 0..=u8::MAX {
            if stored.iter().any(|(stored_tag, _)| *stored_tag == tag) {
                continue;
            }
            for has_identity in [false, true] {
                assert_eq!(
                    ShieldedActivityKind::from_tag(tag, FIXTURE_IDENTITY, has_identity),
                    ShieldedActivityKind::ShieldedSpend,
                    "tag {tag} has no row in the table"
                );
            }
        }
    }

    /// A token unshield stored without its identity does not take the bytes
    /// in the identity field, which a host leaves all-zero.
    #[test]
    fn should_read_a_token_unshield_without_an_identity_as_recipient_unknown() {
        assert_eq!(
            ShieldedActivityKind::from_tag(12, [9u8; 32], false),
            ShieldedActivityKind::TokenUnshield { identity_id: None }
        );
    }

    // ── rho linkage (restore-path spend identification) ───────────

    /// Build a note whose `note_data` carries `rho` at the documented
    /// offset (recipient(43) || value(8) || rho(32) || rseed(32)).
    fn own_note_with_rho(
        cmx: u8,
        nullifier: u8,
        height: u64,
        value: u64,
        rho: [u8; 32],
    ) -> ShieldedNote {
        let mut data = vec![0u8; 115];
        data[51..83].copy_from_slice(&rho);
        ShieldedNote {
            position: 0,
            cmx: [cmx; 32],
            nullifier: [nullifier; 32],
            block_height: height,
            is_spent: false,
            value,
            note_data: data,
        }
    }

    #[test]
    fn rho_linked_change_classifies_as_spend_with_exact_amount() {
        // Spent note (0.4979) at h13; its spender's change (0.3979) lands
        // at h113 with rho == the spent note's nullifier. The change also
        // appears as a self-pay OVK note (same cmx) — the exact shape a
        // restored wallet sees after an unshield / identity-create.
        let own = addr(0xAA);
        let spent = own_note(1, 7, 13, 49_787_148_800, true);
        let change = own_note_with_rho(2, 8, 113, 39_787_148_800, [7u8; 32]);
        let input = ScanDeriveInput {
            notes: vec![spent, change],
            outgoing: vec![outgoing(2, own.clone(), 113, 39_787_148_800, vec![0u8; 36])],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let spend = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
            .expect("spend cluster entry");
        assert_eq!(spend.direction, ShieldedDirection::Out);
        assert_eq!(
            spend.amount, 10_000_000_000,
            "amount must be spent − change (value that left the pool)"
        );
        assert_eq!(spend.spent_nullifiers, vec![[7u8; 32]]);
    }

    #[test]
    fn should_not_count_an_unshield_in_the_same_batch_as_a_send_fee() {
        let own = addr(1);
        let input = ScanDeriveInput {
            notes: vec![
                own_note(1, 11, 10, 7_000, true),
                own_note(2, 12, 10, 20_000, true),
                own_note_with_rho(3, 13, 20, 1_900, [11; 32]),
                own_note_with_rho(4, 14, 20, 4_900, [12; 32]),
            ],
            outgoing: vec![
                outgoing(5, addr(2), 20, 5_000, vec![]),
                outgoing(3, own.clone(), 20, 1_900, vec![]),
                outgoing(4, own.clone(), 20, 4_900, vec![]),
            ],
            own_addresses: vec![own],
        };
        let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let sent = rows
            .iter()
            .find(|row| row.kind == ShieldedActivityKind::Sent)
            .unwrap();
        assert_eq!(sent.amount, 5_000);
        assert_eq!(sent.fee, None);

        let mut cached = sent.clone();
        cached.fee = Some(15_200);
        let mut state = SubwalletState {
            notes: input.notes,
            outgoing_notes: input.outgoing,
            ..Default::default()
        };
        let changes = restore_activity(&mut state, &[cached], |recipient| {
            is_own_recipient(recipient, &input.own_addresses)
        });
        assert_eq!(state.activity.get(&sent.id), Some(sent));
        assert_eq!(changes.upserts.as_slice(), std::slice::from_ref(sent));
    }

    #[test]
    fn should_recover_the_spent_note_but_not_assume_a_payment_fee_from_rho() {
        let own = addr(0xAA);
        let foreign = addr(0xBB);
        let spent = own_note(1, 7, 10, 50_000_000_000, true);
        let change = own_note_with_rho(2, 8, 20, 39_900_000_000, [7u8; 32]);
        let input = ScanDeriveInput {
            notes: vec![spent, change],
            outgoing: vec![
                outgoing(3, foreign.clone(), 20, 10_000_000_000, vec![0u8; 36]),
                outgoing(2, own.clone(), 20, 39_900_000_000, vec![0u8; 36]),
            ],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let sent = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::Sent)
            .expect("send cluster entry");
        assert_eq!(sent.amount, 10_000_000_000);
        assert_eq!(sent.spent_nullifiers, [[7; 32]]);
        assert_eq!(sent.fee, None);
        assert_eq!(sent.counterparty.as_deref(), Some(foreign.as_slice()));
    }

    #[test]
    fn unlinked_self_pay_is_self_transfer_when_wallet_has_spends() {
        // Self-pay cluster with no rho link in a wallet that HAS spent
        // notes: either a shield-to-self or change whose output landed in
        // a different action than the real spend (the ~50% shuffle miss).
        // Must NOT surface as `Received` — that would show a spend as
        // money arriving.
        let own = addr(0xAA);
        let spent_elsewhere = own_note(9, 0x99, 5, 7_000, true);
        let note = own_note(1, 7, 30, 1_000_000, false);
        let input = ScanDeriveInput {
            notes: vec![spent_elsewhere, note],
            outgoing: vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        let e = d
            .iter()
            .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
            .expect("self-pay cluster entry");
        assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
        assert_eq!(e.amount, 1_000_000);
    }

    #[test]
    fn self_pay_in_never_spent_wallet_is_received() {
        // The same self-pay shape in a subwallet with ZERO spent notes:
        // change-from-spend is impossible, so it is necessarily a shield
        // to self and must read as inbound value, not a self-transfer.
        let own = addr(0xAA);
        let note = own_note(1, 7, 30, 1_000_000, false);
        let input = ScanDeriveInput {
            notes: vec![note],
            outgoing: vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Received);
        assert_eq!(d[0].direction, ShieldedDirection::In);
        assert_eq!(d[0].amount, 1_000_000);
    }

    #[test]
    fn third_party_receive_stays_received() {
        // A true receive: own new note with NO OVK pairing at all (we
        // never hold the sender's OVK). `Received` is reliable here.
        let own = addr(0xAA);
        let note = own_note(1, 7, 40, 5_000_000_000, false);
        let input = ScanDeriveInput {
            notes: vec![note],
            outgoing: vec![],
            own_addresses: vec![own],
        };
        let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ShieldedActivityKind::Received);
        assert_eq!(d[0].direction, ShieldedDirection::In);
        assert_eq!(d[0].amount, 5_000_000_000);
    }
}
