import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Wallet Info names the number of accounts the wallet has on each network.
/// It once showed the number of the network it was opened from for all of
/// them (#7847).
@MainActor
final class WalletInfoAccountCountsTests: XCTestCase {

    private var container: ModelContainer!

    override func setUp() async throws {
        container = try DashModelContainer.createInMemory()
    }

    func testShouldCountTheAccountsOfEachNetworkByItself() throws {
        let group = Data(repeating: 0xAA, count: 32)
        let devnet = try store(id: 1, group: group, .devnet, accounts: 17)
        let testnet = try store(id: 2, group: group, .testnet, accounts: 13)
        _ = try store(id: 3, group: Data(repeating: 0xBB, count: 32), .testnet, accounts: 5)

        for openedFrom in [devnet, testnet] {
            XCTAssertEqual(try counts(shownFor: openedFrom), [.devnet: 17, .testnet: 13])
        }
    }

    /// The row the screen was opened from may be a legacy one without a group
    /// id; the network added to it names that row's wallet id as its group.
    func testShouldShowTheOwnCountOfANetworkJustAdded() throws {
        for (id, group) in [(UInt8(1), Data(repeating: 0xAA, count: 32)), (UInt8(3), Data())] {
            let opened = try store(id: id, group: group, .devnet, accounts: 17)
            XCTAssertEqual(try counts(shownFor: opened), [.devnet: 17])

            _ = try store(
                id: id + 1, group: group.isEmpty ? opened.walletId : group, .testnet, accounts: 13)

            XCTAssertEqual(try counts(shownFor: opened), [.devnet: 17, .testnet: 13])
        }
    }

    // MARK: - Helpers

    private func counts(shownFor wallet: PersistentWallet) throws -> [Network: Int] {
        WalletInfoView.accountCounts(try container.mainContext.fetch(
            FetchDescriptor(predicate: WalletInfoView.accountsOnEveryNetwork(of: wallet))))
    }

    private func store(
        id: UInt8, group: Data, _ network: Network, accounts: UInt32
    ) throws -> PersistentWallet {
        let context = container.mainContext
        let wallet = PersistentWallet(
            walletId: Data(repeating: id, count: 32), walletGroupId: group, network: network)
        context.insert(wallet)
        for index in 0..<accounts {
            context.insert(PersistentAccount(
                wallet: wallet, accountType: 0, accountIndex: index, accountTypeName: "Standard"))
        }
        try context.save()
        return wallet
    }
}
