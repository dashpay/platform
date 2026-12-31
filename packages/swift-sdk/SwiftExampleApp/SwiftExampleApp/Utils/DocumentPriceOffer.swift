import Foundation

/// What a document's price means to a buyer. No price and a price of 0 are two
/// different things: without a price nobody can buy the document, at 0 anyone
/// who may buy it can take it for the fees alone, once the network carries out
/// such a purchase.
enum DocumentPriceOffer: Equatable {
    /// The document has no price.
    case notForSale
    /// Priced at 0, on a network that carries out a purchase at 0.
    case free
    /// Priced at 0, on a network that does not (`known`), or that has not
    /// shown its version yet.
    case zeroNotOffered(known: Bool)
    case priced(UInt64)

    /// The offer of a document priced at `price` (`nil`: it has none).
    /// `zeroPriceIsFree` is the SDK's answer for the network
    /// (`ProtocolVersionInfo.zeroPriceIsFree`).
    init(price: UInt64?, zeroPriceIsFree: Bool?) {
        switch price {
        case nil: self = .notForSale
        case 0 where zeroPriceIsFree == true: self = .free
        case 0: self = .zeroNotOffered(known: zeroPriceIsFree != nil)
        case let price?: self = .priced(price)
        }
    }

    /// The price a purchase offers, or `nil` when none is offered.
    var purchasePrice: UInt64? {
        switch self {
        case .free: return 0
        case .priced(let credits): return credits
        case .notForSale, .zeroNotOffered: return nil
        }
    }

    /// The price row.
    var priceText: String {
        switch self {
        case .notForSale: return "Not for sale"
        case .free: return "Free, only the fees are paid"
        case .zeroNotOffered: return "0 credits"
        case .priced(let credits): return Self.formatted(credits)
        }
    }

    /// Why no purchase is offered, or `nil` when one is.
    var refusal: String? {
        switch self {
        case .notForSale:
            return "This document is not currently for sale."
        case .zeroNotOffered(known: true):
            return "This document is priced at 0. Before protocol version 16 the network usually "
                + "cannot carry out such a purchase, so it is not offered."
        case .zeroNotOffered(known: false):
            return "This document is priced at 0, and it is not known yet whether the network "
                + "carries out a purchase at 0. Look the document up again."
        case .free, .priced:
            return nil
        }
    }

    /// The purchase button, which names what the tap agrees to pay.
    var purchaseTitle: String {
        switch self {
        case .free: return "Purchase for Free (only the fees)"
        case .priced(let credits): return "Purchase for \(Self.formatted(credits))"
        case .notForSale, .zeroNotOffered: return "Purchase"
        }
    }

    /// What an owner who enters a price of 0 reads before the tap; the same
    /// text in every example app.
    static let zeroPriceWarning =
        "At a price of 0 the document is free: from protocol version 16 anyone who may buy it can "
        + "take it, paying only the fees."

    /// Whether the text of a price field is a price of 0.
    static func isZero(_ text: String) -> Bool {
        UInt64(text.trimmingCharacters(in: .whitespaces)) == 0
    }

    private static func formatted(_ credits: UInt64) -> String {
        let dashAmount = Double(credits) / 100_000_000_000 // 1 DASH = 100B credits

        if dashAmount < 0.00001 {
            return "\(credits) credits"
        } else {
            return String(format: "%.8f DASH", dashAmount)
        }
    }
}
