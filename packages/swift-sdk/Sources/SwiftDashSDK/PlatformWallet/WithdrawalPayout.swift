import DashSDKFFI
import Foundation

/// What a credit withdrawal pays out on Core, in credits. From
/// `PlatformWalletManager.withdrawalPayout(ofAmount:coreFeePerByte:)`.
public struct WithdrawalPayout: Sendable, Equatable {
    /// The Core fee taken out of the amount. 0 before protocol version 14,
    /// where the payout keeps the whole amount.
    public let coreFee: UInt64
    /// What arrives at the Core address, a whole number of duffs. 0 when the
    /// amount does not cover `coreFee`.
    public let payout: UInt64

    public init(coreFee: UInt64, payout: UInt64) {
        self.coreFee = coreFee
        self.payout = payout
    }

    init(_ ffi: WithdrawalPayoutFFI) {
        self.init(coreFee: ffi.core_fee, payout: ffi.payout)
    }
}

extension PlatformWalletManager {
    /// What a withdrawal of `amount` credits at `coreFeePerByte` pays out on
    /// Core: the same for an identity's credits, a masternode's, a Platform
    /// address's and the private balance's. Identity withdrawals and
    /// masternode claims always pay the default rate. Local.
    ///
    /// It does not say whether Platform accepts the amount:
    /// `identityWithdrawalAmounts(ofBalance:)` and the preflights of the other
    /// withdrawals do. Platform's own fee is not part of it.
    public func withdrawalPayout(
        ofAmount amount: UInt64,
        coreFeePerByte: UInt32 = WithdrawalFees.defaultCoreFeePerByte
    ) throws -> WithdrawalPayout {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidParameter("Manager not configured")
        }
        var out = WithdrawalPayoutFFI()
        let result = PlatformWalletResult(
            platform_wallet_manager_withdrawal_payout(handle, amount, coreFeePerByte, &out))
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        return WithdrawalPayout(out)
    }
}
