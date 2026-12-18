import XCTest
import SwiftData
@testable import SwiftDashSDK

/// Coverage for `PersistentToken.isTransferable`: whether a token's contract
/// lets holders move it to another identity (protocol version 14).
///
/// rs-dpp serialises the flag flat on a format-1 token configuration:
///
/// ```json
/// "tokens": { "0": { "$formatVersion": "1", "transferable": false, ... } }
/// ```
///
/// A format-0 configuration has no such key and is always transferable, and
/// rs-dpp reads a missing key as true. When no token configuration can be read
/// at all the value is nil: not known, which is not the same as true.
///
/// Like `oncePerIdentityDistribution` the value has no column on
/// `PersistentToken`: it is derived from the contract JSON stored on the
/// owning `PersistentDataContract`, so these tests seed `serializedContract`.
@MainActor
final class DataContractParserTransferableTests: XCTestCase {

    private let contractId = Data(repeating: 0xC7, count: 32)

    private func makeContext() throws -> ModelContext {
        let container = try DashModelContainer.createInMemory()
        return ModelContext(container)
    }

    /// Seed the `PersistentDataContract` row with `serializedContract` (or
    /// with the JSON of `tokens` when nil), run the parser over `tokens`,
    /// and hand back every persisted token.
    private func parseTokens(
        _ tokens: [String: Any],
        serializedContract: Data? = nil,
        in context: ModelContext
    ) throws -> [PersistentToken] {
        let contractData: [String: Any] = ["tokens": tokens]
        let serialized = try serializedContract ?? JSONSerialization.data(
            withJSONObject: contractData,
            options: []
        )

        let contract = PersistentDataContract(
            id: contractId,
            name: "Fixture",
            serializedContract: serialized,
            network: .testnet
        )
        context.insert(contract)
        try context.save()

        try DataContractParser.parseDataContract(
            contractData: contractData,
            contractId: contractId,
            modelContext: context
        )

        let id = contractId
        let descriptor = FetchDescriptor<PersistentToken>(
            predicate: #Predicate { $0.contractId == id }
        )
        return try context.fetch(descriptor)
    }

    private func parseSingleToken(
        _ tokenDict: [String: Any],
        serializedContract: Data? = nil,
        in context: ModelContext
    ) throws -> PersistentToken {
        let tokens = try parseTokens(
            ["0": tokenDict],
            serializedContract: serializedContract,
            in: context
        )
        return try XCTUnwrap(tokens.first, "parser should have persisted one token")
    }

    /// A minimal token configuration. Passing nil leaves the `transferable`
    /// key out, as a format-0 configuration does.
    private func tokenDict(transferable: Bool?) -> [String: Any] {
        var dict: [String: Any] = [
            "$formatVersion": transferable == nil ? "0" : "1",
            "baseSupply": 0
        ]
        if let transferable {
            dict["transferable"] = transferable
        }
        return dict
    }

    func testShouldReportATokenDeclaredNonTransferable() throws {
        let context = try makeContext()
        let token = try parseSingleToken(tokenDict(transferable: false), in: context)

        XCTAssertEqual(token.isTransferable, false)
    }

    func testShouldReportATokenDeclaredTransferable() throws {
        let context = try makeContext()
        let token = try parseSingleToken(tokenDict(transferable: true), in: context)

        XCTAssertEqual(token.isTransferable, true)
    }

    func testShouldReportATokenWithoutTheKeyAsTransferable() throws {
        let context = try makeContext()
        let token = try parseSingleToken(tokenDict(transferable: nil), in: context)

        XCTAssertEqual(token.isTransferable, true)
    }

    func testShouldAnswerPerTokenPosition() throws {
        let context = try makeContext()
        let tokens = try parseTokens(
            [
                "0": tokenDict(transferable: false),
                "1": tokenDict(transferable: true)
            ],
            in: context
        )

        let first = try XCTUnwrap(tokens.first { $0.position == 0 })
        let second = try XCTUnwrap(tokens.first { $0.position == 1 })
        XCTAssertEqual(first.isTransferable, false)
        XCTAssertEqual(second.isTransferable, true)
    }

    /// A contract persisted without its JSON has nothing to read the value
    /// from, so it is not known: nil, never true.
    func testShouldReportUnknownWhenTheContractJsonIsUnreadable() throws {
        let context = try makeContext()
        let token = try parseSingleToken(
            tokenDict(transferable: false),
            serializedContract: Data(),
            in: context
        )

        XCTAssertNil(token.isTransferable)
    }

    /// The stored JSON holds a token at another position only.
    func testShouldReportUnknownWhenTheContractJsonLacksThePosition() throws {
        let context = try makeContext()
        let token = try parseSingleToken(
            tokenDict(transferable: false),
            serializedContract: try JSONSerialization.data(
                withJSONObject: ["tokens": ["1": tokenDict(transferable: false)]],
                options: []
            ),
            in: context
        )

        XCTAssertNil(token.isTransferable)
    }

    func testShouldReportUnknownWithoutAContractRelationship() {
        let token = PersistentToken(
            contractId: contractId,
            position: 0,
            name: "Detached",
            baseSupply: "0"
        )

        XCTAssertNil(token.isTransferable)
    }

    /// Both derived values come from one decode of the contract payload.
    func testShouldDecodeTheContractOnceForBothDerivedValues() throws {
        let cache = TokenOncePerIdentityDistributionCache.shared
        cache.removeAll()

        let context = try makeContext()
        var dict = tokenDict(transferable: false)
        dict["distributionRules"] = [
            "oncePerIdentityDistribution": ["$formatVersion": "0", "amount": 100]
        ]
        let token = try parseSingleToken(dict, in: context)
        XCTAssertEqual(cache.decodeCount, 0)

        for _ in 0..<3 {
            XCTAssertEqual(token.isTransferable, false)
            XCTAssertEqual(token.oncePerIdentityDistribution?.amount, "100")
        }
        XCTAssertEqual(cache.decodeCount, 1)
    }
}
