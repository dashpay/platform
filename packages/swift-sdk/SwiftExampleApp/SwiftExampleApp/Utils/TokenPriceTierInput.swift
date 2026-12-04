import Foundation
import SwiftDashSDK

/// One row of the Set Price form's tier list, as the user typed it.
struct TokenPriceTierInput: Identifiable, Equatable {
    let id: UUID
    var amountText: String
    var priceText: String

    init(id: UUID = UUID(), amountText: String = "", priceText: String = "") {
        self.id = id
        self.amountText = amountText
        self.priceText = priceText
    }

    /// The tiers the rows spell, in the order shown, or `nil` while any
    /// field is not a whole number that fits `UInt64`.
    ///
    /// This only reads the text. Whether the schedule is acceptable (an
    /// empty one is not) is Platform's call, and two rows with the same
    /// amount are refused by the wallet's FFI; neither is judged here.
    static func tiers(from rows: [TokenPriceTierInput]) -> [TokenPriceTier]? {
        var tiers: [TokenPriceTier] = []
        tiers.reserveCapacity(rows.count)
        for row in rows {
            guard let amount = parse(row.amountText), let price = parse(row.priceText) else {
                return nil
            }
            tiers.append(TokenPriceTier(minimumAmount: amount, pricePerToken: price))
        }
        return tiers
    }

    private static func parse(_ text: String) -> UInt64? {
        UInt64(text.trimmingCharacters(in: .whitespacesAndNewlines))
    }
}
