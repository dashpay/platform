import SwiftData
import XCTest

@testable import SwiftDashSDK

/// A token balance row carries the network it belongs to, and per-network
/// scans of the table read it. Identity sync stores these rows under the
/// all-zero wallet id (the changeset is identity-scoped), so the network
/// cannot come from a wallet row: it comes from the handler's own network,
/// or from the owning identity's row when the handler has none.
@MainActor
final class TokenBalanceNetworkPersistenceTests: XCTestCase {

    /// The sentinel `IdentitySyncManager` stores token balances under.
    private let sentinelWalletId = Data(repeating: 0, count: 32)
    private let identityId = Data(repeating: 0xD1, count: 32)
    private let tokenId = Data(repeating: 0xD2, count: 32)

    private func persistBalance(
        _ handler: PlatformWalletPersistenceHandler,
        balance: UInt64
    ) throws {
        handler.beginChangeset(walletId: sentinelWalletId)
        try handler.persistTokenBalances(
            walletId: sentinelWalletId,
            upserts: [.init(identityId: identityId, tokenId: tokenId, balance: balance)],
            removals: []
        )
        _ = handler.endChangeset(walletId: sentinelWalletId, success: true)
    }

    private func storedBalance(_ container: ModelContainer) throws -> PersistentTokenBalance {
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentTokenBalance>())
        XCTAssertEqual(rows.count, 1, "one balance row per (token, identity)")
        return try XCTUnwrap(rows.first)
    }

    func testShouldStampANewBalanceRowWithTheHandlersNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .mainnet)

        try persistBalance(handler, balance: 42)

        let row = try storedBalance(container)
        XCTAssertEqual(row.network, .mainnet)
        XCTAssertEqual(row.unsignedBalance, 42)
    }

    func testShouldStampANewBalanceRowWithItsIdentitysNetworkWhenTheHandlerHasNone() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: identityId, isLocal: true, network: .mainnet))
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container)

        try persistBalance(handler, balance: 42)

        XCTAssertEqual(try storedBalance(container).network, .mainnet)
    }

    /// Rows written before the network was resolved this way were all
    /// stamped `testnet`. The next sync of the balance corrects the stamp.
    func testShouldCorrectAWronglyStampedRowOnItsNextUpsert() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(
            PersistentTokenBalance(
                tokenId: tokenId.toBase58String(),
                identityId: identityId,
                unsignedBalance: 1,
                network: .testnet
            )
        )
        try context.save()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .mainnet)

        try persistBalance(handler, balance: 7)

        let row = try storedBalance(container)
        XCTAssertEqual(row.network, .mainnet)
        XCTAssertEqual(row.unsignedBalance, 7)
    }
}
