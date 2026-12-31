import Foundation
import DashSDKFFI

/// A shielded transfer whose outcome is not known: it is being sent, or it may
/// have been sent and no proof of its outcome has arrived. Rust reads it from
/// the record it saved before sending. A value is nil when the wallet cannot
/// read it. (← Kotlin `UnresolvedShieldedTransfer`)
public struct UnresolvedShieldedTransfer: Sendable, Hashable {
    /// The shielded account whose notes it spends.
    public let accountIndex: UInt32
    /// The id of its row in the shielded history (32 bytes).
    public let activityId: Data
    /// The raw Orchard address it pays (43 bytes). When nil, the wallet counts
    /// the transfer as paying anyone.
    public let recipient: Data?
    /// The amount it pays, in credits.
    public let amount: UInt64?
    /// Its fee, in credits.
    public let fee: UInt64?
    /// When the wallet recorded it, in milliseconds since the epoch.
    public let startedAtMs: UInt64?
    /// How far the re-broadcasts of it have come: 0 until a shielded sync
    /// claimed the first one. Not a number of sendings: a sync after a long
    /// absence sends once and moves this past every sending it missed.
    public let rebroadcasts: UInt32

    public init(
        accountIndex: UInt32,
        activityId: Data,
        recipient: Data?,
        amount: UInt64?,
        fee: UInt64?,
        startedAtMs: UInt64?,
        rebroadcasts: UInt32
    ) {
        self.accountIndex = accountIndex
        self.activityId = activityId
        self.recipient = recipient
        self.amount = amount
        self.fee = fee
        self.startedAtMs = startedAtMs
        self.rebroadcasts = rebroadcasts
    }

    /// The payload of a value whose presence bit is false is not read.
    init(ffi: ShieldedUnresolvedTransferFFI) {
        accountIndex = ffi.account_index
        var activity = ffi.activity_id
        activityId = withUnsafeBytes(of: &activity) { Data($0) }
        var paid = ffi.recipient
        recipient = ffi.has_recipient ? withUnsafeBytes(of: &paid) { Data($0) } : nil
        amount = ffi.has_amount ? ffi.amount : nil
        fee = ffi.has_fee ? ffi.fee : nil
        startedAtMs = ffi.has_started_at_ms ? ffi.started_at_ms : nil
        rebroadcasts = ffi.rebroadcasts
    }
}

/// What holds a wallet's shielded transfers
/// (`PlatformWalletManager.shieldedTransferHold(walletId:)`). The rule is
/// Rust's: while `transfers` is not empty or `unreadable` is true, the wallet
/// refuses another shielded transfer with
/// `PlatformWalletError.shieldedTransferUnresolved`, and a payment into the
/// pool for the recipient of a listed transfer. Show it; keep no record of it.
/// (← Kotlin `ShieldedTransferHold`)
public struct ShieldedTransferHold: Sendable, Hashable {
    /// The transfers on file, ordered by account and history id.
    public let transfers: [UnresolvedShieldedTransfer]
    /// A saved shielded spend of the wallet does not read back, so what it
    /// pays is not known.
    public let unreadable: Bool

    public init(transfers: [UnresolvedShieldedTransfer], unreadable: Bool) {
        self.transfers = transfers
        self.unreadable = unreadable
    }
}

extension PlatformWalletManager {
    /// What holds this wallet's shielded transfers: each shielded transfer
    /// whose outcome is not known, read from the records the wallet saved
    /// before sending them. The wallet keeps this hold itself, so a host shows
    /// it and keeps no record of its own.
    ///
    /// While the result lists a transfer, or its `unreadable` is true, the
    /// wallet refuses another shielded transfer, whoever it pays, with
    /// `PlatformWalletError.shieldedTransferUnresolved` (code 133). It refuses
    /// a shield to a recipient or a funding from an asset lock with the same
    /// error only when it pays the recipient of a listed transfer, when a
    /// listed transfer has no recipient, or when `unreadable` is true. Such a
    /// payment into the pool is never refused when it pays an address of the
    /// wallet itself; a shielded transfer to one is.
    ///
    /// An entry leaves the list when a shielded sync sees its transfer
    /// executed or proves that it can never execute, and when the user
    /// releases it (`releaseShieldedTransferHold`). Read it again after a
    /// shielded sync and after every send. Removing the wallet does not end
    /// the hold, whether a listed transfer or an unreadable record causes it:
    /// a wallet added again under the same id is held, so read this before a
    /// wallet is deleted, to tell the user.
    ///
    /// Admitted as an async native operation until it returns, like
    /// `shieldedIdentityDebitRecoveryRecords`. No keys or signed transaction
    /// bytes cross this boundary.
    public func shieldedTransferHold(walletId: Data) async throws -> ShieldedTransferHold {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        let calls = nativeShieldedTransferHoldCalls
        return try await withAdmittedNativeOperation("shieldedTransferHold") { handle in
            try walletId.withUnsafeBytes { wallet in
                var transfers: UnsafeMutablePointer<ShieldedUnresolvedTransferFFI>?
                var count: UInt = 0
                var unreadable = false
                let result = calls.hold(
                    handle, wallet.baseAddress!.assumingMemoryBound(to: UInt8.self),
                    &transfers, &count, &unreadable
                )
                defer { calls.holdFree(transfers, count) }
                try result.check()
                return ShieldedTransferHold(
                    transfers: UnsafeBufferPointer(start: transfers, count: transfers == nil ? 0 : Int(count))
                        .map(UnresolvedShieldedTransfer.init(ffi:)),
                    unreadable: unreadable
                )
            }
        }
    }

    /// Release the hold of the shielded transfer `(walletId, accountIndex,
    /// activityId)`, one of `shieldedTransferHold(walletId:)`, on the user's
    /// word. The wallet's own proof ends the hold by itself; this is for the
    /// user who checked and does not wait for it.
    ///
    /// This does not cancel the transfer. It may have executed, or may still,
    /// so a payment made after the release can pay a second time. Obtain the
    /// user's informed acknowledgement first, after a shielded sync: a sync
    /// may settle the transfer and end the hold with no risk. The
    /// acknowledgement is required, has no default, and false is rejected.
    ///
    /// After a release the transfer's record and the reservations of its
    /// notes stay until a proof settles it, no sync starts sending it again
    /// once this has returned, and its row in the shielded history reads
    /// unknown until then. Refused as an invalid parameter while a shielded
    /// transfer or a tip from this wallet is being sent. A transfer that is
    /// settled already is no error.
    ///
    /// Admitted as an async native operation until it returns, like
    /// `abandonShieldedIdentityDebit`.
    public func releaseShieldedTransferHold(
        walletId: Data,
        accountIndex: UInt32,
        activityId: Data,
        acknowledgePossibleExecution: Bool
    ) async throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32, activityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId and activityId must be exactly 32 bytes")
        }
        let calls = nativeShieldedTransferHoldCalls
        try await withAdmittedNativeOperation("releaseShieldedTransferHold") { handle -> Void in
            try walletId.withUnsafeBytes { wallet in
                try activityId.withUnsafeBytes { activity in
                    try calls.release(
                        handle,
                        wallet.baseAddress!.assumingMemoryBound(to: UInt8.self),
                        accountIndex,
                        activity.baseAddress!.assumingMemoryBound(to: UInt8.self),
                        acknowledgePossibleExecution
                    ).check()
                }
            }
        }
    }

    /// Release the hold that this wallet's saved shielded spends that do not
    /// read back put on it (`ShieldedTransferHold.unreadable`), on the user's
    /// word. No sync can settle a record it cannot read, so this is the one
    /// way out of that hold.
    ///
    /// What such a record pays is not known: it may be a payment that
    /// executed, or one that still may, so a payment made after the release
    /// can pay a second time. The acknowledgement is required, has no default,
    /// and false is rejected. It releases the records that hold the wallet
    /// now: one that stops reading back later holds it again. Refused as an
    /// invalid parameter while a shielded transfer or a tip from this wallet
    /// is being sent.
    ///
    /// Admitted as an async native operation until it returns.
    public func releaseUnreadableShieldedTransferHold(
        walletId: Data,
        acknowledgePossibleExecution: Bool
    ) async throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        let calls = nativeShieldedTransferHoldCalls
        try await withAdmittedNativeOperation("releaseUnreadableShieldedTransferHold") { handle -> Void in
            try walletId.withUnsafeBytes { wallet in
                try calls.releaseUnreadable(
                    handle,
                    wallet.baseAddress!.assumingMemoryBound(to: UInt8.self),
                    acknowledgePossibleExecution
                ).check()
            }
        }
    }
}
