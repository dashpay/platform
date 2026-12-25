import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

final class AssetLockAmountTests: XCTestCase {
    private let unavailable = "Asset Lock (amount unavailable)"

    private func text(
        tracked: Int64? = nil,
        net: Int64?,
        direction: UInt32? = CoreDirectionCode.internalTransfer,
        fee: UInt64?
    ) -> String {
        AssetLockAmount.text(tracked: tracked, netAmount: net, direction: direction, fee: fee)
    }

    func testShouldShowTheTrackedAmountNotTheWalletsDebit() {
        XCTAssertEqual(text(tracked: 100_000, net: -100_200, fee: 200), "-0.00100000 DASH")
    }

    /// A restored wallet has no tracking row for a lock it already used.
    func testShouldTakeAnUntrackedAmountFromTheWalletsAccounting() {
        XCTAssertEqual(text(net: -400_012_000, fee: 12_000), "-4.00000000 DASH")
    }

    func testShouldNotGuessAnUntrackedAmount() {
        // Another wallet paid for part of it, so the fee is not known
        XCTAssertEqual(text(net: -400_012_000, fee: nil), unavailable)
        // Part of the debit left the wallet
        XCTAssertEqual(text(net: -500, direction: CoreDirectionCode.outgoing, fee: 5), unavailable)
        // Not accounted for yet
        XCTAssertEqual(text(net: nil, direction: nil, fee: nil), unavailable)
        // Nothing but the fee
        XCTAssertEqual(text(net: -200, fee: 200), unavailable)
        XCTAssertEqual(text(net: 500, fee: 5), unavailable)
    }
}
