import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

@MainActor
final class CoinLockRowTests: XCTestCase {
    private typealias Outpoint = ManagedPlatformWallet.Outpoint

    private func outpoint(_ byte: UInt8, _ vout: UInt32 = 0) -> Outpoint {
        Outpoint(txid: Data(repeating: byte, count: 32), vout: vout)
    }

    func testShouldListLockedCoinsThenLockedOutputsNotHeldThenTheRest() {
        let rows = CoinLockRow.rows(
            coins: [
                .init(outpoint: outpoint(1), amount: 5, address: "a"),
                .init(outpoint: outpoint(2), amount: 9, address: "b"),
                .init(outpoint: outpoint(3, 1), amount: 1000, address: "c"),
            ],
            locked: [outpoint(7), outpoint(3, 1)],
            collaterals: [outpoint(3, 1): "Evonode 1"])

        XCTAssertEqual(rows.map(\.outpoint), [outpoint(3, 1), outpoint(7), outpoint(2), outpoint(1)])
        XCTAssertEqual(rows.map(\.isLocked), [true, true, false, false])
        XCTAssertEqual(rows[0].collateralOf, "Evonode 1")
        XCTAssertNil(rows[1].amount)
    }

    /// The same transaction's other output is another coin.
    func testShouldNotMarkAnotherOutputOfTheSameTransactionAsLocked() {
        let rows = CoinLockRow.rows(
            coins: [.init(outpoint: outpoint(1, 1), amount: 5, address: "a")],
            locked: [outpoint(1, 0)], collaterals: [:])

        XCTAssertEqual(rows.first { $0.outpoint.vout == 1 }?.isLocked, false)
    }

    func testShouldShowAnOutpointAsExplorersPrintIt() {
        let txid = Data((0..<32).map { UInt8($0) })
        let row = CoinLockRow(
            outpoint: Outpoint(txid: txid, vout: 2), amount: nil, address: nil, isLocked: true, collateralOf: nil)

        XCTAssertTrue(row.title.hasPrefix("1f1e1d"))
        XCTAssertTrue(row.title.hasSuffix("0100:2"))
    }

    func testShouldNameTheMasternodeAnUnlockEndangers() {
        let row = CoinLockRow(
            outpoint: outpoint(1), amount: 1, address: nil, isLocked: true, collateralOf: "Masternode 4")

        XCTAssertTrue(CoinLocksView.unlockWarning(row).contains("collateral of Masternode 4"))
    }
}
