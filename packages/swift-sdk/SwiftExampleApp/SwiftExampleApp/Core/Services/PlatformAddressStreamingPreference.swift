import Foundation
import SwiftDashSDK

/// The app's choice of whether its wallet managers stream the wallets' platform addresses
/// (`PlatformWalletManager.setStreamPlatformAddresses(_:)`). Rust starts every manager with
/// it off, so `WalletManagerStore` sets it again on each manager it creates, and the Sync tab's
/// toggle (`PlatformAddressStreamingSection`) sets it on every manager the store holds.
enum PlatformAddressStreamingPreference {
    /// The `UserDefaults` key the toggle's `@AppStorage` writes. Off when absent.
    static let key = "platformSync.streamPlatformAddresses"

    static var isEnabled: Bool {
        UserDefaults.standard.bool(forKey: key)
    }

    /// The privacy note of `platform_wallet_manager_state_transition_watch_set_stream_platform_addresses`,
    /// shown under the toggle.
    static let privacyNote = "Off by default. When on, the wallet names every platform address it has derived, used or not, in one request to each node it streams from, for as long as the stream runs, so those nodes learn which addresses belong together. Platform address sync on its own reads balances in chunks of the address tree that hide each address among others, and names an address only when it spends from it. A failed transition is never streamed, though it can still change a balance; the backstop sync shows it later. Turn this on only where faster balance updates are worth that."

    /// What to tell the person when the manager's setting is not the stored
    /// one, `nil` when they agree.
    ///
    /// It reads the stored choice at the time of the call. A view's
    /// `@AppStorage` value must not stand in for it: a `.task` that keeps
    /// running holds the view, and so the value, it started with, and would
    /// report a mismatch after every change of the toggle.
    static func mismatchText(applied: Bool) -> String? {
        applied == isEnabled
            ? nil
            : "The wallet manager did not take this setting; it streams platform addresses: \(applied ? "on" : "off")."
    }

    /// Set the preference on `manager`. A failure is logged: the manager keeps its setting.
    @MainActor
    static func apply(to manager: PlatformWalletManager) {
        do {
            try manager.setStreamPlatformAddresses(isEnabled)
        } catch {
            SDKLogger.event(
                "stream_platform_addresses_apply_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["enabled": .boolean(isEnabled)],
                error: error
            )
        }
    }
}
