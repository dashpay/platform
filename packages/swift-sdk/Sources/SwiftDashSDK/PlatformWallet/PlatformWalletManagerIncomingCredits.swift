import Foundation
import DashSDKFFI

// The manager's incoming credit watch (`platform_wallet_manager_incoming_credit_watch_*`):
// the subscription Rust runs to record the credit transfers to the wallets' identities.
// Rust decides what it subscribes to; these are flat 1:1 bridges. The recorded rows are read
// with `PlatformWalletPersistenceHandler.incomingCredits(walletId:identityId:)`.

extension PlatformWalletManager {
    /// Record the credit transfers to the wallets' identities, or stop. Off by default, on
    /// every new manager: an app that keeps the choice sets it again on each one. Nothing is
    /// recorded by a manager configured without a `ModelContainer`.
    ///
    /// **What it reveals:** the subscription names every identity of the wallets to each
    /// node it streams from, for as long as it runs, so those nodes learn which identities
    /// belong together.
    ///
    /// Only identity credit transfers are recorded, not top-ups or other balance changes.
    /// Turning it off waits for a store of the watch under way. Turning it on is refused on
    /// an SDK that does not verify proofs.
    public func setRecordIncomingCredits(_ enabled: Bool) throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        try platform_wallet_manager_incoming_credit_watch_set_record_incoming_credits(
            handle, enabled
        ).check()
    }

    /// Whether recording is switched on; see ``setRecordIncomingCredits(_:)``.
    public func recordsIncomingCredits() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        var enabled = false
        try platform_wallet_manager_incoming_credit_watch_records_incoming_credits(
            handle, &enabled
        ).check()
        return enabled
    }
}
