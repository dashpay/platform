import Foundation
import SwiftDashSDK

/// One row of the Set Price form's tier list, as the user typed it.
struct TokenPriceTierInput: Identifiable, Equatable {
    /// Unique within one form's rows. It is a small number handed out by
    /// `appendingEmptyRow(to:)` and never a value minted per instance:
    /// see `initialRows`.
    let id: Int
    var amountText: String
    var priceText: String

    init(id: Int, amountText: String = "", priceText: String = "") {
        self.id = id
        self.amountText = amountText
        self.priceText = priceText
    }

    /// The rows a new form starts with: one empty row.
    ///
    /// This must be the same value every time it is read. The form keeps
    /// it as a `@State` default, and SwiftUI re-creates the form's struct
    /// whenever the screen that links to it re-evaluates, taking a struct
    /// that differs from the last one for a changed destination. A row id
    /// minted per creation (a `UUID()` default did this) made the
    /// navigation update and that re-evaluation feed each other without
    /// end, which froze the app on opening the form.
    static let initialRows = [TokenPriceTierInput(id: 0)]

    /// `rows` followed by one more empty row whose id none of them uses.
    static func appendingEmptyRow(to rows: [TokenPriceTierInput]) -> [TokenPriceTierInput] {
        let nextId = (rows.map(\.id).max() ?? -1) + 1
        return rows + [TokenPriceTierInput(id: nextId)]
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
