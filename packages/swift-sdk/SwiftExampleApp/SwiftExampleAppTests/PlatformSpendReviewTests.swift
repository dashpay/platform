import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// A preflight's review permits a spend only for the request it was asked
/// for, and hands on the fee that was shown as the spend's limit.
final class PlatformSpendReviewTests: XCTestCase {
    private struct Request: Equatable {
        let accountIndex: UInt32
        let credits: UInt64
    }

    private static let request = Request(accountIndex: 0, credits: 1_000)

    private static func review(
        canSpend: Bool, fee: UInt64 = 42, reason: String? = nil
    ) -> PlatformSpendReview<Request> {
        PlatformSpendReview(request: request, canSpend: canSpend, feeCredits: fee, reason: reason)
    }

    func testShouldPassTheShownFeeAsTheLimitOfTheReviewedRequest() {
        XCTAssertEqual(Self.review(canSpend: true).feeLimit(for: Self.request), 42)
    }

    func testShouldPermitNothingForAnotherRequest() {
        let review = Self.review(canSpend: true)
        XCTAssertNil(review.feeLimit(for: Request(accountIndex: 0, credits: 1_001)))
        XCTAssertNil(review.feeLimit(for: Request(accountIndex: 1, credits: 1_000)))
        XCTAssertNil(review.feeLimit(for: nil))
    }

    func testShouldPermitNothingWhenRustRefusedTheRequest() {
        XCTAssertNil(Self.review(canSpend: false, fee: 0, reason: "too little").feeLimit(for: Self.request))
    }

    func testShouldShowRustsReasonOnlyForTheReviewedRequest() {
        let refused = Self.review(canSpend: false, reason: "too little")
        XCTAssertEqual(refused.refusal(for: Self.request, fallback: "no"), "too little")
        XCTAssertNil(refused.refusal(for: Request(accountIndex: 0, credits: 5), fallback: "no"))
        XCTAssertNil(refused.refusal(for: nil, fallback: "no"))
    }

    func testShouldFallBackWhenARefusalHasNoReason() {
        XCTAssertEqual(Self.review(canSpend: false).refusal(for: Self.request, fallback: "no"), "no")
    }

    func testShouldShowNoRefusalForARequestThatCanBeSpent() {
        XCTAssertNil(Self.review(canSpend: true).refusal(for: Self.request, fallback: "no"))
    }

    func testShouldReadAFeeAboveTheLimitFromTheErrorsCase() {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: true)
        XCTAssertTrue(PlatformSpendRefusal.isFeeAboveLimit(
            PlatformWalletError.addressFeeAboveLimit(feeCredits: 9, maxFeeCredits: 7, payment: notSent)))
        XCTAssertFalse(PlatformSpendRefusal.isFeeAboveLimit(
            PlatformWalletError.walletOperation("refused", payment: notSent)))
        XCTAssertFalse(PlatformSpendRefusal.isFeeAboveLimit(CocoaError(.fileNoSuchFile)))
    }

    func testShouldCountBothAddressTypesOfAnAccount() {
        let funds = OwnPlatformFunds.byAccount(
            classical: [(accountIndex: 0, credits: 5)],
            postQuantum: [(accountIndex: 0, credits: 7), (accountIndex: 1, credits: 3)]
        )
        XCTAssertEqual(funds[0], PlatformAccountFunds(accountIndex: 0, classical: 5, postQuantum: 7))
        XCTAssertEqual(funds[0]?.total, 12)
        // An account holding only post-quantum credits is still listed.
        XCTAssertEqual(funds[1], PlatformAccountFunds(accountIndex: 1, classical: 0, postQuantum: 3))
    }
}
