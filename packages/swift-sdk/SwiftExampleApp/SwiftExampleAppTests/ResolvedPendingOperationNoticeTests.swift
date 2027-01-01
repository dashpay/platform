import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the app tells the user once an operation whose outcome was not
/// known is settled in the background.
///
/// On the main actor: the notices are static functions of a `View`, and
/// the iOS 18.5 SDK refuses a call to them from anywhere else.
@MainActor
final class ResolvedPendingOperationNoticeTests: XCTestCase {

    private func operation(
        _ status: PendingOperationStatus,
        kind: PendingOperationKind = .unknown(tag: 9)
    ) -> PendingOperation {
        PendingOperation(
            id: Data(repeating: 1, count: 16),
            walletId: Data(repeating: 2, count: 32),
            kind: kind,
            status: status,
            isOpen: false,
            outcomeApplied: true,
            isStalled: false,
            canAbandon: false,
            createdAt: Date(timeIntervalSince1970: 1_800_000_000),
            lastAttemptAt: nil,
            closedAt: Date(timeIntervalSince1970: 1_800_000_060),
            rebroadcasts: 0
        )
    }

    func testShouldTellTheUserAnExecutedOperationMustNotBeSentAgain() throws {
        let notice = try XCTUnwrap(
            PendingOperationsView.resolvedNotice(operation(.landed(height: 77))))
        XCTAssertTrue(notice.contains("executed by block 77"), notice)
        XCTAssertTrue(notice.contains("do not send it again"), notice)
    }

    func testShouldNameAWithdrawalAndItsIdentityInItsNotice() throws {
        let identityId = Data(repeating: 5, count: 32)
        let withdrawal = PendingOperationKind.identityCreditWithdrawal(identityId: identityId)

        let label = PendingOperationsView.kindLabel(withdrawal)
        XCTAssertTrue(label.hasPrefix("Identity credit withdrawal"), label)
        XCTAssertTrue(label.contains(String(identityId.toBase58String().prefix(8))), label)
        XCTAssertNotEqual(
            label,
            PendingOperationsView.kindLabel(.identityTopUpFromAddresses(identityId: identityId)))
        let notice = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.landed(height: 77), kind: withdrawal)))
        XCTAssertTrue(notice.hasPrefix(label), notice)
        XCTAssertTrue(notice.contains("do not send it again"), notice)
    }

    /// What is left of a top-up from an asset lock is the lock: it is resumed, not sent again.
    func testShouldSayWhereTheAssetLockOfATopUpIsLeft() throws {
        let identityId = Data(repeating: 5, count: 32)
        let topUp = PendingOperationKind.identityTopUpFromAssetLock(identityId: identityId)

        let label = PendingOperationsView.kindLabel(topUp)
        XCTAssertEqual(
            label, "Identity top-up from asset lock → \(identityId.toBase58String().prefix(8))…")
        let executed = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.landed(height: 77), kind: topUp)))
        XCTAssertTrue(executed.hasPrefix(label), executed)
        XCTAssertTrue(executed.contains("do not send it again"), executed)
        let never = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.cannotLand, kind: topUp)))
        XCTAssertTrue(never.hasPrefix(label), never)
        XCTAssertFalse(never.contains("sent again"), never)
        let unclear = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.unattributed(height: 9), kind: topUp)))
        XCTAssertTrue(unclear.hasPrefix(label), unclear)
        XCTAssertTrue(unclear.contains("could not be confirmed"), unclear)
        XCTAssertTrue(unclear.contains("Check the identity's balance"), unclear)
        XCTAssertTrue(
            unclear.contains("the asset lock is still listed among the unfinished ones"), unclear)
        XCTAssertFalse(unclear.contains("block 9"), unclear)
        let status = PendingOperationsView.statusLabel(
            operation(.unattributed(height: 9), kind: topUp))
        XCTAssertEqual(status, "Could not be confirmed")
    }

    func testShouldNameTheRecipientAndTheSenderOfACreditTransferInItsNotice() throws {
        let sender = Data(repeating: 5, count: 32)
        let recipient = Data(repeating: 6, count: 32)
        let transfer = PendingOperationKind.identityCreditTransfer(
            identityId: sender, recipientId: recipient)

        let label = PendingOperationsView.kindLabel(transfer)
        XCTAssertEqual(
            label,
            "Identity credit transfer → \(recipient.toBase58String().prefix(8))… "
                + "(from \(sender.toBase58String().prefix(8))…)")
        let notice = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.cannotLand, kind: transfer)))
        XCTAssertTrue(notice.hasPrefix(label), notice)
        XCTAssertTrue(notice.contains("can be sent again"), notice)
    }

    func testShouldNameTheSenderOfACreditTransferToAddressesInItsNotice() throws {
        let sender = Data(repeating: 5, count: 32)
        let transfer = PendingOperationKind.identityCreditTransferToAddresses(identityId: sender)

        let label = PendingOperationsView.kindLabel(transfer)
        XCTAssertEqual(
            label,
            "Identity credit transfer to Platform address ← "
                + "\(sender.toBase58String().prefix(8))…")
        let notice = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.cannotLand, kind: transfer)))
        XCTAssertTrue(notice.hasPrefix(label), notice)
        XCTAssertTrue(notice.contains("can be sent again"), notice)
    }

    func testShouldNameASpendFromPlatformAddressesInItsNotice() throws {
        let names: [(PendingOperationKind, String)] = [
            (.platformAddressTransfer, "Platform address transfer"),
            (.platformAddressWithdrawal, "Platform address withdrawal to Core"),
            (.shieldFromAddresses, "Shield from Platform addresses"),
        ]
        for (kind, name) in names {
            let notice = try XCTUnwrap(PendingOperationsView.resolvedNotice(
                operation(.landed(height: 9), kind: kind)))

            XCTAssertTrue(notice.hasPrefix("\(name) executed by block 9."), notice)
            XCTAssertTrue(notice.contains("do not send it again"), notice)
        }
    }

    func testShouldNameTheIdentityOfAShieldInItsNotice() throws {
        let identityId = Data(repeating: 5, count: 32)
        let shield = PendingOperationKind.shieldFromIdentity(identityId: identityId)

        let label = PendingOperationsView.kindLabel(shield)
        XCTAssertEqual(label, "Shield from identity ← \(identityId.toBase58String().prefix(8))…")
        let executed = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.landed(height: 77), kind: shield)))
        XCTAssertTrue(executed.hasPrefix(label), executed)
        XCTAssertTrue(executed.contains("do not send it again"), executed)
        let never = try XCTUnwrap(PendingOperationsView.resolvedNotice(
            operation(.cannotLand, kind: shield)))
        XCTAssertTrue(never.hasPrefix(label), never)
        XCTAssertTrue(never.contains("can be sent again"), never)
    }

    /// One text for every kind: it names what any operation may hold.
    func testShouldWarnThatStoppingIsNotACancelWhateverTheOperationHolds() {
        let warning = PendingOperationsView.abandonWarning
        XCTAssertTrue(warning.contains("This is not a cancel"), warning)
        XCTAssertTrue(warning.contains("the addresses or the identity it spends from"), warning)
        XCTAssertTrue(warning.contains("the asset lock that pays for it"), warning)
        XCTAssertTrue(warning.contains("you would pay twice"), warning)
    }

    func testShouldSayWhatBecameOfAnOperationThatDidNotGoThrough() throws {
        let failed = try XCTUnwrap(
            PendingOperationsView.resolvedNotice(operation(.failedPaid(height: 5, code: 10513))))
        XCTAssertTrue(failed.contains("failed at block 5 (code 10513)"), failed)
        let never = try XCTUnwrap(PendingOperationsView.resolvedNotice(operation(.cannotLand)))
        XCTAssertTrue(never.contains("can be sent again"), never)
        let unclear = try XCTUnwrap(
            PendingOperationsView.resolvedNotice(operation(.unattributed(height: 9))))
        XCTAssertTrue(unclear.contains("Check the balance before sending it again"), unclear)
    }

    func testShouldNotAnnounceWhatIsNotSettledOrWhatTheUserStoppedThemselves() {
        for status in [PendingOperationStatus.recorded, .dispatched, .abandoned, .unreadable] {
            XCTAssertNil(PendingOperationsView.resolvedNotice(operation(status)), "\(status)")
        }
    }

    func testShouldNotSayTheWalletKeepsLookingForAnOperationItCannotRead() {
        let note = PendingOperationsView.openNote(operation(.unreadable))
        XCTAssertTrue(note.contains("is not looking for its outcome"), note)
        XCTAssertFalse(note.contains("keeps looking"), note)
        XCTAssertTrue(PendingOperationsView.openNote(operation(.dispatched)).contains("keeps looking"))
    }
}
