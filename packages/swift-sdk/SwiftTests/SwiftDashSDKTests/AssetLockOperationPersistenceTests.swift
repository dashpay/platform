import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

@MainActor
final class AssetLockOperationPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 42, count: 32)
    private let operationId = Data((0..<16).map(UInt8.init))
    private let outPointHex = String(repeating: "31", count: 32) + ":0"

    private func snapshot(status: Int, operationId: Data?) -> PlatformWalletPersistenceHandler.AssetLockEntrySnapshot {
        .init(outPointHex: outPointHex, transactionBytes: Data([3, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
              fundingTypeRaw: 5, identityIndexRaw: 0, accountIndexRaw: 0,
              amountDuffs: 1000, statusRaw: status, proofBytes: nil, operationId: operationId)
    }

    private var rawOutPoint: Data { Data(repeating: 0x31, count: 32) + Data(repeating: 0, count: 4) }

    private func persist(_ handler: PlatformWalletPersistenceHandler, status: Int, operationId: Data?) throws {
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId,
            upserts: [snapshot(status: status, operationId: nil)], removed: []))
        if let operationId {
            try handler.persistAssetLockOperationId(walletId: walletId, outPoint: rawOutPoint, operationId: operationId)
        }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    func testOperationIdSurvivesConsumptionAndStoreReopen() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            try persist(handler, status: 0, operationId: operationId)
            try persist(handler, status: 4, operationId: operationId)
            // A stale legacy snapshot cannot erase the operation correlation.
            try persist(handler, status: 4, operationId: nil)
        }
        let reopened = try DashModelContainer.create(url: url)
        let handler = PlatformWalletPersistenceHandler(modelContainer: reopened, network: .testnet)
        let rows = try handler.loadCachedAssetLocks(walletId: walletId)
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows.first?.operationId, operationId)
        XCTAssertEqual(rows.first?.statusRaw, 4)
        XCTAssertEqual(try handler.loadAssetLockOperationId(walletId: walletId, outPoint: rawOutPoint), operationId)
    }

    func testOperationSidecarFailsClosedAndCannotChangeItsAssociation() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertThrowsError(try handler.loadAssetLockOperationId(walletId: walletId, outPoint: rawOutPoint))
        XCTAssertThrowsError(try handler.persistAssetLockOperationId(
            walletId: walletId, outPoint: rawOutPoint, operationId: operationId))
        try persist(handler, status: 0, operationId: operationId)
        handler.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(try handler.persistAssetLockOperationId(
            walletId: walletId, outPoint: rawOutPoint, operationId: Data(repeating: 9, count: 16)))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertEqual(try handler.loadAssetLockOperationId(walletId: walletId, outPoint: rawOutPoint), operationId)
    }

    func testShieldedRecipientSurvivesStaleSnapshotsAndStoreReopenAndCannotChange() throws {
        let recipient = Data((0..<43).map { UInt8($0 &+ 7) })
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            // No row yet: a read is a failure, not a legacy nil.
            XCTAssertThrowsError(try handler.loadAssetLockShieldedRecipient(walletId: walletId, outPoint: rawOutPoint))
            handler.beginChangeset(walletId: walletId)
            XCTAssertTrue(handler.persistAssetLocks(walletId: walletId,
                upserts: [snapshot(status: 0, operationId: nil)], removed: []))
            try handler.persistAssetLockShieldedRecipient(
                walletId: walletId, outPoint: rawOutPoint, recipientRaw43: recipient)
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
            // A later snapshot without a recipient (a reconstruction or a
            // status advance) must not erase it; a different one is refused.
            try persist(handler, status: 1, operationId: nil)
            handler.beginChangeset(walletId: walletId)
            XCTAssertThrowsError(try handler.persistAssetLockShieldedRecipient(
                walletId: walletId, outPoint: rawOutPoint, recipientRaw43: Data(repeating: 9, count: 43)))
            XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
            XCTAssertEqual(try handler.loadAssetLockShieldedRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
        }
        let reopened = try DashModelContainer.create(url: url)
        let handler = PlatformWalletPersistenceHandler(modelContainer: reopened, network: .testnet)
        let rows = try handler.loadCachedAssetLocks(walletId: walletId)
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows.first?.shieldedRecipientRaw43, recipient)
        XCTAssertEqual(rows.first?.statusRaw, 1)
        XCTAssertEqual(try handler.loadAssetLockShieldedRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    func testPlatformAddressRecipientsSurviveStaleSnapshotsAndStoreReopenAndCannotChange() throws {
        let recipients = Data([1, 0, 1] + [UInt8](repeating: 0x44, count: 21) + [0])
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            // No row yet: a read is a failure, not a legacy nil.
            XCTAssertThrowsError(try handler.loadAssetLockPlatformAddressRecipients(walletId: walletId, outPoint: rawOutPoint))
            handler.beginChangeset(walletId: walletId)
            XCTAssertTrue(handler.persistAssetLocks(walletId: walletId,
                upserts: [snapshot(status: 0, operationId: nil)], removed: []))
            // A row stored without recipients (an owned funding, or a row
            // from before recipients were recorded) loads with none.
            XCTAssertNil(try handler.loadAssetLockPlatformAddressRecipients(walletId: walletId, outPoint: rawOutPoint))
            try handler.persistAssetLockPlatformAddressRecipients(
                walletId: walletId, outPoint: rawOutPoint, recipients: recipients)
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
            // A later snapshot without recipients must not erase them;
            // other recipients are refused.
            try persist(handler, status: 1, operationId: nil)
            handler.beginChangeset(walletId: walletId)
            XCTAssertThrowsError(try handler.persistAssetLockPlatformAddressRecipients(
                walletId: walletId, outPoint: rawOutPoint, recipients: Data([1, 0, 0])))
            XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
            XCTAssertEqual(try handler.loadAssetLockPlatformAddressRecipients(walletId: walletId, outPoint: rawOutPoint), recipients)
        }
        let reopened = try DashModelContainer.create(url: url)
        let handler = PlatformWalletPersistenceHandler(modelContainer: reopened, network: .testnet)
        let rows = try handler.loadCachedAssetLocks(walletId: walletId)
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows.first?.platformAddressRecipients, recipients)
        XCTAssertEqual(try handler.loadAssetLockPlatformAddressRecipients(walletId: walletId, outPoint: rawOutPoint), recipients)
    }

    /// Recipients arrive with their row's upsert: never on their own, dropped
    /// with a stale snapshot or on a row consumed before the round, refused on
    /// a live row, also in the round that consumes it.
    func testPlatformAddressRecipientsFollowTheirRowsUpsert() throws {
        let recipients = Data([1, 0, 1] + [UInt8](repeating: 0x44, count: 21) + [0])
        let other = Data([1, 0, 0])
        func make() throws -> PlatformWalletPersistenceHandler {
            PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        }
        func round(_ handler: PlatformWalletPersistenceHandler, status: Int, _ value: Data) throws {
            handler.beginChangeset(walletId: walletId)
            XCTAssertTrue(handler.persistAssetLocks(
                walletId: walletId, upserts: [snapshot(status: status, operationId: nil)], removed: []))
            do {
                try handler.persistAssetLockPlatformAddressRecipients(
                    walletId: walletId, outPoint: rawOutPoint, recipients: value)
            } catch {
                _ = handler.endChangeset(walletId: walletId, success: false)
                throw error
            }
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        }
        func stored(_ handler: PlatformWalletPersistenceHandler) throws -> Data? {
            try handler.loadAssetLockPlatformAddressRecipients(walletId: walletId, outPoint: rawOutPoint)
        }

        for status in [1, 4, 6] {
            let handler = try make()
            try persist(handler, status: status, operationId: nil)
            handler.beginChangeset(walletId: walletId)
            XCTAssertThrowsError(try handler.persistAssetLockPlatformAddressRecipients(
                walletId: walletId, outPoint: rawOutPoint, recipients: recipients))
            _ = handler.endChangeset(walletId: walletId, success: false)
            XCTAssertNil(try stored(handler))
        }

        for (terminal, stale) in [(4, 1), (6, 1), (6, 4)] {
            let handler = try make()
            try persist(handler, status: terminal, operationId: nil)
            try round(handler, status: stale, recipients)
            XCTAssertNil(try stored(handler))
        }

        let consumed = try make()
        try round(consumed, status: 1, recipients)
        XCTAssertThrowsError(try round(consumed, status: 4, other))
        XCTAssertEqual(try consumed.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, 1)
        try round(consumed, status: 4, recipients)
        try round(consumed, status: 4, other)
        XCTAssertEqual(try stored(consumed), recipients)

        let live = try make()
        try round(live, status: 1, recipients)
        var conflicting = snapshot(status: 2, operationId: nil)
        conflicting.platformAddressRecipients = other
        live.beginChangeset(walletId: walletId)
        XCTAssertFalse(live.persistAssetLocks(walletId: walletId, upserts: [conflicting], removed: []))
        _ = live.endChangeset(walletId: walletId, success: false)
        XCTAssertEqual(try stored(live), recipients)
    }

    /// The capability is attested on the promise that the row and its
    /// recipients commit as one unit: recipients outside a round are
    /// refused, and a rolled-back round keeps neither the row nor them.
    func testPlatformAddressRecipientsCommitOnlyWithTheirRow() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let container = try DashModelContainer.create(url: directory.appendingPathComponent("wallet.store"))
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let recipients = Data([1, 0, 1] + [UInt8](repeating: 0x44, count: 21) + [0])
        XCTAssertThrowsError(try handler.persistAssetLockPlatformAddressRecipients(
            walletId: walletId, outPoint: rawOutPoint, recipients: recipients))
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId,
            upserts: [snapshot(status: 0, operationId: nil)], removed: []))
        try handler.persistAssetLockPlatformAddressRecipients(
            walletId: walletId, outPoint: rawOutPoint, recipients: recipients)
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertTrue(try handler.loadCachedAssetLocks(walletId: walletId).isEmpty)
        XCTAssertThrowsError(try handler.loadAssetLockPlatformAddressRecipients(
            walletId: walletId, outPoint: rawOutPoint))
    }

    /// Rust's `PlatformAddressRecipients::to_bytes` for one P2PKH payee of
    /// 500,000 credits (0x44…) and a P2PKH remainder (0x55…): format 1, two
    /// entries, each the bincode address and an optional big-endian amount.
    private let canonicalRecipients = Data(
        [0x01, 0x00, 0x02, 0x00] + [UInt8](repeating: 0x44, count: 20)
            + [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0xa1, 0x20]
            + [0x00] + [UInt8](repeating: 0x55, count: 20) + [0x00]
    )

    /// The registered persist and load callbacks hand Rust back exactly the
    /// bytes it stored, across a store reopen: found flag, length and bytes.
    func testRegisteredRecipientCallbacksRoundTripRustBytesAcrossReopen() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.create(url: url), network: .testnet)
            let persist = try XCTUnwrap(
                handler.makePersistenceCallbacksExtension().on_persist_asset_lock_platform_address_recipients_fn)
            let context = Unmanaged.passUnretained(handler).toOpaque()
            handler.beginChangeset(walletId: walletId)
            XCTAssertTrue(handler.persistAssetLocks(walletId: walletId,
                upserts: [snapshot(status: 0, operationId: nil)], removed: []))
            let rc = walletId.withUnsafeBytes { wallet in
                rawOutPoint.withUnsafeBytes { outPoint in
                    canonicalRecipients.withUnsafeBytes { bytes in
                        persist(context,
                            wallet.bindMemory(to: UInt8.self).baseAddress,
                            outPoint.bindMemory(to: UInt8.self).baseAddress,
                            bytes.bindMemory(to: UInt8.self).baseAddress,
                            UInt(bytes.count))
                    }
                }
            }
            XCTAssertEqual(rc, 0)
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        }
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.create(url: url), network: .testnet)
        let load = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_load_asset_lock_platform_address_recipients_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        var found = false
        var length: UInt = 0
        var buffer = [UInt8](repeating: 0, count: Int(PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN))
        let capacity = UInt(buffer.count)
        let rc = walletId.withUnsafeBytes { wallet in
            rawOutPoint.withUnsafeBytes { outPoint in
                buffer.withUnsafeMutableBufferPointer { out in
                    load(context,
                        wallet.bindMemory(to: UInt8.self).baseAddress,
                        outPoint.bindMemory(to: UInt8.self).baseAddress,
                        &found, out.baseAddress, capacity, &length)
                }
            }
        }
        XCTAssertEqual(rc, 0)
        XCTAssertTrue(found)
        XCTAssertEqual(Int(length), canonicalRecipients.count)
        XCTAssertEqual(Data(buffer.prefix(Int(length))), canonicalRecipients)
    }

    func testPublishedV3MigratesOperationIdToNil() throws {
        _ = DashModelContainer.schema
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let schema = Schema(versionedSchema: DashSchemaV3.self)
            let container = try ModelContainer(for: schema, configurations: [
                ModelConfiguration(schema: schema, url: url, cloudKitDatabase: .none)
            ])
            let context = ModelContext(container)
            context.insert(DashSchemaSnapshotV3.PersistentAssetLock(
                outPointHex: outPointHex, walletId: walletId, transactionBytes: Data([1]),
                fundingTypeRaw: 5, identityIndexRaw: 0, accountIndexRaw: 0,
                amountDuffs: 1000, statusRaw: 1))
            try context.save()
        }
        let migrated = try DashModelContainer.create(url: url)
        let rows = try ModelContext(migrated).fetch(FetchDescriptor<PersistentAssetLock>())
        XCTAssertEqual(rows.count, 1)
        XCTAssertNil(rows.first?.operationId)
        XCTAssertNil(rows.first?.shieldedRecipientRaw43)
        XCTAssertNil(rows.first?.identityRecipient)
        // A legacy lock carries no recorded payees after the upgrade.
        XCTAssertNil(rows.first?.platformAddressRecipients)
        XCTAssertEqual(rows.first?.amountDuffs, 1000)
        XCTAssertEqual(DashModelContainer.schema.version, Schema.Version(5, 0, 0))
    }

    func testMalformedOperationIdFailsLoadInsteadOfBecomingAbsent() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentAssetLock(outPointHex: outPointHex, walletId: walletId,
            transactionBytes: Data([1]), fundingTypeRaw: 5, identityIndexRaw: 0,
            amountDuffs: 1000, statusRaw: 0, operationId: Data(repeating: 1, count: 15)))
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertThrowsError(try handler.loadCachedAssetLocks(walletId: walletId))
    }

    func testShouldPreserveProvenDrainCompletionAfterReopenAndStaleSnapshot() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            try persist(handler, status: 4, operationId: operationId)
            try persist(handler, status: 6, operationId: nil)
            try persist(handler, status: 4, operationId: nil)
            try persist(handler, status: 0, operationId: nil)
        }
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.create(url: url), network: .testnet)
        XCTAssertEqual(try handler.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, 6)
        XCTAssertEqual(try handler.loadAssetLockOperationId(walletId: walletId, outPoint: rawOutPoint), operationId)
    }

    func testFetchFailureRejectsPersistenceAndRecoveryRead() throws {
        struct FailingAssetLockFetcher: ModelFetching {
            enum Failure: Error { case read }
            func fetch<T: PersistentModel>(_ descriptor: FetchDescriptor<T>, in context: ModelContext) throws -> [T] {
                if T.self == PersistentAssetLock.self { throw Failure.read }
                return try context.fetch(descriptor)
            }
        }
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container,
            network: .testnet, modelFetcher: FailingAssetLockFetcher())
        XCTAssertThrowsError(try handler.loadCachedAssetLocks(walletId: walletId))
        handler.beginChangeset(walletId: walletId)
        XCTAssertFalse(handler.persistAssetLocks(walletId: walletId,
            upserts: [snapshot(status: 0, operationId: operationId)], removed: []))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertTrue(try ModelContext(container).fetch(FetchDescriptor<PersistentAssetLock>()).isEmpty)
    }
}
