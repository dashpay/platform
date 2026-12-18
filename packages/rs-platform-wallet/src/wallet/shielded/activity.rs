//! Derived shielded-activity log: a user-facing history of shielded
//! operations.

use std::collections::BTreeMap;

use crate::wallet::shielded::store::{ShieldedNote, ShieldedOutgoingNote};

/// How an entry's net direction reads relative to the wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
/// Designed to be **upgradeable in place**: a rescan or a later correlation pass may refine
/// [`ShieldedActivityKind::ShieldedSpend`] (the unclassified residual) into a specific kind. The
/// persister upserts by [`ShieldedActivityEntry::id`], so re-emitting the same id with a sharper
/// `kind` updates the existing row rather than duplicating it.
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShieldedActivityKind {
    /// Type 15: transparent platform addresses → shielded pool.
    Shield,
    /// Type 18: Core L1 asset lock → shielded pool.
    ShieldFromAssetLock,
    /// Inbound shielded note(s) with no own spend in the cluster.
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
    /// correlation arm could refine.
    ShieldedSpend,
    /// Type 28: shielded pool → a token bought at its direct purchase
    /// price, minted as a note in the token's shielded pool.
    TokenPurchase,
    /// Type 26: tokens sent from the wallet's notes in a token's shielded
    /// pool to an Orchard address there, the fee paid from the credit pool.
    TokenShieldedTransfer,
    /// Type 27: tokens moved from the wallet's notes in a token's shielded pool into an identity's
    /// token balance, the fee paid from the credit pool.
    TokenUnshield {
        /// The credited identity's id (32 bytes); `None` for a row restored
        /// without it, which is still a token unshield, settled from its
        /// token notes, with its recipient unknown.
        identity_id: Option<[u8; 32]>,
    },
    /// Type 29: an entry appended to a private document type's store, paid
    /// for from the shielded pool.
    PrivateDocumentCreate,
    /// Type 29 for a DashPay private contact request, or the request sent
    /// back to accept one.
    PrivateContactRequest,
}

impl ShieldedActivityKind {
    /// A stable discriminant byte for the FFI / persistence layer.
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
    /// `identity_id` is the identity the row names, read only for the kinds that carry one. A token
    /// unshield (tag 12) takes it only when `has_identity` says the row carries one: without it the
    /// row is still a token unshield, with its recipient unknown, never an unshield to an all-zero
    /// identity that would read as a real one.
    ///
    /// [`Self::ShieldedSpend`]: a row written by a newer build still loads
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// self-change outputs and zero-value fillers.
    pub amount: u64,
    /// Exact fee in credits when derivable (live entries: `spent − outputs − change`); `None` when
    /// underivable (restored `ShieldedSpend`).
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
    /// Block height the operation confirmed at.
    pub block_height: Option<u64>,
    /// Confirmation status.
    pub status: ShieldedActivityStatus,
    /// `SystemTime` (ms since epoch) at record time for live-recorded entries. **`0` = unknown**:
    /// scan-derived (restored) entries have no wall-clock provenance — the chain data carries no
    /// per-note block time — so they carry the honest sentinel instead of the scan moment (which
    /// dated weeks-old restored history "today" and differed between devices). Display-only and a
    /// sort tiebreak; never the primary sort key. Hosts must render `0` as an unknown date, never
    /// as the epoch. A scan-derived entry a pass found after a completed scan carries the time
    /// that pass first saw it instead (see [`FirstSeen`]).
    pub created_at_ms: u64,
    /// Chain-order key for scan-derived (restored) entries whose date and height are unknowable:
    /// the smallest commitment-tree position among the entry's own received notes.
    #[cfg_attr(feature = "serde", serde(default))]
    pub min_note_position: Option<u64>,
    /// cmxs of the visible outputs that fed [`Self::id`] (own notes +
    /// recovered sends).
    pub note_cmxs: Vec<[u8; 32]>,
    /// Nullifiers of the notes this operation spent (empty for inbound
    /// kinds). Linkage for confirmation and dedupe.
    pub spent_nullifiers: Vec<[u8; 32]>,
}

impl ShieldedActivityEntry {
    /// Current wall-clock time in milliseconds since the Unix epoch.
    ///
    /// Display-only (`created_at_ms`); a clock that's briefly behind only perturbs the sort
    /// tiebreak, never the `block_height`-first ordering, so a non-monotonic read is harmless here.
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
#[derive(Debug, Clone, Default)]
pub struct ScanDeriveInput {
    /// All known notes (spent + unspent) for the subwallet.
    pub notes: Vec<ShieldedNote>,
    /// OVK-recovered outgoing (sent) notes for the subwallet.
    pub outgoing: Vec<ShieldedOutgoingNote>,
    /// The wallet's own Orchard addresses (43-byte raw bytes), used to
    /// tell "sent to someone else" from "sent to self / change".
    pub own_addresses: Vec<Vec<u8>>,
}

/// The notes a sync pass found that an earlier completed pass had not:
/// every note at a tree position at or after `from_position`, the
/// subwallet's watermark when the pass started. The coordinator records one
/// only for a subwallet that had completed a scan when the pass started, so
/// these notes landed on chain after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FirstSeen {
    /// The subwallet's watermark when the pass started.
    pub from_position: u64,
    /// When the pass committed the notes it found (ms since the Unix
    /// epoch).
    pub at_ms: u64,
}

/// When a note at `position` was first seen: the latest of `sightings`
/// (ascending by `from_position`) that starts at or below it. `None` for
/// a note below every sighting: restored history.
fn seen_at(sightings: &[FirstSeen], position: u64) -> Option<u64> {
    sightings
        .iter()
        .rev()
        .find(|seen| seen.from_position <= position)
        .map(|seen| seen.at_ms)
}

/// Output of [`derive_activity_from_scan_data`].
#[derive(Debug, Clone, Default)]
pub struct DerivedActivity {
    /// Entries for clusters with no existing row — new history.
    pub new_entries: Vec<ShieldedActivityEntry>,
    /// `(entry_id, observed_at_height)` sightings for clusters whose id already has a row: the
    /// cluster was observed on-chain **at or before** that height (the discovering batch's
    /// proof-anchor height — an upper bound, not the inclusion height, which the note-fetch proof
    /// doesn't carry). The caller upgrades a still-`Pending` (or height-less) stored row to
    /// `Confirmed` at the height — preserving the live entry's richer fields — and ignores
    /// sightings for rows that are already confirmed. For the live flows this band serves, the pass
    /// runs near-tip so the bound is within a few blocks of inclusion; scan-derived NEW entries
    /// never carry it (see [`derive_activity_from_scan_data`]).
    pub confirmations: Vec<([u8; 32], u64)>,
}

/// One height-keyed cluster of a subwallet's shielded events.
#[derive(Debug, Clone, Default)]
struct HeightCluster {
    received: Vec<ShieldedNote>,
    outgoing: Vec<ShieldedOutgoingNote>,
}

fn is_own_recipient(recipient: &[u8], own_addresses: &[Vec<u8>]) -> bool {
    own_addresses.iter().any(|a| a.as_slice() == recipient)
}

fn note_rho(note_data: &[u8]) -> Option<[u8; 32]> {
    if note_data.len() != 115 {
        return None;
    }
    let mut rho = [0u8; 32];
    rho.copy_from_slice(&note_data[51..83]);
    Some(rho)
}

/// The rho linkage of one received note: `(rho, spent value)` when its
/// rho is the nullifier of another note of ours, which proves the note is
/// the change of our own spend (a note can't be linked to itself).
fn own_spend_of_change(
    note: &ShieldedNote,
    own_nullifiers: &BTreeMap<[u8; 32], (u64, [u8; 32])>,
) -> Option<([u8; 32], u64)> {
    let rho = note_rho(&note.note_data)?;
    let (spent_value, spent_cmx) = own_nullifiers.get(&rho)?;
    (*spent_cmx != note.cmx).then_some((rho, *spent_value))
}

fn is_change_of_own_spend(
    note: &ShieldedNote,
    own_nullifiers: &BTreeMap<[u8; 32], (u64, [u8; 32])>,
) -> bool {
    own_spend_of_change(note, own_nullifiers).is_some()
}

/// The row of one payment received after a completed scan.
fn received_note_entry(note: &ShieldedNote, at_ms: u64) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id: compute_activity_id(&[note.cmx]),
        kind: ShieldedActivityKind::Received,
        direction: ShieldedDirection::In,
        amount: note.value,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: at_ms,
        min_note_position: Some(note.position),
        note_cmxs: vec![note.cmx],
        spent_nullifiers: Vec::new(),
    }
}

fn cluster_events(input: &ScanDeriveInput) -> BTreeMap<u64, HeightCluster> {
    let mut clusters: BTreeMap<u64, HeightCluster> = BTreeMap::new();
    for note in &input.notes {
        clusters
            .entry(note.block_height)
            .or_default()
            .received
            .push(note.clone());
    }
    for out in &input.outgoing {
        clusters
            .entry(out.block_height)
            .or_default()
            .outgoing
            .push(out.clone());
    }
    clusters
}

/// Reconstruct activity entries best-effort from a subwallet's persisted
/// scan data. The restore-path counterpart to the live recorder.
///
/// Classification (client-side only — Option B), in priority order:
/// - cluster has OVK outgoing note(s) to a NON-own address → [`Sent`]
///   (counterparty / value / memo from the outgoing notes; own receipts
///   are the change and excluded from the amount). When the rho linkage
///   (see [`note_rho`]) identifies the consumed note(s), the exact fee
///   (spent − sent − change) is recovered too.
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
/// `existing_cmxs` maps every stored entry's visible output cmx to the id of the entry that owns it
/// (live entries win). Dedupe is by cmx OVERLAP, not exact-id equality: a cluster whose visible
/// cmxs intersect any stored entry's cmx set produces no NEW entry (so a live `IdentityCreate` /
/// `Unshield` / `Withdrawal` is never clobbered by a coarser scan-derived `Sent` /
/// `ShieldedSpend`), and instead emits a [`DerivedActivity::confirmations`] observation for EACH
/// overlapped id. The ambiguous post-broadcast paths leave their live row `Pending` with the
/// explicit promise that a later scan finding the cluster on-chain flips it to `Confirmed` at the
/// observed height (the caller performs that upgrade against the stored row so the live entry's
/// richer fields survive).
///
/// Overlap subsumes the exact-id case AND handles the same-block merge hazard: when one cluster
/// merges two live ops (cmx sets A and B) its computed id `H(A∪B)` matches neither live id, but the
/// overlap catches both and forgoes synthesizing a spurious aggregate row. The conservative trade:
/// a same-block mix of an owned-op and an unrelated receive forgoes the receive's own row (it folds
/// into the confirmation for the owned op) — acceptable to avoid both clobber and aggregates.
///
/// Every entry it derives is undated; [`derive_activity_with_sightings`] is the coordinator's
/// variant that dates what a sync found after a completed scan.
///
/// [`Sent`]: ShieldedActivityKind::Sent
/// [`Received`]: ShieldedActivityKind::Received
/// [`ShieldedSpend`]: ShieldedActivityKind::ShieldedSpend
pub fn derive_activity_from_scan_data(
    input: &ScanDeriveInput,
    existing_cmxs: &std::collections::BTreeMap<[u8; 32], [u8; 32]>,
) -> DerivedActivity {
    derive_activity_with_sightings(input, existing_cmxs, &[])
}

/// [`derive_activity_from_scan_data`] that dates a cluster found after a completed scan by
/// `first_seen`: the sightings of the passes that resumed a completed scan and whose notes have no
/// derived rows yet, ascending by `from_position` (empty on a first scan, whose history stays
/// undated). Such a plain receive gets one row per note. In a cluster that overlaps a stored row,
/// the notes no row owns get their own dated rows, as long as nothing else in the cluster is unowned
/// (an outgoing note, the change of our own spend) that would make them indistinguishable from
/// change.
pub(crate) fn derive_activity_with_sightings(
    input: &ScanDeriveInput,
    existing_cmxs: &std::collections::BTreeMap<[u8; 32], [u8; 32]>,
    first_seen: &[FirstSeen],
) -> DerivedActivity {
    let clusters = cluster_events(input);
    let mut out = DerivedActivity::default();
    // Scan-derived entries carry no height and no timestamp, except a cluster a pass found after a
    // completed scan (`first_seen`): it landed since that scan, so it is dated by when the
    // pass saw it ("always when seen"), and a plain receive gets one row per note, since the batch
    // key would otherwise merge every payment that arrived between two passes.

    let own_nullifiers: BTreeMap<[u8; 32], (u64, [u8; 32])> = input
        .notes
        .iter()
        .map(|n| (n.nullifier, (n.value, n.cmx)))
        .collect();

    let wallet_has_any_spend = input.notes.iter().any(|n| n.is_spent);

    for (height, cluster) in clusters {
        let mut visible_cmxs: Vec<[u8; 32]> = Vec::new();
        for n in &cluster.received {
            visible_cmxs.push(n.cmx);
        }
        for o in &cluster.outgoing {
            visible_cmxs.push(o.cmx);
        }
        if visible_cmxs.is_empty() {
            continue;
        }
        let id = compute_activity_id(&visible_cmxs);
        let min_note_position = cluster.received.iter().map(|n| n.position).min();
        // Found after a completed scan: dated by the sighting of its
        // earliest note. A cluster of received notes only; an
        // outgoing-only cluster carries no position to tell.
        let seen_at_ms = min_note_position
            .filter(|_| {
                cluster
                    .received
                    .iter()
                    .all(|n| seen_at(first_seen, n.position).is_some())
            })
            .and_then(|position| seen_at(first_seen, position));
        let created_at_ms = seen_at_ms.unwrap_or(0);
        let overlapping: std::collections::BTreeSet<[u8; 32]> = visible_cmxs
            .iter()
            .filter_map(|c| existing_cmxs.get(c))
            .copied()
            .collect();
        if !overlapping.is_empty() {
            for entry_id in overlapping {
                out.confirmations.push((entry_id, height));
            }
            // A cluster seen after a completed scan: its notes no row owns
            // are payments received in the same batch as the owned
            // operation, when nothing else of the batch is unowned (no
            // outgoing note, no change of our own spend). Each gets its
            // own dated row.
            if seen_at_ms.is_some() {
                let unowned_outgoing = cluster
                    .outgoing
                    .iter()
                    .any(|o| !existing_cmxs.contains_key(&o.cmx));
                let unowned: Vec<&ShieldedNote> = cluster
                    .received
                    .iter()
                    .filter(|n| !existing_cmxs.contains_key(&n.cmx))
                    .collect();
                if !unowned_outgoing
                    && unowned
                        .iter()
                        .all(|n| !is_change_of_own_spend(n, &own_nullifiers))
                {
                    for n in unowned {
                        if let Some(at_ms) = seen_at(first_seen, n.position) {
                            out.new_entries.push(received_note_entry(n, at_ms));
                        }
                    }
                }
            }
            continue;
        }

        // Partition outgoing notes into external payments vs self-change.
        let (external, _self_change): (Vec<&ShieldedOutgoingNote>, Vec<&ShieldedOutgoingNote>) =
            cluster
                .outgoing
                .iter()
                .partition(|o| !is_own_recipient(&o.recipient, &input.own_addresses));

        let mut linked_spent_total: u64 = 0;
        let mut linked_nullifiers: Vec<[u8; 32]> = Vec::new();
        for n in &cluster.received {
            if let Some((rho, spent_value)) = own_spend_of_change(n, &own_nullifiers) {
                linked_spent_total = linked_spent_total.saturating_add(spent_value);
                linked_nullifiers.push(rho);
            }
        }
        let change_total: u64 = cluster.received.iter().map(|n| n.value).sum();

        // A plain receive seen live: one row per note, each its own payment,
        // dated by its own sighting.
        if seen_at_ms.is_some() && cluster.outgoing.is_empty() && linked_nullifiers.is_empty() {
            for n in &cluster.received {
                if let Some(at_ms) = seen_at(first_seen, n.position) {
                    out.new_entries.push(received_note_entry(n, at_ms));
                }
            }
            continue;
        }

        let entry = if let Some(send) = external.first() {
            // SENT: at least one outgoing note to an address we don't own.
            // Amount = sum of external sends; own receipts in the cluster
            // are the change and are excluded. When the rho linkage
            // identified the consumed note(s), the exact fee falls out:
            // spent − sent − change.
            let amount: u64 = external.iter().map(|o| o.value).sum();
            let fee = (!linked_nullifiers.is_empty())
                .then(|| {
                    linked_spent_total
                        .checked_sub(amount)
                        .and_then(|r| r.checked_sub(change_total))
                })
                .flatten();
            ShieldedActivityEntry {
                id,
                kind: ShieldedActivityKind::Sent,
                direction: ShieldedDirection::Out,
                amount,
                fee,
                counterparty: Some(send.recipient.clone()),
                memo: non_zero_memo(&send.memo),
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms,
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
                amount: linked_spent_total.saturating_sub(change_total),
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: linked_nullifiers,
            }
        } else if cluster.outgoing.is_empty() {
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
                created_at_ms,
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
                created_at_ms,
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
                created_at_ms,
                min_note_position,
                note_cmxs: visible_cmxs,
                spent_nullifiers: Vec::new(),
            }
        };
        out.new_entries.push(entry);
    }

    out
}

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
            .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
            .then_with(|| match (a.min_note_position, b.min_note_position) {
                (Some(ap), Some(bp)) => bp.cmp(&ap),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests;
