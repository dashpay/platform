import Foundation
import SwiftData

/// Fills `PersistentCoreAddress.walletId` on the rows a store written before
/// schema V7 brings along, and repairs what the old key did to them.
///
/// Up to V6 a Core address was one row in the whole store. Testnet, devnet
/// and regtest share address strings, so one phrase imported on two of them
/// left every address with the wallet stored last. The other wallet kept its
/// coins, but linked to rows it no longer owned, so deleting the wallet that
/// owned them would have deleted those coins too.
///
/// A step of its own at every open, not a custom migration stage: when a
/// stage throws or is killed, the store is already labelled with the new
/// version and SwiftData never runs the stage again. This step can stop
/// anywhere. A row without its wallet is what makes it run, those are filled
/// last, and the repair before them leaves alone what is already right.
enum CoreAddressWalletBackfill {
    private struct Key: Hashable {
        let walletId: Data
        let address: String
    }

    /// `PersistentAccount.accountType` of the accounts whose addresses are
    /// given back: Standard and CoinJoin.
    private static let repairedAccountTypes: Set<UInt32> = [0, 1]

    /// Rows filled per context and save. In one context the save takes more
    /// than twice the time for twice the rows, because the rows share one
    /// account.
    private static let fillBatch = 250

    /// Throws when the store cannot be read or saved. The open fails then:
    /// a row without a wallet is invisible to every lookup of the persister,
    /// which would store the address a second time beside it.
    static func run(in container: ModelContainer) throws {
        let context = ModelContext(container)
        context.autosaveEnabled = false
        let noWallet = Data()
        // A row without an account has no wallet to take, and keeps none.
        let pending = try context.fetch(FetchDescriptor<PersistentCoreAddress>(
            predicate: #Predicate { $0.walletId == noWallet })).filter { $0.account != nil }
        guard !pending.isEmpty else { return }
        // One wallet cannot have taken another's rows.
        if try context.fetchCount(FetchDescriptor<PersistentWallet>()) > 1 {
            try repair(in: context)
        }
        let ids = pending.map(\.persistentModelID)
        for start in stride(from: 0, to: ids.count, by: fillBatch) {
            let batch = Array(ids[start..<min(start + fillBatch, ids.count)])
            let filling = ModelContext(container)
            filling.autosaveEnabled = false
            for row in try filling.fetch(FetchDescriptor<PersistentCoreAddress>(
                predicate: #Predicate { batch.contains($0.persistentModelID) })) {
                if let account = row.account { row.walletId = account.wallet.walletId }
            }
            try filling.save()
        }
    }

    private static func repair(in context: ModelContext) throws {
        var rows: [Key: PersistentCoreAddress] = [:]
        for row in try context.fetch(FetchDescriptor<PersistentCoreAddress>()) {
            if let account = row.account {
                rows[Key(walletId: account.wallet.walletId, address: row.address)] = row
            }
        }
        var coins = FetchDescriptor<PersistentTxo>()
        coins.relationshipKeyPathsForPrefetching = [\.coreAddress]
        let txos = try context.fetch(coins)
        try giveBackTakenRows(&rows, paidTo: Set(txos.compactMap { txo in
            txo.owningWalletId.map { Key(walletId: $0, address: txo.address) }
        }), in: context)
        // A coin links to a row of its own wallet or to none. The coin itself
        // stays either way.
        for txo in txos {
            guard let linked = txo.coreAddress, let owner = txo.owningWalletId,
                  linked.account?.wallet.walletId != owner else { continue }
            txo.coreAddress = rows[Key(walletId: owner, address: txo.address)]
        }
        try context.save()
    }

    /// Give each wallet a copy of the rows a wallet of the same phrase took
    /// from it, for its Standard and CoinJoin accounts. Without them its
    /// coins at addresses past the first gap come back with no derivation
    /// path at the next load.
    ///
    /// Such wallets share a `walletGroupId`, and derive the same addresses
    /// for the same account on every network but mainnet. A copy is used
    /// when its wallet holds an output paid to it (`paidTo`): the flag of the
    /// original speaks for the other network. Accounts of other types, and
    /// Platform addresses, are left alone, because nothing stored says which
    /// of their keys the wallet has used.
    private static func giveBackTakenRows(
        _ rows: inout [Key: PersistentCoreAddress], paidTo: Set<Key>, in context: ModelContext
    ) throws {
        let mainnet = Network.mainnet.rawValue
        let wallets = try context.fetch(FetchDescriptor<PersistentWallet>()).filter {
            !$0.walletGroupId.isEmpty && $0.networkRaw != nil && $0.networkRaw != mainnet
        }
        for siblings in Dictionary(grouping: wallets, by: \.walletGroupId).values where siblings.count > 1 {
            let accounts = siblings.flatMap(\.accounts).filter {
                repairedAccountTypes.contains($0.accountType)
            }
            // Read before the first copy, so no copy is copied again.
            for (source, originals) in accounts.map({ ($0, $0.coreAddresses) }) {
                for target in accounts where target.wallet.walletId != source.wallet.walletId
                    && target.accountType == source.accountType
                    && target.accountIndex == source.accountIndex
                    && target.standardTag == source.standardTag {
                    for original in originals {
                        let key = Key(walletId: target.wallet.walletId, address: original.address)
                        guard rows[key] == nil else { continue }
                        let copy = PersistentCoreAddress(
                            address: original.address,
                            publicKey: original.publicKey,
                            keyType: original.keyType,
                            poolTypeTag: original.poolTypeTag,
                            addressIndex: original.addressIndex,
                            derivationPath: original.derivationPath,
                            isUsed: paidTo.contains(key),
                            walletId: key.walletId)
                        context.insert(copy)
                        copy.account = target
                        rows[key] = copy
                    }
                }
            }
        }
    }
}
