import Foundation
import SwiftData

/// Brings the address rows of a store written before schema V7 up to its
/// keys, and repairs what the old ones did to them.
///
/// Up to V6 an address was one row in the whole store. Testnet, devnet and
/// regtest share address strings, so one phrase imported on two of them left
/// every address with the wallet stored last. The other wallet kept its
/// coins, but linked to rows it no longer owned, so deleting the wallet that
/// owned them would have deleted those coins too. A Platform address moved
/// with the balance the other network had for it.
///
/// A step of its own at every open, not a custom migration stage: when a
/// stage throws or is killed, the store is already labelled with the new
/// version and SwiftData never runs the stage again. This step can stop
/// anywhere. A Core row without its wallet is what makes it run, those are
/// filled last, and what comes before them can run again.
enum AddressRowUpgrade {
    private struct Key: Hashable {
        let walletId: Data
        let address: String
    }

    /// `PersistentAccount.accountType` of the accounts whose addresses are
    /// given back: Standard, CoinJoin and Platform payment. For these the
    /// store or the next scan says which addresses the wallet has used.
    private static let repairedAccountTypes: Set<UInt32> = [0, 1, 14]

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
        // One wallet has no other to give rows back to.
        if try context.fetchCount(FetchDescriptor<PersistentWallet>()) > 1 {
            try giveBackTakenRows(in: context)
        }
        try forgetPlatformBalances(in: context)
        try context.save()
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

    /// Give each wallet a copy of the rows a wallet of the same phrase took
    /// from it, and link its coins to its own rows. Without them its coins at
    /// addresses past the first gap come back with no derivation path at the
    /// next load.
    ///
    /// A Core copy is used when its wallet holds an output paid to it: the
    /// flag of the original speaks for the other network. Accounts of other
    /// types are left alone, because nothing stored says which of their keys
    /// the wallet has used.
    private static func giveBackTakenRows(in context: ModelContext) throws {
        var coreRows: [Key: PersistentCoreAddress] = [:]
        for row in try context.fetch(FetchDescriptor<PersistentCoreAddress>()) {
            if let account = row.account {
                coreRows[Key(walletId: account.wallet.walletId, address: row.address)] = row
            }
        }
        var platformRows = Set(try context.fetch(FetchDescriptor<PersistentPlatformAddress>()).map {
            Key(walletId: $0.walletId, address: $0.address)
        })
        var coins = FetchDescriptor<PersistentTxo>()
        coins.relationshipKeyPathsForPrefetching = [\.coreAddress]
        let txos = try context.fetch(coins)
        let paidTo = Set(txos.compactMap { txo in
            txo.owningWalletId.map { Key(walletId: $0, address: txo.address) }
        })

        for accounts in try accountsOfOneKey(in: context) {
            // Read before the first copy, so no copy is copied again.
            let coreOriginals = accounts.flatMap(\.coreAddresses)
            let platformOriginals = accounts.flatMap(\.platformAddresses)
            for account in accounts {
                let walletId = account.wallet.walletId
                for original in coreOriginals {
                    let key = Key(walletId: walletId, address: original.address)
                    guard coreRows[key] == nil else { continue }
                    let copy = PersistentCoreAddress(
                        address: original.address,
                        publicKey: original.publicKey,
                        keyType: original.keyType,
                        poolTypeTag: original.poolTypeTag,
                        addressIndex: original.addressIndex,
                        derivationPath: original.derivationPath,
                        isUsed: paidTo.contains(key),
                        walletId: walletId)
                    context.insert(copy)
                    copy.account = account
                    coreRows[key] = copy
                }
                for original in platformOriginals
                where platformRows.insert(Key(walletId: walletId, address: original.address)).inserted {
                    let copy = PersistentPlatformAddress(
                        address: original.address,
                        addressType: original.addressType,
                        addressHash: original.addressHash,
                        publicKey: original.publicKey,
                        accountIndex: original.accountIndex,
                        addressIndex: original.addressIndex,
                        derivationPath: original.derivationPath,
                        walletId: walletId)
                    context.insert(copy)
                    copy.account = account
                }
            }
        }
        // A coin links to a row of its own wallet or to none. The coin itself
        // stays either way.
        for txo in txos {
            guard let linked = txo.coreAddress, let owner = txo.owningWalletId,
                  linked.account?.wallet.walletId != owner else { continue }
            txo.coreAddress = coreRows[Key(walletId: owner, address: txo.address)]
        }
    }

    /// The accounts of `repairedAccountTypes`, grouped where several wallets
    /// hold the same one, which is proof that they derive the same addresses.
    ///
    /// It is read from the account's extended public key, not from the
    /// network stored with the wallet, which is that of the manager that
    /// created it. The key is stored as Rust encodes it: one byte for the
    /// network it was derived for (mainnet is 0), then depth, parent, child
    /// number, key and chain code. Mainnet is kept apart because a BIP32
    /// account has the same key there, and other address strings.
    private static func accountsOfOneKey(in context: ModelContext) throws -> [[PersistentAccount]] {
        struct AccountKey: Hashable {
            let isMainnet: Bool
            let key: Data
        }
        var accounts: [AccountKey: [PersistentAccount]] = [:]
        for account in try context.fetch(FetchDescriptor<PersistentAccount>())
        where repairedAccountTypes.contains(account.accountType) {
            guard let bytes = account.accountExtendedPubKeyBytes, bytes.count > 1 else { continue }
            accounts[AccountKey(isMainnet: bytes.first == 0, key: Data(bytes.dropFirst())), default: []]
                .append(account)
        }
        return accounts.values.filter { $0.count > 1 }
    }

    /// Set every test network Platform address back to "never seen", and drop
    /// its wallet's sync position, so that the wallet's next sync scans them
    /// all and stores what its own network says.
    ///
    /// A row that changed wallets kept the balance, nonce and height of the
    /// other network, and a scan does not correct a row that has a greater
    /// height. Nothing stored tells such a row from a right one, not even
    /// that there is a second wallet: it can be deleted by now.
    private static func forgetPlatformBalances(in context: ModelContext) throws {
        var wallets = Set<Data>()
        for row in try context.fetch(FetchDescriptor<PersistentPlatformAddress>())
        where row.address.hasPrefix("tdash1") {
            row.balance = 0
            row.nonce = 0
            row.isUsed = false
            row.lastSeenHeight = 0
            wallets.insert(row.walletId)
        }
        for position in try context.fetch(FetchDescriptor<PersistentPlatformAddressesSyncState>())
        where wallets.contains(position.walletId) {
            context.delete(position)
        }
    }
}
