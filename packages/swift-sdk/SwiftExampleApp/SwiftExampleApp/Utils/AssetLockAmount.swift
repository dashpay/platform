import Foundation
import SwiftDashSDK

/// The amount shown for an asset lock: the DASH it turned into Platform
/// credits. The wallet's own net amount for one is its Core debit, which also
/// includes the transaction fee.
enum AssetLockAmount {
    /// `tracked` is the amount of the lock's tracking row, which a restored
    /// wallet does not have for a lock already used. Without it the amount
    /// comes from Rust's accounting for the wallet, and only where that is
    /// exact; otherwise the text says that it is unavailable.
    static func text(tracked: Int64?, transaction: WalletTransaction) -> String {
        text(
            tracked: tracked,
            netAmount: transaction.netAmount,
            direction: transaction.direction,
            fee: transaction.fee
        )
    }

    static func text(tracked: Int64?, netAmount: Int64?, direction: UInt32?, fee: UInt64?) -> String {
        guard let duffs = tracked ?? accounted(netAmount: netAmount, direction: direction, fee: fee) else {
            return "Asset Lock (amount unavailable)"
        }
        return WalletTransaction.format(duffs: -duffs)
    }

    /// The wallet's debit without the fee. Exact only when Rust says that
    /// nothing left the wallet (an internal transfer) and that the wallet paid
    /// the whole fee; `nil` otherwise. To move to Rust: dashpay/platform#7586.
    private static func accounted(netAmount: Int64?, direction: UInt32?, fee: UInt64?) -> Int64? {
        guard direction == CoreDirectionCode.internalTransfer,
              let netAmount, netAmount < 0,
              let fee, fee < netAmount.magnitude
        else { return nil }
        return Int64(exactly: netAmount.magnitude - fee)
    }
}
