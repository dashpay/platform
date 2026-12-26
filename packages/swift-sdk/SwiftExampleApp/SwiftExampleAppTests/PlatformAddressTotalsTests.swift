import XCTest
@testable import SwiftExampleApp

final class PlatformAddressTotalsTests: XCTestCase {
    func testShouldCountAWalletFundedOnlyAtPostQuantumAddresses() {
        let totals = PlatformAddressTotals(classical: [0, 0], postQuantum: [59_982_085_000, 0, 1])
        XCTAssertEqual(totals.credits, 59_982_085_001)
        XCTAssertEqual(totals.activeAddresses, 2)
    }

    func testShouldAddBothAddressTypes() {
        let totals = PlatformAddressTotals(classical: [5, 0, 7], postQuantum: [11])
        XCTAssertEqual(totals.credits, 23)
        XCTAssertEqual(totals.activeAddresses, 3)
    }

    func testShouldLeaveOutAnAddressWithNoProvenBalance() {
        let totals = PlatformAddressTotals(classical: [5], postQuantum: [nil, nil])
        XCTAssertEqual(totals.credits, 5)
        XCTAssertEqual(totals.activeAddresses, 1)
    }
}
