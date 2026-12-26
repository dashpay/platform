import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the DashPay tab says of reading contact requests through a key exchange
/// (protocol version 16). Rust reads them; the app only words the outcome.
@MainActor
final class KeyExchangeContactRequestsTests: XCTestCase {
    func testShouldStayQuietWhenTheNetworkHasNoKeyExchangesYet() {
        XCTAssertNil(KeyExchangeContactRefreshNotice.notice(
            for: PlatformWalletError.protocolVersionNotActive("needs protocol version 16")))
    }

    func testShouldSayWhyAReadFailed() {
        let error = PlatformWalletError.walletOperation("no node answered")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(for: error),
            "Contact requests could not be read: \(error.localizedDescription)")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                for: PlatformWalletError.sdkPinnedBelowProtocolVersion("pinned")),
            ContactRequestSubmissionOutcome.sdkPinnedMessage)
    }

    func testShouldTellTheUserOnlyWhatTheyCanActOn() {
        XCTAssertNil(KeyExchangeContactRefreshNotice.notice(
            secureStoreLocked: false, unpersistedIdentityCount: 0, isComplete: true))
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: false, unpersistedIdentityCount: 1, isComplete: false),
            "Contact requests for 1 identity were read but not saved. Pull to refresh again.")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: true, unpersistedIdentityCount: 1, isComplete: false),
            KeyExchangeContactRefreshNotice.secureStoreLockedMessage)
    }

    /// Rust left some for later and names no reason the user can act on: said
    /// all the same, or an empty list would read as "there are none".
    func testShouldSayThatAReadLeftSomeForLater() {
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: false, unpersistedIdentityCount: 0, isComplete: false),
            KeyExchangeContactRefreshNotice.notCompleteMessage)
        XCTAssertEqual(
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount: 0, isComplete: false),
            KeyExchangeContactRefreshNotice.notCompleteMessage)
    }

    // MARK: - How far the requests were read

    /// The list is empty until the first read ended, which takes a while: it
    /// says so, and "none" only after a read that went to the end.
    func testShouldCallAListCompleteOnlyAfterAReadToTheEnd() async {
        let reads = ContactRequestReads()
        XCTAssertEqual(reads.state(of: "a"), .notRead)
        await reads.read(for: ["a"]) {
            XCTAssertEqual(reads.state(of: "a"), .reading)
            return "some are missing"
        }
        XCTAssertEqual(reads.state(of: "a"), .incomplete("some are missing"))
        await reads.read(for: ["a"]) { nil }
        XCTAssertEqual(reads.state(of: "a"), .complete)
        XCTAssertEqual(reads.state(of: "b"), .notRead, "another identity's list")

        // Another read starts while one runs, and the first one ends
        await reads.read(for: ["a"]) {
            await reads.read(for: ["a"]) { nil }
            XCTAssertEqual(reads.state(of: "a"), .reading, "one still runs")
            return nil
        }
        XCTAssertEqual(reads.state(of: "a"), .complete)
    }

    func testShouldNeverLeaveAnEmptyListWithoutAWordOrAControl() {
        typealias State = ContactRequestReads.State
        for state in [State.notRead, .reading, .incomplete("why")] {
            XCTAssertNotNil(state.text(isListEmpty: true), "\(state)")
        }
        XCTAssertNil(State.complete.text(isListEmpty: true), "the list says that there are none")
        XCTAssertEqual(State.notRead.control(isListEmpty: true), "Read now")
        for isListEmpty in [true, false] {
            XCTAssertEqual(State.incomplete("why").text(isListEmpty: isListEmpty), "why")
            XCTAssertEqual(State.incomplete("why").control(isListEmpty: isListEmpty), "Read again")
        }
        XCTAssertNil(State.notRead.text(isListEmpty: false), "stored rows are shown as before")
    }
}
