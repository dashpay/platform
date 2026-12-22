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

    private func operation(_ status: PendingOperationStatus) -> PendingOperation {
        PendingOperation(
            id: Data(repeating: 1, count: 16),
            walletId: Data(repeating: 2, count: 32),
            kind: .unknown(tag: 9),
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
