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

    /// Rust lists none for it. Its record stays, as the wallet can be added again and pay
    /// a second time, so the confirmation says that and never that it is removed. Also
    /// where the pending operations could not be read.
    func testShouldSayThatTheRecordOfAShieldedTransferStays() async {
        let walletId = Data(repeating: 1, count: 32)
        let transfers = ShieldedTransfers()
        func assertSaid(_ isSaid: Bool, of walletId: Data, _ state: String) {
            for (listed, operations) in [(0, nil), (2, "has 2 pending operations "), (nil, "could not be read")]
                as [(Int?, String?)] {
                let message = WalletInfoView.deleteWalletMessage(
                    openPendingOperations: listed, shieldedTransferOf: walletId, in: transfers)
                XCTAssertEqual(message.contains("shielded transfer"), isSaid, "\(state): \(message)")
                XCTAssertEqual(
                    message.contains("This device keeps its amount, recipient and time: if you add the wallet "
                        + "again, it sends no other shielded transfer until you release this one."), isSaid, state)
                if let operations {
                    XCTAssertTrue(message.contains(operations), message)
                } else {
                    XCTAssertFalse(message.contains("only removes the records"), message)
                }
            }
        }
        assertSaid(false, of: walletId, "none")

        let record = ShieldedTransferRecord(credits: 1, recipient: "bob", address: "tdash1x", startedAt: .now)
        _ = try? await transfers.run(record, from: walletId) {
            assertSaid(true, of: walletId, "running")
            throw PlatformWalletError.walletOperation("x", payment: .maybeSent)
        }
        assertSaid(true, of: walletId, "held")
        assertSaid(false, of: Data(repeating: 2, count: 32), "another wallet")
        transfers.release(walletId)
        assertSaid(false, of: walletId, "released")
    }

    func testShouldKeepTheWarningWhenThePendingOperationsCouldNotBeRead() {
        let message = WalletInfoView.deleteWalletMessage(openPendingOperations: nil)
        XCTAssertTrue(message.contains("cannot be undone"), message)
        XCTAssertTrue(message.contains("could not be read"), message)
        XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
    }
}
