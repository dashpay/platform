import Foundation
import SwiftDashSDK

/// What a Rust preflight said about one request to spend from Platform
/// addresses, kept with the request it was asked for.
///
/// The Transfer and Withdraw screens show the fee from it and pass that fee
/// on as the spend's limit. A review speaks only for its own request: once
/// the account, the destination, the amount or the rate differs, it permits
/// nothing until Rust is asked again. Every figure is Rust's.
struct PlatformSpendReview<Request: Equatable>: Equatable {
    /// The request the preflight was run for.
    let request: Request
    /// Whether Rust said the account can fund the request.
    let canSpend: Bool
    /// The fee Rust reported: `feeReserve` of a transfer, `estimatedFee` of
    /// a withdrawal.
    let feeCredits: UInt64
    /// Rust's reason when `canSpend` is false.
    let reason: String?

    /// Whether the review was made for `current`.
    func covers(_ current: Request?) -> Bool {
        current == request
    }

    /// The fee limit to submit `current` with: the fee that was shown for
    /// it. `nil` when Rust refused the request, or the review is for another
    /// one; the screen then offers no submit.
    func feeLimit(for current: Request?) -> UInt64? {
        covers(current) && canSpend ? feeCredits : nil
    }

    /// Why `current` cannot be spent, `nil` when it can or the review is for
    /// another request.
    func refusal(for current: Request?, fallback: String) -> String? {
        guard covers(current), !canSpend else { return nil }
        return reason ?? fallback
    }
}

enum PlatformSpendRefusal {
    /// Whether Rust refused the spend because its fee would be above the
    /// limit it was given. Nothing was sent; the screen asks for the fee
    /// again and the user confirms the new one.
    static func isFeeAboveLimit(_ error: Error) -> Bool {
        if case .feeAboveLimit? = PlatformRefusalText.refusal(of: error) { return true }
        return false
    }
}
