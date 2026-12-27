import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// How the contact views show the wallet's refusal of a request whose
/// DashPay document type takes no new documents (code 118). Rust makes the
/// check, before signing; the app only words it.
final class ContactRequestClosedTypeTests: XCTestCase {
    func testShouldShowTheWalletsClosedDocumentTypeRefusalAsTheClosedNotice() {
        let error = PlatformWalletError.documentTypeClosedToNewDocuments(
            "document type contactRequest takes no new documents",
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(error),
            .failed(ContactRequestSubmissionOutcome.closedToNewRequestsMessage))
    }

    /// The class still wins: a closed-type error Rust classed as maybe sent
    /// is kept pending, never shown as a plain failure.
    func testShouldKeepAClosedTypeErrorPendingWhenRustSaysItMayHaveBeenSent() {
        let error = PlatformWalletError.documentTypeClosedToNewDocuments("raw", payment: .maybeSent)
        XCTAssertEqual(ContactRequestSubmissionOutcome.of(error), .mayHaveGoneThrough)
    }
}
