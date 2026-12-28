// PersistentAssetLockDisplay.swift
// SwiftExampleApp
//
// Consolidates the asset-lock display properties (status label,
// short outpoint, fundability predicate) that previously lived as
// inline switches and duplicated helpers across several views.
// Keeping them on `PersistentAssetLock` itself means the 0/1/2/3
// `AssetLockStatus` discriminants — a protocol-mirrored constant
// from the Rust side — exist in exactly one place in the example
// app. If/when we push these to a Rust-derived FFI property on the
// persistent row, this file is the single point to update.

import Foundation
import SwiftDashSDK

/// Visibility / actionability predicates over the `AssetLockStatus`
/// discriminants, plus the human-facing label. The predicates are
/// defined on `AssetLockResumeRow` so they're free at every
/// conformer (including `FakeAssetLockRow` in tests).
extension AssetLockResumeRow {
    /// `true` when the lock has a usable IS-lock or chain-lock
    /// proof AND has not yet been consumed. Only these locks can
    /// fund a Platform identity; the Resumable Registrations row's
    /// Resume button gates on this. Built (0) and Broadcast (1)
    /// have no signed proof yet — submitting them would fail at the
    /// Platform layer. Consumed (4) was already used to fund an
    /// identity and cannot be reused; the persisted row survives
    /// only for historical lookup.
    ///
    /// RecoveredFromChain (5) also qualifies: the restore scan and the
    /// chainlock-promotion path attach a real `ChainAssetLockProof`
    /// before writing that status, so the lock is exactly as fundable
    /// as a ChainLocked (3) one. What is unknown for a `5` is whether
    /// Platform already consumed it — and Platform, not the client, is
    /// the arbiter of that: it rejects an already-spent outpoint with a
    /// typed error. A user-driven Resume is the surface allowed to ask.
    /// (Do not feed `5` into an automatic retry sweep — blind retries
    /// of historical locks are the failure mode the status exists to
    /// prevent.)
    var canFundIdentity: Bool { statusRaw == 2 || statusRaw == 3 || statusRaw == 5 }

    /// `true` when the lock should be surfaced on the Resumable
    /// Registrations section at all. Lower bar than `canFundIdentity`
    /// — a Broadcast (1) lock isn't actionable yet but the user
    /// should see it (as "Waiting for InstantSendLock…") so an
    /// in-flight crash-recovery situation has visible continuity
    /// through the IS-lock arrival.
    ///
    /// The receipts above `5` are final too: DrainCompleted (6) and
    /// Refunded (7), whose money went back to this wallet.
    ///
    /// Excluding `4` (Consumed) is load-bearing: it is the terminal
    /// state for a lock that already funded an identity, and the
    /// underlying `resume_asset_lock` rejects Consumed entries with
    /// "already Consumed — nothing to resume". Without that exclusion,
    /// the "Delete identity locally" action — which removes
    /// `PersistentIdentity` but leaves the `PersistentAssetLock` alive
    /// — frees the `(walletId, identityIndex)` slot in the anti-join
    /// and the Consumed row would re-surface as a perpetual-spinner
    /// row that can't be advanced.
    ///
    /// `5` (RecoveredFromChain) IS included. It sits above the terminal
    /// `4` numerically but is not terminal: it is what the restore scan
    /// and the chainlock-promotion path write for a lock with proven
    /// Core finality and unknown Platform-side consumption. Treating
    /// this as a contiguous `1...3` range silently hid every such row,
    /// which is the whole visible symptom — a chain-locked top-up the
    /// user funded appears nowhere and reads as lost funds.
    var isVisibleAsResumable: Bool {
        Self.isVisibleAsResumable(statusRaw: statusRaw)
    }

    /// `isVisibleAsResumable` over a plain status, for filters that take
    /// plain values instead of a row.
    static func isVisibleAsResumable(statusRaw: Int) -> Bool {
        (statusRaw >= 1 && statusRaw <= 3) || statusRaw == 5
    }
}

/// Human-readable label for `PersistentAssetLock.statusRaw`. Kept
/// here (rather than as a `case` block re-implemented in every
/// view) so the 0...7 → label mapping has one home. Mirrors the
/// Rust-side `AssetLockStatus` enum.
extension PersistentAssetLock {
    /// What resuming a Platform-address lock does first at this status, as
    /// the resume form tells the user. A Built (0) lock was stored before it
    /// was sent, so an interrupted funding may never have reached the network;
    /// Rust sends that same transaction again, never another one. A Broadcast
    /// (1) lock waits for the ChainLock if InstantSend does not come, however
    /// long it takes.
    static func resumeExplanation(statusRaw: Int) -> String {
        switch statusRaw {
        case 0:
            return "The asset lock may not have been sent yet. Resuming sends the same transaction again, not a new one, then waits for InstantSend / ChainLock finality."
        case 1:
            return "The asset lock is broadcast and still awaiting InstantSend / ChainLock finality. Resuming waits for it first."
        default:
            return "The asset lock already reached a usable proof state."
        }
    }

    /// Whether the lock was built to pay Platform addresses of someone else:
    /// it recorded them, or the host marked it so. No screen shows it as a
    /// top-up of this wallet or offers one of its addresses for it, and Rust
    /// resumes one that recorded them only to those.
    var paysSomeoneElse: Bool { platformAddressRecipients != nil || recipientIsExternal == true }

    /// Who a Platform-address lock that recorded its recipients went to. A
    /// refunded lock (7) keeps the record of recipients that were not paid.
    static func recordedRecipientLabel(statusRaw: Int) -> String {
        statusRaw == 7
            ? "Given back to this wallet (the recorded recipients were not paid)"
            : "Someone else (recorded with the lock)"
    }

    /// An identity slot as the screens show it. `UInt32.max` is the slot of a
    /// registration lock rebuilt from the chain that no resume took one for.
    static func identitySlotLabel(_ slot: UInt32) -> String {
        slot == .max ? "unknown" : "#\(slot)"
    }

    var statusLabel: String {
        switch statusRaw {
        case 0: return "Built"
        case 1: return "Broadcast"
        case 2: return "InstantSendLocked"
        case 3: return "ChainLocked"
        case 4: return "Consumed"
        // Core finality proven, Platform-side consumption unknown.
        // Rendered as "Unknown(5)" before this case existed.
        case 5: return "RecoveredFromChain"
        case 6: return "DrainCompleted"
        case 7: return "Refunded"
        default: return "Unknown(\(statusRaw))"
        }
    }

    /// First 8 hex chars of the txid plus the vout, derived from
    /// the canonical `<txid>:<vout>` outpoint encoding. Used by
    /// every UI that lists asset-lock rows so the txid prefix
    /// reads the same way across surfaces.
    var shortOutPointDisplay: String {
        let parts = outPointHex.split(
            separator: ":",
            maxSplits: 1,
            omittingEmptySubsequences: false
        )
        guard parts.count == 2 else { return outPointHex }
        return "\(parts[0].prefix(8)):\(parts[1])"
    }
}

extension PlatformWalletManager {
    /// The identity slot Rust gives each lock the wallet tracks
    /// (`TrackedAssetLockSnapshot.registrationIndex`), by
    /// `PersistentAssetLock.outPointHex`.
    func assetLockIdentitySlots(for walletId: Data) throws -> [String: UInt32] {
        try trackedAssetLocks(for: walletId).reduce(into: [:]) { slots, lock in
            let vout = withUnsafeBytes(of: lock.outpointVout.littleEndian) { Data($0) }
            slots[PersistentAssetLock.encodeOutPoint(rawBytes: lock.outpointTxid + vout)] =
                lock.registrationIndex
        }
    }
}
