import XCTest
@testable import SwiftExampleApp

/// The create-invitation amount check: Rust's minimum, and no figure in its
/// place while it is not known.
final class InvitationMinimumTests: XCTestCase {
    private let maximum: UInt64 = 26_000_000

    func testShouldTakeAnAmountFromRustsMinimumToTheMaximum() {
        let minimum = InvitationMinimum.loaded(duffs: 696_739)
        XCTAssertNil(minimum.acceptedDuffs(text: "0.003", maximumDuffs: maximum))
        XCTAssertNil(minimum.acceptedDuffs(text: "0.0069673", maximumDuffs: maximum))
        XCTAssertEqual(minimum.acceptedDuffs(text: "0.00696739", maximumDuffs: maximum), 696_739)
        XCTAssertEqual(minimum.acceptedDuffs(text: "0,03", maximumDuffs: maximum), 3_000_000)
        XCTAssertEqual(minimum.acceptedDuffs(text: "0.26", maximumDuffs: maximum), maximum)
        XCTAssertNil(minimum.acceptedDuffs(text: "0.26000001", maximumDuffs: maximum))
    }

    func testShouldTakeNoAmountThatIsNotAPositiveNumber() {
        let minimum = InvitationMinimum.loaded(duffs: 0)
        for text in ["", "abc", "0", "-1", "nan", "inf"] {
            XCTAssertNil(minimum.acceptedDuffs(text: text, maximumDuffs: maximum), text)
        }
    }

    func testShouldTakeNoAmountWhileTheMinimumIsNotKnown() {
        for minimum in [InvitationMinimum.loading, .failed(message: "offline")] {
            XCTAssertNil(minimum.acceptedDuffs(text: "0.03", maximumDuffs: maximum))
        }
    }
}
