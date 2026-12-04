import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The Set Price form's tier rows: typed text in, `TokenPriceTier`s out.
/// The form enables Submit only while every row reads as two numbers; it
/// judges nothing else about the schedule.
final class TokenPriceTierInputTests: XCTestCase {

    private func row(_ amount: String, _ price: String, id: Int = 0) -> TokenPriceTierInput {
        TokenPriceTierInput(id: id, amountText: amount, priceText: price)
    }

    /// The form's `@State` default. SwiftUI re-creates a destination's
    /// struct every time the screen that links to it re-evaluates, and takes
    /// a struct that differs from the last one for a changed destination. A
    /// default that differed between two creations (a row id minted with
    /// `UUID()` did) made the navigation update and the linking screen's
    /// re-evaluation feed each other without end: opening the Set Price form
    /// froze the app.
    func testShouldStartEveryFormWithTheSameSingleEmptyRow() {
        XCTAssertEqual(TokenPriceTierInput.initialRows, TokenPriceTierInput.initialRows)
        XCTAssertEqual(TokenPriceTierInput.initialRows, [row("", "")])
    }

    func testShouldAppendAnEmptyRowWithAnIdNoOtherRowUses() {
        var rows = TokenPriceTierInput.initialRows
        rows = TokenPriceTierInput.appendingEmptyRow(to: rows)
        rows = TokenPriceTierInput.appendingEmptyRow(to: rows)
        XCTAssertEqual(rows.map(\.id), [0, 1, 2])
        XCTAssertEqual(rows.last, row("", "", id: 2))

        // After a row in the middle is removed the new id is still unused.
        rows.remove(at: 1)
        rows = TokenPriceTierInput.appendingEmptyRow(to: rows)
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count)

        XCTAssertEqual(TokenPriceTierInput.appendingEmptyRow(to: []), [row("", "")])
    }

    func testShouldReadEachRowAsATierInTheOrderShown() {
        let tiers = TokenPriceTierInput.tiers(from: [row("10", "80"), row("1", "100")])

        XCTAssertEqual(
            tiers,
            [
                TokenPriceTier(minimumAmount: 10, pricePerToken: 80),
                TokenPriceTier(minimumAmount: 1, pricePerToken: 100),
            ]
        )
    }

    func testShouldIgnoreWhitespaceAroundANumber() {
        XCTAssertEqual(
            TokenPriceTierInput.tiers(from: [row(" 5 ", "50\n")]),
            [TokenPriceTier(minimumAmount: 5, pricePerToken: 50)]
        )
    }

    func testShouldReadTheFullUInt64Range() {
        let max = String(UInt64.max)
        XCTAssertEqual(
            TokenPriceTierInput.tiers(from: [row("0", "0"), row(max, max)]),
            [
                TokenPriceTier(minimumAmount: 0, pricePerToken: 0),
                TokenPriceTier(minimumAmount: .max, pricePerToken: .max),
            ]
        )
    }

    func testShouldNotReadTiersWhileAFieldIsNotANumber() {
        XCTAssertNil(TokenPriceTierInput.tiers(from: [row("", "")]))
        XCTAssertNil(TokenPriceTierInput.tiers(from: [row("10", "")]))
        XCTAssertNil(TokenPriceTierInput.tiers(from: [row("ten", "80")]))
        XCTAssertNil(TokenPriceTierInput.tiers(from: [row("1", "100"), row("10", "-1")]))
        XCTAssertNil(TokenPriceTierInput.tiers(from: [row("18446744073709551616", "1")]))
    }

    /// Two rows with the same amount are the wallet FFI's to refuse, and an
    /// empty schedule is Platform's: the form passes both on.
    func testShouldPassDuplicateAmountsAndAnEmptyListThrough() {
        XCTAssertEqual(
            TokenPriceTierInput.tiers(from: [row("10", "80"), row("10", "70")]),
            [
                TokenPriceTier(minimumAmount: 10, pricePerToken: 80),
                TokenPriceTier(minimumAmount: 10, pricePerToken: 70),
            ]
        )
        XCTAssertEqual(TokenPriceTierInput.tiers(from: []), [])
    }
}
