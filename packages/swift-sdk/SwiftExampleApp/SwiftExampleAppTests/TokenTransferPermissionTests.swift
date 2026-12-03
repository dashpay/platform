import XCTest
import SwiftData
import SwiftDashSDK
@testable import SwiftExampleApp

/// `TokenActionResolver`'s Transfer row: denied, with the reason shown, for
/// a token its contract declares non-transferable (protocol version 14) and
/// for a paused one.
///
/// `PersistentToken.isTransferable` has no column, so every fixture seeds
/// the owning contract's `serializedContract`: that JSON is where the value
/// is derived from.
@MainActor
final class TokenTransferPermissionTests: XCTestCase {

    /// Distinct per fixture so two contracts never share a row id.
    private var nextContractByte: UInt8 = 0x40

    private func makeContext() throws -> ModelContext {
        let container = try DashModelContainer.createInMemory()
        return ModelContext(container)
    }

    /// Persist a contract whose single token carries `transferable` in its
    /// JSON (left out when nil, as in a format-0 configuration), and hand
    /// back the token row.
    private func makeToken(
        transferable: Bool?,
        isPaused: Bool = false,
        in context: ModelContext
    ) throws -> PersistentToken {
        nextContractByte &+= 1
        let contractId = Data(repeating: nextContractByte, count: 32)

        var tokenDict: [String: Any] = ["baseSupply": 0]
        if let transferable {
            tokenDict["transferable"] = transferable
        }
        let contract = PersistentDataContract(
            id: contractId,
            name: "Fixture",
            serializedContract: try JSONSerialization.data(
                withJSONObject: ["tokens": ["0": tokenDict]],
                options: []
            ),
            network: .testnet
        )
        context.insert(contract)

        let token = PersistentToken(
            contractId: contractId,
            position: 0,
            name: "Fixture Token",
            baseSupply: "0"
        )
        token.dataContract = contract
        token.isPaused = isPaused
        context.insert(token)
        try context.save()
        return token
    }

    func testShouldDenyTransferOfANonTransferableToken() throws {
        let context = try makeContext()
        let token = try makeToken(transferable: false, in: context)

        XCTAssertEqual(
            TokenActionResolver.resolveTransfer(token: token),
            .denied(reason: "Token is not transferable")
        )
    }

    func testShouldAllowTransferOfATransferableToken() throws {
        let context = try makeContext()
        let declared = try makeToken(transferable: true, in: context)
        let undeclared = try makeToken(transferable: nil, in: context)

        XCTAssertEqual(TokenActionResolver.resolveTransfer(token: declared), .allowed)
        XCTAssertEqual(TokenActionResolver.resolveTransfer(token: undeclared), .allowed)
    }

    /// No contract row to read the flag from: the app keeps offering
    /// Transfer and Platform decides.
    func testShouldAllowTransferWhenTransferabilityIsUnknown() throws {
        let context = try makeContext()
        let token = PersistentToken(
            contractId: Data(repeating: 0x3F, count: 32),
            position: 0,
            name: "Detached",
            baseSupply: "0"
        )
        context.insert(token)

        XCTAssertNil(token.isTransferable)
        XCTAssertEqual(TokenActionResolver.resolveTransfer(token: token), .allowed)
    }

    func testShouldDenyTransferOfAPausedToken() throws {
        let context = try makeContext()
        let token = try makeToken(transferable: true, isPaused: true, in: context)

        XCTAssertEqual(
            TokenActionResolver.resolveTransfer(token: token),
            .denied(reason: "Token is paused")
        )
    }

    /// The permanent reason wins: resuming the token would not make a
    /// transfer possible.
    func testShouldNameNonTransferableBeforePaused() throws {
        let context = try makeContext()
        let token = try makeToken(transferable: false, isPaused: true, in: context)

        XCTAssertEqual(
            TokenActionResolver.resolveTransfer(token: token),
            .denied(reason: "Token is not transferable")
        )
    }

    /// The row stays in the list, disabled, rather than disappearing.
    func testShouldKeepTheTransferRowVisibleWhenDenied() throws {
        let context = try makeContext()
        let token = try makeToken(transferable: false, in: context)
        let identity = PersistentIdentity(
            identityId: Data(repeating: 0x01, count: 32),
            network: .testnet
        )
        context.insert(identity)

        let row = try XCTUnwrap(
            TokenActionResolver.resolve(token: token, identity: identity)
                .first { $0.kind == .transfer }
        )
        XCTAssertEqual(row.permission, .denied(reason: "Token is not transferable"))
    }
}
