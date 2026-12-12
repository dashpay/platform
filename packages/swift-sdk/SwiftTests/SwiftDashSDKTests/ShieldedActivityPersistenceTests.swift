import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

@MainActor
final class ShieldedActivityPersistenceTests: XCTestCase {
    private let wallet = [UInt8](repeating: 0xA1, count: 32)
    private let aggregate = [UInt8](repeating: 0xB1, count: 32)
    private let corrected = [UInt8](repeating: 0xB2, count: 32)

    private func upsert(
        _ callbacks: PersistenceCallbacks, wallet: [UInt8], account: UInt32, entry: [UInt8],
        createdAtMs: UInt64 = 0
    ) throws -> Int32 {
        let persist = try XCTUnwrap(callbacks.on_persist_shielded_activity_fn)
        var row = ShieldedActivityFFI()
        withUnsafeMutableBytes(of: &row.wallet_id) { $0.copyBytes(from: wallet) }
        withUnsafeMutableBytes(of: &row.entry_id) { $0.copyBytes(from: entry) }
        row.account_index = account
        row.status = 1
        row.kind_tag = entry == aggregate ? 3 : 2
        row.created_at_ms = createdAtMs
        return persist(callbacks.context, wallet, &row, 1)
    }

    private func stored(_ container: ModelContainer) throws -> [PersistentShieldedActivity] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentShieldedActivity>())
    }

    func testShouldCommitOnlyTheTargetedRemovalWithItsCorrection() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let callbacks = handler.makeCallbacks()
        defer { callbacks.release_fn?(callbacks.context) }
        let remove = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_remove_shielded_activity_fn)
        let otherWallet = [UInt8](repeating: 0xA2, count: 32)
        for owner in [wallet, otherWallet] {
            handler.beginChangeset(walletId: Data(owner))
            XCTAssertEqual(try upsert(callbacks, wallet: owner, account: 7, entry: aggregate), 0)
            XCTAssertEqual(try upsert(callbacks, wallet: owner, account: 8, entry: aggregate), 0)
            XCTAssertTrue(handler.endChangeset(walletId: Data(owner), success: true))
        }

        XCTAssertNotEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
        handler.beginChangeset(walletId: Data(wallet))
        XCTAssertEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: corrected), 0)
        XCTAssertEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
        XCTAssertEqual(try stored(container).map(\.entryId), Array(repeating: Data(aggregate), count: 4))
        XCTAssertTrue(handler.endChangeset(walletId: Data(wallet), success: true))

        handler.beginChangeset(walletId: Data(wallet))
        XCTAssertEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
        XCTAssertTrue(handler.endChangeset(walletId: Data(wallet), success: true))
        let rows = try stored(container)
        XCTAssertEqual(rows.count, 4)
        for row in rows {
            let targeted = row.walletId == Data(wallet) && row.accountIndex == 7
            XCTAssertEqual(row.entryId, Data(targeted ? corrected : aggregate))
        }
    }

    func testShouldKeepALiveUpgradeAcrossStaleScanCallbacks() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let callbacks = handler.makeCallbacks()
        defer { callbacks.release_fn?(callbacks.context) }
        let remove = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_remove_shielded_activity_fn)
        handler.beginChangeset(walletId: Data(wallet))
        XCTAssertEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: aggregate), 0)
        XCTAssertTrue(handler.endChangeset(walletId: Data(wallet), success: true))

        handler.beginChangeset(walletId: Data(wallet))
        XCTAssertEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: aggregate, createdAtMs: 123), 0)
        XCTAssertEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: aggregate), 0)
        XCTAssertEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
        XCTAssertTrue(handler.endChangeset(walletId: Data(wallet), success: true))
        XCTAssertEqual(try stored(container).map(\.createdAtMs), [123])
    }

    func testShouldRollBackBothChangesWhenEitherLookupFails() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let seedCallbacks = seed.makeCallbacks()
        defer { seedCallbacks.release_fn?(seedCallbacks.context) }
        seed.beginChangeset(walletId: Data(wallet))
        XCTAssertEqual(try upsert(seedCallbacks, wallet: wallet, account: 7, entry: aggregate), 0)
        XCTAssertTrue(seed.endChangeset(walletId: Data(wallet), success: true))

        for removeFirst in [true, false] {
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet,
                modelFetcher: FetchFaultInjector(faulting: PersistentShieldedActivity.self, afterServing: 1))
            let callbacks = handler.makeCallbacks()
            defer { callbacks.release_fn?(callbacks.context) }
            let remove = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_remove_shielded_activity_fn)
            handler.beginChangeset(walletId: Data(wallet))
            if removeFirst {
                XCTAssertEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
                XCTAssertNotEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: corrected), 0)
            } else {
                XCTAssertEqual(try upsert(callbacks, wallet: wallet, account: 7, entry: corrected), 0)
                XCTAssertNotEqual(remove(callbacks.context, wallet, 7, aggregate), 0)
            }
            XCTAssertFalse(handler.endChangeset(walletId: Data(wallet), success: false))
            XCTAssertEqual(try stored(container).map(\.entryId), [Data(aggregate)])
        }
    }
}
