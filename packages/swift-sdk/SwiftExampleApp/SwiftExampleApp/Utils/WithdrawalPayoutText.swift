import SwiftDashSDK

/// The words every withdrawal to Core uses for the Core fee and for what
/// arrives. The amounts are the SDK's (`WithdrawalPayout`).
enum WithdrawalPayoutText {
    static let coreFeeLabel = "Core fee"
    static let payoutLabel = "Arrives at the address"

    static func coreFeeNote(coreFeePerByte: UInt32) -> String {
        "From protocol version 14 the Core fee at \(coreFeePerByte) duffs/byte comes out of the amount."
    }

    /// Why Platform would refuse `amount` as too small, or `nil`.
    static func problem(amount: UInt64, payout: WithdrawalPayout) -> String? {
        guard amount < payout.minimum else { return nil }
        let smallest = "The smallest withdrawal is \(KeyLimitsFormatting.dash(payout.minimum))."
        guard payout.coreFee > 0 else { return smallest }
        return "\(smallest) It includes the Core fee of \(KeyLimitsFormatting.dash(payout.coreFee))."
    }

    /// What a submitted withdrawal of `amount` comes to.
    static func submitted(amount: UInt64, payout: WithdrawalPayout?) -> String {
        let withdrawn = "Withdrawal submitted. Withdrawn: \(KeyLimitsFormatting.dash(amount))."
        guard let payout else { return withdrawn }
        return "\(withdrawn) \(coreFeeLabel): \(KeyLimitsFormatting.dash(payout.coreFee)). "
            + "\(payoutLabel): \(KeyLimitsFormatting.dash(payout.payout))."
    }
}
