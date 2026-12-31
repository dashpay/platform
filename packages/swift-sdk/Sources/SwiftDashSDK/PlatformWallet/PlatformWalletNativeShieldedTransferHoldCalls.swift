import Foundation
import DashSDKFFI

/// Native entry points behind the shielded transfer hold wrappers on
/// [`PlatformWalletManager`] (the read and the two releases). Same design as
/// [`PlatformWalletNativeShieldedSpendCalls`]: injecting the functions keeps
/// each wrapper's real body, its admission and its result mapping under test
/// without calling Rust. Every field mirrors its C export's imported Swift
/// type, so `.live` is the exports themselves. The unchecked conformance is
/// intentional: the closures are immutable C-entry wrappers, and the whole
/// value is copied into the wrapper's admitted detached task.
///
/// Tests with a fake manager handle must inject this table: handles come from
/// a process-global registry, so an arbitrary non-zero test value is not
/// guaranteed to miss a live Rust entry owned by another test.
struct PlatformWalletNativeShieldedTransferHoldCalls: @unchecked Sendable {
    typealias WalletId = UnsafePointer<UInt8>?
    typealias Transfers = UnsafeMutablePointer<ShieldedUnresolvedTransferFFI>?

    /// `platform_wallet_manager_shielded_transfer_hold`.
    typealias Hold = @Sendable (
        Handle, WalletId, UnsafeMutablePointer<Transfers>?, UnsafeMutablePointer<UInt>?,
        UnsafeMutablePointer<Bool>?
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_shielded_transfer_hold_free`.
    typealias HoldFree = @Sendable (Transfers, UInt) -> Void
    /// `platform_wallet_manager_release_shielded_transfer_hold`.
    typealias Release = @Sendable (
        Handle, WalletId, UInt32, UnsafePointer<UInt8>?, Bool
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_release_unreadable_shielded_transfer_hold`.
    typealias ReleaseUnreadable = @Sendable (Handle, WalletId, Bool) -> PlatformWalletFFIResult

    let hold: Hold
    let holdFree: HoldFree
    let release: Release
    let releaseUnreadable: ReleaseUnreadable

    static let live = PlatformWalletNativeShieldedTransferHoldCalls(
        hold: platform_wallet_manager_shielded_transfer_hold,
        holdFree: platform_wallet_shielded_transfer_hold_free,
        release: platform_wallet_manager_release_shielded_transfer_hold,
        releaseUnreadable: platform_wallet_manager_release_unreadable_shielded_transfer_hold
    )
}
