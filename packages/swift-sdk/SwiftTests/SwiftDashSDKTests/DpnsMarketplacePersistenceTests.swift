import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

final class DpnsMarketplacePersistenceTests: XCTestCase {
    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    private let walletId = Data(repeating: 0xAA, count: 32)
    private let ownerId = Data(repeating: 0x11, count: 32)
    private let nextOwnerId = Data(repeating: 0x22, count: 32)

    override func setUpWithError() throws {
        try super.setUpWithError()
        container = try DashModelContainer.createInMemory()
        handler = PlatformWalletPersistenceHandler(
            modelContainer: container,
            network: .testnet
        )
    }

    override func tearDown() {
        handler = nil
        container = nil
        super.tearDown()
    }

    private func identitySnapshot(
        id: Data,
        names: [(label: String, acquiredAt: UInt64)]
    ) -> PlatformWalletPersistenceHandler.IdentityEntrySnapshot {
        .init(
            identityId: id,
            balance: 0,
            revision: 1,
            identityIndex: 0,
            label: nil,
            status: 0,
            walletId: walletId,
            dpnsNames: names,
            dashpayProfile: nil,
            contactProfiles: []
        )
    }

    private func applyIdentitySnapshot(
        id: Data = Data(repeating: 0x11, count: 32),
        names: [(label: String, acquiredAt: UInt64)]
    ) {
        handler.beginChangeset(walletId: walletId)
        handler.persistIdentities(
            walletId: walletId,
            upserts: [identitySnapshot(id: id, names: names)],
            removed: []
        )
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    /// A cold restore hands Rust every OWNED name the store knows, so the
    /// in-memory list is never empty/truncated before the first complete
    /// fetch: a capped fetch can then only add, and no snapshot reads an
    /// owned pick outside the fetched prefix as departed. Rows retained as
    /// not owned stay out of the restored list.
    func testColdRestoreCarriesEveryOwnedNameToRust() throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)
        let identity = PersistentIdentity(
            identityId: ownerId, mainDpnsName: "Carol", network: .testnet)
        identity.wallet = wallet
        context.insert(identity)
        for (label, acquiredAt, owned) in [
            ("Bob", UInt64(20), true), ("Alice", 10, true), ("Carol", 30, true), ("Dave", 5, false),
        ] {
            let row = PersistentDPNSName(identity: identity, label: label, acquiredAt: acquiredAt)
            row.isOwned = owned
            context.insert(row)
        }
        try context.save()

        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored)
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        let restored = try XCTUnwrap(entries[0].identities)[0]
        let names = try XCTUnwrap(restored.dpns_names)
        let labels = (0..<Int(restored.dpns_names_count)).map { String(cString: names[$0]!) }
        XCTAssertEqual(labels, ["Alice", "Bob", "Carol"])
    }

    /// An identity row can be shared across networks, so a cold restore
    /// hands Rust only the owned names of the restoring wallet's network,
    /// never the ones another network stored for the same identity row.
    func testColdRestoreCarriesOnlyTheWalletNetworksNamesToRust() throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)
        let identity = PersistentIdentity(identityId: ownerId, network: .testnet)
        identity.wallet = wallet
        context.insert(identity)
        for (label, acquiredAt, network) in [
            ("Alice", UInt64(10), Network.testnet), ("Bob", 20, .devnet), ("Carol", 30, .testnet),
        ] {
            let row = PersistentDPNSName(identity: identity, label: label, acquiredAt: acquiredAt)
            row.network = network
            context.insert(row)
        }
        try context.save()

        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored)
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        let restored = try XCTUnwrap(entries[0].identities)[0]
        let names = try XCTUnwrap(restored.dpns_names)
        let labels = (0..<Int(restored.dpns_names_count)).map { String(cString: names[$0]!) }
        XCTAssertEqual(labels, ["Alice", "Carol"])
    }

    func testMarketplaceColumnsHaveMigrationSafeDefaults() {
        let identity = PersistentIdentity(
            identityId: ownerId,
            isLocal: false,
            network: .testnet
        )
        let row = PersistentDPNSName(identity: identity, label: "Alice")

        XCTAssertNil(row.documentIdBase58)
        XCTAssertNil(row.priceCredits)
        XCTAssertEqual(row.saleStatusRaw, 0)
        XCTAssertNil(row.counterpartyIdBase58)
        XCTAssertNil(row.documentCreatedAtMs)
        XCTAssertNil(row.documentUpdatedAtMs)
        XCTAssertNil(row.documentTransferredAtMs)
        XCTAssertEqual(row.marketplaceUpdatedAt, 0)
        XCTAssertNil(row.saleStatus)
    }

    func testCanonicalSnapshotsHideDepartedHistoryAndDeleteCacheOnlyRows() throws {
        let context = ModelContext(container)
        let owner = PersistentIdentity(
            identityId: ownerId,
            isLocal: false,
            dpnsName: "Alice",
            mainDpnsName: "Alice",
            network: .testnet
        )
        let alice = PersistentDPNSName(identity: owner, label: "Alice", acquiredAt: 10)
        alice.documentIdBase58 = Data(repeating: 0x33, count: 32).toBase58String()
        let bob = PersistentDPNSName(identity: owner, label: "Bob", acquiredAt: 20)
        context.insert(owner)
        context.insert(alice)
        context.insert(bob)
        try context.save()

        // Alice leaves the canonical owned set. Keep its marketplace history,
        // while Bob becomes the fallback display name. The main-name pick
        // stays as the user wrote it; readers skip it once it is not owned.
        handler.beginChangeset(walletId: walletId)
        handler.persistIdentities(
            walletId: walletId,
            upserts: [identitySnapshot(id: ownerId, names: [("Bob", 20)])],
            removed: []
        )
        XCTAssertTrue(handler.persistDpnsNameStates(
            walletId: walletId,
            upserts: [
                .init(
                    documentIdBase58: alice.documentIdBase58!,
                    walletIdentityId: ownerId,
                    label: "Alice",
                    normalizedLabel: PersistentDPNSName.normalize("Alice"),
                    normalizedParentDomainName: PersistentDPNSName.normalize("dash"),
                    priceCredits: 5_000,
                    statusRaw: 1,
                    counterpartyIdBase58: Data(repeating: 0x44, count: 32).toBase58String(),
                    createdAtMs: 11,
                    updatedAtMs: 12,
                    transferredAtMs: 13,
                    lastSyncedAtMs: 100
                )
            ],
            removed: []
        ))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        var readContext = ModelContext(container)
        var owned = try readContext.fetch(
            FetchDescriptor<PersistentDPNSName>(
                predicate: PersistentDPNSName.predicate(identityId: ownerId, network: .testnet)
            )
        )
        XCTAssertEqual(owned.map(\.label), ["Bob"])
        var identity = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: ownerId))
        XCTAssertEqual(identity.mainDpnsName, "Alice")
        XCTAssertNil(identity.ownedMainDpnsName)
        XCTAssertEqual(identity.dpnsName, "Bob")
        XCTAssertEqual(identity.displayName, "Bob")

        // An empty canonical snapshot removes Bob (cache-only), keeps Alice's
        // sold history, and clears the stale display scalar.
        applyIdentitySnapshot(id: ownerId, names: [])
        readContext = ModelContext(container)
        owned = try readContext.fetch(
            FetchDescriptor<PersistentDPNSName>(
                predicate: PersistentDPNSName.predicate(identityId: ownerId, network: .testnet)
            )
        )
        XCTAssertTrue(owned.isEmpty)
        let allRows = try readContext.fetch(FetchDescriptor<PersistentDPNSName>())
        XCTAssertEqual(allRows.count, 1)
        XCTAssertEqual(allRows.first?.label, "Alice")
        XCTAssertEqual(allRows.first?.isOwned, false)
        XCTAssertEqual(allRows.first?.saleStatusRaw, 1)
        XCTAssertEqual(allRows.first?.documentCreatedAtMs, 11)
        XCTAssertEqual(allRows.first?.documentUpdatedAtMs, 12)
        XCTAssertEqual(allRows.first?.documentTransferredAtMs, 13)
        identity = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: ownerId))
        XCTAssertNil(identity.ownedMainDpnsName)
        XCTAssertNil(identity.dpnsName)
    }

    /// A pick with no marketplace history that leaves the owned set keeps its
    /// row (not owned), so an identity left with no other names does not read
    /// as unhydrated and resurface the departed pick.
    func testDepartedCacheOnlyPickIsNotDisplayed() throws {
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10)])
        let context = ModelContext(container)
        XCTAssertTrue(PersistentIdentity.updateMainDpnsName(
            in: context, identityId: ownerId, mainDpnsName: "Alice"))
        try context.save()

        applyIdentitySnapshot(id: ownerId, names: [])

        let readContext = ModelContext(container)
        let identity = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: ownerId))
        XCTAssertEqual(identity.mainDpnsName, "Alice")
        XCTAssertEqual(identity.dpnsNames.map(\.label), ["Alice"])
        XCTAssertEqual(identity.dpnsNames.first?.isOwned, false)
        XCTAssertNil(identity.ownedMainDpnsName)
        XCTAssertNotEqual(identity.displayName, "Alice")

        // Owning it again brings the pick back.
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10)])
        let reread = try XCTUnwrap(PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId))
        XCTAssertEqual(reread.ownedMainDpnsName, "Alice")
    }

    /// A retained not-owned row is written once, when it departs: later
    /// snapshots that still omit it leave it untouched instead of re-dirtying
    /// it with a fresh `lastUpdated`.
    func testRetainedNotOwnedPickRowIsNotRewrittenByLaterSnapshots() throws {
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10), ("Bob", 20)])
        let context = ModelContext(container)
        XCTAssertTrue(PersistentIdentity.updateMainDpnsName(
            in: context, identityId: ownerId, mainDpnsName: "Alice"))
        try context.save()

        applyIdentitySnapshot(id: ownerId, names: [("Bob", 20)])
        let departedAt = try XCTUnwrap(
            PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId)?
                .dpnsNames.first { $0.label == "Alice" }?.lastUpdated)

        applyIdentitySnapshot(id: ownerId, names: [("Bob", 20)])
        applyIdentitySnapshot(id: ownerId, names: [("Bob", 20)])

        let identity = try XCTUnwrap(PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId))
        let alice = try XCTUnwrap(identity.dpnsNames.first { $0.label == "Alice" })
        XCTAssertFalse(alice.isOwned)
        XCTAssertEqual(alice.lastUpdated, departedAt)
        XCTAssertNil(identity.ownedMainDpnsName)
    }

    /// A departed pick with no display cache (`dpnsName` never set — a pick
    /// alone does not fill it) still falls back to another owned name.
    func testDisplayFallsBackToAnOwnedNameWhenTheDisplayCacheIsNil() throws {
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10), ("Bob", 20)])
        let context = ModelContext(container)
        XCTAssertTrue(PersistentIdentity.updateMainDpnsName(
            in: context, identityId: ownerId, mainDpnsName: "Alice"))
        try XCTUnwrap(PersistentIdentity.fetch(in: context, identityId: ownerId)).dpnsName = nil
        try context.save()

        applyIdentitySnapshot(id: ownerId, names: [("Bob", 20)])

        let identity = try XCTUnwrap(PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId))
        XCTAssertEqual(identity.mainDpnsName, "Alice")
        XCTAssertNil(identity.ownedMainDpnsName)
        XCTAssertEqual(identity.dpnsName, "Bob")
        XCTAssertEqual(identity.displayName, "Bob")
    }

    /// A pick stored without any name row (older data) is not trusted as
    /// unhydrated once an authoritative snapshot omits it, and comes back
    /// when a snapshot carries it again.
    func testScalarOnlyPickOmittedBySnapshotIsNotDisplayed() throws {
        let context = ModelContext(container)
        context.insert(PersistentIdentity(
            identityId: ownerId,
            isLocal: false,
            mainDpnsName: "Alice",
            network: .testnet
        ))
        try context.save()

        applyIdentitySnapshot(id: ownerId, names: [])
        var identity = try XCTUnwrap(PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId))
        XCTAssertEqual(identity.mainDpnsName, "Alice")
        XCTAssertNil(identity.ownedMainDpnsName)
        XCTAssertNotEqual(identity.displayName, "Alice")

        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10)])
        identity = try XCTUnwrap(PersistentIdentity.fetch(in: ModelContext(container), identityId: ownerId))
        XCTAssertEqual(identity.ownedMainDpnsName, "Alice")
        XCTAssertEqual(identity.displayName, "Alice")
    }

    /// A snapshot that momentarily lacks the picked name (a cold start adds
    /// names before the in-memory list is whole) must not replace the pick.
    func testMainNamePickSurvivesAnIncompleteSnapshot() throws {
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10), ("Bob", 20)])
        let context = ModelContext(container)
        XCTAssertTrue(PersistentIdentity.updateMainDpnsName(
            in: context, identityId: ownerId, mainDpnsName: "Bob"))
        try context.save()

        applyIdentitySnapshot(id: ownerId, names: [("Alice", 30)])
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 30), ("Bob", 30)])

        let readContext = ModelContext(container)
        let identity = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: ownerId))
        XCTAssertEqual(identity.mainDpnsName, "Bob")
        XCTAssertEqual(identity.ownedMainDpnsName, "Bob")
        XCTAssertEqual(identity.displayName, "Bob")
    }

    func testMarketplaceCallbackCannotRestoreOwnershipRemovedByCanonicalSnapshot() throws {
        let documentId = Data(repeating: 0x35, count: 32).toBase58String()
        let context = ModelContext(container)
        let owner = PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet)
        let row = PersistentDPNSName(identity: owner, label: "Alice")
        row.documentIdBase58 = documentId
        context.insert(owner)
        context.insert(row)
        try context.save()

        // Commit the canonical ownership removal first. The later marketplace
        // update is a separate persistence round, matching independent sync
        // callbacks that can arrive well after the identity snapshot.
        applyIdentitySnapshot(id: ownerId, names: [])

        handler.beginChangeset(walletId: walletId)
        // Deliberately disagree with the already-committed identity snapshot.
        // Marketplace status is metadata relative to its tracked identity, not
        // ownership authority for the label cache, so this must not flip
        // `isOwned` back to true.
        XCTAssertTrue(handler.persistDpnsNameStates(
            walletId: walletId,
            upserts: [
                .init(
                    documentIdBase58: documentId,
                    walletIdentityId: ownerId,
                    label: "Alice",
                    normalizedLabel: PersistentDPNSName.normalize("Alice"),
                    normalizedParentDomainName: PersistentDPNSName.normalize("dash"),
                    priceCredits: nil,
                    statusRaw: 0,
                    counterpartyIdBase58: nil,
                    createdAtMs: nil,
                    updatedAtMs: nil,
                    transferredAtMs: nil,
                    lastSyncedAtMs: 200
                )
            ],
            removed: []
        ))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let readContext = ModelContext(container)
        let persisted = try XCTUnwrap(
            readContext.fetch(FetchDescriptor<PersistentDPNSName>()).first
        )
        XCTAssertFalse(persisted.isOwned)
        XCTAssertEqual(persisted.saleStatusRaw, 0)
        XCTAssertTrue(try readContext.fetch(
            FetchDescriptor<PersistentDPNSName>(
                predicate: PersistentDPNSName.predicate(identityId: ownerId, network: .testnet)
            )
        ).isEmpty)
    }

    // MARK: - A name traded between two identities on this device

    private let otherWalletId = Data(repeating: 0xBB, count: 32)
    private let tradedDocumentId = Data(repeating: 0x36, count: 32)

    private func inRound(_ walletId: Data, _ body: () -> Void) {
        handler.beginChangeset(walletId: walletId)
        body()
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func labels(_ walletId: Data, _ id: Data, _ names: String...) {
        inRound(walletId) {
            handler.persistIdentities(
                walletId: walletId,
                upserts: [identitySnapshot(id: id, names: names.map { (label: $0, acquiredAt: 10) })],
                removed: []
            )
        }
    }

    /// The state of "Alice" for one identity: owned, or sold to `soldTo`.
    private func aliceState(
        _ id: Data, soldTo: Data? = nil, documentId: Data? = nil, at: UInt64 = 10
    ) -> PlatformWalletPersistenceHandler.DpnsNameStateSnapshot {
        .init(
            documentIdBase58: (documentId ?? tradedDocumentId).toBase58String(),
            walletIdentityId: id,
            label: "Alice",
            normalizedLabel: "a11ce",
            normalizedParentDomainName: "dash",
            priceCredits: nil,
            statusRaw: soldTo == nil ? 0 : 1,
            counterpartyIdBase58: soldTo?.toBase58String(),
            createdAtMs: 1,
            updatedAtMs: 2,
            transferredAtMs: 3,
            lastSyncedAtMs: at
        )
    }

    private func states(
        _ walletId: Data,
        _ upserts: [PlatformWalletPersistenceHandler.DpnsNameStateSnapshot],
        removed: [(documentIdBase58: String, walletIdentityId: Data)] = []
    ) {
        inRound(walletId) {
            XCTAssertTrue(handler.persistDpnsNameStates(
                walletId: walletId, upserts: upserts, removed: removed))
        }
    }

    private func rows(of id: Data) throws -> [PersistentDPNSName] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentDPNSName>(
            predicate: #Predicate { $0.identity.identityId == id }))
    }

    private func ownedLabels(of id: Data) throws -> [String] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentDPNSName>(
            predicate: PersistentDPNSName.predicate(identityId: id, network: .testnet))).map(\.label)
    }

    /// The one row the marketplace screen lists for the identity.
    private func trackedRow(of id: Data) throws -> PersistentDPNSName {
        let tracked = try ModelContext(container).fetch(FetchDescriptor<PersistentDPNSName>(
            predicate: PersistentDPNSName.trackedPredicate(identityId: id, network: .testnet)))
        XCTAssertEqual(tracked.count, 1)
        return try XCTUnwrap(tracked.first)
    }

    private func assertSold(
        from seller: Data, to buyer: Data, file: StaticString = #filePath, line: UInt = #line
    ) throws {
        XCTAssertEqual(try ownedLabels(of: seller), [], file: file, line: line)
        XCTAssertEqual(try trackedRow(of: seller).saleStatus, .sold(to: buyer), file: file, line: line)
        XCTAssertEqual(try ownedLabels(of: buyer), ["Alice"], file: file, line: line)
        XCTAssertEqual(try trackedRow(of: buyer).saleStatus, .owned, file: file, line: line)
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentDPNSName>()), 2,
            file: file, line: line)
    }

    /// Runs `body` on an on-disk store. `reopen` closes it and opens it
    /// again, as an app restart does.
    private func withStoreOnDisk(_ body: (_ reopen: () throws -> Void) throws -> Void) throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let reopen = {
            self.handler = nil
            self.container = nil
            self.container = try DashModelContainer.create(
                url: directory.appendingPathComponent("names.store"))
            self.handler = PlatformWalletPersistenceHandler(
                modelContainer: self.container, network: .testnet)
        }
        try reopen()
        try body(reopen)
        handler = nil
        container = nil
    }

    func testSaleWithinOneWalletShowsOnBothIdentities() throws {
        try withStoreOnDisk { reopen in
            labels(walletId, ownerId, "Alice")
            labels(walletId, nextOwnerId)
            states(walletId, [aliceState(ownerId)])

            labels(walletId, ownerId)
            labels(walletId, nextOwnerId, "Alice")
            states(walletId, [aliceState(ownerId, soldTo: nextOwnerId), aliceState(nextOwnerId)])
            try assertSold(from: ownerId, to: nextOwnerId)
            try reopen()
            try assertSold(from: ownerId, to: nextOwnerId)

            // Sold back, then sold again: one row each, with the latest state.
            labels(walletId, nextOwnerId)
            labels(walletId, ownerId, "Alice")
            states(walletId, [
                aliceState(ownerId, at: 20), aliceState(nextOwnerId, soldTo: ownerId, at: 20),
            ])
            try assertSold(from: nextOwnerId, to: ownerId)
            labels(walletId, ownerId)
            labels(walletId, nextOwnerId, "Alice")
            states(walletId, [
                aliceState(ownerId, soldTo: nextOwnerId, at: 30), aliceState(nextOwnerId, at: 30),
            ])
            try assertSold(from: ownerId, to: nextOwnerId)
            XCTAssertEqual(try trackedRow(of: ownerId).marketplaceUpdatedAt, 30)
        }
    }

    func testSaleBetweenTwoWalletsShowsOnBothWhicheverSyncsLast() throws {
        try withStoreOnDisk { reopen in
            let context = ModelContext(container)
            for id in [walletId, otherWalletId] {
                context.insert(PersistentWallet(walletId: id, network: .testnet))
            }
            try context.save()
            labels(walletId, ownerId, "Alice")
            states(walletId, [aliceState(ownerId)])

            labels(otherWalletId, nextOwnerId, "Alice")
            states(otherWalletId, [aliceState(nextOwnerId)])
            labels(walletId, ownerId)
            states(walletId, [aliceState(ownerId, soldTo: nextOwnerId)])
            try assertSold(from: ownerId, to: nextOwnerId)

            labels(otherWalletId, nextOwnerId, "Alice")
            states(otherWalletId, [aliceState(nextOwnerId, at: 20)])
            try assertSold(from: ownerId, to: nextOwnerId)
            try reopen()
            try assertSold(from: ownerId, to: nextOwnerId)
        }
    }

    /// The name was deleted and registered again: the identity still has one
    /// row for it, and retiring the old document leaves that row alone.
    func testNameRegisteredAgainReplacesTheIdentitysRow() throws {
        labels(walletId, ownerId, "Alice")
        states(walletId, [aliceState(ownerId)])
        let again = Data(repeating: 0x38, count: 32)
        states(
            walletId, [aliceState(ownerId, documentId: again)],
            removed: [(documentIdBase58: tradedDocumentId.toBase58String(), walletIdentityId: ownerId)])

        XCTAssertEqual(try rows(of: ownerId).count, 1)
        XCTAssertEqual(try trackedRow(of: ownerId).documentIdBase58, again.toBase58String())
    }

    /// The removal arrives as Rust sends it, through the C callback.
    func testRemovingOneSidesStateLeavesTheOthers() throws {
        labels(walletId, ownerId)
        labels(walletId, nextOwnerId, "Alice")
        states(walletId, [aliceState(ownerId, soldTo: nextOwnerId), aliceState(nextOwnerId)])

        let callbacks = handler.makeCallbacks()
        defer { Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(callbacks.context!).release() }
        let persist = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_persist_dpns_name_states_fn)
        var key = DpnsNameStateKeyFFI()
        withUnsafeMutableBytes(of: &key.document_id) { $0.copyBytes(from: tradedDocumentId) }
        withUnsafeMutableBytes(of: &key.wallet_identity_id) { $0.copyBytes(from: nextOwnerId) }
        inRound(walletId) {
            let rc: Int32 = walletId.withUnsafeBytes { wallet in
                persist(
                    callbacks.context, wallet.bindMemory(to: UInt8.self).baseAddress, nil, 0, &key, 1)
            }
            XCTAssertEqual(rc, 0)
        }

        let buyer = try XCTUnwrap(rows(of: nextOwnerId).first)
        XCTAssertNil(buyer.documentIdBase58)
        XCTAssertTrue(buyer.isOwned)
        XCTAssertEqual(try trackedRow(of: ownerId).saleStatus, .sold(to: nextOwnerId))
    }

    func testDeletingAnIdentityRemovesOnlyItsOwnNameRows() throws {
        for deleted in [ownerId, nextOwnerId] {
            labels(walletId, ownerId)
            labels(walletId, nextOwnerId, "Alice")
            states(walletId, [aliceState(ownerId, soldTo: nextOwnerId), aliceState(nextOwnerId)])
            try assertSold(from: ownerId, to: nextOwnerId)

            inRound(walletId) {
                handler.persistIdentities(walletId: walletId, upserts: [], removed: [deleted])
            }

            let kept = deleted == ownerId ? nextOwnerId : ownerId
            XCTAssertTrue(try rows(of: deleted).isEmpty)
            XCTAssertEqual(try rows(of: kept).count, 1)
            XCTAssertNotNil(try trackedRow(of: kept).saleStatus)
        }
    }

    /// The seller's pick of the name it sold is skipped, and its display
    /// falls back to a name it still owns, while the buyer shows the name.
    func testSoldPickIsNotDisplayedForTheSeller() throws {
        labels(walletId, ownerId, "Alice", "Bob")
        labels(walletId, nextOwnerId)
        let context = ModelContext(container)
        for id in [ownerId, nextOwnerId] {
            XCTAssertTrue(PersistentIdentity.updateMainDpnsName(
                in: context, identityId: id, mainDpnsName: "Alice"))
        }
        try context.save()

        labels(walletId, ownerId, "Bob")
        labels(walletId, nextOwnerId, "Alice")

        let readContext = ModelContext(container)
        let seller = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: ownerId))
        XCTAssertNil(seller.ownedMainDpnsName)
        XCTAssertEqual(seller.dpnsName, "Bob")
        XCTAssertEqual(seller.displayName, "Bob")
        let buyer = try XCTUnwrap(PersistentIdentity.fetch(in: readContext, identityId: nextOwnerId))
        XCTAssertEqual(buyer.ownedMainDpnsName, "Alice")

        // Owning the same label on another network does not bring it back.
        let elsewhere = PersistentDPNSName(identity: seller, label: "Alice")
        elsewhere.networkRaw = Network.mainnet.rawValue
        readContext.insert(elsewhere)
        try readContext.save()
        XCTAssertNil(seller.ownedMainDpnsName)
    }

    /// An identity with a pick and no name rows yet: another identity's owned
    /// row of the name refutes the pick, one kept as history does not.
    func testPickWithoutRowsYieldsOnlyToAnotherIdentityThatOwnsTheName() throws {
        let context = ModelContext(container)
        context.insert(PersistentIdentity(
            identityId: nextOwnerId, isLocal: false, mainDpnsName: "Alice", network: .testnet))
        try context.save()
        labels(walletId, ownerId, "Alice")
        states(walletId, [aliceState(ownerId)])

        func pick() throws -> String? {
            try XCTUnwrap(PersistentIdentity.fetch(
                in: ModelContext(container), identityId: nextOwnerId)).ownedMainDpnsName
        }
        XCTAssertNil(try pick())

        labels(walletId, ownerId)
        states(walletId, [aliceState(ownerId, soldTo: nextOwnerId)])
        XCTAssertEqual(try pick(), "Alice")
    }

    /// A cold restore hands Rust the buyer's name and not the seller's.
    func testColdRestoreCarriesASoldNameOnlyForItsOwner() throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)
        try context.save()
        labels(walletId, ownerId)
        labels(walletId, nextOwnerId, "Alice")
        states(walletId, [aliceState(ownerId, soldTo: nextOwnerId), aliceState(nextOwnerId)])

        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored)
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        XCTAssertEqual(entries[0].identities_count, 2)
        let identities = try XCTUnwrap(entries[0].identities)
        for i in 0..<2 {
            let isBuyer = withUnsafeBytes(of: identities[i].identity_id) { Data($0) } == nextOwnerId
            XCTAssertEqual(identities[i].dpns_names_count, isBuyer ? 1 : 0)
        }
    }

    func testMarketplaceRemovalClearsOnlyMarketplaceColumns() throws {
        let documentId = Data(repeating: 0x37, count: 32).toBase58String()
        let context = ModelContext(container)
        let owner = PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet)
        let row = PersistentDPNSName(identity: owner, label: "Alice", acquiredAt: 40)
        row.documentIdBase58 = documentId
        row.priceCredits = 12_345
        row.saleStatusRaw = 2
        row.counterpartyIdBase58 = nextOwnerId.toBase58String()
        row.documentCreatedAtMs = 41
        row.documentUpdatedAtMs = 42
        row.documentTransferredAtMs = 43
        row.marketplaceUpdatedAt = 400
        context.insert(owner)
        context.insert(row)
        try context.save()

        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistDpnsNameStates(
            walletId: walletId,
            upserts: [],
            removed: [(documentIdBase58: documentId, walletIdentityId: ownerId)]
        ))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let readContext = ModelContext(container)
        let rows = try readContext.fetch(FetchDescriptor<PersistentDPNSName>())
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows.first?.label, "Alice")
        XCTAssertEqual(rows.first?.acquiredAt, 40)
        XCTAssertEqual(rows.first?.isOwned, true)
        XCTAssertNil(rows.first?.documentIdBase58)
        XCTAssertNil(rows.first?.priceCredits)
        XCTAssertEqual(rows.first?.saleStatusRaw, 0)
        XCTAssertNil(rows.first?.counterpartyIdBase58)
        XCTAssertNil(rows.first?.documentCreatedAtMs)
        XCTAssertNil(rows.first?.documentUpdatedAtMs)
        XCTAssertNil(rows.first?.documentTransferredAtMs)
        XCTAssertEqual(rows.first?.marketplaceUpdatedAt, 0)
    }

    /// The container is shared by the managers of every network and one
    /// identity row can carry name rows of several networks, so the
    /// owned-name query returns only the rows of the network it is given.
    func testOwnedNamesPredicateReturnsOnlyRowsOfTheGivenNetwork() throws {
        let context = ModelContext(container)
        let identity = PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet)
        context.insert(identity)
        let rows: [(label: String, network: Network, owned: Bool)] = [
            ("Alice", .testnet, true),
            ("Bob", .testnet, true),
            ("Carol", .testnet, false),
            ("Alice", .devnet, true),
            ("Dave", .devnet, true),
        ]
        for (label, network, owned) in rows {
            let row = PersistentDPNSName(identity: identity, label: label)
            row.network = network
            row.isOwned = owned
            context.insert(row)
        }
        try context.save()

        func ownedLabels(on network: Network) throws -> [String] {
            try ModelContext(container).fetch(
                FetchDescriptor<PersistentDPNSName>(
                    predicate: PersistentDPNSName.predicate(identityId: ownerId, network: network)
                )
            ).map(\.label).sorted()
        }
        XCTAssertEqual(try ownedLabels(on: .testnet), ["Alice", "Bob"])
        XCTAssertEqual(try ownedLabels(on: .devnet), ["Alice", "Dave"])
        XCTAssertTrue(try ownedLabels(on: .mainnet).isEmpty)
    }

    /// A snapshot carries one network's names, so its sweep leaves alone the
    /// rows another network stored for an identity row both networks share.
    func testSnapshotLeavesAnotherNetworksNamesOfTheIdentityAlone() throws {
        applyIdentitySnapshot(id: ownerId, names: [("Alice", 10)])
        let context = ModelContext(container)
        let identity = try XCTUnwrap(PersistentIdentity.fetch(in: context, identityId: ownerId))
        let carol = PersistentDPNSName(identity: identity, label: "Carol", acquiredAt: 20)
        carol.network = .devnet
        context.insert(carol)
        try context.save()

        // The testnet snapshot omits both names; only its own network's goes.
        applyIdentitySnapshot(id: ownerId, names: [])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentDPNSName>())
        XCTAssertEqual(rows.map(\.label), ["Carol"])
        XCTAssertEqual(rows.first?.network, .devnet)
        XCTAssertEqual(rows.first?.isOwned, true)
    }

    func testOptionalIdentifiersRequireExactly32Bytes() throws {
        XCTAssertNil(try ManagedPlatformWallet.validatedOptionalIdentifier(nil, parameter: "id"))
        XCTAssertEqual(
            try ManagedPlatformWallet.validatedOptionalIdentifier(
                Data(repeating: 1, count: 32),
                parameter: "id"
            )?.count,
            32
        )
        XCTAssertThrowsError(
            try ManagedPlatformWallet.validatedOptionalIdentifier(
                Data(repeating: 1, count: 31),
                parameter: "id"
            )
        )
        XCTAssertThrowsError(
            try ManagedPlatformWallet.validatedOptionalIdentifier(
                Data(repeating: 1, count: 33),
                parameter: "id"
            )
        )
    }
}
