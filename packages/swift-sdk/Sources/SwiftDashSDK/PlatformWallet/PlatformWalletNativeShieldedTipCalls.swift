import Foundation
import DashSDKFFI

/// Native entry points behind `PlatformWalletManager.sendShieldedTip`: the
/// tip and the tip against a plan. Same design as
/// [`PlatformWalletNativeShieldedSpendCalls`]: injecting the functions keeps
/// the wrapper's real body, its guards and its choice of export under test
/// without calling Rust. Every field mirrors its C export's imported Swift
/// type, so `.live` is the exports themselves: the `_with_wait_result` forms,
/// whose last argument is the evidence slot (`WaitResultOut`), null for the
/// plain `sendShieldedTip`. The unchecked conformance is
/// intentional: the closures are immutable C-entry wrappers, copied into the
/// wrapper's detached task.
struct PlatformWalletNativeShieldedTipCalls: @unchecked Sendable {
    typealias Bytes = UnsafePointer<UInt8>?
    typealias Resolver = UnsafeMutablePointer<MnemonicResolverHandle>?
    typealias Text = UnsafePointer<CChar>?
    /// The `wait_result_json_out` of a `_with_wait_result` export.
    typealias WaitResultOut = UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?

    /// `platform_wallet_manager_send_shielded_tip_with_wait_result`.
    typealias SendTip = @Sendable (
        Handle, Bytes, Resolver, Bytes, UInt32, Text, Bytes, Bytes, Bytes, UInt64, Text,
        WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_send_shielded_tip_with_plan_with_wait_result`;
    /// the argument before the evidence slot is the plan's 32-byte digest
    /// (`ShieldedSpendPlan.digest`).
    typealias SendTipWithPlan = @Sendable (
        Handle, Bytes, Resolver, Bytes, UInt32, Text, Bytes, Bytes, Bytes, UInt64, Text, Bytes,
        WaitResultOut
    ) -> PlatformWalletFFIResult

    let sendTip: SendTip
    let sendTipWithPlan: SendTipWithPlan

    static let live = PlatformWalletNativeShieldedTipCalls(
        sendTip: platform_wallet_manager_send_shielded_tip_with_wait_result,
        sendTipWithPlan: platform_wallet_manager_send_shielded_tip_with_plan_with_wait_result
    )
}
