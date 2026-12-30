import Foundation

/// Reads the numbers a fee share form takes. It only turns text into the
/// number the SDK call takes: what a number may be (at least one share, a
/// price of at least one credit, no more shares than a contract has) is
/// Rust's to judge, and its refusal is shown where the form was sent.
enum FeeShareAmounts {
    /// `text` as a number of shares, `nil` when it is not a whole number 32
    /// bits hold. Digit grouping (`,`, `_`, spaces) is ignored.
    static func shares(_ text: String) -> UInt32? {
        UInt32(digits(text))
    }

    /// `text` as an amount of credits, `nil` when it is not a whole number 64
    /// bits hold. Digit grouping (`,`, `_`, spaces) is ignored.
    static func credits(_ text: String) -> UInt64? {
        UInt64(digits(text))
    }

    /// What `shares` cost at `pricePerShare`, for the hint a purchase form
    /// shows beside the total the user types; `nil` when 64 bits do not hold
    /// it. The total a purchase agrees to is always the user's own number.
    static func cost(shares: UInt32, pricePerShare: UInt64) -> UInt64? {
        let (cost, overflow) = UInt64(shares).multipliedReportingOverflow(by: pricePerShare)
        return overflow ? nil : cost
    }

    private static func digits(_ text: String) -> String {
        text.filter { !$0.isWhitespace && $0 != "," && $0 != "_" }
    }
}

/// An identity that can act on a contract's fee shares from this device: one
/// a loaded wallet holds. Two wallets can hold the same identity, so the
/// wallet is part of the id.
struct FeeShareActor: Identifiable, Hashable {
    let identityIdBase58: String
    let walletId: Data
    var id: String {
        "\(identityIdBase58).\(walletId.map { String(format: "%02x", $0) }.joined())"
    }
}

/// What a fee share form asks the screen to send.
enum FeeShareRequest: Equatable {
    /// Claim what the acting identity's holding is owed.
    case claim
    /// Hand `shares` to `recipientId` (32 bytes).
    case transfer(recipientId: Data, shares: UInt32)
    /// Offer `shares` at `pricePerShare` credits each.
    case offer(shares: UInt32, pricePerShare: UInt64)
    /// Withdraw the acting identity's offer.
    case withdrawOffer
    /// Buy `shares` from the offer of `sellerId` (32 bytes) for at most
    /// `totalAgreedPrice` credits in all.
    case purchase(sellerId: Data, shares: UInt32, totalAgreedPrice: UInt64)

    /// The name of the request on screen.
    var title: String {
        switch self {
        case .claim: return "Claim"
        case .transfer: return "Transfer"
        case .offer: return "Offer"
        case .withdrawOffer: return "Withdraw offer"
        case .purchase: return "Purchase"
        }
    }
}
