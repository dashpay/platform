import Foundation
import DashSDKFFI

/// Native entry points behind the admitted masternode withdrawals on
/// [`PlatformWalletManager`] (`masternodeWithdraw` and
/// `trackedMasternodeWithdraw`, and their `...WithWaitResult` forms, which
/// share their bodies). Same design as [`PlatformWalletNativeShieldedSpendCalls`]:
/// injecting the functions keeps each wrapper's real body, its admission and
/// its result mapping under test without calling Rust. Every field mirrors
/// its C export's imported Swift type, so `.live` is the exports themselves.
/// The unchecked conformance is intentional: the closures are immutable
/// C-entry wrappers, and the whole value is copied into the wrapper's
/// admitted detached task.
///
/// Tests with a fake manager handle must inject this table: handles come from
/// a process-global registry, so an arbitrary non-zero test value is not
/// guaranteed to miss a live Rust entry owned by another test.
struct PlatformWalletNativeMasternodeWithdrawalCalls: @unchecked Sendable {
    /// `platform_wallet_manager_masternode_withdraw_with_wait_result`.
    typealias Withdraw = @Sendable (
        Handle, UnsafePointer<UInt8>?, UnsafePointer<UInt8>?, UInt64, Bool,
        UnsafePointer<CChar>?, Bool, UInt32, UnsafeMutablePointer<MnemonicResolverHandle>?,
        UnsafeMutablePointer<UInt64>?, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_tracked_masternode_withdraw_with_wait_result`.
    typealias TrackedWithdraw = @Sendable (
        Handle, UnsafePointer<UInt8>?, UInt64, UInt8, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafeMutablePointer<UInt64>?,
        UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> PlatformWalletFFIResult

    let withdraw: Withdraw
    let trackedWithdraw: TrackedWithdraw

    static let live = PlatformWalletNativeMasternodeWithdrawalCalls(
        withdraw: platform_wallet_manager_masternode_withdraw_with_wait_result,
        trackedWithdraw: platform_wallet_manager_tracked_masternode_withdraw_with_wait_result
    )
}
