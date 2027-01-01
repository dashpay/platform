import SwiftDashSDK
import SwiftUI

/// The Core fee and what arrives at the address for the amount a withdrawal
/// form shows, or why that amount pays nothing out. Empty without an amount.
struct WithdrawalPayoutRows: View {
    let amount: UInt64?
    var coreFeePerByte = WithdrawalFees.defaultCoreFeePerByte
    /// The smallest withdrawal Platform accepts, where the form knows it.
    var minimum: UInt64?
    /// The form's accessibility identifier prefix.
    let identifier: String

    @EnvironmentObject private var walletManager: PlatformWalletManager

    var body: some View {
        if let amount, amount > 0,
           let payout = try? walletManager.withdrawalPayout(
               ofAmount: amount, coreFeePerByte: coreFeePerByte) {
            if let problem = WithdrawalPayoutText.problem(
                amount: amount, payout: payout, minimum: minimum) {
                Text(problem)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("\(identifier).payoutProblem")
            } else {
                WithdrawalPayoutAmounts(payout: payout, identifier: identifier)
            }
        }
    }
}

/// The two amounts of a payout, one row each.
struct WithdrawalPayoutAmounts: View {
    let payout: WithdrawalPayout
    let identifier: String

    var body: some View {
        row(WithdrawalPayoutText.coreFeeLabel, payout.coreFee, id: "coreFee")
        row(WithdrawalPayoutText.payoutLabel, payout.payout, id: "payout")
    }

    private func row(_ label: String, _ credits: UInt64, id: String) -> some View {
        HStack {
            Text(label)
            Spacer()
            Text(KeyLimitsFormatting.dash(credits))
                .foregroundColor(.secondary)
                .monospacedDigit()
                .accessibilityIdentifier("\(identifier).\(id)")
        }
    }
}
