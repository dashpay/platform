import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the mint destination, main control group, permissions and conventions forms turn their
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

    func testShouldSubmitTheConventionsTheRowsAndTheDecimalsFieldHold() {
        let rows = [
            TokenLocalizationRow(
                languageCode: "en", singularForm: "Token", pluralForm: "Tokens", shouldCapitalize: true
            ),
            TokenLocalizationRow(
                languageCode: "pl", singularForm: "żeton", pluralForm: "żetony", shouldCapitalize: false
            ),
        ]
        XCTAssertEqual(
            TokenUpdateConventionsActionView.change(rows: rows, decimalsText: " 2\n"),
            .conventions(
                TokenConventions(
                    localizations: [
                        "en": TokenNameLocalization(
                            shouldCapitalize: true, singularForm: "Token", pluralForm: "Tokens"
                        ),
                        "pl": TokenNameLocalization(
                            shouldCapitalize: false, singularForm: "żeton", pluralForm: "żetony"
                        ),
                    ],
                    decimals: 2
                )
            )
        )
    }

    /// Which names and decimals a token may have is not the form's decision.
    func testShouldSubmitConventionsWithoutCheckingTheNames() {
        XCTAssertEqual(
            TokenUpdateConventionsActionView.change(rows: [], decimalsText: "255"),
            .conventions(TokenConventions(localizations: [:], decimals: 255))
        )
        XCTAssertEqual(
            TokenUpdateConventionsActionView.change(
                rows: [TokenLocalizationRow(languageCode: "de")],
                decimalsText: "0"
            ),
            .conventions(
                TokenConventions(
                    localizations: [
                        "de": TokenNameLocalization(
                            shouldCapitalize: false, singularForm: "", pluralForm: ""
                        ),
                    ],
                    decimals: 0
                )
            )
        )
    }

    /// A stored name can hold whitespace; a submission that only changes
    /// the decimals must not rewrite it.
    func testShouldSubmitTheNamesAndLanguageCodesAsTheRowsHoldThem() {
        let rows = [
            TokenLocalizationRow(languageCode: "en", singularForm: "Token ", pluralForm: " Tokens"),
            TokenLocalizationRow(languageCode: "en ", singularForm: "Coin", pluralForm: "Coins"),
        ]
        XCTAssertEqual(
            TokenUpdateConventionsActionView.change(rows: rows, decimalsText: "8"),
            .conventions(
                TokenConventions(
                    localizations: [
                        "en": TokenNameLocalization(
                            shouldCapitalize: false, singularForm: "Token ", pluralForm: " Tokens"
                        ),
                        "en ": TokenNameLocalization(
                            shouldCapitalize: false, singularForm: "Coin", pluralForm: "Coins"
                        ),
                    ],
                    decimals: 8
                )
            )
        )
    }

    func testShouldSubmitNothingWhileTheDecimalsFieldIsNotANumberFrom0To255() {
        for text in ["", "256", "-1", "eight", "1.5"] {
            XCTAssertNil(
                TokenUpdateConventionsActionView.change(rows: [], decimalsText: text),
                text
            )
        }
    }

    func testShouldSubmitNothingWhileTwoRowsNameTheSameLanguageCode() {
        let rows = [
            TokenLocalizationRow(languageCode: "en", singularForm: "Token", pluralForm: "Tokens"),
            TokenLocalizationRow(languageCode: "en", singularForm: "Coin", pluralForm: "Coins"),
        ]
        XCTAssertNil(TokenUpdateConventionsActionView.change(rows: rows, decimalsText: "8"))
    }

    func testShouldStartFromTheConventionsTheStoredContractHolds() throws {
        let json = #"{"tokens":{"0":{"conventions":{"$formatVersion":"0","localizations":{"pl":{"$formatVersion":"0","shouldCapitalize":false,"singularForm":"żeton","pluralForm":"żetony"},"en":{"$formatVersion":"0","shouldCapitalize":true,"singularForm":"Token","pluralForm":"Tokens"}},"decimals":2}}}}"#
        let contract = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
        )
        let conventions = TokenUpdateConventionsActionView.storedConventions(
            contract: contract, position: 0
        )
        XCTAssertEqual(
            conventions,
            TokenConventions(
                localizations: [
                    "en": TokenNameLocalization(
                        shouldCapitalize: true, singularForm: "Token", pluralForm: "Tokens"
                    ),
                    "pl": TokenNameLocalization(
                        shouldCapitalize: false, singularForm: "żeton", pluralForm: "żetony"
                    ),
                ],
                decimals: 2
            )
        )
        let rows = TokenUpdateConventionsActionView.rows(of: conventions)
        XCTAssertEqual(rows.map(\.languageCode), ["en", "pl"])
        XCTAssertEqual(rows.map(\.shouldCapitalize), [true, false])
        // Submitting the rows unchanged sends the conventions the contract holds.
        XCTAssertEqual(
            TokenUpdateConventionsActionView.change(rows: rows, decimalsText: "2"),
            conventions.map(TokenConfigChange.conventions)
        )
        XCTAssertEqual(
            TokenUpdateConventionsActionView.summary(of: conventions),
            "en: Token / Tokens, pl: żeton / żetony; 2 decimals"
        )
    }

    /// The form starts empty instead of from conventions it could only guess.
    func testShouldReadNoConventionsFromAContractThatDoesNotHoldThemInRsDppsForm() throws {
        XCTAssertNil(TokenUpdateConventionsActionView.storedConventions(contract: nil, position: 0))
        for json in [
            #"{}"#,
            #"{"tokens":{"1":{"conventions":{"localizations":{},"decimals":8}}}}"#,
            #"{"tokens":{"0":{}}}"#,
            #"{"tokens":{"0":{"conventions":{"localizations":{}}}}}"#,
            #"{"tokens":{"0":{"conventions":{"localizations":{},"decimals":256}}}}"#,
            #"{"tokens":{"0":{"conventions":{"localizations":{"en":{"singularForm":"Token","pluralForm":"Tokens"}},"decimals":8}}}}"#,
        ] {
            let contract = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
            )
            XCTAssertNil(
                TokenUpdateConventionsActionView.storedConventions(contract: contract, position: 0),
                json
            )
        }
        XCTAssertEqual(TokenUpdateConventionsActionView.rows(of: nil), [])
        XCTAssertEqual(TokenUpdateConventionsActionView.summary(of: nil), "Not stored")
    }
}
