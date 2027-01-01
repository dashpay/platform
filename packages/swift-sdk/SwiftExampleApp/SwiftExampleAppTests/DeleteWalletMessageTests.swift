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

    /// Rust lists none for it among the pending operations. The wallet keeps its record
    /// through the removal, and holds itself by it when it is added again, so the
    /// confirmation says that, from the wallet's own read, and never that the record is
    /// removed. Also where the pending operations could not be read.
    func testShouldSayThatTheWalletStaysHeldByAShieldedTransfer() {
        let transfer = UnresolvedShieldedTransfer(
            accountIndex: 0, activityId: Data(repeating: 7, count: 32), recipient: nil, amount: 1, fee: nil,
            startedAtMs: nil, rebroadcasts: 0)
        let staysHeld = "the wallet keeps its record of it: if you add the wallet again from its recovery "
            + "phrase, it stays held, and sends no other shielded transfer until a shielded sync settles this "
            + "one or you release it."
        func message(_ hold: ShieldedTransferHold?, operations: Int?) -> String {
            WalletInfoView.deleteWalletMessage(openPendingOperations: operations, shieldedTransferHold: hold)
        }
        for (listed, operations) in [(0, nil), (2, "has 2 pending operations "), (nil, "could not be read")]
            as [(Int?, String?)] {
            let none = message(ShieldedTransferHold(transfers: [], unreadable: false), operations: listed)
            XCTAssertFalse(none.contains("shielded"), none)

            let held = message(ShieldedTransferHold(transfers: [transfer], unreadable: false), operations: listed)
            XCTAssertTrue(held.contains("A shielded transfer of this wallet is not settled"), held)
            XCTAssertTrue(held.contains("Deleting the wallet does not cancel it"), held)
            XCTAssertTrue(held.hasSuffix(staysHeld), held)
            XCTAssertFalse(held.contains("This device keeps"), "the app keeps nothing of its own")

            // Not read is not none: the warning stays
            let notRead = message(nil, operations: listed)
            XCTAssertTrue(notRead.contains("could not be read. One that is may already have gone through"), notRead)
            XCTAssertTrue(notRead.hasSuffix(staysHeld), notRead)

            for text in [none, held, notRead] {
                if let operations {
                    XCTAssertTrue(text.contains(operations), text)
                } else {
                    XCTAssertFalse(text.contains("only removes the records"), text)
                }
            }
        }
    }

    /// During the update alone, and only where the wallet could not be read: the file an
    /// earlier version of the app left stays on the device through a deletion.
    func testShouldSayThatTheRecordOfAnEarlierVersionStays() {
        let message = WalletInfoView.deleteWalletMessage(
            openPendingOperations: 0, shieldedTransferHold: nil, heldByEarlierVersion: true)
        XCTAssertTrue(message.contains("An earlier version of this app recorded a shielded transfer"), message)
        XCTAssertTrue(
            message.contains("it sends no other shielded transfer until the wallet's own record of it has "
                + "been read."), message)
        XCTAssertTrue(message.contains("could not be read"), message)
        XCTAssertFalse(
            WalletInfoView.deleteWalletMessage(openPendingOperations: 0).contains("earlier version"))
    }

    /// The wallet keeps a saved spend that it cannot read through a removal too. No sync
    /// settles that one, so only the user's release is named as its end.
    func testShouldSayThatTheWalletStaysHeldByASavedSpendThatCannotBeRead() {
        let message = WalletInfoView.deleteWalletMessage(
            openPendingOperations: 0, shieldedTransferHold: ShieldedTransferHold(transfers: [], unreadable: true))
        XCTAssertTrue(message.contains("A saved shielded spend of this wallet cannot be read"), message)
        XCTAssertTrue(message.contains("Deleting the wallet does not cancel it"), message)
        XCTAssertTrue(
            message.hasSuffix("it stays held, and sends no other shielded transfer until you release it."),
            message)
        XCTAssertFalse(message.contains("a shielded sync settles"), message)
    }

    func testShouldKeepTheWarningWhenThePendingOperationsCouldNotBeRead() {
        let message = WalletInfoView.deleteWalletMessage(openPendingOperations: nil)
        XCTAssertTrue(message.contains("cannot be undone"), message)
        XCTAssertTrue(message.contains("could not be read"), message)
        XCTAssertTrue(message.contains("may already have executed or may still execute"), message)
    }
}
