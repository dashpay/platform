import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// A provider special transaction that moves none of the wallet's balance
/// shows its kind in the amount slot, whether the wallet has no accounting
/// row for it (payload-only) or a zero one.
final class TransactionDirectionStyleTests: XCTestCase {
    private func transaction(_ kind: TransactionTypeKind) -> PersistentTransaction {
        let tx = PersistentTransaction(txid: Data(repeating: 0xAB, count: 32), transactionData: Data())
        tx.transactionTypeKind = kind.rawValue
        return tx
    }

    func testShouldShowTheKindOfAProviderTransactionWithoutBalanceMovement() {
        let registration = transaction(.providerRegistration)

        XCTAssertTrue(TransactionDirectionStyle.showsProviderKind(registration, netAmount: nil))
        XCTAssertTrue(TransactionDirectionStyle.showsProviderKind(registration, netAmount: 0))
        XCTAssertFalse(TransactionDirectionStyle.showsProviderKind(registration, netAmount: -1_000))
        XCTAssertFalse(TransactionDirectionStyle.showsProviderKind(transaction(.standard), netAmount: nil))
    }
}
