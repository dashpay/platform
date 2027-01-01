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
    /// The smallest withdrawal Platform accepts at this rate, the Core fee
    /// included where it comes out of the amount. A smaller amount is refused
    /// even where `payout` is not 0.
    public let minimum: UInt64

    public init(coreFee: UInt64, payout: UInt64, minimum: UInt64) {
        self.coreFee = coreFee
        self.payout = payout
        self.minimum = minimum
    }

    init(_ ffi: WithdrawalPayoutFFI) {
        self.init(coreFee: ffi.core_fee, payout: ffi.payout, minimum: ffi.minimum)
    }
}

extension PlatformWalletManager {
    /// What a withdrawal of `amount` credits at `coreFeePerByte` pays out on
    /// Core: the same for an identity's credits, a masternode's, a Platform
    /// address's and the private balance's. Identity withdrawals and
    /// masternode claims always pay the default rate, which a rate of 0 means
    /// here, as it does in a Platform address withdrawal. Local.
    ///
    /// It names the smallest withdrawal but checks neither the balance, the
    /// largest withdrawal nor the rate: `identityWithdrawalAmounts(ofBalance:)`
    /// and the preflights of the other withdrawals do. Platform's own fee is
    /// not part of it.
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
