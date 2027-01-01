import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the withdrawal forms say about the Core fee and about what arrives.
/// The amounts are those of protocol version 16 at 144 duffs per byte.
final class WithdrawalPayoutTextTests: XCTestCase {
    private let coreFee: UInt64 = 27_360_000
    private let minimum: UInt64 = 28_360_000

    func testShouldNameBothAmountsOfTheSmallestWithdrawal() {
        let payout = WithdrawalPayout(coreFee: coreFee, payout: 1_000_000)
        XCTAssertNil(WithdrawalPayoutText.problem(amount: minimum, payout: payout, minimum: minimum))
        XCTAssertEqual(
            WithdrawalPayoutText.submitted(amount: minimum, payout: payout),
            "Withdrawal submitted. Withdrawn: 0.0002836 DASH. Core fee: 0.0002736 DASH. "
                + "Arrives at the address: 0.00001 DASH.")
    }

    func testShouldNameBothAmountsOfAUsualWithdrawal() {
        let payout = WithdrawalPayout(coreFee: coreFee, payout: 972_640_000)
        XCTAssertNil(
            WithdrawalPayoutText.problem(amount: 1_000_000_000, payout: payout, minimum: minimum))
        XCTAssertEqual(
            WithdrawalPayoutText.submitted(amount: 1_000_000_000, payout: payout),
            "Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. "
                + "Arrives at the address: 0.0097264 DASH.")
    }

    func testShouldSayWhyAnAmountIsTooSmall() {
        let nothing = WithdrawalPayout(coreFee: coreFee, payout: 0)
        XCTAssertEqual(
            WithdrawalPayoutText.problem(amount: 27_000_000, payout: nothing, minimum: minimum),
            "The smallest withdrawal is 0.0002836 DASH. It includes the Core fee of 0.0002736 DASH.")
        XCTAssertEqual(
            WithdrawalPayoutText.problem(amount: 27_000_000, payout: nothing, minimum: nil),
            "The amount does not cover the Core fee of 0.0002736 DASH.")
        // Covers the fee, but leaves less than Platform pays out.
        XCTAssertNotNil(
            WithdrawalPayoutText.problem(
                amount: minimum - 1, payout: WithdrawalPayout(coreFee: coreFee, payout: 999_000),
                minimum: minimum))
    }

    func testShouldStillNameTheAmountWithoutAPayout() {
        XCTAssertEqual(
            WithdrawalPayoutText.submitted(amount: 1_000_000_000, payout: nil),
            "Withdrawal submitted. Withdrawn: 0.01 DASH.")
    }

    func testShouldNameTheRateTheFeeIsPaidAt() {
        XCTAssertEqual(
            WithdrawalPayoutText.coreFeeNote(coreFeePerByte: 144),
            "From protocol version 14 the Core fee at 144 duffs/byte comes out of the amount.")
    }
}
