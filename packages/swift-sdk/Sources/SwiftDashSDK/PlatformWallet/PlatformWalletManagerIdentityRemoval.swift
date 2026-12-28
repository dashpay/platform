import Foundation
import DashSDKFFI

/// `removeIdentityFromLiveWallets(identityId:)` removed the identity from the
/// wallets, but could not delete its incoming credit records. The identity is
/// gone from the wallets, so finish deleting your own copy of it and its keys;
/// calling it again deletes the records.
public struct IncomingCreditDeletionFailed: LocalizedError {
    public let underlying: Error

    public var errorDescription: String? {
        "its incoming credit records could not be deleted: \(underlying.localizedDescription)"
    }
}

extension PlatformWalletManager {
    /// Remove `identityId` from every running wallet that manages it, so no
    /// later sync stores it again. Nothing is broadcast and the identity
    /// stays on Platform.
    ///
    /// Call it before deleting the host's own copy of the identity (its
    /// SwiftData rows, then its Keychain items). Rust decides whether the
    /// identity can go: while its DashPay contact request channel is held it
    /// throws `PlatformWalletError.privateContactRequestPending`,
    /// `.publicContactRequestUnconfirmed` or
    /// `.privateContactPaymentsNotRestored`, nothing was removed, and the
    /// host should delete nothing. It also throws, removing nothing, while
    /// an asynchronous native operation of this manager (a wallet restore,
    /// for one) is in flight or the manager is shutting down; call it again
    /// once that has finished.
    ///
    /// Accepted, each wallet that held the identity emits the removal through
    /// the persistence handler, which deletes the identity's rows. The
    /// Keychain items are the host's to delete, so read what identifies them
    /// before this call.
    ///
    /// The identity's incoming credit rows, resume heights and gaps are
    /// deleted for every wallet, one that does not hold it too. Recording is
    /// switched off around the removal and the deletion, and back on after
    /// every exit if it was on. It throws `IncomingCreditDeletionFailed` when
    /// those records could not be deleted: the identity is then already
    /// removed, so go on as if it returned, and call this again to delete
    /// them.
    ///
    /// - Returns: `true` when at least one wallet managed the identity and
    ///   removed it, `false` when none did (an identity the host loaded on
    ///   its own), in which case its rows are still there.
    @discardableResult
    public func removeIdentityFromLiveWallets(identityId: Identifier) throws -> Bool {
        // Same admission gate as `deleteWallet`: while an async restore is
        // in flight Rust may not hold the identity yet and would answer "not
        // managed", the host would delete its rows and keys, and the restore
        // would then publish the identity from its older snapshot.
        try ensureSyncNativeOpAllowed("removeIdentityFromLiveWallets")
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidIdentifier(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        // Off, the incoming credit watch writes nothing, so the deletion below
        // cannot take what it stored for the identity added again. This method
        // does not suspend, so two removals never overlap.
        let wasRecording = try persistence != nil && recordsIncomingCredits()
        if wasRecording {
            try setRecordIncomingCredits(false)
        }
        defer {
            if wasRecording {
                do {
                    try setRecordIncomingCredits(true)
                } catch {
                    SDKLogger.event(
                        "incoming_credit_recording_restore_failed", category: .persistence,
                        severity: .error, error: error)
                }
            }
        }
        var wasManaged = false
        try identityId.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: FFIByteTuple32.self) else {
                throw PlatformWalletError.nullPointer(
                    "identity_id buffer base address was nil"
                )
            }
            try platform_wallet_manager_remove_identity_from_device(
                handle, base, &wasManaged
            ).check()
        }
        do {
            try persistence?.deleteIncomingCreditRecords(identityId: identityId)
        } catch {
            throw IncomingCreditDeletionFailed(underlying: error)
        }
        return wasManaged
    }
}
