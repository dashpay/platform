import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The token sync names a token by its canonical Platform id, and
/// `PersistentToken.id` is a local row key (contract id and position). The
/// persister has to pair the two, or a balance row has no token and outlives
/// its contract.
@MainActor
final class TokenBalanceTokenLinkTests: XCTestCase {
    private let sentinelWalletId = Data(repeating: 0, count: 32)
    private let identityId = Data(repeating: 0xD1, count: 32)
    private let contractId = Data(repeating: 0xC1, count: 32)
    private let otherContractId = Data(repeating: 0xC2, count: 32)

    private func canonicalId(_ contractId: Data, _ position: UInt16) throws -> Data {
        try XCTUnwrap(
            Data.identifier(
                fromBase58: SDK.canonicalTokenId(
                    contractId: contractId.toBase58String(), position: position)))
    }

    private func saveContract(
        _ id: Data, positions: [Int], network: Network = .testnet, in container: ModelContainer
    ) throws {
        let context = ModelContext(container)
        let contract = PersistentDataContract(
            id: id, name: "Contract", serializedContract: Data(), network: network)
        context.insert(contract)
        for position in positions {
            let token = PersistentToken(
                contractId: id, position: position, name: "Token \(position)", baseSupply: "1000")
            context.insert(token)
            token.dataContract = contract
        }
        try context.save()
    }

    private func persist(
        _ balances: [(identityId: Data, tokenId: Data, balance: UInt64)],
        with handler: PlatformWalletPersistenceHandler
    ) throws {
        handler.beginChangeset(walletId: sentinelWalletId)
        try handler.persistTokenBalances(
            walletId: sentinelWalletId,
            upserts: balances.map {
                .init(identityId: $0.identityId, tokenId: $0.tokenId, balance: $0.balance)
            },
            removals: []
        )
        _ = handler.endChangeset(walletId: sentinelWalletId, success: true)
    }

    private func rows(_ container: ModelContainer) throws -> [PersistentTokenBalance] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentTokenBalance>())
    }

    func testShouldLinkEachSyncedBalanceToItsToken() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0, 1], in: container)
        try saveContract(otherContractId, positions: [0], in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        try persist(
            [
                (identityId, try canonicalId(contractId, 0), 10),
                (identityId, try canonicalId(contractId, 1), 20),
                (identityId, try canonicalId(otherContractId, 0), 30),
            ], with: handler)

        let linked = try rows(container).map {
            [$0.token?.contractId.toBase58String() ?? "none", "\($0.token?.position ?? -1)",
             "\($0.unsignedBalance)"]
        }
        XCTAssertEqual(
            Set(linked),
            [
                [contractId.toBase58String(), "0", "10"],
                [contractId.toBase58String(), "1", "20"],
                [otherContractId.toBase58String(), "0", "30"],
            ])
    }

    /// Rows written before the lookup used the canonical id have no token.
    func testShouldLinkAnOlderUnlinkedRowOnItsNextSync() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0], in: container)
        let tokenId = try canonicalId(contractId, 0)
        let context = ModelContext(container)
        context.insert(
            PersistentTokenBalance(
                tokenId: tokenId.toBase58String(), identityId: identityId,
                unsignedBalance: 1, network: .testnet))
        try context.save()
        XCTAssertNil(try XCTUnwrap(rows(container).first).token)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        try persist([(identityId, tokenId, 7)], with: handler)

        let stored = try rows(container)
        XCTAssertEqual(stored.count, 1)
        XCTAssertEqual(stored.first?.unsignedBalance, 7)
        XCTAssertEqual(stored.first?.token?.contractId, contractId)
    }

    func testShouldLinkOnceTheContractIsSaved() throws {
        let container = try DashModelContainer.createInMemory()
        let tokenId = try canonicalId(contractId, 0)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        try persist([(identityId, tokenId, 7)], with: handler)
        XCTAssertNil(try XCTUnwrap(rows(container).first).token)

        try saveContract(contractId, positions: [0], in: container)
        try persist([(identityId, tokenId, 7)], with: handler)

        XCTAssertEqual(try rows(container).first?.token?.contractId, contractId)
    }

    func testShouldNotLinkATokenOfAnotherNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0], network: .devnet, in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        try persist([(identityId, try canonicalId(contractId, 0), 7)], with: handler)

        XCTAssertNil(try XCTUnwrap(rows(container).first).token)
    }

    /// A row whose network a sync corrects must not stay with the token of the
    /// network it leaves: deleting that contract would delete the balance.
    func testShouldDropTheTokenOfTheNetworkARowLeaves() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0], network: .devnet, in: container)
        let tokenId = try canonicalId(contractId, 0)
        let devnet = PlatformWalletPersistenceHandler(modelContainer: container, network: .devnet)
        try persist([(identityId, tokenId, 7)], with: devnet)
        XCTAssertNotNil(try XCTUnwrap(rows(container).first).token)

        let testnet = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try persist([(identityId, tokenId, 9)], with: testnet)

        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.network, .testnet)
        XCTAssertNil(row.token)

        let context = ModelContext(container)
        for contract in try context.fetch(FetchDescriptor<PersistentDataContract>()) {
            context.delete(contract)
        }
        try context.save()
        XCTAssertEqual(try rows(container).map(\.unsignedBalance), [9])
    }

    func testShouldDeleteOnlyTheDeletedContractsBalances() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0, 1], in: container)
        try saveContract(otherContractId, positions: [0], in: container)
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: identityId, network: .testnet))
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try persist(
            [
                (identityId, try canonicalId(contractId, 0), 10),
                (identityId, try canonicalId(contractId, 1), 20),
                (identityId, try canonicalId(otherContractId, 0), 30),
            ], with: handler)

        let target = contractId
        let deleting = ModelContext(container)
        let contract = try XCTUnwrap(
            deleting.fetch(
                FetchDescriptor<PersistentDataContract>(predicate: #Predicate { $0.id == target })
            ).first)
        deleting.delete(contract)
        try deleting.save()

        XCTAssertEqual(try rows(container).map(\.unsignedBalance), [30])
        let check = ModelContext(container)
        XCTAssertEqual(try check.fetchCount(FetchDescriptor<PersistentIdentity>()), 1)
        XCTAssertEqual(try check.fetchCount(FetchDescriptor<PersistentToken>()), 1)
        XCTAssertEqual(try check.fetchCount(FetchDescriptor<PersistentDataContract>()), 1)
    }

    /// Filled relations must not turn this device's holdings into the supply.
    func testShouldKeepTheSupplyOnceBalancesAreLinked() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0], in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let tokenId = try canonicalId(contractId, 0)

        try persist(
            [(identityId, tokenId, 10), (Data(repeating: 0xD2, count: 32), tokenId, 0)],
            with: handler)

        let context = ModelContext(container)
        let token = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentToken>()).first)
        XCTAssertEqual(token.balances?.count, 2)
        XCTAssertEqual(token.totalSupply, "1000")
        XCTAssertEqual(token.activeHolders, 1)
        XCTAssertEqual(token.totalFrozenBalance, "0")
    }

    func testShouldClearAllDataWithLinkedBalances() throws {
        let container = try DashModelContainer.createInMemory()
        try saveContract(contractId, positions: [0], in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try persist([(identityId, try canonicalId(contractId, 0), 10)], with: handler)

        let context = ModelContext(container)
        try DataManager(modelContext: context, currentNetwork: .testnet).clearAllData()

        XCTAssertTrue(try rows(container).isEmpty)
        XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentToken>()), 0)
    }
}
