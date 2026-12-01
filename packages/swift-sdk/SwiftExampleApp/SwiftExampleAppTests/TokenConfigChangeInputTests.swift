import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the mint destination and main control group forms turn their
/// controls into: the `TokenConfigChange` they submit, or nil while the
/// text field does not hold a value of the item's type.
final class TokenConfigChangeInputTests: XCTestCase {
    func testShouldSubmitTheIdentityTheMintDestinationFieldNames() {
        let identityId = Data(repeating: 7, count: 32)
        XCTAssertEqual(
            TokenUpdateNewTokensDestinationActionView.change(
                removeDestination: false,
                destinationText: "  \(identityId.toBase58String())\n"
            ),
            .newTokensDestinationIdentity(identityId)
        )
    }

    func testShouldSubmitTheRemovalOfTheMintDestinationWhateverTheFieldHolds() {
        XCTAssertEqual(
            TokenUpdateNewTokensDestinationActionView.change(
                removeDestination: true,
                destinationText: "not an identifier"
            ),
            .newTokensDestinationIdentity(nil)
        )
    }

    func testShouldSubmitNothingWhileTheMintDestinationFieldIsNotAnIdentifier() {
        for text in ["", "not an identifier", "0x1234"] {
            XCTAssertNil(
                TokenUpdateNewTokensDestinationActionView.change(
                    removeDestination: false,
                    destinationText: text
                ),
                text
            )
        }
    }

    func testShouldSubmitThePositionTheMainControlGroupFieldNames() {
        XCTAssertEqual(
            TokenUpdateMainControlGroupActionView.change(removeGroup: false, positionText: " 65535 "),
            .mainControlGroup(position: 65535)
        )
        XCTAssertEqual(
            TokenUpdateMainControlGroupActionView.change(removeGroup: true, positionText: ""),
            .mainControlGroup(position: nil)
        )
    }

    func testShouldSubmitNothingWhileTheMainControlGroupFieldIsNotAPosition() {
        for text in ["", "65536", "-1", "two"] {
            XCTAssertNil(
                TokenUpdateMainControlGroupActionView.change(removeGroup: false, positionText: text),
                text
            )
        }
    }
}
