import DashSDKFFI
import Foundation

/// What a credit withdrawal of an identity may be, in credits. From
/// `PlatformWalletManager.identityWithdrawalAmounts(ofBalance:)`.
public struct IdentityWithdrawalAmounts: Sendable, Equatable {
    /// The smallest withdrawal Platform accepts, whatever the balance. It
    /// includes the Core fee, which is taken out of the amount.
    public let minimum: UInt64
    /// The largest withdrawal the balance allows, a whole number of duffs.
    /// `nil` while the balance does not cover `minimum` and `feeReserve`: no
    /// withdrawal is possible.
    public let maximum: UInt64?
    /// What the identity has to hold beside the amount, for the withdrawal's
    /// own fee.
    public let feeReserve: UInt64

    public init(minimum: UInt64, maximum: UInt64?, feeReserve: UInt64) {
        self.minimum = minimum
        self.maximum = maximum
        self.feeReserve = feeReserve
    }

    init(_ ffi: IdentityWithdrawalAmountsFFI) {
        self.init(
            minimum: ffi.minimum,
            maximum: ffi.has_maximum ? ffi.maximum : nil,
            feeReserve: ffi.fee_reserve)
    }
}

extension PlatformWalletManager {
    /// What a withdrawal from an identity that holds `balance` credits may
    /// be, at the Core fee rate identity withdrawals and masternode claims pay
    /// (`WithdrawalFees.defaultCoreFeePerByte`). Local: read the balance
    /// first. The identity need not belong to a wallet; a masternode's owner
    /// identity follows the same rules.
    ///
    /// It advises a form. The withdrawal calls do not refuse an amount outside
    /// it, and the node does so only after the withdrawal was signed and sent.
    public func identityWithdrawalAmounts(
        ofBalance balance: UInt64
    ) throws -> IdentityWithdrawalAmounts {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidParameter("Manager not configured")
        }
        var out = IdentityWithdrawalAmountsFFI()
        let result = PlatformWalletResult(
            platform_wallet_manager_identity_withdrawal_amounts(handle, balance, &out))
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        return IdentityWithdrawalAmounts(out)
    }
}
