import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// The SwiftData store of the wallet's pending operations: Rust's own check
/// of a host store, run through the real callbacks, and what only the Swift
/// side can show (the rows on disk, per network, and a failing save).
final class PendingOperationRowStoreTests: XCTestCase {
    private let wallet = Data(repeating: 1, count: 32)

    private func row(
        id: UInt8, intent: String = "intent", open: Bool = true, gates: [Data] = [], body: Data = Data([1, 2, 3])
    ) -> PendingOperationRowStore.Row {
        PendingOperationRowStore.Row(
            id: Data(repeating: id, count: 16), walletId: wallet, intentKey: intent, isOpen: open,
            createdAt: 100, closedAt: open ? nil : 200, gateKeys: gates, body: body)
    }

    private func storedRows(_ container: ModelContainer) throws -> [PersistentPendingOperation] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentPendingOperation>())
    }

    /// Run Rust's check of a host store against `store`, answering its
    /// failure message.
    private func check(_ store: PendingOperationRowStore) -> String? {
        var callbacks = store.makeCallbacks()
        do {
            try platform_wallet_pending_operation_store_check(&callbacks).check()
            return nil
        } catch {
            return String(describing: error)
        }
    }

    func testShouldPassRustsCheckOfAHostStoreInMemory() throws {
        let container = try DashModelContainer.createInMemory()

        XCTAssertNil(check(PendingOperationRowStore(modelContainer: container, network: .testnet)))
        // The check removes what it wrote, gates included.
        XCTAssertEqual(try storedRows(container).count, 0)
        XCTAssertEqual(
            try ModelContext(container).fetch(FetchDescriptor<PersistentPendingOperationGate>()).count, 0)
    }

    func testShouldPassRustsCheckOfAHostStoreOnDisk() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let container = try DashModelContainer.create(url: directory.appendingPathComponent("dash.store"))

        XCTAssertNil(check(PendingOperationRowStore(modelContainer: container, network: .testnet)))
        XCTAssertEqual(try storedRows(container).count, 0)
    }

    /// Each save asks for a full sync of the store's file and of its
    /// write-ahead log, and the store reads back what it saved.
    func testShouldAskForAFullSyncOfTheStoresFilesAfterEachSave() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("dash.store")
        let store = PendingOperationRowStore(
            modelContainer: try DashModelContainer.create(url: url), network: .testnet)

        XCTAssertEqual(try store.insert(row(id: 1)), .inserted)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path + "-wal"))
        XCTAssertEqual(store.fullSyncsIssued, 2)
        XCTAssertTrue(try store.put(row(id: 1, body: Data([4]))))
        XCTAssertEqual(store.fullSyncsIssued, 4)

        XCTAssertEqual(try store.body(Data(repeating: 1, count: 16)), Data([4]))
        XCTAssertEqual(
            try PendingOperationRowStore(modelContainer: try DashModelContainer.create(url: url), network: .testnet)
                .body(Data(repeating: 1, count: 16)),
            Data([4]))
    }

    /// Rust gives up the store's reference when its use of the table ends.
    func testShouldBeReleasedByRustAfterTheLastCall() throws {
        let container = try DashModelContainer.createInMemory()
        weak var released: PendingOperationRowStore?
        do {
            let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
            released = store
            XCTAssertNil(check(store))
        }
        XCTAssertNil(released)
    }

    /// What a worker that outlived its manager's teardown meets: every call
    /// is refused, so it cannot write over the next manager's rows.
    func testShouldRefuseEveryCallOnceItIsRetired() throws {
        let container = try DashModelContainer.createInMemory()
        let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
        XCTAssertNil(check(store))

        store.retire()

        let failure = try XCTUnwrap(check(store))
        XCTAssertTrue(failure.contains("PendingOperationRowStore.retired"), failure)
    }

    func testShouldFailRustsCheckWithTheReasonWhileSavesFail() throws {
        let container = try DashModelContainer.createInMemory()
        let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
        store.failSaves(with: NSError(domain: NSCocoaErrorDomain, code: 134_030))

        let failure = try XCTUnwrap(check(store))

        XCTAssertTrue(failure.contains("NSCocoaErrorDomain 134030"), failure)
        // A failed call stores nothing, and the store works again after.
        XCTAssertEqual(try storedRows(container).count, 0)
        store.failSaves(with: nil)
        XCTAssertNil(check(store))
    }

    func testShouldStoreNothingOfACallWhoseSaveFailed() throws {
        let container = try DashModelContainer.createInMemory()
        let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
        XCTAssertEqual(try store.insert(row(id: 1, gates: [Data([9])])), .inserted)

        store.failSaves(with: NSError(domain: NSCocoaErrorDomain, code: 134_030))
        XCTAssertThrowsError(try store.insert(row(id: 2, intent: "other")))
        XCTAssertThrowsError(try store.put(row(id: 1, open: false, body: Data([7]))))
        XCTAssertThrowsError(try store.delete(Data(repeating: 1, count: 16)))
        XCTAssertThrowsError(try store.purgeWallet(wallet))
        store.failSaves(with: nil)

        XCTAssertEqual(try store.bodies(walletId: wallet, openOnly: true), [Data([1, 2, 3])])
        // The gate is still held.
        XCTAssertEqual(
            try store.insert(row(id: 3, intent: "third", gates: [Data([8]), Data([9])])),
            .gateHeld(index: 1, by: Data(repeating: 1, count: 16)))
    }

    func testShouldKeepRowsAcrossAReopenedContainer() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("dash.store")
        func open() throws -> ModelContainer { try DashModelContainer.create(url: url) }
        do {
            let store = PendingOperationRowStore(modelContainer: try open(), network: .testnet)
            XCTAssertEqual(try store.insert(row(id: 1, gates: [Data([9])])), .inserted)
            XCTAssertTrue(try store.put(row(id: 1, gates: [Data([9])], body: Data([4, 5]))))
        }

        let reopened = PendingOperationRowStore(modelContainer: try open(), network: .testnet)

        XCTAssertEqual(try reopened.body(Data(repeating: 1, count: 16)), Data([4, 5]))
        XCTAssertEqual(
            try reopened.insert(row(id: 2, intent: "other", gates: [Data([9])])),
            .gateHeld(index: 0, by: Data(repeating: 1, count: 16)))
    }

    func testShouldKeepEachNetworksRowsApart() throws {
        let container = try DashModelContainer.createInMemory()
        let testnet = PendingOperationRowStore(modelContainer: container, network: .testnet)
        let mainnet = PendingOperationRowStore(modelContainer: container, network: .mainnet)
        XCTAssertEqual(try testnet.insert(row(id: 1, gates: [Data([9])])), .inserted)

        // The same wallet on another network holds nothing and sees nothing.
        XCTAssertEqual(try mainnet.bodies(walletId: nil, openOnly: false), [])
        XCTAssertNil(try mainnet.body(Data(repeating: 1, count: 16)))
        XCTAssertEqual(try mainnet.insert(row(id: 2, gates: [Data([9])])), .inserted)
        XCTAssertEqual(try mainnet.purgeWallet(wallet), 1)
        XCTAssertEqual(try testnet.bodies(walletId: wallet, openOnly: true).count, 1)
    }

    func testShouldRefuseARowWhoseIdIsAlreadyStored() throws {
        let container = try DashModelContainer.createInMemory()
        let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
        XCTAssertEqual(try store.insert(row(id: 1, open: false)), .inserted)

        XCTAssertThrowsError(try store.insert(row(id: 1, intent: "other", body: Data([7]))))
        XCTAssertEqual(try store.body(Data(repeating: 1, count: 16)), Data([1, 2, 3]))
    }

    func testShouldRemoveAWalletsRowsWhenItsDataIsDeleted() throws {
        let container = try DashModelContainer.createInMemory()
        let store = PendingOperationRowStore(modelContainer: container, network: .testnet)
        XCTAssertEqual(try store.insert(row(id: 1, gates: [Data([9])])), .inserted)
        let other = PendingOperationRowStore.Row(
            id: Data(repeating: 2, count: 16), walletId: Data(repeating: 2, count: 32),
            intentKey: "intent", isOpen: true, createdAt: 100, closedAt: nil, gateKeys: [], body: Data([6]))
        XCTAssertEqual(try store.insert(other), .inserted)

        try PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            .deleteWalletData(walletId: wallet)

        XCTAssertEqual(try storedRows(container).map(\.operationId), [Data(repeating: 2, count: 16)])
        XCTAssertEqual(
            try ModelContext(container).fetch(FetchDescriptor<PersistentPendingOperationGate>()).count, 0)
    }
}
