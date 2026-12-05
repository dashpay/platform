import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for what `ManagedPlatformWallet.tokenUpdateConfig` sends to
/// and reads from the `rs-platform-wallet-ffi`
/// `platform_wallet_token_update_config_and_refresh` function: the change
/// item tag and payload, and the outcome JSON, decoded exactly as the wrapper
/// decodes it.
///
/// The payloads are the ones the FFI's
/// `packages/rs-platform-wallet-ffi/src/tokens/update_config.rs` tests pin.
/// No wallet handle, no network.
final class TokenConfigUpdateDecodingTests: XCTestCase {
    /// The tags must agree with the `TAG_*` constants in the FFI; any other
    /// tag is refused there.
    func testShouldEncodeTheChangeItemsAsTheFFITags() {
        XCTAssertEqual(TokenConfigChange.maxSupply(newValue: 1).ffiTag, 0)
        XCTAssertEqual(TokenConfigChange.marketplaceTradeMode(.tradeable(minFill: 1)).ffiTag, 1)
        XCTAssertEqual(TokenConfigChange.newTokensDestinationIdentity(nil).ffiTag, 2)
        XCTAssertEqual(TokenConfigChange.mintingAllowChoosingDestination(true).ffiTag, 3)
        XCTAssertEqual(TokenConfigChange.mainControlGroup(position: nil).ffiTag, 4)
        XCTAssertEqual(TokenConfigChange.minimumPoolNotesForOutgoing(1).ffiTag, 5)
        XCTAssertEqual(
            TokenConfigChange.conventions(TokenConventions(localizations: [:], decimals: 8)).ffiTag,
            32
        )
    }

    /// The payload is the one the FFI's `should_decode_conventions_under_tag_32`
    /// test decodes, character for character.
    func testShouldRenderTheConventionsPayloadInRsDppsJsonForm() {
        let conventions = TokenConventions(
            localizations: [
                "pl": TokenNameLocalization(
                    shouldCapitalize: false, singularForm: "żeton", pluralForm: "żetony"
                ),
                "en": TokenNameLocalization(
                    shouldCapitalize: true, singularForm: "Token", pluralForm: "Tokens"
                ),
            ],
            decimals: 2
        )
        XCTAssertEqual(
            TokenConfigChange.conventions(conventions).payloadJSON(),
            #"{"conventions":{"$formatVersion":"0","decimals":2,"localizations":{"en":{"$formatVersion":"0","pluralForm":"Tokens","shouldCapitalize":true,"singularForm":"Token"},"pl":{"$formatVersion":"0","pluralForm":"żetony","shouldCapitalize":false,"singularForm":"żeton"}}}}"#
        )
    }

    /// A name is JSON text whatever the user typed into it.
    func testShouldEscapeTheNamesOfTheConventionsPayload() throws {
        let singular = #"a "quoted" \ name / with"# + "\na line break"
        let conventions = TokenConventions(
            localizations: [
                "en": TokenNameLocalization(
                    shouldCapitalize: false, singularForm: singular, pluralForm: "names"
                ),
            ],
            decimals: 0
        )
        let payload = TokenConfigChange.conventions(conventions).payloadJSON()
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(payload.utf8)) as? [String: Any]
        )
        let sent = try XCTUnwrap(object["conventions"] as? [String: Any])
        let localizations = try XCTUnwrap(sent["localizations"] as? [String: [String: Any]])
        XCTAssertEqual(localizations["en"]?["singularForm"] as? String, singular)
        XCTAssertEqual(sent["decimals"] as? Int, 0)
    }

    /// No localizations and the largest decimals are still sent as they are:
    /// whether a token may have them is not this SDK's decision.
    func testShouldRenderConventionsWithoutLocalizations() {
        XCTAssertEqual(
            TokenConfigChange.conventions(TokenConventions(localizations: [:], decimals: 255))
                .payloadJSON(),
            #"{"conventions":{"$formatVersion":"0","decimals":255,"localizations":{}}}"#
        )
    }

    /// The 26 rule items take tags 6 to 31 in the order of the FFI's
    /// `ACTION_TAKERS_ITEMS`, which is the order rs-dpp declares them.
    func testShouldEncodeTheRuleItemsAsTags6To31InTheFFIOrder() {
        let ffiOrder: [TokenConfigRuleItem] = [
            .conventionsControlGroup,
            .conventionsAdminGroup,
            .maxSupplyControlGroup,
            .maxSupplyAdminGroup,
            .perpetualDistributionControlGroup,
            .perpetualDistributionAdminGroup,
            .newTokensDestinationIdentityControlGroup,
            .newTokensDestinationIdentityAdminGroup,
            .mintingAllowChoosingDestinationControlGroup,
            .mintingAllowChoosingDestinationAdminGroup,
            .manualMinting,
            .manualMintingAdminGroup,
            .manualBurning,
            .manualBurningAdminGroup,
            .freeze,
            .freezeAdminGroup,
            .unfreeze,
            .unfreezeAdminGroup,
            .destroyFrozenFunds,
            .destroyFrozenFundsAdminGroup,
            .emergencyAction,
            .emergencyActionAdminGroup,
            .marketplaceTradeModeControlGroup,
            .marketplaceTradeModeAdminGroup,
            .minimumPoolNotesForOutgoingControlGroup,
            .minimumPoolNotesForOutgoingAdminGroup,
        ]
        XCTAssertEqual(ffiOrder.count, 26)
        XCTAssertEqual(TokenConfigRuleItem.allCases, ffiOrder)
        for (index, item) in ffiOrder.enumerated() {
            XCTAssertEqual(
                TokenConfigChange.actionTakers(item, .noOne).ffiTag,
                UInt8(6 + index),
                "\(item)"
            )
        }
    }

    /// The five forms are the ones the FFI's
    /// `should_decode_every_form_of_action_takers` test decodes.
    func testShouldRenderEveryFormOfActionTakersPayload() {
        let identityId = Data(repeating: 7, count: 32)
        let payloads: [(TokenActionTakers, String)] = [
            (.noOne, #"{"actionTakers":{"$type":"noOne"}}"#),
            (.contractOwner, #"{"actionTakers":{"$type":"contractOwner"}}"#),
            (.mainGroup, #"{"actionTakers":{"$type":"mainGroup"}}"#),
            (
                .identity(identityId),
                #"{"actionTakers":{"$type":"identity","identity":"\#(identityId.toBase58String())"}}"#
            ),
            (.group(position: 65535), #"{"actionTakers":{"$type":"group","position":65535}}"#),
        ]
        for (takers, payload) in payloads {
            XCTAssertEqual(TokenConfigChange.actionTakers(.freeze, takers).payloadJSON(), payload)
        }
    }

    /// The identity is base58, the form rs-dpp reads an identifier from in
    /// JSON. 32 bytes of 7 are the identifier the FFI test decodes.
    func testShouldRenderTheNewTokensDestinationIdentityPayload() {
        let identityId = Data(repeating: 7, count: 32)
        XCTAssertEqual(
            TokenConfigChange.newTokensDestinationIdentity(identityId).payloadJSON(),
            #"{"identityId":"\#(identityId.toBase58String())"}"#
        )
        XCTAssertEqual(
            TokenConfigChange.newTokensDestinationIdentity(nil).payloadJSON(),
            #"{"identityId":null}"#
        )
    }

    func testShouldRenderTheMintingAllowChoosingDestinationPayload() {
        XCTAssertEqual(
            TokenConfigChange.mintingAllowChoosingDestination(true).payloadJSON(),
            #"{"allow":true}"#
        )
        XCTAssertEqual(
            TokenConfigChange.mintingAllowChoosingDestination(false).payloadJSON(),
            #"{"allow":false}"#
        )
    }

    func testShouldRenderTheMainControlGroupPayload() {
        XCTAssertEqual(
            TokenConfigChange.mainControlGroup(position: .max).payloadJSON(),
            #"{"groupPosition":65535}"#
        )
        XCTAssertEqual(
            TokenConfigChange.mainControlGroup(position: nil).payloadJSON(),
            #"{"groupPosition":null}"#
        )
    }

    /// A string, like the max supply, so the full u64 range survives.
    func testShouldRenderTheMinimumPoolNotesForOutgoingPayload() {
        XCTAssertEqual(
            TokenConfigChange.minimumPoolNotesForOutgoing(.max).payloadJSON(),
            #"{"minimumPoolNotes":"18446744073709551615"}"#
        )
    }

    func testShouldRenderTheMaxSupplyPayload() {
        XCTAssertEqual(
            TokenConfigChange.maxSupply(newValue: 1_000_000).payloadJSON(),
            #"{"newMaxSupply":"1000000"}"#
        )
        XCTAssertEqual(
            TokenConfigChange.maxSupply(newValue: .max).payloadJSON(),
            #"{"newMaxSupply":"18446744073709551615"}"#
        )
        XCTAssertEqual(
            TokenConfigChange.maxSupply(newValue: nil).payloadJSON(),
            #"{"newMaxSupply":null}"#
        )
    }

    /// The forms are the ones rs-dpp gives the modes in a contract's JSON,
    /// which the FFI decodes with rs-dpp's own type. The minimum fill is a
    /// JSON number, which the FFI reads exactly across the whole u64 range;
    /// the FFI refuses a bare `"Tradeable"`.
    func testShouldRenderTheMarketplaceTradeModePayload() {
        XCTAssertEqual(
            TokenConfigChange.marketplaceTradeMode(.tradeable(minFill: 1000)).payloadJSON(),
            #"{"tradeMode":{"Tradeable":{"minFill":1000}}}"#
        )
        XCTAssertEqual(
            TokenConfigChange.marketplaceTradeMode(.tradeable(minFill: .max)).payloadJSON(),
            #"{"tradeMode":{"Tradeable":{"minFill":18446744073709551615}}}"#
        )
        XCTAssertEqual(
            TokenConfigChange.marketplaceTradeMode(.notTradeable).payloadJSON(),
            #"{"tradeMode":"NotTradeable"}"#
        )
    }

    func testShouldDecodeAPendingGroupAction() throws {
        XCTAssertEqual(
            try TokenConfigUpdateOutcome.decode(fromJSON: #"{"outcome":"pending"}"#),
            .pending
        )
    }

    func testShouldDecodeAnAppliedUpdateWithTheContractItProduced() throws {
        let outcome = try TokenConfigUpdateOutcome.decode(
            fromJSON: #"{"outcome":"applied","contract":{"id":"abc","version":4},"serializationHex":"ab01"}"#
        )
        guard case .applied(let contractJSON, let serialization) = outcome else {
            return XCTFail("expected an applied outcome, got \(outcome)")
        }
        let contract = try XCTUnwrap(
            JSONSerialization.jsonObject(with: contractJSON) as? [String: Any]
        )
        XCTAssertEqual(contract["id"] as? String, "abc")
        XCTAssertEqual(contract["version"] as? Int, 4)
        XCTAssertEqual(serialization, Data([0xab, 0x01]))
    }

    func testShouldDecodeAnAppliedUpdateThatWasNotRefreshed() throws {
        XCTAssertEqual(
            try TokenConfigUpdateOutcome.decode(
                fromJSON: #"{"outcome":"appliedNotRefreshed","minimumVersion":3,"reason":"behind"}"#
            ),
            .appliedNotRefreshed(minimumVersion: 3, reason: "behind")
        )
    }

    func testShouldRefuseAnOutcomeItDoesNotKnow() {
        for json in [
            #"{"outcome":"reverted"}"#,
            #"{"outcome":"applied"}"#,
            #"{"outcome":"appliedNotRefreshed","reason":"behind"}"#,
            #"{}"#,
            "not json",
        ] {
            XCTAssertThrowsError(try TokenConfigUpdateOutcome.decode(fromJSON: json), json) { error in
                guard case PlatformWalletError.deserialization = error else {
                    return XCTFail("expected a deserialization error for \(json), got \(error)")
                }
            }
        }
    }
}
