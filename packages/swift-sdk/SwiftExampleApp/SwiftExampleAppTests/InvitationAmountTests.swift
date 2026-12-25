import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the claim sheet says about an invitation's amount: the warning follows
/// Rust's check, and nothing is claimed about an amount that was not read.
final class InvitationAmountTests: XCTestCase {
    private func loaded(_ duffs: UInt64, mayBeTooSmall: Bool) -> InvitationAmount {
        .loaded(duffs: duffs, check: .init(estimatedDuffs: 696_739, mayBeTooSmall: mayBeTooSmall))
    }

    func testShouldWarnOnlyWhenRustSaysTheInvitationMayBeTooSmall() throws {
        let small = loaded(480_000, mayBeTooSmall: true)
        XCTAssertEqual(small.text, "0.0048 DASH")
        let warning = try XCTUnwrap(small.warning)
        XCTAssertTrue(warning.contains("0.00696739 DASH"), warning)
        XCTAssertTrue(warning.contains("You can still try"), warning)
        XCTAssertTrue(
            warning.contains("If Platform refuses because the amount is too small, this attempt will not consume the invitation."),
            warning)

        XCTAssertNil(loaded(3_000_000, mayBeTooSmall: false).warning)
    }

    func testShouldNotWarnAboutAnAmountThatIsNotKnownOrChecked() {
        for amount in [InvitationAmount.loading, .unavailable, .loaded(duffs: 1, check: nil)] {
            XCTAssertNil(amount.warning)
        }
    }

    func testShouldNameBothAmountsOfARefusedClaim() {
        XCTAssertEqual(
            InvitationAmount.refusal(amountDuffs: 300_000, requiredDuffs: 465_677),
            "This invitation holds 0.003 DASH, but a new identity needs 0.00465677 DASH. "
                + "This attempt did not consume the invitation. Ask the sender for a larger invitation."
        )
    }
}
