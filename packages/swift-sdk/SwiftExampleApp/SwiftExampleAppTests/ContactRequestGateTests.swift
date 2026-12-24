import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The gate in front of a DashPay contact request send or accept, without a
/// network: it follows Rust's answer alone, stops the action when the
/// network no longer takes the request or could not be asked, and the views
/// show its notice as a plain failure with nothing pending.
final class ContactRequestGateTests: XCTestCase {
    private struct ReadFailed: Error {}

    func testShouldLetTheActionGoOnWhereTheNetworkTakesTheRequest() {
        let answer = ContactRequestGate.answer(from: .success(true))
        XCTAssertEqual(answer, .open)
        XCTAssertNil(ContactRequestGate.refusal(for: answer))
    }

    func testShouldStopTheActionWhereTheNetworkNoLongerTakesTheRequest() {
        let answer = ContactRequestGate.answer(from: .success(false))
        XCTAssertEqual(answer, .closed)
        XCTAssertEqual(ContactRequestGate.refusal(for: answer), .closed)
        XCTAssertEqual(ContactRequestGate.Refusal.closed.localizedDescription, ContactRequestGate.closedNotice)
    }

    /// An unanswered question is not a yes: nothing is signed.
    func testShouldStopTheActionWhenTheNetworkCouldNotBeAsked() {
        let answer = ContactRequestGate.answer(from: .failure(ReadFailed()))
        XCTAssertEqual(answer, .notChecked)
        XCTAssertEqual(ContactRequestGate.refusal(for: answer), .notChecked)
        XCTAssertEqual(
            ContactRequestGate.Refusal.notChecked.localizedDescription, ContactRequestGate.notCheckedNotice)
    }

    func testShouldShowTheGatesRefusalAsAFailureWithNothingPending() {
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(ContactRequestGate.Refusal.closed),
            .failed(ContactRequestGate.closedNotice))
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(ContactRequestGate.Refusal.notChecked),
            .failed(ContactRequestGate.notCheckedNotice))
    }

    /// Code 118: the wallet's own check refused before signing. It reads as
    /// the gate's notice, not as Rust's developer text.
    func testShouldShowTheWalletsClosedDocumentTypeRefusalAsTheClosedNotice() {
        let error = PlatformWalletError.documentTypeClosedToNewDocuments(
            "document type contactRequest takes no new documents",
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(error), .failed(ContactRequestGate.closedNotice))
    }

    /// The class still wins: a closed-type error Rust classed as maybe sent
    /// is kept pending, never shown as a plain failure.
    func testShouldKeepAClosedTypeErrorPendingWhenRustSaysItMayHaveBeenSent() {
        let error = PlatformWalletError.documentTypeClosedToNewDocuments("raw", payment: .maybeSent)
        XCTAssertEqual(ContactRequestSubmissionOutcome.of(error), .mayHaveGoneThrough)
    }
}
