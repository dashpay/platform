import Foundation
import SwiftData

/// SwiftData row for one derived shielded-activity entry — a user-facing
/// record of a shielded operation (shield, send, unshield, withdrawal,
/// identity-create, …).
///
/// Mirrors `platform_wallet::wallet::shielded::ShieldedActivityEntry`
/// from the Rust side. Written two ways, both scoped by
/// `(walletId, accountIndex, entryId)`:
/// - **live** — each shielded operation records a rich entry at execution
///   time (exact kind, amount, fee, counterparty, memo, identity id);
/// - **scan-derived** — on a restored wallet the sync pass reconstructs
///   entries best-effort from persisted notes / outgoing notes.
///
/// The persister callback upserts by that tuple — `entryId` alone is not
/// globally unique across accounts (an intra-wallet transfer writes a
/// Sent row on the sending account and a Received row on the receiving
/// account sharing one `entryId`). Re-persisting the same tuple flips a
/// `Pending` row to `Confirmed`/`Failed`/`Unknown` in place, and a coarse
/// scan-derived `ShieldedSpend` can be refined to a specific kind when a
/// richer entry re-emits the same id (the id = sha256 of the visible
/// output cmxs is identical across both paths by construction).
///
/// On cold start the matching `loadShieldedActivity` callback streams
/// every row back to Rust so the scan deriver's dedupe set includes it
/// and a re-derivation never clobbers a rich live entry.
@Model
public final class PersistentShieldedActivity {
    /// Composite uniqueness on `(walletId, accountIndex, entryId)` — at
    /// most one activity row per operation PER subwallet. The subwallet
    /// scope is required, not cosmetic: `entryId` is a content hash that
    /// two accounts of one wallet legitimately share (intra-wallet
    /// transfer → Sent on the sender, Received on the receiver).
    #Unique<PersistentShieldedActivity>([\.walletId, \.accountIndex, \.entryId])
    /// Index `(walletId, accountIndex)` so per-subwallet history scans
    /// hit an index instead of the full table.
    #Index<PersistentShieldedActivity>([\.walletId, \.accountIndex])

    /// 32-byte wallet identifier (matches `PersistentWallet.walletId`).
    public var walletId: Data
    /// ZIP-32 account index inside the wallet.
    public var accountIndex: UInt32
    /// Entry id (sha256 of sorted visible output cmxs, 32 bytes). Natural key.
    public var entryId: Data

    /// Kind discriminant (`ShieldedActivityKind::tag`): 0 Shield,
    /// 1 ShieldFromAssetLock, 2 Received, 3 Sent, 4 Unshield,
    /// 5 Withdrawal, 6 IdentityCreate, 7 ShieldedSpend,
    /// 8 ShieldFromIdentity, 9 IdentityTopUp (from the pool),
    /// 10 TokenPurchase (from the pool; `counterparty` is the token id),
    /// 11 TokenShieldedTransfer (`counterparty` is the token id and
    /// `amount` the tokens sent, in the token's smallest unit),
    /// 12 TokenUnshield (`counterparty` is the token id, `identityId` the
    /// credited identity and `amount` the tokens moved, in the token's
    /// smallest unit),
    /// 13 PrivateDocumentCreate (an entry appended to a private document
    /// type's store, paid from the shielded pool; `counterparty` is the
    /// 32-byte data contract id),
    /// 14 PrivateContactRequest (a DashPay private contact request, or the
    /// private request sent back to accept one; `counterparty` is the
    /// 32-byte id of the identity the request is to).
    /// 13 and 14 are outgoing, carry a fee and no `identityId`.
    public var kindTag: Int
    /// Direction: 0 In, 1 Out, 2 Self.
    public var direction: Int
    /// Status: 0 Pending, 1 Confirmed, 2 Failed, 3 Unknown.
    public var status: Int

    /// Display amount in credits (principal; excludes self-change /
    /// zero-value fillers). For `kindTag` 11 (TokenShieldedTransfer) and 12
    /// (TokenUnshield) it is the tokens moved, in the token's smallest unit,
    /// not credits. For `kindTag` 13 (PrivateDocumentCreate) and 14
    /// (PrivateContactRequest) it is the fee, the same number as `fee` and
    /// not a second charge: nothing but the fee leaves the pool.
    public var amount: UInt64
    /// Exact fee in credits when `hasFee == true`; otherwise unknown.
    public var fee: UInt64
    public var hasFee: Bool
    /// Block height when `hasBlockHeight == true`. For an entry a later
    /// sync found and dated, it is the batch's observed upper bound, not
    /// the inclusion height: use it to order rows, not to display.
    /// Absent while pending
    /// — and **permanently absent on undated scan-derived entries (a first
    /// scan or a restore)**:
    /// the note-fetch proof carries no per-note inclusion height, so
    /// the SDK models the height as unknown rather than stamping the
    /// scan-tip height (which differed between devices restoring the
    /// same wallet). Canonical sort key (desc) with pendings floated up.
    public var blockHeight: UInt64
    public var hasBlockHeight: Bool
    /// Record time in ms since the Unix epoch (display-only / sort
    /// tiebreak). **`0` = unknown**: scan-derived entries from a first
    /// scan or a restore have no wall-clock provenance, so the SDK
    /// writes the sentinel instead of the scan moment. A payment that a
    /// later sync finds carries the time that sync first saw it. Render
    /// `0` as an unknown date, never as the epoch and never as "now".
    public var createdAtMs: UInt64

    /// Chain-order key when `hasMinNotePosition == true`: the smallest
    /// commitment-tree position among the entry's own received notes.
    /// Tree positions are exact append-only chain order, so this orders
    /// scan-derived restored entries (whose date and height are
    /// unknown — `createdAtMs == 0`, no block height) in their true
    /// on-chain sequence, identically on every device. Absent on
    /// live-recorded entries (which order by their real `createdAtMs`).
    /// A payment dated by the sync that first saw it keeps it too.
    /// Defaults cover rows persisted before this field existed.
    public var minNotePosition: UInt64 = 0
    public var hasMinNotePosition: Bool = false

    /// Identity id (32 bytes) when the kind carries one: the created
    /// identity for `kindTag == 6` (IdentityCreate), the debited identity
    /// for `kindTag == 8` (ShieldFromIdentity), the credited identity for
    /// `kindTag == 9` (IdentityTopUp from the pool), the identity whose
    /// token balance was credited for `kindTag == 12` (TokenUnshield).
    /// Empty otherwise.
    public var identityId: Data
    /// Counterparty bytes (43B Orchard / 21B PlatformAddress / Core
    /// script, the 32-byte token id for `kindTag` 10 to 12, the 32-byte
    /// data contract id for `kindTag` 13, or the 32-byte recipient
    /// identity id for `kindTag` 14) when present; empty otherwise.
    public var counterparty: Data
    /// 36-byte memo when present and non-zero; empty otherwise.
    public var memo: Data
    /// Visible output cmxs that fed `entryId` (`count` × 32 bytes,
    /// concatenated). Linkage for confirmation / dedupe.
    public var noteCmxs: Data
    /// Spent nullifiers (`count` × 32 bytes, concatenated). Empty for
    /// inbound kinds.
    public var spentNullifiers: Data

    /// Insertion timestamps.
    public var createdAt: Date
    public var lastUpdated: Date

    public init(
        walletId: Data,
        accountIndex: UInt32,
        entryId: Data,
        kindTag: Int,
        direction: Int,
        status: Int,
        amount: UInt64,
        fee: UInt64,
        hasFee: Bool,
        blockHeight: UInt64,
        hasBlockHeight: Bool,
        createdAtMs: UInt64,
        minNotePosition: UInt64 = 0,
        hasMinNotePosition: Bool = false,
        identityId: Data,
        counterparty: Data,
        memo: Data,
        noteCmxs: Data,
        spentNullifiers: Data
    ) {
        self.walletId = walletId
        self.accountIndex = accountIndex
        self.entryId = entryId
        self.kindTag = kindTag
        self.direction = direction
        self.status = status
        self.amount = amount
        self.fee = fee
        self.hasFee = hasFee
        self.blockHeight = blockHeight
        self.hasBlockHeight = hasBlockHeight
        self.createdAtMs = createdAtMs
        self.minNotePosition = minNotePosition
        self.hasMinNotePosition = hasMinNotePosition
        self.identityId = identityId
        self.counterparty = counterparty
        self.memo = memo
        self.noteCmxs = noteCmxs
        self.spentNullifiers = spentNullifiers
        let now = Date()
        self.createdAt = now
        self.lastUpdated = now
    }
}
