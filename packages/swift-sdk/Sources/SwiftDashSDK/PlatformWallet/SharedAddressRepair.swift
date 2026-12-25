import Foundation
import SwiftData

/// Undoes what schemas before V7 did to a phrase imported on two test
/// networks. Those networks share address strings and an address had one row
/// in the store, so the wallet that wrote it last took the row, together with
/// the first wallet's coins linked to it.
///
/// A wallet gets a copy of the rows its siblings hold, and its coins are
/// linked to its own rows again. Only Standard, CoinJoin and Platform payment
/// accounts are copied: for the others nothing stored says which of their
/// keys were used. A store without damage is left unchanged.
///
/// It works in a context of its own, because a handler's long-lived context
/// can hold relationships another handler has changed since.
struct SharedAddressRepair {
    private static let coreAccountTypes: Set<UInt32> = [0, 1]
    private static let platformPaymentAccountType: UInt32 = 14

    private let context: ModelContext

    /// Repairs every wallet of `network`, or of all networks for `nil`.
    /// Returns whether it changed anything.
    @discardableResult
    static func run(in container: ModelContainer, network: Network?) throws -> Bool {
        try run(in: container) { context in
            let wallets = try context.fetch(FetchDescriptor<PersistentWallet>())
            guard let raw = network?.rawValue else { return wallets }
            return wallets.filter { $0.networkRaw == raw }
        }
    }

    /// Repairs the wallets that share addresses with `walletId`, for when it
    /// is about to be deleted with the rows it took from them.
    @discardableResult
    static func runForSiblings(of walletId: Data, in container: ModelContainer) throws -> Bool {
        try run(in: container) { context in
            guard let wallet = try context.fetch(FetchDescriptor<PersistentWallet>(
                predicate: PersistentWallet.predicate(walletId: walletId))).first else { return [] }
            return try SharedAddressRepair(context: context).siblings(of: wallet)
        }
    }

    private static func run(
        in container: ModelContainer, wallets: (ModelContext) throws -> [PersistentWallet]
    ) throws -> Bool {
        let context = ModelContext(container)
        context.autosaveEnabled = false
        let repair = SharedAddressRepair(context: context)
        for wallet in try wallets(context) {
            try repair.repair(wallet)
        }
        guard context.hasChanges else { return false }
        try context.save()
        return true
    }

    /// The wallets `wallet`'s phrase has on other networks with the same
    /// addresses. Mainnet addresses differ from every other network's.
    private func siblings(of wallet: PersistentWallet) throws -> [PersistentWallet] {
        guard !wallet.walletGroupId.isEmpty, Self.isTestNetwork(wallet) else { return [] }
        let walletId = wallet.walletId
        return try context.fetch(FetchDescriptor<PersistentWallet>(
            predicate: PersistentWallet.predicate(walletGroupId: wallet.walletGroupId)))
            .filter { $0.walletId != walletId && Self.isTestNetwork($0) }
    }

    private static func isTestNetwork(_ wallet: PersistentWallet) -> Bool {
        guard let network = wallet.networkRaw else { return false }
        return network != Network.mainnet.rawValue
    }

    private func repair(_ wallet: PersistentWallet) throws {
        let siblings = try siblings(of: wallet)
        guard !siblings.isEmpty else { return }

        let walletId = wallet.walletId
        let coins = try context.fetch(FetchDescriptor<PersistentTxo>(
            predicate: #Predicate { $0.walletId == walletId }))
        let coinAddresses = Set(coins.map(\.address))

        var copiedPlatformRows = false
        for account in wallet.accounts {
            let counterparts = siblings.flatMap(\.accounts).filter {
                $0.accountType == account.accountType
                    && $0.accountIndex == account.accountIndex
                    && $0.standardTag == account.standardTag
                    && $0.keyClass == account.keyClass
            }
            if Self.coreAccountTypes.contains(account.accountType) {
                copyCoreRows(to: account, from: counterparts, coinAddresses: coinAddresses)
            } else if account.accountType == Self.platformPaymentAccountType {
                copiedPlatformRows = copyPlatformRows(to: account, from: counterparts, walletId: walletId)
                    || copiedPlatformRows
            }
        }
        if copiedPlatformRows {
            // The copies have no balance. Without its checkpoint the wallet's
            // next Platform sync scans its addresses in full and fills it in.
            for state in try context.fetch(FetchDescriptor<PersistentPlatformAddressesSyncState>(
                predicate: #Predicate { $0.walletId == walletId })) {
                context.delete(state)
            }
        }
        relink(coins, of: wallet)
    }

    private func copyCoreRows(
        to account: PersistentAccount, from counterparts: [PersistentAccount], coinAddresses: Set<String>
    ) {
        var held = Set(account.coreAddresses.map(\.address))
        let ownPools = Dictionary(grouping: account.coreAddresses, by: \.poolTypeTag)
        let offeredPools = Dictionary(
            grouping: counterparts.flatMap(\.coreAddresses).filter { !held.contains($0.address) },
            by: \.poolTypeTag)
        for (tag, offered) in offeredPools {
            let own = (ownPools[tag] ?? []).map {
                Slot(index: $0.addressIndex, isUsed: $0.isUsed || coinAddresses.contains($0.address))
            }
            guard Self.lostRows(own: own, offered: offered.map {
                Slot(index: $0.addressIndex, isUsed: coinAddresses.contains($0.address))
            }) else { continue }
            for row in offered where held.insert(row.address).inserted {
                let copy = PersistentCoreAddress(
                    address: row.address,
                    publicKey: row.publicKey,
                    keyType: row.keyType,
                    poolTypeTag: row.poolTypeTag,
                    addressIndex: row.addressIndex,
                    derivationPath: row.derivationPath,
                    isUsed: coinAddresses.contains(row.address)
                )
                context.insert(copy)
                copy.account = account
            }
        }
    }

    private func copyPlatformRows(
        to account: PersistentAccount, from counterparts: [PersistentAccount], walletId: Data
    ) -> Bool {
        var held = Set(account.platformAddresses.map(\.address))
        let offered = counterparts.flatMap(\.platformAddresses).filter { !held.contains($0.address) }
        guard Self.lostRows(
            own: account.platformAddresses.map { Slot(index: $0.addressIndex, isUsed: $0.isUsed) },
            offered: offered.map { Slot(index: $0.addressIndex, isUsed: false) })
        else { return false }
        for row in offered where held.insert(row.address).inserted {
            let copy = PersistentPlatformAddress(
                address: row.address,
                addressType: row.addressType,
                addressHash: row.addressHash,
                publicKey: row.publicKey,
                accountIndex: row.accountIndex,
                addressIndex: row.addressIndex,
                derivationPath: row.derivationPath,
                walletId: walletId
            )
            context.insert(copy)
            copy.account = account
        }
        return true
    }

    private func relink(_ coins: [PersistentTxo], of wallet: PersistentWallet) {
        let misplaced = coins.filter { !$0.isLinkedInside(walletId: wallet.walletId) }
        guard !misplaced.isEmpty else { return }
        let ownRows = Dictionary(
            wallet.accounts.flatMap(\.coreAddresses).map { ($0.address, $0) },
            uniquingKeysWith: { first, _ in first })
        for coin in misplaced {
            let own = ownRows[coin.address]
            if coin.coreAddress != nil || own != nil { coin.coreAddress = own }
        }
    }

    private struct Slot {
        let index: UInt32
        let isUsed: Bool
    }

    /// Whether another wallet took rows of the pool that stores `own`. An
    /// intact pool is stored from index 0 without gaps and ends in unused
    /// addresses. `offered` are the rows only the siblings hold; without
    /// damage they just mean that a sibling is further along.
    private static func lostRows(own: [Slot], offered: [Slot]) -> Bool {
        guard !offered.isEmpty else { return false }
        guard let last = own.max(by: { $0.index < $1.index }) else { return true }
        return last.isUsed
            || Set(own.map(\.index)).count <= Int(last.index)
            || offered.contains { $0.isUsed && $0.index > last.index }
    }
}
