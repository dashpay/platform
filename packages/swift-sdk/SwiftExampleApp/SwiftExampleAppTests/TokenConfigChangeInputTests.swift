import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the mint destination, main control group and permissions forms turn their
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

    func testShouldSubmitTheItemForEachSideOfARule() {
        XCTAssertEqual(
            TokenUpdateActionTakersActionView.change(
                setting: .freeze, side: .performers, kind: .contractOwner,
                identityText: "", groupText: ""
            ),
            .actionTakers(.freeze, .contractOwner)
        )
        XCTAssertEqual(
            TokenUpdateActionTakersActionView.change(
                setting: .freeze, side: .administrators, kind: .noOne,
                identityText: "", groupText: ""
            ),
            .actionTakers(.freezeAdminGroup, .noOne)
        )
        XCTAssertEqual(
            TokenUpdateActionTakersActionView.change(
                setting: .maxSupply, side: .performers, kind: .mainGroup,
                identityText: "", groupText: ""
            ),
            .actionTakers(.maxSupplyControlGroup, .mainGroup)
        )
    }

    /// Every setting and side reaches its own item, so the 13 settings cover
    /// all 26 rule items.
    func testShouldReachEveryRuleItemFromASettingAndASide() {
        var reached: [TokenConfigRuleItem] = []
        for setting in TokenRuleSetting.allCases {
            for side in TokenRuleSide.allCases {
                reached.append(setting.item(side))
            }
        }
        XCTAssertEqual(reached, TokenConfigRuleItem.allCases)
    }

    func testShouldSubmitTheIdentityOrGroupThePermissionFieldsName() {
        let identityId = Data(repeating: 7, count: 32)
        XCTAssertEqual(
            TokenUpdateActionTakersActionView.change(
                setting: .manualMinting, side: .performers, kind: .identity,
                identityText: " \(identityId.toBase58String())\n", groupText: "3"
            ),
            .actionTakers(.manualMinting, .identity(identityId))
        )
        XCTAssertEqual(
            TokenUpdateActionTakersActionView.change(
                setting: .manualMinting, side: .administrators, kind: .group,
                identityText: "ignored", groupText: " 3 "
            ),
            .actionTakers(.manualMintingAdminGroup, .group(position: 3))
        )
    }

    func testShouldSubmitNothingWhileThePermissionFieldIsNotAnIdentityOrGroup() {
        for identityText in ["", "not an identifier", Data(repeating: 7, count: 20).toBase58String()] {
            XCTAssertNil(
                TokenUpdateActionTakersActionView.change(
                    setting: .freeze, side: .performers, kind: .identity,
                    identityText: identityText, groupText: "3"
                ),
                identityText
            )
        }
        for groupText in ["", "group", "-1", "65536"] {
            XCTAssertNil(
                TokenUpdateActionTakersActionView.change(
                    setting: .freeze, side: .performers, kind: .group,
                    identityText: "", groupText: groupText
                ),
                groupText
            )
        }
    }
}
