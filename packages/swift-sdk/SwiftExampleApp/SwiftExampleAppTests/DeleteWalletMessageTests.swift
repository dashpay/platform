import SwiftDashSDK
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
    func testShouldCountAShieldedTransferThatRunsOrMayHaveGoneThrough() async {
        let walletId = Data(repeating: 1, count: 32)
        let transfers = ShieldedTransfers()
        func message(_ listed: Int?, of walletId: Data) -> String {
            WalletInfoView.deleteWalletMessage(
                openPendingOperations: listed, shieldedTransferOf: walletId, in: transfers)
        }
        func assertCounted(_ state: String) {
            for (listed, said) in [(0, "1 pending operation "), (2, "3 pending operations ")] {
                let message = message(listed, of: walletId)
                XCTAssertTrue(message.contains(said), "\(state): \(message)")
                XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
            }
            XCTAssertFalse(message(0, of: Data(repeating: 2, count: 32)).contains("pending operation"), state)
        }
        XCTAssertFalse(message(0, of: walletId).contains("pending operation"))

        let record = ShieldedTransferRecord(credits: 1, recipient: "bob", address: "tdash1x", startedAt: .now)
        _ = try? await transfers.run(record, from: walletId) {
            assertCounted("running")
            throw PlatformWalletError.walletOperation("x", payment: .maybeSent)
        }
        assertCounted("held")
    }

    func testShouldKeepTheWarningWhenThePendingOperationsCouldNotBeRead() {
        let message = WalletInfoView.deleteWalletMessage(openPendingOperations: nil)
        XCTAssertTrue(message.contains("cannot be undone"), message)
        XCTAssertTrue(message.contains("could not be read"), message)
        XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
    }
}
