import XCTest
@testable import SwiftExampleApp

final class WalletBalanceCardStateTests: XCTestCase {
    func testAllZeroBalancesAreEmpty() {
        XCTAssertTrue(
            WalletBalanceCardState.isEmpty(
                confirmedCore: 0,
                unconfirmedCore: 0,
                immatureCore: 0,
                platform: 0,
                shielded: 0
            )
        )
    }

    func testImmatureOnlyCoreFundsAreNotEmpty() {
        XCTAssertFalse(
            WalletBalanceCardState.isEmpty(
                confirmedCore: 0,
                unconfirmedCore: 0,
                immatureCore: 50_000_000,
                platform: 0,
                shielded: 0
            )
        )
    }

    func testShouldNotCallAWalletEmptyWhileItsShieldedBalanceIsNotKnown() {
        XCTAssertFalse(
            WalletBalanceCardState.isEmpty(
                confirmedCore: 0,
                unconfirmedCore: 0,
                immatureCore: 0,
                platform: 0,
                shielded: nil
            )
        )
    }

    func testShouldRequireProofOfAllPostQuantumBalancesBeforeShowingEmpty() {
        typealias Balance = WalletBalanceCardState.PostQuantum
        let unavailable = Balance(proven: nil, unprovenAddresses: nil)
        XCTAssertFalse(unavailable.isKnownZero)
        XCTAssertNil(unavailable.amount)
        let incomplete = Balance(proven: 0, unprovenAddresses: 1)
        XCTAssertFalse(incomplete.isKnownZero)
        XCTAssertNil(incomplete.amount)
        let partial = Balance(proven: 42, unprovenAddresses: 1)
        XCTAssertFalse(partial.isKnownZero)
        XCTAssertFalse(partial.isComplete)
        XCTAssertEqual(partial.amount, 42)
        XCTAssertFalse(Balance(proven: 42, unprovenAddresses: 0).isKnownZero)
        XCTAssertTrue(Balance(proven: 0, unprovenAddresses: 0).isKnownZero)
    }
}
