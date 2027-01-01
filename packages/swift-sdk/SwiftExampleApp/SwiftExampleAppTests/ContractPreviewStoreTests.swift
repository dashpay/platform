import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// What the screens below a contract preview write, and to which store
/// (`ContractPreviewState`): the previewed rows are in a throwaway store, the
/// wallets' identities in the app's.
@MainActor
final class ContractPreviewStoreTests: XCTestCase {
    private let contractId = Data(repeating: 0xC7, count: 32)
    private let ownerId = Data(repeating: 0xC9, count: 32)
    private let documentId = Data(repeating: 0xD1, count: 32)
    private var app: ModelContainer!

    private static var nextGeneration = 1_000_000

    override func setUp() async throws {
        app = try DashModelContainer.createInMemory()
    }

    override func tearDown() async throws {
        app = nil
    }

    private func contract(version: Int) throws -> DataContractWithSerialization {
        let json: [String: Any] = [
            "id": contractId.toBase58String(),
            "ownerId": ownerId.toBase58String(),
            "version": version,
            "documentSchemas": [
                "note": [
                    "type": "object",
                    "properties": ["message": ["type": "string", "position": 0]],
                    "additionalProperties": false
                ]
            ],
            "tokens": [
                "0": [
                    "$formatVersion": "0",
                    "baseSupply": 1000,
                    "maxSupply": version * 5000,
                    "conventions": ["$formatVersion": "0", "decimals": 2, "localizations": [:]]
                ]
            ]
        ]
        return DataContractWithSerialization(
            json: String(decoding: try JSONSerialization.data(withJSONObject: json), as: UTF8.self),
            binarySerialization: Data([UInt8(version)])
        )
    }

    private func save(in context: ModelContext, version: Int = 1) throws -> PersistentDataContract {
        try DataContractStore.save(
            try contract(version: version), contractId: contractId, network: .testnet, in: context
        ).contract
    }

    /// A contract previewed through a connection of its own.
    private func preview() throws -> PersistentDataContract {
        Self.nextGeneration += 1
        return try save(
            in: ContractDownloader.previewStore(sdkGeneration: Self.nextGeneration).mainContext)
    }

    private func storeUpdate(toVersion version: Int, of token: PersistentToken) throws -> String? {
        let updated = try contract(version: version)
        return ContractDownloader.storeConfigUpdateOutcome(
            .applied(
                contractJSON: Data(updated.json.utf8),
                serialization: try XCTUnwrap(updated.binarySerialization)),
            contractId: contractId,
            network: .testnet,
            token: token,
            appContext: app.mainContext
        )
    }

    private func createDocument() throws {
        try DocumentPersistence.insertCreated(
            documentId: documentId,
            documentType: "note",
            contractId: contractId,
            ownerId: ownerId,
            canonicalJSON: #"{"message":"hi"}"#,
            network: .testnet,
            modelContext: app.mainContext
        )
    }

    private func storedDocument() throws -> PersistentDocument {
        try XCTUnwrap(ModelContext(app).fetch(FetchDescriptor<PersistentDocument>()).first)
    }

    private func savedContracts() throws -> Int {
        try ModelContext(app).fetchCount(FetchDescriptor<PersistentDataContract>())
    }

    /// The document is the user's and is stored; the previewed contract is not.
    func testShouldStoreADocumentCreatedFromAPreviewWithoutItsContract() throws {
        app.mainContext.insert(PersistentIdentity(identityId: ownerId, network: .testnet))
        _ = try preview()

        try createDocument()

        let document = try storedDocument()
        XCTAssertNil(document.dataContract)
        XCTAssertEqual(document.ownerIdentity?.identityId, ownerId)
        XCTAssertEqual(try savedContracts(), 0)
    }

    func testShouldLinkADocumentToItsContractOnceThatIsSaved() throws {
        try createDocument()

        _ = try save(in: app.mainContext)

        let document = try storedDocument()
        XCTAssertEqual(document.dataContract?.id, contractId)
        XCTAssertEqual(document.documentTypeRow?.name, "note")
    }

    func testShouldLinkACreatedDocumentToTheSavedContract() throws {
        _ = try preview()
        _ = try save(in: app.mainContext)

        try createDocument()

        XCTAssertEqual(try storedDocument().dataContract?.id, contractId)
    }

    /// A confirmed token update shows in the preview and saves no contract.
    func testShouldKeepAConfigurationUpdateOfAPreviewInThePreview() throws {
        let token = try XCTUnwrap(try preview().tokens?.first)
        XCTAssertFalse(token.isStored(in: app.mainContext))

        XCTAssertNil(try storeUpdate(toVersion: 2, of: token))

        XCTAssertEqual(token.maxSupply, "10000")
        XCTAssertEqual(try savedContracts(), 0)
    }

    /// The user can save the contract while its update is still pending.
    func testShouldAlsoUpdateACopySavedWhileTheUpdateWasPending() throws {
        let token = try XCTUnwrap(try preview().tokens?.first)
        let saved = try save(in: app.mainContext)

        XCTAssertNil(try storeUpdate(toVersion: 2, of: token))

        XCTAssertEqual(token.maxSupply, "10000")
        XCTAssertEqual(saved.version, 2)
        XCTAssertEqual(saved.tokens?.first?.maxSupply, "10000")
    }

    /// The save fetched version 1, and the update to version 2 was confirmed
    /// before it was stored.
    func testShouldSaveTheUpdateConfirmedWhileTheSaveWasFetching() throws {
        let previewed = try preview()
        XCTAssertNil(try storeUpdate(toVersion: 2, of: XCTUnwrap(previewed.tokens?.first)))
        let saved = try save(in: app.mainContext, version: 1)

        var registered: [String: Data] = [:]
        try ContractDownloader.bringUpToDate(saved, with: previewed, in: app.mainContext) {
            registered[$0] = $1
        }

        XCTAssertEqual(registered, [contractId.toBase58String(): Data([2])])
        XCTAssertEqual(saved.version, 2)
        XCTAssertEqual(saved.tokens?.first?.maxSupply, "10000")
    }

    func testShouldKeepASavedCopyNewerThanThePreview() throws {
        let saved = try save(in: app.mainContext, version: 3)

        try ContractDownloader.bringUpToDate(saved, with: try preview(), in: app.mainContext) { _, _ in
            XCTFail("the SDK already has the newer version")
        }

        XCTAssertEqual(saved.version, 3)
    }

    /// A request started from the preview may come back after it was closed,
    /// when nothing but its screen holds the token. SwiftData ends the app
    /// when the token's container is gone by then.
    func testShouldStillWriteToATokenWhosePreviewWasClosed() throws {
        let token = try autoreleasepool { try XCTUnwrap(try preview().tokens?.first) }

        token.isPaused = true
        try token.ownContext(or: app.mainContext).save()

        XCTAssertTrue(token.isPaused)
        XCTAssertEqual(token.dataContract?.id, contractId)
    }

    /// Another network can hold an older version under the same id.
    func testShouldPreviewWhatEachConnectionAnswers() throws {
        let first = try preview()
        XCTAssertEqual(try save(in: XCTUnwrap(first.modelContext), version: 3).version, 3)

        XCTAssertEqual(try preview().version, 1)
    }
}
