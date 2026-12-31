import Foundation
import DashSDKFFI

/// Native entry points behind the admitted shielded spend wrappers on
/// [`PlatformWalletManager`] (pool spends with and without a plan, the spend
/// plan, shields and the identity-debit abandonment). Same design as [`PlatformWalletNativeTeardownCalls`]:
/// injecting the functions keeps each wrapper's real body, its admission and
/// its result mapping under test without calling Rust. Every field mirrors
/// its C export's imported Swift type, so `.live` is the exports themselves.
/// A write's field is its `_with_wait_result` export, whose last argument is
/// the evidence slot (`WaitResultOut`): the plain wrapper passes null, which
/// is the plain export's behaviour, and its `...WithWaitResult` form a slot.
/// The unchecked conformance is intentional: the closures are immutable
/// C-entry wrappers, and the whole value is copied into the wrapper's
/// admitted detached task.
///
/// The asset-lock pool fundings and the pool seeding are not here: they are
/// deliberately not admitted until `shutdown()` can cancel them (#6003).
///
/// Tests with a fake manager handle must inject this table: handles come from
/// a process-global registry, so an arbitrary non-zero test value is not
/// guaranteed to miss a live Rust entry owned by another test.
struct PlatformWalletNativeShieldedSpendCalls: @unchecked Sendable {
    typealias WalletId = UnsafePointer<UInt8>?
    typealias Resolver = UnsafeMutablePointer<MnemonicResolverHandle>?
    /// A plan's 32-byte digest (`ShieldedSpendPlan.digest`).
    typealias Digest = UnsafePointer<UInt8>?
    /// The `wait_result_json_out` of a write's `_with_wait_result` export.
    typealias WaitResultOut = UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?

    /// `platform_wallet_manager_shielded_plan_spend`.
    typealias PlanSpend = @Sendable (
        Handle, WalletId, UInt32, UInt8, UInt64, Bool, UInt32,
        UnsafeMutablePointer<ShieldedSpendPlanFFI>?
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_plan_withdrawal`.
    typealias PlanWithdrawal = @Sendable (
        Handle, WalletId, UInt32, UnsafePointer<CChar>?, UInt64, Bool, UInt32,
        UnsafeMutablePointer<ShieldedSpendPlanFFI>?
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_transfer_with_plan_with_wait_result`.
    typealias TransferWithPlan = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, Digest, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_unshield_with_plan_with_wait_result`.
    typealias UnshieldWithPlan = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<CChar>?, UInt64, Digest, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan_with_wait_result`.
    typealias IdentityTopUpFromPoolWithPlan = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<UInt8>?, UInt64, Digest, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_withdraw_with_plan_with_wait_result`.
    typealias WithdrawWithPlan = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<CChar>?, UInt64, UInt32, Digest,
        WaitResultOut
    ) -> PlatformWalletFFIResult

    /// `platform_wallet_manager_shielded_transfer_with_wait_result`.
    typealias Transfer = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_with_wait_result`.
    typealias Shield = @Sendable (
        Handle, WalletId, UInt32, UInt32, UInt64, OpaquePointer?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_from_identity_with_wait_result`.
    typealias ShieldFromIdentity = @Sendable (
        Handle, WalletId, UInt32, UnsafePointer<UInt8>?, UInt64, OpaquePointer?,
        UnsafeMutablePointer<UInt64>?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_to_recipient_with_wait_result`.
    typealias ShieldToRecipient = @Sendable (
        Handle, WalletId, UInt32, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, OpaquePointer?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_with_mnemonic_resolver_with_wait_result`.
    typealias ShieldWithP2pqkh = @Sendable (
        Handle, WalletId, UInt32, UInt32, UInt64, OpaquePointer?, Resolver, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver_with_wait_result`.
    typealias ShieldToRecipientWithP2pqkh = @Sendable (
        Handle, WalletId, UInt32, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, OpaquePointer?, Resolver, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_within_fee_limit_with_wait_result`.
    typealias ShieldWithinFeeLimit = @Sendable (
        Handle, WalletId, UInt32, UInt32, UInt64, UInt64, OpaquePointer?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_wait_result`.
    typealias ShieldToRecipientWithinFeeLimit = @Sendable (
        Handle, WalletId, UInt32, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, UInt64, OpaquePointer?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result`.
    typealias ShieldWithP2pqkhWithinFeeLimit = @Sendable (
        Handle, WalletId, UInt32, UInt32, UInt64, UInt64, OpaquePointer?, Resolver, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_with_wait_result`.
    typealias ShieldToRecipientWithP2pqkhWithinFeeLimit = @Sendable (
        Handle, WalletId, UInt32, UInt32, UnsafePointer<UInt8>?, UInt64,
        UnsafePointer<CChar>?, UInt64, OpaquePointer?, Resolver, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_unshield_with_wait_result`.
    typealias Unshield = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<CChar>?, UInt64, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result`.
    typealias IdentityTopUpFromPool = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<UInt8>?, UInt64, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_token_purchase_from_pool_with_wait_result`.
    typealias TokenPurchaseFromPool = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<UInt8>?, UInt16, UInt64,
        UInt64, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_withdraw_with_wait_result`.
    typealias Withdraw = @Sendable (
        Handle, WalletId, Resolver, UInt32, UnsafePointer<CChar>?, UInt64, UInt32, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result`: the
    /// fallback address goes with its length, so it may be of any type.
    typealias IdentityCreateFromPool = @Sendable (
        Handle, WalletId, Resolver, UInt32, UInt32, UnsafePointer<IdentityPubkeyFFI>?,
        UInt, UInt64, UnsafePointer<UInt8>?, UInt, OpaquePointer?,
        UnsafeMutablePointer<FFIByteTuple32>?, WaitResultOut
    ) -> PlatformWalletFFIResult
    /// `platform_wallet_manager_abandon_shielded_identity_debit`.
    typealias AbandonIdentityDebit = @Sendable (
        Handle, WalletId, UInt32, UnsafePointer<UInt8>?, Bool
    ) -> PlatformWalletFFIResult

    let planSpend: PlanSpend
    let planWithdrawal: PlanWithdrawal
    let transfer: Transfer
    let transferWithPlan: TransferWithPlan
    let shield: Shield
    let shieldFromIdentity: ShieldFromIdentity
    let shieldToRecipient: ShieldToRecipient
    let shieldWithP2pqkh: ShieldWithP2pqkh
    let shieldToRecipientWithP2pqkh: ShieldToRecipientWithP2pqkh
    let shieldWithinFeeLimit: ShieldWithinFeeLimit
    let shieldToRecipientWithinFeeLimit: ShieldToRecipientWithinFeeLimit
    let shieldWithP2pqkhWithinFeeLimit: ShieldWithP2pqkhWithinFeeLimit
    let shieldToRecipientWithP2pqkhWithinFeeLimit: ShieldToRecipientWithP2pqkhWithinFeeLimit
    let unshield: Unshield
    let unshieldWithPlan: UnshieldWithPlan
    let identityTopUpFromPool: IdentityTopUpFromPool
    let identityTopUpFromPoolWithPlan: IdentityTopUpFromPoolWithPlan
    let tokenPurchaseFromPool: TokenPurchaseFromPool
    let withdraw: Withdraw
    let withdrawWithPlan: WithdrawWithPlan
    let identityCreateFromPool: IdentityCreateFromPool
    let abandonIdentityDebit: AbandonIdentityDebit

    static let live = PlatformWalletNativeShieldedSpendCalls(
        planSpend: platform_wallet_manager_shielded_plan_spend,
        planWithdrawal: platform_wallet_manager_shielded_plan_withdrawal,
        transfer: platform_wallet_manager_shielded_transfer_with_wait_result,
        transferWithPlan: platform_wallet_manager_shielded_transfer_with_plan_with_wait_result,
        shield: platform_wallet_manager_shielded_shield_with_wait_result,
        shieldFromIdentity: platform_wallet_manager_shielded_shield_from_identity_with_wait_result,
        shieldToRecipient: platform_wallet_manager_shielded_shield_to_recipient_with_wait_result,
        shieldWithP2pqkh:
            platform_wallet_manager_shielded_shield_with_mnemonic_resolver_with_wait_result,
        shieldToRecipientWithP2pqkh:
            platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver_with_wait_result,
        shieldWithinFeeLimit:
            platform_wallet_manager_shielded_shield_within_fee_limit_with_wait_result,
        shieldToRecipientWithinFeeLimit:
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_wait_result,
        shieldWithP2pqkhWithinFeeLimit:
            platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result,
        shieldToRecipientWithP2pqkhWithinFeeLimit:
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_with_wait_result,
        unshield: platform_wallet_manager_shielded_unshield_with_wait_result,
        unshieldWithPlan: platform_wallet_manager_shielded_unshield_with_plan_with_wait_result,
        identityTopUpFromPool:
            platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result,
        identityTopUpFromPoolWithPlan:
            platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan_with_wait_result,
        tokenPurchaseFromPool:
            platform_wallet_manager_shielded_token_purchase_from_pool_with_wait_result,
        withdraw: platform_wallet_manager_shielded_withdraw_with_wait_result,
        withdrawWithPlan: platform_wallet_manager_shielded_withdraw_with_plan_with_wait_result,
        identityCreateFromPool:
            platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result,
        abandonIdentityDebit: platform_wallet_manager_abandon_shielded_identity_debit
    )
}
