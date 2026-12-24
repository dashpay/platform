import Foundation
import DashSDKFFI

/// Native entry points behind `PlatformWalletManager.sendShieldedTip`: the
/// tip and the tip against a plan. Same design as
/// [`PlatformWalletNativeShieldedSpendCalls`]: injecting the functions keeps
/// the wrapper's real body, its guards and its choice of export under test
/// without calling Rust. Every field mirrors its C export's imported Swift
/// type, so `.live` is the exports themselves. The unchecked conformance is
/// intentional: the closures are immutable C-entry wrappers, copied into the
/// wrapper's detached task.
struct PlatformWalletNativeShieldedTipCalls: @unchecked Sendable {
    typealias Bytes = UnsafePointer<UInt8>?
    typealias Resolver = UnsafeMutablePointer<MnemonicResolverHandle>?
    typealias Text = UnsafePointer<CChar>?

    /// `platform_wallet_manager_send_shielded_tip`.
    typealias SendTip = @Sendable (
        Handle, Bytes, Resolver, Bytes, UInt32, Text, Bytes, Bytes, Bytes, UInt64, Text
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_send_shielded_tip_with_plan`; the last
    /// argument is the plan's 32-byte digest (`ShieldedSpendPlan.digest`).
    typealias SendTipWithPlan = @Sendable (
        Handle, Bytes, Resolver, Bytes, UInt32, Text, Bytes, Bytes, Bytes, UInt64, Text, Bytes
    ) -> PlatformWalletFFIResult

    let sendTip: SendTip
    let sendTipWithPlan: SendTipWithPlan

    static let live = PlatformWalletNativeShieldedTipCalls(
        sendTip: platform_wallet_manager_send_shielded_tip,
        sendTipWithPlan: platform_wallet_manager_send_shielded_tip_with_plan
    )
}
