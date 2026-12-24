import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// How the C results of the app transition calls are read. No wallet handle, no network.
final class AppTransitionTests: XCTestCase {
    private func withMessage<T>(_ text: String, _ body: (UnsafeMutablePointer<CChar>) throws -> T) rethrows -> T {
        let message = strdup(text)!
        defer { free(message) }
        return try body(message)
    }

    private func refusal(_ status: UInt32, message: UnsafeMutablePointer<CChar>) -> AppTransitionRefusalFFI {
        var ffi = AppTransitionRefusalFFI()
        ffi.status = UInt8(status)
        ffi.message = message
        ffi.owner_id.0 = 5
        ffi.current_key_id = 2
        return ffi
    }

    func testShouldReadEachRefusalStatus() throws {
        XCTAssertNil(try AppTransitionError(ffi: AppTransitionRefusalFFI()))
        let expected: [(UInt32, AppTransitionError)] = [
            (UInt32(APP_TRANSITION_STATUS_UNSUPPORTED), .unsupported(message: "why")),
            (UInt32(APP_TRANSITION_STATUS_INVALID), .invalid(message: "why")),
            (UInt32(APP_TRANSITION_STATUS_NOT_HELD), .notHeld(ownerId: Data([5] + [UInt8](repeating: 0, count: 31)))),
            (UInt32(APP_TRANSITION_STATUS_NO_ELIGIBLE_KEY), .noEligibleKey),
            (UInt32(APP_TRANSITION_STATUS_KEY_CHANGED), .keyChanged(currentKeyId: 2)),
            (UInt32(APP_TRANSITION_STATUS_READ_FAILED), .readFailed(message: "why")),
            (UInt32(APP_TRANSITION_STATUS_SIGNING_FAILED), .signingFailed(message: "why")),
        ]
        try withMessage("why") { message in
            for (status, error) in expected {
                XCTAssertEqual(try AppTransitionError(ffi: refusal(status, message: message)), error)
            }
            XCTAssertThrowsError(try AppTransitionError(ffi: refusal(200, message: message)))
        }
    }

    func testShouldReadEachOutcomeAndAnUnknownOneAsPending() {
        withMessage("why") { message in
            func outcome(_ code: UInt32) -> AppTransitionOutcome {
                AppTransitionOutcome(ffi: AppTransitionOutcomeFFI(outcome: UInt8(code), message: message))
            }
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_CONFIRMED)), .confirmed)
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_PENDING)), .pending)
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_NOT_SENT)), .notSent)
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_STALE)), .stale)
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_INSUFFICIENT_CREDITS)), .insufficientCredits)
            XCTAssertEqual(outcome(UInt32(APP_TRANSITION_OUTCOME_REJECTED)), .rejected(message: "why"))
            XCTAssertEqual(outcome(200), .pending)
        }
    }

    func testShouldReadAReviewWithItsSigningKeyAndSummary() throws {
        try withMessage("MasternodeVote") { kindName in
            var ffi = AppTransitionReviewFFI()
            ffi.owner_id.0 = 7
            ffi.transition_hash.31 = 8
            ffi.key_id = 4
            ffi.key_purpose = KeyPurpose.transfer.rawValue
            ffi.key_security_level = SecurityLevel.critical.rawValue
            ffi.key_type = KeyType.ecdsaHash160.rawValue
            ffi.summary.kind = UInt8(PARSED_STATE_TRANSITION_KIND_OTHER)
            ffi.summary.kind_name = kindName

            let review = try AppTransitionReview(ffi: ffi)

            XCTAssertEqual(review.ownerId, Data([7] + [UInt8](repeating: 0, count: 31)))
            XCTAssertEqual(review.transitionHash, Data([UInt8](repeating: 0, count: 31) + [8]))
            XCTAssertEqual(
                review.signingKey,
                AppTransitionSigningKey(
                    id: 4, purpose: .transfer, securityLevel: .critical, keyType: .ecdsaHash160
                )
            )
            XCTAssertEqual(review.summary.kindName, "MasternodeVote")
            XCTAssertEqual(review.summary.kind, .other)

            ffi.key_purpose = 200
            XCTAssertThrowsError(try AppTransitionReview(ffi: ffi))
        }
    }
}
