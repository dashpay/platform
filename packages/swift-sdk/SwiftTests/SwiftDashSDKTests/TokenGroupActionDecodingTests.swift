import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for how `ManagedPlatformWallet.tokenPendingGroupActions`
/// reads the JSON of the `rs-platform-wallet-ffi`
/// `platform_wallet_token_pending_group_actions` function.
///
/// The config-update element is the one the FFI's
/// `packages/rs-platform-wallet-ffi/src/tokens/group_queries.rs` tests pin.
/// No wallet handle, no network.
final class TokenGroupActionDecodingTests: XCTestCase {
    private let actionId = String(repeating: "1", count: 32)
    private let proposer = String(repeating: "1", count: 32)

    private func decode(type: String, params: String) throws -> TokenGroupAction {
        let json = """
        [{"actionId":"\(actionId)","type":"\(type)","proposer":"\(proposer)",\
        "tokenContractPosition":3,"closed":false,"params":\(params)}]
        """
        let actions = try JSONDecoder().decode([TokenGroupAction].self, from: Data(json.utf8))
        return try XCTUnwrap(actions.first)
    }

    func testShouldKeepTheChangeOfAConfigUpdateProposalAsReceived() throws {
        let action = try decode(
            type: "configUpdate",
            params: #"""
            {"description":"Max Supply: 5000","changeItemTag":0,\#
            "changeItemPayloadJson":"{\"newMaxSupply\":\"5000\"}","publicNote":"raise the cap"}
            """#
        )
        XCTAssertEqual(action.type, .configUpdate)
        XCTAssertEqual(action.tokenContractPosition, 3)
        XCTAssertEqual(
            action.params,
            .configUpdate(TokenConfigUpdateProposal(
                description: "Max Supply: 5000",
                change: TokenProposedConfigChange(
                    ffiTag: 0,
                    payloadJSON: #"{"newMaxSupply":"5000"}"#
                ),
                publicNote: "raise the cap"
            ))
        )
    }

    /// The text sent back is the text `TokenConfigChange` writes for the
    /// same change, so a co-signature carries the item the proposal did.
    func testShouldReceiveTheSamePayloadTheProposerSent() throws {
        let proposed = TokenConfigChange.maxSupply(newValue: 5000)
        let action = try decode(
            type: "configUpdate",
            params: #"""
            {"description":"Max Supply: 5000","changeItemTag":0,\#
            "changeItemPayloadJson":"{\"newMaxSupply\":\"5000\"}","publicNote":null}
            """#
        )
        guard case .configUpdate(let proposal) = action.params else {
            return XCTFail("expected a config update, got \(action.params)")
        }
        XCTAssertEqual(proposal.change?.ffiTag, proposed.ffiTag)
        XCTAssertEqual(proposal.change?.payloadJSON, proposed.payloadJSON())
        XCTAssertNil(proposal.publicNote)
    }

    func testShouldReadAConfigUpdateWithoutATagAsNotCoSignable() throws {
        let action = try decode(
            type: "configUpdate",
            params: #"""
            {"description":"No Change in Token Configuration","changeItemTag":null,\#
            "changeItemPayloadJson":null,"publicNote":null}
            """#
        )
        XCTAssertEqual(
            action.params,
            .configUpdate(TokenConfigUpdateProposal(
                description: "No Change in Token Configuration",
                change: nil,
                publicNote: nil
            ))
        )
    }

    func testShouldStillReadAProposalItCannotReplayByItsName() throws {
        let action = try decode(type: "claim", params: "{}")
        XCTAssertEqual(action.type, .other(name: "claim"))
        XCTAssertEqual(action.params, .other)
    }
}
