import Foundation
import SwiftDashSDK

/// The shielded spend a form describes, as the wallet plans it
/// (`PlatformWalletManager.shieldedPlanSpend`). The recipient of a transfer or
/// an unshield does not change the plan, so it is not part of it; a withdrawal
/// is priced for the Core script it pays.
struct ShieldedSpendRequest: Equatable {
    enum Spend: Equatable {
        case transfer
        case unshield
        case withdrawal(toCoreAddress: String)
    }

    let spend: Spend
    let amount: ShieldedSpendAmount
}

/// The wallet's plan for one request: it speaks only for that one.
struct ShieldedSpendPlanQuote: Equatable {
    let request: ShieldedSpendRequest
    let plan: ShieldedSpendPlan
}

extension PlatformWalletManager {
    /// The wallet's plan for `request` from account 0, which a Send form spends
    /// from. Nothing is reserved or sent.
    func shieldedPlan(walletId: Data, for request: ShieldedSpendRequest) async throws -> ShieldedSpendPlan {
        switch request.spend {
        case .transfer:
            return try await shieldedPlanSpend(walletId: walletId, kind: .transfer, amount: request.amount)
        case .unshield:
            return try await shieldedPlanSpend(walletId: walletId, kind: .unshield, amount: request.amount)
        case .withdrawal(let address):
            return try await shieldedPlanWithdrawal(
                walletId: walletId, toCoreAddress: address, amount: request.amount,
                coreFeePerByte: WithdrawalFees.defaultCoreFeePerByte)
        }
    }
}

/// What a form says when the wallet refused a spend because its plan no longer
/// holds.
enum ShieldedPlanChange {
    static let message = "The wallet's shielded notes or the fee changed since this plan was made, so nothing "
        + "was sent. Check the new fee, then send again."

    /// Whether `error` is that refusal, classed by Rust as nothing sent.
    static func isRefusal(_ error: Error) -> Bool {
        guard case .shieldedPlanChanged? = error as? PlatformWalletError else { return false }
        return PaymentFailure.paymentClass(of: error)?.delivery == .notSent
    }
}
