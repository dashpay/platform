import Foundation
import DashSDKFFI

// The manager's state transition watch (`platform_wallet_manager_state_transition_watch_*`):
// the event subscription Rust runs to wake the platform address and DashPay sync coordinators
// on a match, so their timers are only a backstop while it streams. Rust decides what the
// watch subscribes to and when it runs; these are flat 1:1 bridges.

extension PlatformWalletManager {
    /// Whether the state transition watch's thread runs. The platform address and DashPay sync
    /// coordinators start it when their loops start.
    public func isStateTransitionWatchRunning() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        var running = false
        try platform_wallet_manager_state_transition_watch_is_running(handle, &running).check()
        return running
    }

    /// Whether a working stream covers at least one running sync coordinator, whose timer is
    /// then only a backstop.
    public func isStateTransitionWatchStreaming() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        var streaming = false
        try platform_wallet_manager_state_transition_watch_is_streaming(handle, &streaming).check()
        return streaming
    }

    /// Stream the wallets' platform addresses too, so platform address sync runs on a match
    /// and polls only as a backstop. Off by default, on every launch: an app that keeps the
    /// choice sets it again on each new manager.
    ///
    /// **What it reveals:** the subscription names every address a wallet has derived, used or
    /// not, in one request to each node it streams from, for as long as it runs, so those
    /// nodes learn which addresses belong together. Platform address sync on its own reads
    /// balances in chunks of the address tree that hide each address among others, and names
    /// an address only when it spends from it. Turn this on only where faster balance updates
    /// are worth that.
    ///
    /// **What it does not show at once:** a transition that failed is never delivered, though
    /// it can still change an address's balance. One spending from the address takes its fee
    /// from it, which only a transition signed with the address's key can do: this wallet's
    /// own, or another holding the same keys. A failed identity creation from the shielded
    /// pool credits the fallback address it names. The backstop pass shows either within the
    /// backstop interval Rust keeps.
    public func setStreamPlatformAddresses(_ enabled: Bool) throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        try platform_wallet_manager_state_transition_watch_set_stream_platform_addresses(
            handle, enabled
        ).check()
    }

    /// Whether the wallets' platform addresses are streamed; see
    /// ``setStreamPlatformAddresses(_:)``.
    public func streamsPlatformAddresses() throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }

        var enabled = false
        try platform_wallet_manager_state_transition_watch_streams_platform_addresses(
            handle, &enabled
        ).check()
        return enabled
    }
}
