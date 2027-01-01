import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `DataContractStore.save`, the part of `SDK.saveDataContract` after the
/// network fetch, run against an in-memory store with the container's main
/// context standing in for the app's. Which change a save is, and what it
/// refuses, is Rust's (`contract_save/tests.rs`); these tests cover the rows.
///
/// The save writes in a context of its own: a refused save leaves an
/// unrelated pending edit in the main context alone (no rollback of it), a
/// successful one saves only its own rows, and the main context sees them
/// (the save fetches them again there; a context does not take in another
/// context's save by itself).
@MainActor
final class DataContractStoreTests: XCTestCase {

    private let contractId = Data(repeating: 0xC7, count: 32)
    private let otherContractId = Data(repeating: 0xC8, count: 32)
    private let ownerId = Data(repeating: 0xC9, count: 32)

    /// A token configuration as rs-dpp writes it, without its rules.
    private func token(maxSupply: Any = NSNull()) -> [String: Any] {
        [
            "$formatVersion": "0",
            "baseSupply": 1000,
            "maxSupply": maxSupply,
            "startAsPaused": false,
            "conventions": [
                "$formatVersion": "0",
                "decimals": 2,
                "localizations": [
                    "en": ["$formatVersion": "0", "singularForm": "Coin", "pluralForm": "Coins"]
                ]
            ],
            "mainControlGroup": NSNull(),
            "mainControlGroupCanBeModified": ["$type": "noOne"],
            "description": "A coin"
        ]
    }

    /// A store holding only another contract, whose name has an unsaved edit
    /// in the main context.
    private struct Fixture {
        let container: ModelContainer
        let other: PersistentDataContract
        @MainActor var main: ModelContext { container.mainContext }
    }

    private func makeFixture() throws -> Fixture {
        let container = try DashModelContainer.createInMemory()
        let other = PersistentDataContract(
            id: otherContractId,
            name: "Other",
            serializedContract: Data("{}".utf8),
            network: .testnet
        )
        container.mainContext.insert(other)
        try container.mainContext.save()
        other.name = "Edited"
        return Fixture(container: container, other: other)
    }

    /// The save left the main context's own edit pending, and out of the store.
    private func assertPendingEditUntouched(
        _ fixture: Fixture,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        XCTAssertTrue(fixture.main.hasChanges, file: file, line: line)
        XCTAssertEqual(fixture.other.name, "Edited", file: file, line: line)
        XCTAssertEqual(
            try storedRow(otherContractId, in: fixture.container).name, "Other", file: file, line: line
        )
    }

    /// `fields` as the contract fetch returns them for `contractId`.
    private func fetched(_ fields: [String: Any]) throws -> DataContractWithSerialization {
        var contract = fields
        contract["id"] = contractId.toBase58String()
        return DataContractWithSerialization(
            json: String(decoding: try JSONSerialization.data(withJSONObject: contract), as: UTF8.self),
            binarySerialization: Data([0x01, 0x02])
        )
    }

    @discardableResult
    private func save(
        _ fields: [String: Any],
        in fixture: Fixture,
        name: String? = nil,
        network: Network = .testnet
    ) throws -> SavedDataContract {
        try DataContractStore.save(
            try fetched(fields),
            contractId: contractId,
            network: network,
            name: name,
            in: fixture.main
        )
    }

    /// Every row stored under `id`, as a fresh context reads the store.
    private func storedRows(_ id: Data, in container: ModelContainer) throws -> [PersistentDataContract] {
        try ModelContext(container).fetch(
            FetchDescriptor<PersistentDataContract>(predicate: #Predicate { $0.id == id })
        )
    }

    private func storedRow(_ id: Data, in container: ModelContainer) throws -> PersistentDataContract {
        let rows = try storedRows(id, in: container)
        XCTAssertEqual(rows.count, 1)
        return try XCTUnwrap(rows.first)
    }

    // MARK: - A new contract

    func testShouldStoreANewContractWithItsTokens() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let context = ModelContext(fixture.container)
        context.insert(PersistentIdentity(identityId: ownerId, network: .testnet))
        try context.save()

        let saved = try save(
            [
                "version": 1,
                "ownerId": ownerId.toBase58String(),
                "documentSchemas": [:],
                "tokens": ["0": token()],
                "keywords": ["alpha", "beta"],
                "description": "About"
            ],
            in: fixture
        )

        XCTAssertEqual(saved.change, .added)
        XCTAssertTrue(saved.contract.modelContext === fixture.main)
        XCTAssertEqual(saved.contract.name, "Coin Token Contract")
        XCTAssertEqual(saved.contract.version, 1)
        XCTAssertEqual(saved.contract.binarySerialization, Data([0x01, 0x02]))
        XCTAssertEqual(saved.contract.contractDescription, "About")
        XCTAssertEqual(saved.contract.keywords.sorted(), ["alpha", "beta"])
        XCTAssertNotNil(saved.contract.lastSyncedAt)
        XCTAssertEqual(saved.contract.ownerIdentity?.identityId, ownerId)
        try assertPendingEditUntouched(fixture)

        // As the token list and the "contracts with tokens" filter read them.
        let testnet = Network.testnet.rawValue
        let tokens = try fixture.main.fetch(
            FetchDescriptor<PersistentToken>(predicate: #Predicate { $0.dataContract?.networkRaw == testnet })
        )
        XCTAssertEqual(tokens.map(\.name), ["Coin"])
        XCTAssertEqual(
            try fixture.main.fetch(
                FetchDescriptor(predicate: PersistentDataContract.contractsWithTokensPredicate(network: .testnet))
            ).map(\.id),
            [contractId]
        )
    }

    /// A document created from a contract that was not saved is stored before
    /// it. Another network's document is no document of this contract.
    func testShouldLinkTheDocumentsStoredBeforeTheirContract() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        func insertDocument(_ id: String, network: Network) -> PersistentDocument {
            let document = PersistentDocument(
                documentId: id,
                documentType: "note",
                revision: 1,
                data: Data("{}".utf8),
                contractId: contractId.toBase58String(),
                ownerId: ownerId.toBase58String(),
                network: network
            )
            fixture.main.insert(document)
            return document
        }
        let document = insertDocument("here", network: .testnet)
        let elsewhere = insertDocument("elsewhere", network: .devnet)
        try fixture.main.save()

        let contract = try save(
            [
                "version": 1,
                "documentSchemas": [
                    "note": noteType(properties: ["message"], messageMaxLength: 63, index: "byMessage")
                ]
            ],
            in: fixture
        ).contract

        let type = try XCTUnwrap(contract.documentTypes?.first)
        XCTAssertTrue(document.dataContract === contract)
        XCTAssertTrue(document.documentType_relation === type)
        XCTAssertEqual(contract.documents.map(\.documentId), ["here"])
        XCTAssertEqual(type.documents?.map(\.documentId), ["here"])
        XCTAssertNil(elsewhere.dataContract)
        XCTAssertNil(elsewhere.documentType_relation)
    }

    func testShouldStoreANewContractUnderTheNameGivenUnlessItIsBlank() throws {
        for (given, stored) in [(" Mine ", "Mine"), ("  ", "Coin Token Contract")] {
            let fixture = try makeFixture()
            defer { withExtendedLifetime(fixture.container) {} }
            let saved = try save(["version": 1, "tokens": ["0": token()]], in: fixture, name: given)
            XCTAssertEqual(saved.contract.name, stored)
        }
    }

    func testShouldWriteNothingWhenTheContractIsNotRegistered() throws {
        struct Refused: Error {}
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }

        XCTAssertThrowsError(
            try DataContractStore.save(
                try fetched(["version": 1, "tokens": ["0": token()]]),
                contractId: contractId,
                network: .testnet,
                name: nil,
                minimumVersion: 0,
                in: fixture.main
            ) { serialization in
                XCTAssertEqual(serialization, Data([0x01, 0x02]))
                throw Refused()
            }
        ) { XCTAssertTrue($0 is Refused, "\($0)") }

        XCTAssertEqual(try storedRows(contractId, in: fixture.container).count, 0)
        XCTAssertEqual(try ModelContext(fixture.container).fetchCount(FetchDescriptor<PersistentToken>()), 0)
        try assertPendingEditUntouched(fixture)
    }

    // MARK: - A stored contract

    func testShouldKeepWhatTheUserHasWhenAContractIsSavedAgain() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let main = fixture.main

        let first = try save(["version": 1, "tokens": ["0": token()]], in: fixture, name: "Mine").contract
        let createdAt = first.createdAt
        let heldToken = try XCTUnwrap(first.tokens?.first)
        XCTAssertNil(heldToken.maxSupply)
        heldToken.isPaused = true
        let balance = PersistentTokenBalance(tokenId: "token0", identityId: ownerId, balance: 42, network: .testnet)
        main.insert(balance)
        balance.token = heldToken
        let event = PersistentTokenHistoryEvent(eventType: .mint, performedByIdentity: ownerId)
        main.insert(event)
        event.token = heldToken
        let document = PersistentDocument(
            documentId: "doc1",
            documentType: "note",
            revision: 1,
            data: Data("{}".utf8),
            contractId: contractId.toBase58String(),
            ownerId: ownerId.toBase58String(),
            network: .testnet
        )
        main.insert(document)
        document.dataContract = first
        try main.save()

        XCTAssertEqual(try save(["version": 1, "tokens": ["0": token()]], in: fixture).change, .unchanged)
        let saved = try save(
            ["version": 2, "tokens": ["0": token(maxSupply: 5000)]],
            in: fixture,
            name: "Renamed"
        )

        XCTAssertEqual(saved.change, .updated)
        XCTAssertTrue(saved.contract === first)
        // The object the main context held shows the new definition.
        XCTAssertEqual(heldToken.maxSupply, "5000")

        let stored = try storedRow(contractId, in: fixture.container)
        XCTAssertEqual(stored.version, 2)
        XCTAssertEqual(stored.name, "Mine")
        XCTAssertEqual(stored.createdAt, createdAt)
        XCTAssertEqual(stored.documents.count, 1)
        XCTAssertEqual(stored.tokens?.count, 1)
        let storedToken = try XCTUnwrap(stored.tokens?.first)
        XCTAssertEqual(storedToken.maxSupply, "5000")
        XCTAssertTrue(storedToken.isPaused)
        XCTAssertEqual(storedToken.balances?.map(\.balance), [42])
        XCTAssertEqual(storedToken.historyEvents?.count, 1)
    }

    func testShouldKeepAStoredVersionNewerThanTheFetchedOne() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let first = try save(["version": 3, "description": "New"], in: fixture).contract
        let accessedAt = first.lastAccessedAt
        let updatedAt = first.lastUpdated
        let older = DataContractWithSerialization(
            json: try fetched(["version": 2, "description": "Older"]).json,
            binarySerialization: Data([0x09])
        )

        var registered: [Data] = []
        let saved = try DataContractStore.save(
            older,
            contractId: contractId,
            network: .testnet,
            name: nil,
            minimumVersion: 0,
            in: fixture.main
        ) { registered.append($0) }

        XCTAssertEqual(saved.change, .keptNewer)
        // The kept version reaches the SDK's context, the older one does not.
        XCTAssertEqual(registered, [Data([0x01, 0x02])])
        XCTAssertEqual(saved.contract.version, 3)
        XCTAssertEqual(saved.contract.contractDescription, "New")
        XCTAssertEqual(saved.contract.lastUpdated, updatedAt)
        XCTAssertGreaterThan(saved.contract.lastAccessedAt, accessedAt)
    }

    /// An answer older than the version the caller knows Platform holds, and a
    /// contract stored for another network.
    func testShouldLeaveTheStoredContractAndAPendingEditWhenTheContractIsRefused() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        try save(["version": 2, "description": "Old", "tokens": ["0": token()]], in: fixture)

        let refusals: [(version: Int, minimumVersion: UInt32, network: Network)] = [
            (1, 3, .testnet), (2, 3, .testnet), (3, 0, .mainnet)
        ]
        for refusal in refusals {
            XCTAssertThrowsError(
                try DataContractStore.save(
                    try fetched(["version": refusal.version, "description": "Refused"]),
                    contractId: contractId,
                    network: refusal.network,
                    name: nil,
                    minimumVersion: refusal.minimumVersion,
                    in: fixture.main
                ) { _ in XCTFail("a refused contract must not reach the SDK's context") },
                "\(refusal)"
            ) { error in
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("expected invalidParameter, got \(error)")
                }
            }
        }

        let stored = try storedRow(contractId, in: fixture.container)
        XCTAssertEqual(stored.version, 2)
        XCTAssertEqual(stored.network, .testnet)
        XCTAssertEqual(stored.contractDescription, "Old")
        XCTAssertEqual(stored.tokens?.count, 1)
        try assertPendingEditUntouched(fixture)
    }

    /// An update that changed only the description and keywords.
    func testShouldRefreshTheDescriptionAndKeywordsOfAMetadataOnlyChange() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let held = try save(["version": 2, "description": "Old", "keywords": ["alpha"]], in: fixture).contract
        XCTAssertEqual(held.keywords, ["alpha"])

        try save(["version": 3, "description": "New", "keywords": ["beta", "gamma"]], in: fixture)

        let stored = try storedRow(contractId, in: fixture.container)
        XCTAssertEqual(stored.version, 3)
        XCTAssertEqual(stored.contractDescription, "New")
        XCTAssertFalse(stored.hasTokens)
        XCTAssertEqual(
            try storedKeywordBytes(in: fixture.container),
            [Array("beta".utf8), Array("gamma".utf8)]
        )
        try assertPendingEditUntouched(fixture)

        // The main context sees the refreshed row as soon as `save` returns.
        XCTAssertEqual(held.version, 3)
        XCTAssertEqual(held.contractDescription, "New")
        XCTAssertEqual(held.keywords.sorted(), ["beta", "gamma"])
    }

    /// An update that added the contract's first token; the fetched contract
    /// drops the description and keywords.
    func testShouldRecordAFirstTokenAndClearAnAbsentDescription() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let held = try save(["version": 2, "description": "Old", "keywords": ["alpha"]], in: fixture).contract

        try save(["version": 3, "tokens": ["0": token()]], in: fixture)

        let stored = try storedRow(contractId, in: fixture.container)
        XCTAssertEqual(stored.version, 3)
        XCTAssertTrue(stored.hasTokens)
        XCTAssertEqual(stored.tokens?.count, 1)
        XCTAssertNil(stored.contractDescription)
        XCTAssertEqual(stored.keywords, [])

        // The main context sees the refreshed row as soon as `save` returns.
        XCTAssertTrue(held.hasTokens)
        XCTAssertEqual(held.tokens?.count, 1)
    }

    /// The contract row's own copies of its document schemas, type names and
    /// token configurations follow every save, a section that is gone included.
    func testShouldKeepTheRowsSchemaTypeNamesAndTokenConfigurationsInStep() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let note = noteType(properties: ["message"], messageMaxLength: 63, index: "byMessage")
        let row = try save(
            ["version": 1, "documentSchemas": ["post": note, "note": note], "tokens": ["0": token()]],
            in: fixture
        ).contract
        XCTAssertEqual(Set(row.schema.keys), ["note", "post"])
        XCTAssertEqual(row.documentTypesList, ["note", "post"])
        XCTAssertEqual(row.tokenConfigurations?.keys.sorted(), ["0"])

        try save(["version": 2, "documentSchemas": ["note": note]], in: fixture)
        XCTAssertEqual(row.documentTypesList, ["note"])
        XCTAssertNil(row.tokenConfigurations)
        XCTAssertFalse(row.hasTokens)
    }

    /// A `note` type with string `properties` (`message` with `messageMaxLength`)
    /// and one index named `index` on its first property.
    private func noteType(properties: [String], messageMaxLength: Int, index: String) -> [String: Any] {
        var schemas: [String: Any] = [:]
        for (position, name) in properties.enumerated() {
            schemas[name] = [
                "type": "string",
                "maxLength": name == "message" ? messageMaxLength : 63,
                "position": position
            ]
        }
        return [
            "type": "object",
            "properties": schemas,
            "indices": [["name": index, "properties": [[properties[0]: "asc"]]]],
            "additionalProperties": false
        ]
    }

    /// The main context already holds the document type, its index and its
    /// properties when the save changes them. The save updates kept rows in
    /// place and deletes the index and property the type no longer declares;
    /// right after it the main context shows the new definition, through the
    /// contract and through the objects it held.
    func testShouldShowARefreshedDocumentTypeThroughTheObjectsTheMainContextHeld() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let contract = try save(
            [
                "version": 2,
                "documentSchemas": [
                    "note": noteType(properties: ["message", "body"], messageMaxLength: 63, index: "byMessage")
                ]
            ],
            in: fixture
        ).contract

        let heldType = try XCTUnwrap(contract.documentTypes?.first { $0.name == "note" })
        let heldProperties = try XCTUnwrap(heldType.propertiesList)
        let heldIndices = try XCTUnwrap(heldType.indices)
        XCTAssertEqual(Set(heldProperties.map(\.name)), ["message", "body"])
        XCTAssertEqual(heldIndices.map(\.name), ["byMessage"])
        let heldMessage = try XCTUnwrap(heldProperties.first { $0.name == "message" })
        let heldBody = try XCTUnwrap(heldProperties.first { $0.name == "body" })
        let heldIndex = try XCTUnwrap(heldIndices.first)
        XCTAssertEqual(heldMessage.maxLength, 63)

        // `body` removed, `title` added, the index replaced by one on `title`,
        // and `message` longer.
        try save(
            [
                "version": 3,
                "documentSchemas": [
                    "note": noteType(properties: ["message", "title"], messageMaxLength: 100, index: "byTitle")
                ]
            ],
            in: fixture
        )

        // Read through the contract's relationship, as a view does. The held
        // objects of the deleted rows are only checked to be gone from it:
        // their attributes are not read.
        let type = try XCTUnwrap(contract.documentTypes?.first { $0.name == "note" })
        XCTAssertTrue(type === heldType)
        XCTAssertEqual(Set(type.properties?.keys.map { $0 } ?? []), ["message", "title"])
        let properties = type.propertiesList ?? []
        XCTAssertEqual(Set(properties.map(\.name)), ["message", "title"])
        XCTAssertFalse(properties.contains { $0 === heldBody })
        XCTAssertTrue(properties.contains { $0 === heldMessage })
        let indices = type.indices ?? []
        XCTAssertEqual(indices.map(\.name), ["byTitle"])
        XCTAssertFalse(indices.contains { $0 === heldIndex })
        XCTAssertEqual(heldMessage.maxLength, 100)
        try assertPendingEditUntouched(fixture)

        // Saving the pending edit later writes none of the old definition back.
        try fixture.main.save()
        let fresh = ModelContext(fixture.container)
        XCTAssertEqual(Set(try fresh.fetch(FetchDescriptor<PersistentProperty>()).map(\.name)), ["message", "title"])
        XCTAssertEqual(try fresh.fetch(FetchDescriptor<PersistentIndex>()).map(\.name), ["byTitle"])
        XCTAssertEqual(try storedRow(otherContractId, in: fixture.container).name, "Edited")
    }

    /// The UTF-8 bytes of the stored keyword rows, sorted.
    private func storedKeywordBytes(in container: ModelContainer) throws -> [[UInt8]] {
        let base58 = contractId.toBase58String()
        return try ModelContext(container).fetch(
            FetchDescriptor<PersistentKeyword>(predicate: #Predicate { $0.contractId == base58 })
        )
        .map { Array($0.keyword.utf8) }
        .sorted { $0.lexicographicallyPrecedes($1) }
    }

    /// Keywords that differ only in Unicode form are distinct to Platform:
    /// one replaces the other, and both can be kept side by side.
    func testShouldMatchKeywordsByTheirBytes() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        let composed = "caf\u{00E9}"
        let decomposed = "cafe\u{0301}"

        for (version, keywords) in [(3, [composed]), (4, [decomposed]), (5, [composed, decomposed])] {
            try save(["version": version, "keywords": keywords], in: fixture)
            XCTAssertEqual(
                try storedKeywordBytes(in: fixture.container),
                keywords.map { Array($0.utf8) }.sorted { $0.lexicographicallyPrecedes($1) }
            )
        }
    }

    // MARK: - Fields read as rs-dpp writes them

    func testShouldNameATokenByItsSingularFormThenItsDescriptionThenItsPosition() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        var described = token()
        described["conventions"] = ["$formatVersion": "0", "decimals": 2, "localizations": [:]]
        var bare = described
        bare["description"] = NSNull()

        let saved = try save(["version": 1, "tokens": ["0": token(), "1": described, "2": bare]], in: fixture)

        let names = (saved.contract.tokens ?? []).sorted { $0.position < $1.position }.map(\.name)
        XCTAssertEqual(names, ["Coin", "A coin", "Token 2"])
    }

    func testShouldReadWhoMayChangeATokensMainControlGroup() throws {
        let fixture = try makeFixture()
        defer { withExtendedLifetime(fixture.container) {} }
        var grouped = token()
        grouped["mainControlGroup"] = 1
        grouped["mainControlGroupCanBeModified"] = ["$type": "group", "position": 1]

        let saved = try save(["version": 1, "tokens": ["0": token(), "1": grouped]], in: fixture)

        let tokens = (saved.contract.tokens ?? []).sorted { $0.position < $1.position }
        XCTAssertEqual(tokens.map(\.mainControlGroupCanBeModified), ["NoOne", "Group:1"])
    }

    /// The settings sit under `config`; a contract without that section is
    /// read at its top level. Every value here differs from the row's default.
    func testShouldReadTheContractSettingsFromItsConfig() throws {
        let settings: [String: Any] = [
            "canBeDeleted": true,
            "readonly": true,
            "keepsHistory": true,
            "documentsKeepHistoryContractDefault": true,
            "documentsMutableContractDefault": false,
            "documentsCanBeDeletedContractDefault": false
        ]
        for fields in [["config": settings], settings] {
            let fixture = try makeFixture()
            defer { withExtendedLifetime(fixture.container) {} }
            let row = try save(fields.merging(["version": 1]) { $1 }, in: fixture).contract
            XCTAssertTrue(row.canBeDeleted)
            XCTAssertTrue(row.readonly)
            XCTAssertTrue(row.keepsHistory)
            XCTAssertTrue(row.documentsKeepHistoryContractDefault)
            XCTAssertFalse(row.documentsMutableContractDefault)
            XCTAssertFalse(row.documentsCanBeDeletedContractDefault)
        }
    }

    // MARK: - The plan

    func testShouldDecodeThePlanRustWrites() throws {
        XCTAssertEqual(
            try ContractSavePlan.decode(
                fromJSON: #"{"change":"keptNewer","version":3,"defaultName":"Coin Token Contract"}"#
            ),
            ContractSavePlan(change: .keptNewer, defaultName: "Coin Token Contract")
        )
        XCTAssertThrowsError(
            try ContractSavePlan.decode(fromJSON: #"{"change":"other","version":3,"defaultName":"n"}"#)
        ) { error in
            guard case PlatformWalletError.deserialization = error else {
                return XCTFail("expected deserialization, got \(error)")
            }
        }
    }
}
