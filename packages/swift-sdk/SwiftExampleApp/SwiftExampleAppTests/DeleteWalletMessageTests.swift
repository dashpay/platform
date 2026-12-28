import XCTest
@testable import SwiftExampleApp

/// The Delete Wallet confirmation tells the user what deleting means for
/// operations whose outcome is not known: it removes their records, it does
/// not cancel them.
///
/// On the main actor: the message is a static function of a `View`, and
/// the iOS 18.5 SDK refuses a call to it from anywhere else.
@MainActor
final class DeleteWalletMessageTests: XCTestCase {

    func testShouldNotMentionPendingOperationsWhenNoneIsOpen() {
        let message = WalletInfoView.deleteWalletMessage(openPendingOperations: 0)
        XCTAssertTrue(message.contains("cannot be undone"))
        XCTAssertFalse(message.contains("pending operation"))
    }

    func testShouldSayAnOpenOperationMayStillExecuteAndItsRecordIsRemoved() {
        for count in [1, 3] {
            let message = WalletInfoView.deleteWalletMessage(openPendingOperations: count)
            XCTAssertTrue(message.contains("cannot be undone"), message)
            XCTAssertTrue(message.contains("\(count) pending operation"), message)
            XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
            XCTAssertTrue(message.contains("only removes the records"), message)
        }
    }

    /// Rust lists none for it, and the record goes with the wallet.
    func testShouldCountAShieldedTransferThatMayHaveGoneThrough() {
        for (listed, said) in [(0, "1 pending operation "), (2, "3 pending operations ")] {
            let message = WalletInfoView.deleteWalletMessage(
                openPendingOperations: listed, holdsShieldedTransfer: true)
            XCTAssertTrue(message.contains(said), message)
            XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
        }
    }

    func testShouldKeepTheWarningWhenThePendingOperationsCouldNotBeRead() {
        let message = WalletInfoView.deleteWalletMessage(openPendingOperations: nil)
        XCTAssertTrue(message.contains("cannot be undone"), message)
        XCTAssertTrue(message.contains("could not be read"), message)
        XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
    }
}
