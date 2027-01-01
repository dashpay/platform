import SwiftDashSDK

/// The words every withdrawal to Core uses for the Core fee and for what
/// arrives. The amounts are the SDK's (`WithdrawalPayout`).
enum WithdrawalPayoutText {
    static let coreFeeLabel = "Core fee"
    static let payoutLabel = "Arrives at the address"

    static func coreFeeNote(coreFeePerByte: UInt32) -> String {
        "From protocol version 14 the Core fee at \(coreFeePerByte) duffs/byte comes out of the amount."
    }

    /// Why `amount` cannot be paid out, or `nil` when it can. `minimum` is the
    /// smallest withdrawal Platform accepts, where the form knows it.
    static func problem(amount: UInt64, payout: WithdrawalPayout, minimum: UInt64?) -> String? {
        let coreFee = KeyLimitsFormatting.dash(payout.coreFee)
        if let minimum, amount < minimum {
            return "The smallest withdrawal is \(KeyLimitsFormatting.dash(minimum)). "
                + "It includes the Core fee of \(coreFee)."
        }
        return payout.payout == 0 ? "The amount does not cover the Core fee of \(coreFee)." : nil
    }

    /// What a submitted withdrawal of `amount` comes to.
    static func submitted(amount: UInt64, payout: WithdrawalPayout?) -> String {
        let withdrawn = "Withdrawal submitted. Withdrawn: \(KeyLimitsFormatting.dash(amount))."
        guard let payout else { return withdrawn }
        return "\(withdrawn) \(coreFeeLabel): \(KeyLimitsFormatting.dash(payout.coreFee)). "
            + "\(payoutLabel): \(KeyLimitsFormatting.dash(payout.payout))."
    }
}
