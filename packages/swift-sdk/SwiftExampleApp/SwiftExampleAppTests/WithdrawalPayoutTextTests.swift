import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the withdrawal forms say about the Core fee and about what arrives.
/// The amounts are those of protocol version 16 at 144 duffs per byte.
final class WithdrawalPayoutTextTests: XCTestCase {
    private let coreFee: UInt64 = 27_360_000
    private let minimum: UInt64 = 28_360_000

    private func payout(_ credits: UInt64) -> WithdrawalPayout {
        WithdrawalPayout(coreFee: coreFee, payout: credits, minimum: minimum)
    }

    func testShouldNameBothAmountsOfTheSmallestWithdrawal() {
        XCTAssertNil(WithdrawalPayoutText.problem(amount: minimum, payout: payout(1_000_000)))
        XCTAssertEqual(
            WithdrawalPayoutText.submitted(amount: minimum, payout: payout(1_000_000)),
            "Withdrawal submitted. Withdrawn: 0.0002836 DASH. Core fee: 0.0002736 DASH. "
                + "Arrives at the address: 0.00001 DASH.")
    }

    func testShouldNameBothAmountsOfAUsualWithdrawal() {
        XCTAssertNil(
            WithdrawalPayoutText.problem(amount: 1_000_000_000, payout: payout(972_640_000)))
        XCTAssertEqual(
            WithdrawalPayoutText.submitted(amount: 1_000_000_000, payout: payout(972_640_000)),
            "Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. "
                + "Arrives at the address: 0.0097264 DASH.")
    }

    func testShouldSayThatAnAmountIsTooSmall() {
        // The second covers the fee, and is still below what Platform accepts.
        for (amount, arrives) in [(27_000_000, 0), (28_000_000, 640_000)] as [(UInt64, UInt64)] {
            XCTAssertEqual(
                WithdrawalPayoutText.problem(amount: amount, payout: payout(arrives)),
                "The smallest withdrawal is 0.0002836 DASH. "
                    + "It includes the Core fee of 0.0002736 DASH.")
        }
    }

    func testShouldNameNoFeeWhereNoneComesOutOfTheAmount() {
        let whole = WithdrawalPayout(coreFee: 0, payout: 999_000, minimum: 1_000_000)
        XCTAssertEqual(
            WithdrawalPayoutText.problem(amount: 999_999, payout: whole),
            "The smallest withdrawal is 0.00001 DASH.")
        XCTAssertNil(WithdrawalPayoutText.problem(amount: 1_000_000, payout: whole))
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
