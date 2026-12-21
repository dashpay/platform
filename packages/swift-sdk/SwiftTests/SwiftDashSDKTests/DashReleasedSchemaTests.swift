import Foundation
import SwiftData
import XCTest

@testable import SwiftDashSDK

struct DashReleasedSchemaFixture: Sendable {
    let version: any VersionedSchema.Type
    let resourceName: String
}

/// Publication adds archival snapshots, never additional runtime stages. These
/// checks deliberately fail if development changed a published version in place:
/// move the old version onto its snapshot, add a live version and a migration.
final class DashReleasedSchemaTests: XCTestCase {
    override class func setUp() {
        super.setUp()
        _ = DashModelContainer.schema
    }

    private func source(_ fixture: DashReleasedSchemaFixture) throws -> URL {
        try XCTUnwrap(Bundle.module.url(
            forResource: fixture.resourceName, withExtension: "store",
            subdirectory: "Fixtures/SchemaStores/releases"))
    }

    @MainActor
    func testPublishedSnapshotsAndRuntimeVersionsMatchCapturedStores() throws {
        try XCTSkipIf(
            DashReleasedSchemaRegistry.fixtures.isEmpty,
            "No App Store schema snapshots have been registered yet")
        for fixture in DashReleasedSchemaRegistry.fixtures {
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: directory) }
            let version = fixture.version.versionIdentifier
            let expected = try DashSchemaFixtureSupport.describeStore(at: source(fixture), version: version)
            let registered = try XCTUnwrap(DashMigrationPlan.schemas.first {
                $0.versionIdentifier == version
            }, "A published version is missing from the runtime migration plan")
            for (name, type) in [("snapshot", fixture.version), ("runtime", registered)] {
                let url = directory.appendingPathComponent("\(name).store")
                try autoreleasepool {
                    let schema = Schema(versionedSchema: type)
                    _ = try ModelContainer(for: schema, configurations: [
                        ModelConfiguration(name, schema: schema, url: url, cloudKitDatabase: .none)
                    ])
                }
                XCTAssertEqual(
                    try DashSchemaFixtureSupport.describeStore(at: url, version: version), expected,
                    "\(name) changed published \(expected.schema_version); retire it onto its snapshot and introduce a new live version")
            }
        }
    }

    @MainActor
    func testPublishedStoresMigrateAndRemainWritableThroughLiveTypes() throws {
        try XCTSkipIf(
            DashReleasedSchemaRegistry.fixtures.isEmpty,
            "No App Store schema snapshots have been registered yet")
        for fixture in DashReleasedSchemaRegistry.fixtures {
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: directory) }
            let url = directory.appendingPathComponent("migrated.store")
            try FileManager.default.copyItem(at: source(fixture), to: url)
            let container = try DashModelContainer.create(url: url)
            let context = container.mainContext
            let wallet = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>()).first)
            XCTAssertEqual(wallet.walletId, Data(repeating: 0x31, count: 32))
            XCTAssertEqual(wallet.name, "fixture wallet")
            XCTAssertEqual(wallet.accounts.count, 1)
            XCTAssertEqual(wallet.accounts.first?.coreAddresses.first?.address, "yFixtureAddress")
            let txo = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
            XCTAssertEqual(txo.amount, 1_000)
            XCTAssertEqual(txo.transaction?.txid, Data(repeating: 0x34, count: 32))
            XCTAssertEqual(txo.spendingTransaction?.txid, Data(repeating: 0x32, count: 32))
            XCTAssertEqual(txo.account?.wallet.walletId, wallet.walletId)
            XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentPendingInput>()), 1)
            XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentTrackedMasternode>()), 1)
            XCTAssertEqual(try context.fetch(FetchDescriptor<PersistentKeyword>()).first?.keyword, "preserved")
            XCTAssertEqual(try context.fetch(FetchDescriptor<PersistentIdentity>()).first?.balance, 5)
            let key = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentPublicKey>()).first)
            XCTAssertEqual(key.keyId, 3)
            XCTAssertEqual(key.totalBudgetCredits, 100_000)
            XCTAssertEqual(key.expiresAtMillis, 1_800_000_000_000)
            XCTAssertEqual(key.identity?.identityId, Data(repeating: 0x35, count: 32))
            let lock = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentAssetLock>()).first)
            XCTAssertEqual(lock.amountDuffs, 100_000)
            XCTAssertEqual(lock.recipientIsExternal, true)
            XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentTransaction>()), 2)
            wallet.name = "migrated and writable"
            try context.save()
            XCTAssertEqual(try context.fetch(FetchDescriptor<PersistentWallet>()).first?.name, "migrated and writable")
            let fresh = directory.appendingPathComponent("fresh.store")
            _ = try DashModelContainer.create(url: fresh)
            XCTAssertTrue(Set(try DashSchemaFixtureSupport.indexes(at: fresh))
                .isSubset(of: Set(try DashSchemaFixtureSupport.indexes(at: url))))
        }
    }

    /// V6 → V7 adds the per-wallet accounting entity: rows of the published
    /// V6 store start without one and keep their stored amount, and a row
    /// written after the migration survives a reopen and cascades with its
    /// transaction.
    @MainActor
    // TODO(macOS-validation): Run the V6-to-V7 SwiftData migration test on macOS.
    func testShouldMigrateV6ToPerWalletAccountingRows() throws {
        let fixture = try XCTUnwrap(DashReleasedSchemaRegistry.fixtures.first {
            $0.version.versionIdentifier == Schema.Version(6, 0, 0)
        })
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("accounting.store")
        try FileManager.default.copyItem(at: source(fixture), to: url)
        XCTAssertEqual(try DashLegacySchemaBridge.identity(at: url).versions, ["6.0.0"])
        let txid = Data(repeating: 0x32, count: 32)
        let walletId = Data(repeating: 0x07, count: 32)
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let row = try XCTUnwrap(container.mainContext.fetch(FetchDescriptor<PersistentTransaction>())
                .first { $0.txid == txid })
            XCTAssertTrue(row.walletAccounting.isEmpty, "V6 rows carry no per-wallet accounting yet")
            XCTAssertNil(row.netAmount(for: walletId), "Global V6 accounting is not wallet-scoped")
            let accounting = PersistentTransactionAccounting(
                walletId: walletId, txid: txid, netAmount: -1_234,
                direction: CoreDirectionCode.outgoing, fee: 34, transaction: nil
            )
            container.mainContext.insert(accounting)
            row.walletAccounting.append(accounting)
            try container.mainContext.save()
        }
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let row = try XCTUnwrap(container.mainContext.fetch(FetchDescriptor<PersistentTransaction>())
                .first { $0.txid == txid })
            XCTAssertEqual(row.netAmount(for: walletId), -1_234)
            XCTAssertEqual(row.direction(for: walletId), CoreDirectionCode.outgoing)
            XCTAssertEqual(row.fee(for: walletId), 34)
            XCTAssertEqual(try DashLegacySchemaBridge.identity(at: url).versions, ["7.0.0"])
            container.mainContext.delete(row)
            try container.mainContext.save()
            XCTAssertTrue(try container.mainContext.fetch(FetchDescriptor<PersistentTransactionAccounting>()).isEmpty)
        }
    }

    /// Copy of the published V6 store, opened through the live container.
    private func migratedV6Store(in directory: URL) throws -> URL {
        let fixture = try XCTUnwrap(DashReleasedSchemaRegistry.fixtures.first {
            $0.version.versionIdentifier == Schema.Version(6, 0, 0)
        })
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent("accounting.store")
        try FileManager.default.copyItem(at: source(fixture), to: url)
        return url
    }

    /// The V6 → V7 stage keeps every stored transaction, its scalars and its
    /// coin links, and leaves the migrated wallet due for the backfill.
    // TODO(macOS-validation): Run the V6-to-V7 accounting migration tests on macOS.
    @MainActor
    func testShouldKeepV6TransactionsAndLinksAndLeaveTheWalletUnbackfilled() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let container = try DashModelContainer.create(url: migratedV6Store(in: directory))
        let context = container.mainContext
        let transactions = try context.fetch(FetchDescriptor<PersistentTransaction>())
        XCTAssertEqual(transactions.count, 2)
        let stored: [(txid: Data, height: UInt32)] = [
            (Data(repeating: 0x32, count: 32), 110), (Data(repeating: 0x34, count: 32), 100),
        ]
        for (txid, height) in stored {
            let row = try XCTUnwrap(transactions.first { $0.txid == txid })
            XCTAssertEqual(row.transactionData, Data([0x03, 0x00]))
            XCTAssertEqual(row.blockHeight, height)
            XCTAssertEqual(row.netAmount, 0)
            XCTAssertEqual(row.direction, 0)
            XCTAssertNil(row.fee)
            XCTAssertTrue(row.walletAccounting.isEmpty)
        }
        let txo = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
        XCTAssertEqual(txo.transaction?.txid, Data(repeating: 0x34, count: 32))
        XCTAssertEqual(txo.spendingTransaction?.txid, Data(repeating: 0x32, count: 32))
        let wallet = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>()).first)
        XCTAssertFalse(wallet.transactionAccountingBackfilled)
        XCTAssertTrue(try context.fetch(FetchDescriptor<PersistentTransactionAccounting>()).isEmpty)
    }

    /// The first load after the migration offers the wallet's V6 history,
    /// stores Rust's rows and the marker, and a reopen keeps both and asks
    /// for nothing more.
    @MainActor
    func testShouldBackfillAMigratedV6WalletOnceAndKeepItsRowsAcrossReopen() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = try migratedV6Store(in: directory)
        let walletId = Data(repeating: 0x31, count: 32)
        let spend = Data(repeating: 0x32, count: 32)
        let funding = Data(repeating: 0x34, count: 32)
        func row(_ txid: Data, net: Int64, direction: UInt32) -> TransactionAccountingFFI {
            var row = TransactionAccountingFFI()
            withUnsafeMutableBytes(of: &row.txid) { $0.copyBytes(from: txid) }
            row.net_amount = net
            row.direction = direction
            return row
        }
        var offered: [[Data]] = []
        try autoreleasepool {
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.create(url: url), network: .testnet)
            handler.backfillTransactionAccounting(walletId: walletId) { unaccounted, otherHistory in
                offered.append(unaccounted + otherHistory)
                return .init(rows: [
                    row(spend, net: -1_000, direction: CoreDirectionCode.outgoing),
                    row(funding, net: 1_000, direction: CoreDirectionCode.incoming),
                ], complete: true)
            }
        }
        XCTAssertEqual(offered, [[Data([0x03, 0x00]), Data([0x03, 0x00])]])
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let context = container.mainContext
            let transactions = try context.fetch(FetchDescriptor<PersistentTransaction>())
            XCTAssertEqual(transactions.first { $0.txid == spend }?.netAmount(for: walletId), -1_000)
            XCTAssertEqual(
                transactions.first { $0.txid == funding }?.direction(for: walletId), CoreDirectionCode.incoming)
            XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentTransactionAccounting>()), 2)
            let wallet = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>()).first)
            XCTAssertTrue(wallet.transactionAccountingBackfilled)
            PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
                .backfillTransactionAccounting(walletId: walletId) { unaccounted, otherHistory in
                    offered.append(unaccounted + otherHistory)
                    return .init(rows: [], complete: true)
                }
        }
        XCTAssertEqual(offered.count, 1, "a backfilled wallet is not offered again")
    }

    @MainActor
    func testRuntimePlanHasNoDuplicateModelChecksums() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let plans: [any SchemaMigrationPlan.Type] = [DashMigrationPlan.self, DashAcceptedV1MigrationPlan.self]
        for (planIndex, plan) in plans.enumerated() {
            var checksums = Set<String>()
            for type in plan.schemas {
                let version = type.versionIdentifier
                let url = directory.appendingPathComponent("\(planIndex)-" + DashSchemaFixtureSupport.version(version) + ".store")
                let schema = Schema(versionedSchema: type)
                _ = try ModelContainer(for: schema, configurations: [
                    ModelConfiguration(schema: schema, url: url, cloudKitDatabase: .none)
                ])
                let metadata = try DashSchemaFixtureSupport.describeStore(at: url, version: version)
                XCTAssertTrue(checksums.insert(metadata.model_checksum).inserted,
                              "A snapshot with unchanged shape must not become an additional runtime migration stage")
            }
        }
    }
}
