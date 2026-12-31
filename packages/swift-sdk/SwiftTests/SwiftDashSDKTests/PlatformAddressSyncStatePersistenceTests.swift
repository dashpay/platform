import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Rust scans each wallet's Platform addresses on its own, so each wallet
/// resumes from its own stored position.
@MainActor
final class PlatformAddressSyncStatePersistenceTests: XCTestCase {

    /// One wallet's pass must not move another's position, nor undo its
    /// rewind for a resync.
    func testShouldKeepEachWalletsPositionApartAndTakeARewindToZero() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let resynced = Data(repeating: 0xC1, count: 32)
        let other = Data(repeating: 0xC2, count: 32)
        context.insert(PersistentWallet(walletId: resynced, network: .testnet))
        context.insert(PersistentWallet(walletId: other, network: .testnet))
        var perNetworkKey = Data("platform-sync:testnet".utf8)
        perNetworkKey.append(Data(repeating: 0, count: 32 - perNetworkKey.count))
        context.insert(
            PersistentPlatformAddressesSyncState(
                walletId: perNetworkKey,
                network: .testnet,
                syncHeight: 700,
                syncTimestamp: 70,
                lastKnownRecentBlock: 7
            )
        )
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        for (walletId, position): (Data, UInt64) in [(resynced, 900), (resynced, 0), (other, 950)] {
            handler.beginChangeset(walletId: walletId)
            try handler.persistSyncState(
                walletId: walletId,
                syncHeight: position,
                syncTimestamp: position,
                lastKnownRecentBlock: position
            )
            _ = handler.endChangeset(walletId: walletId, success: true)
        }

        XCTAssertEqual(handler.loadCachedSyncState(walletId: resynced)?.syncHeight, 0)
        XCTAssertEqual(handler.loadCachedSyncState(walletId: other)?.syncHeight, 950)
        let rows = try ModelContext(container)
            .fetch(FetchDescriptor<PersistentPlatformAddressesSyncState>())
        XCTAssertEqual(Set(rows.map(\.walletId)), [resynced, other])
    }
}
