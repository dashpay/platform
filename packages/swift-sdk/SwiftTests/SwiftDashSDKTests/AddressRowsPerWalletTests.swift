import DashSDKFFI
import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// Two wallets that hold the same addresses. Testnet, devnet and regtest
/// share address strings, so one phrase imported on two of them gives such a
/// pair, and each keeps its own `PersistentCoreAddress` and
/// `PersistentPlatformAddress` rows. Kotlin counterpart:
/// `CoreAddressPerWalletTest.kt`.
@MainActor
final class AddressRowsPerWalletTests: XCTestCase {
    private typealias Handler = PlatformWalletPersistenceHandler

    private let devnetId = Data(repeating: 0xD0, count: 32)
    private let testnetId = Data(repeating: 0x70, count: 32)
    private let phraseId = Data(repeating: 0x99, count: 32)
    private let shared = "ySharedAddress0"
    private let platformHash = Data(repeating: 0x5C, count: 20)

    // MARK: - Fixtures

    /// Both wallets with a Standard and a Platform payment account each.
    private func makeStore() throws -> ModelContainer {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        for (id, network) in [(devnetId, Network.devnet), (testnetId, .testnet)] {
            let wallet = PersistentWallet(walletId: id, walletGroupId: phraseId, network: network)
            context.insert(wallet)
            for type: UInt32 in [0, 14] {
                let account = PersistentAccount(
                    wallet: wallet, accountType: type, accountIndex: 0,
                    accountTypeName: type == 0 ? "Standard { index: 0 }" : "PlatformPayment")
                account.userIdentityId = Data(count: 32)
                account.friendIdentityId = Data(count: 32)
                context.insert(account)
            }
        }
        try context.save()
        return container
    }

    private func handler(_ container: ModelContainer, _ walletId: Data) -> Handler {
        Handler(modelContainer: container, network: walletId == devnetId ? .devnet : .testnet)
    }

    private func round(_ handler: Handler, _ walletId: Data, _ body: () throws -> Void) rethrows {
        handler.beginChangeset(walletId: walletId)
        try body()
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func emit(
        _ handler: Handler, _ walletId: Data, _ address: String, type: UInt32 = 0, isUsed: Bool = false
    ) {
        XCTAssertTrue(handler.persistAccountAddresses(
            walletId: walletId,
            accountKey: .init(
                typeTag: type, index: 0, standardTag: 0, registrationIndex: 0, keyClass: 0,
                userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32)),
            entries: [.init(
                address: address, publicKey: Data(count: 33), keyType: 0, poolTypeTag: 0,
                addressIndex: 0, isUsed: isUsed, derivationPath: "m/0")]))
    }

    /// Stages one unspent output of `walletId`'s Standard account.
    private func receive(_ handler: Handler, _ walletId: Data, txid: UInt8, at address: String) {
        let name = strdup("Standard { index: 0 }")
        let addressPtr = strdup(address)
        defer {
            free(name)
            free(addressPtr)
        }
        var utxo = UtxoEntryFFI()
        Swift.withUnsafeMutableBytes(of: &utxo.outpoint.txid) { $0.copyBytes(from: Data(repeating: txid, count: 32)) }
        utxo.amount = 1_000
        utxo.address = addressPtr
        utxo.is_confirmed = true
        let stored = withUnsafeMutablePointer(to: &utxo) { utxoPtr in
            var account = AccountChangeSetFFI()
            account.account_type_name = name
            account.utxos_added = utxoPtr
            account.utxos_added_count = 1
            return withUnsafeMutablePointer(to: &account) { accountPtr in
                var changeset = WalletChangeSetFFI()
                changeset.accounts = accountPtr
                changeset.accounts_count = 1
                return withUnsafePointer(to: &changeset) {
                    handler.persistWalletChangeset(walletId: walletId, changeset: $0)
                }
            }
        }
        XCTAssertTrue(stored)
    }

    private func wallet(_ container: ModelContainer, _ id: Data) throws -> PersistentWallet {
        try XCTUnwrap(ModelContext(container).fetch(
            FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == id })).first)
    }

    private func coreRows(_ container: ModelContainer, _ id: Data) throws -> [PersistentCoreAddress] {
        try wallet(container, id).accounts.flatMap(\.coreAddresses)
    }

    private func platformRows(_ container: ModelContainer, _ id: Data) throws -> [PersistentPlatformAddress] {
        try wallet(container, id).accounts.flatMap(\.platformAddresses)
    }

    private func coins(_ container: ModelContainer) throws -> [UInt8: PersistentTxo] {
        Dictionary(uniqueKeysWithValues: try ModelContext(container)
            .fetch(FetchDescriptor<PersistentTxo>()).map { ($0.outpoint[0], $0) })
    }

    // MARK: - The import

    /// Through native wallets: what Rust derives and sends is what is stored.
    func testShouldKeepEachWalletsRowsWhenOnePhraseIsImportedOnASecondTestNetwork() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)
        let mnemonic = try Mnemonic.generate(wordCount: 12)

        let devnet = try await manager.createWallet(mnemonic: mnemonic, network: .devnet).walletId
        let core = Set(try coreRows(container, devnet).map(\.address))
        let platform = Set(try platformRows(container, devnet).map(\.address))
        XCTAssertFalse(core.isEmpty)
        XCTAssertFalse(platform.isEmpty)

        let testnet = try await manager.createWallet(mnemonic: mnemonic, network: .testnet).walletId
        _ = await manager.shutdown()
        XCTAssertNotEqual(devnet, testnet)

        // Not XCTAssertEqual: a failure would print hundreds of addresses.
        for id in [devnet, testnet] {
            XCTAssertTrue(Set(try coreRows(container, id).map(\.address)) == core)
            XCTAssertTrue(Set(try platformRows(container, id).map(\.address)) == platform)
            XCTAssertTrue(try coreRows(container, id).allSatisfy { $0.walletId == id })
        }

        // What `AddressRowUpgrade` tells the wallets of one phrase by.
        func keys(_ id: Data) throws -> [String: String] {
            Dictionary(uniqueKeysWithValues: try wallet(container, id).accounts
                .filter { [0, 1, 14].contains($0.accountType) }
                .map { ("\($0.accountType) \($0.standardTag)", try XCTUnwrap(
                    PlatformWalletManager.accountExtendedPubKeyString(
                        bytes: try XCTUnwrap($0.accountExtendedPubKeyBytes)))) })
        }
        XCTAssertEqual(try keys(devnet).count, 4)
        XCTAssertEqual(try keys(devnet), try keys(testnet))
        XCTAssertEqual(Set(try keys(devnet).values).count, 4)

        // The mock SDK's network, which the manager stored on both rows.
        try Handler(modelContainer: container, network: sdk.network).deleteWalletData(walletId: testnet)
        XCTAssertTrue(Set(try coreRows(container, devnet).map(\.address)) == core)
        XCTAssertTrue(Set(try platformRows(container, devnet).map(\.address)) == platform)
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentCoreAddress>()), core.count)
    }

    // MARK: - Coins

    /// A coin links to its own wallet's row, whether the address or the coin
    /// is stored first, and stays when the other wallet is deleted.
    func testShouldLinkACoinToItsOwnWalletsRowOnly() throws {
        let container = try makeStore()
        let devnet = handler(container, devnetId)
        let testnet = handler(container, testnetId)

        round(devnet, devnetId) {
            emit(devnet, devnetId, shared, isUsed: true)
            receive(devnet, devnetId, txid: 1, at: shared)
        }
        // Testnet's coin is there before testnet has the address: devnet's
        // row must not be taken for it.
        round(testnet, testnetId) { receive(testnet, testnetId, txid: 2, at: shared) }
        XCTAssertNil(try coins(container)[2]?.coreAddress)
        // Devnet sends its pool again: the unlinked coin is not its own.
        round(devnet, devnetId) { emit(devnet, devnetId, shared, isUsed: true) }
        XCTAssertNil(try coins(container)[2]?.coreAddress)
        round(testnet, testnetId) { emit(testnet, testnetId, shared) }

        XCTAssertEqual(try coins(container)[1]?.coreAddress?.walletId, devnetId)
        XCTAssertEqual(try coins(container)[2]?.coreAddress?.walletId, testnetId)
        XCTAssertEqual(try coreRows(container, devnetId).map(\.isUsed), [true])
        XCTAssertEqual(try coreRows(container, testnetId).map(\.isUsed), [false])

        try testnet.deleteWalletData(walletId: testnetId)
        XCTAssertEqual(try coins(container).keys.sorted(), [1])
        XCTAssertEqual(try coins(container)[1]?.coreAddress?.walletId, devnetId)
    }

    /// A coin that names no wallet and no account can be of any wallet with
    /// its address, so no wallet's pool takes it.
    func testShouldNotLinkACoinWhoseWalletIsNotKnown() throws {
        let container = try makeStore()
        let context = ModelContext(container)
        let transaction = PersistentTransaction(txid: Data(repeating: 4, count: 32), transactionData: Data())
        context.insert(transaction)
        context.insert(PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: shared))
        try context.save()
        let testnet = handler(container, testnetId)
        round(testnet, testnetId) { emit(testnet, testnetId, shared) }
        XCTAssertNil(try XCTUnwrap(coins(container)[4]).coreAddress)

        let devnet = handler(container, devnetId)
        round(devnet, devnetId) {
            emit(devnet, devnetId, shared)
            receive(devnet, devnetId, txid: 4, at: shared)
        }
        XCTAssertEqual(try coins(container)[4]?.coreAddress?.walletId, devnetId)
        try testnet.deleteWalletData(walletId: testnetId)
        XCTAssertEqual(try coins(container).keys.sorted(), [4])
    }

    /// A coin stored before it had a wallet, and linked to a row of another
    /// one, moves to the row of the wallet that reports it.
    func testShouldMoveTheLinkOfACoinThatGetsItsWallet() throws {
        let container = try makeStore()
        let devnet = handler(container, devnetId)
        let testnet = handler(container, testnetId)
        round(devnet, devnetId) { emit(devnet, devnetId, shared) }
        round(testnet, testnetId) { emit(testnet, testnetId, shared) }
        let context = ModelContext(container)
        let transaction = PersistentTransaction(txid: Data(repeating: 3, count: 32), transactionData: Data())
        context.insert(transaction)
        let coin = PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: shared)
        context.insert(coin)
        let id = devnetId
        coin.coreAddress = try context.fetch(FetchDescriptor<PersistentCoreAddress>(
            predicate: #Predicate { $0.walletId == id })).first
        try context.save()

        let reopened = handler(container, testnetId)
        round(reopened, testnetId) { receive(reopened, testnetId, txid: 3, at: shared) }
        XCTAssertEqual(try coins(container)[3]?.coreAddress?.walletId, testnetId)
    }

    // MARK: - Platform addresses

    func testShouldKeepEachWalletsPlatformBalance() throws {
        let container = try makeStore()
        let address = try XCTUnwrap(Bech32m.encode(
            hrp: Bech32m.platformHrp(mainnet: false), data: Data([0xb0]) + platformHash))
        for (id, balance) in [(devnetId, UInt64(500)), (testnetId, 7)] {
            let handler = handler(container, id)
            round(handler, id) { emit(handler, id, address, type: 14) }
            try round(handler, id) {
                try handler.persistAddressBalances(walletId: id, entries: [(0, platformHash, balance, 3, 0, 0, 90)])
            }
        }
        // Another pool emit updates the wallet's own row.
        let devnet = handler(container, devnetId)
        round(devnet, devnetId) { emit(devnet, devnetId, address, type: 14, isUsed: true) }
        XCTAssertEqual(try platformRows(container, devnetId).map(\.balance), [500])
        XCTAssertEqual(try platformRows(container, testnetId).map(\.balance), [7])

        try handler(container, testnetId).deleteWalletData(walletId: testnetId)
        XCTAssertEqual(try platformRows(container, devnetId).map(\.balance), [500])
    }

    private final class MnemonicsStorage: WalletStorage, @unchecked Sendable {
        let owners: [Data]
        init(owners: [Data]) {
            self.owners = owners
            super.init()
        }
        override func mnemonicAvailability(for walletId: Data) -> MnemonicAvailability {
            owners.contains(walletId) ? .present : .absent
        }
    }

    /// The signer is asked by hash alone. It signs with the wallet of its own
    /// network, and a locked one stays locked while the other is not.
    func testShouldSignForAnAddressOnlyWithTheWalletOfTheSignersNetwork() throws {
        let container = try makeStore()
        let context = ModelContext(container)
        func addRow(_ id: Data) throws {
            let row = PersistentPlatformAddress(
                address: "tdash1shared", addressType: 0, addressHash: platformHash, accountIndex: 0,
                addressIndex: 0, derivationPath: "m/9'/1'/17'/0'/0'/0", walletId: id)
            context.insert(row)
            row.account = try context.fetch(FetchDescriptor<PersistentAccount>())
                .first { $0.wallet.walletId == id && $0.accountType == 14 }
            try context.save()
        }
        func canSign(_ network: Network, unlocked: Data...) -> Bool {
            KeychainSigner(
                modelContainer: container, network: network, storage: MnemonicsStorage(owners: unlocked)
            ).canSign(publicKey: platformHash, keyType: 0xFF)
        }
        try addRow(testnetId)
        XCTAssertFalse(canSign(.devnet, unlocked: testnetId))
        XCTAssertTrue(canSign(.testnet, unlocked: testnetId))
        try addRow(devnetId)
        for (network, own, other) in [(Network.devnet, devnetId, testnetId), (.testnet, testnetId, devnetId)] {
            XCTAssertTrue(canSign(network, unlocked: own))
            XCTAssertFalse(canSign(network, unlocked: other))
        }
        XCTAssertFalse(canSign(.regtest, unlocked: devnetId))

        // A wallet stored without its network is no other network's.
        let id = devnetId
        try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>(
            predicate: #Predicate { $0.walletId == id })).first).networkRaw = nil
        try context.save()
        XCTAssertTrue(canSign(.regtest, unlocked: devnetId))
        XCTAssertFalse(canSign(.testnet, unlocked: devnetId))

        // One manager created both and stored its network with both, so the
        // network does not say which of them signs.
        try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>(
            predicate: #Predicate { $0.walletId == id })).first).networkRaw = Network.testnet.rawValue
        try context.save()
        XCTAssertFalse(canSign(.testnet, unlocked: devnetId))
        XCTAssertFalse(canSign(.testnet, unlocked: testnetId))
        XCTAssertTrue(canSign(.testnet, unlocked: devnetId, testnetId))
    }

    // MARK: - Stores of schema V6

    private typealias V6 = DashSchemaSnapshotV6

    private let mainnetId = Data(repeating: 0xAA, count: 32)
    private let otherId = Data(repeating: 0xBB, count: 32)

    /// An account's extended public key as Rust stores it: network (mainnet
    /// 0, testnet 1, devnet 2), depth, parent, hardened child number, public
    /// key and chain code. `point` is a public key on the curve.
    private func storedKey(network: UInt8, account: UInt8, point: String) throws -> Data {
        Data([network, 3, 5, 5, 5, 5, 1, account]) + (try XCTUnwrap(Data(hexString: point)))
            + Data(repeating: 6, count: 32)
    }
    private let phrasePoint = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
    private let otherPoint = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"

    /// A V6 store in which testnet took devnet's rows: both wallets have the
    /// Standard and the identity invitation account, testnet owns every
    /// address, and devnet's coins link to testnet's rows. Beside them a
    /// mainnet wallet of the phrase, with the same key, a wallet that is said
    /// to be of the phrase and on devnet but has other keys, and a row and a
    /// coin without an account. The devnet wallet has the network of the
    /// manager that created it, which was another.
    private func writeDamagedV6Store(at url: URL) throws {
        let schema = Schema(versionedSchema: DashSchemaV6.self)
        let container = try ModelContainer(for: schema, configurations: [
            ModelConfiguration(schema: schema, url: url, allowsSave: true, cloudKitDatabase: .none)
        ])
        let context = ModelContext(container)
        var accounts: [String: V6.PersistentAccount] = [:]
        for (id, network, name, keyNetwork, point) in [
            (devnetId, Network.mainnet, "devnet", UInt8(2), phrasePoint),
            (testnetId, .testnet, "testnet", 1, phrasePoint), (mainnetId, .mainnet, "mainnet", 0, phrasePoint),
            (otherId, .devnet, "other", 2, otherPoint),
        ] {
            let wallet = V6.PersistentWallet(walletId: id, walletGroupId: phraseId, network: network)
            context.insert(wallet)
            for type: UInt32 in [0, 5, 14] {
                let account = V6.PersistentAccount(
                    wallet: wallet, accountType: type, accountIndex: 0, accountTypeName: "\(type)")
                account.userIdentityId = Data(count: 32)
                account.friendIdentityId = Data(count: 32)
                account.accountExtendedPubKeyBytes = try storedKey(
                    network: keyNetwork, account: UInt8(type), point: point)
                context.insert(account)
                accounts["\(name)\(type)"] = account
            }
        }
        func address(_ name: String, _ index: UInt32, _ account: V6.PersistentAccount?) -> V6.PersistentCoreAddress {
            let row = V6.PersistentCoreAddress(
                address: name, publicKey: Data([UInt8(index)]), keyType: 0, poolTypeTag: 1,
                addressIndex: index, derivationPath: "m/\(index)", isUsed: index == 1)
            row.lastSeenHeight = 40 + index
            context.insert(row)
            row.account = account
            return row
        }
        let paid = address("yPaid", 0, accounts["testnet0"])
        _ = address("yOther", 1, accounts["testnet0"])
        let invitation = address("yInvitation", 2, accounts["testnet5"])
        _ = address("yNoAccount", 3, nil)
        _ = address("XMainnet", 4, accounts["mainnet0"])
        for (txid, name, row, account, id) in [
            (UInt8(1), "yPaid", paid, accounts["devnet0"], devnetId),
            (2, "yPaid", paid, accounts["testnet0"], testnetId),
            (3, "yInvitation", invitation, accounts["devnet5"], devnetId),
            // Older than the wallet column: its account says whose it is.
            (4, "yPaid", paid, accounts["devnet0"], Data()),
        ] {
            let transaction = V6.PersistentTransaction(
                txid: Data(repeating: txid, count: 32), transactionData: Data())
            context.insert(transaction)
            let coin = V6.PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: name)
            coin.walletId = id
            context.insert(coin)
            coin.account = account
            coin.coreAddress = row
        }
        // Testnet's row still has what devnet's scan stored in it.
        for (address, hash, name, id) in [
            (try platformAddress(), platformHash, "testnet14", testnetId),
            ("dash1mainnet", Data(repeating: 0x5D, count: 20), "mainnet14", mainnetId),
        ] {
            let platform = V6.PersistentPlatformAddress(
                address: address, addressType: 0, addressHash: hash, publicKey: Data([9]), accountIndex: 0,
                addressIndex: 6, derivationPath: "m/p", isUsed: true, balance: 77, nonce: 2, walletId: id)
            platform.lastSeenHeight = 9_000
            context.insert(platform)
            platform.account = accounts[name]
            context.insert(V6.PersistentPlatformAddressesSyncState(
                walletId: id, network: .testnet, syncHeight: 9_000, syncTimestamp: 5, lastKnownRecentBlock: 9))
        }
        try context.save()
    }

    private func platformAddress() throws -> String {
        try XCTUnwrap(Bech32m.encode(
            hrp: Bech32m.platformHrp(mainnet: false), data: Data([0xb0]) + platformHash))
    }

    private func describe(_ rows: [PersistentPlatformAddress]) -> [String] {
        rows.map {
            "\($0.address.prefix(5)) \([UInt8]($0.publicKey)) \($0.accountIndex) \($0.addressIndex) \($0.derivationPath) "
                + "used:\($0.isUsed) \($0.balance)/\($0.nonce)/\($0.lastSeenHeight) own:\($0.walletId == $0.account?.wallet.walletId)"
        }
    }

    private func describe(_ rows: [PersistentCoreAddress]) -> Set<String> {
        Set(rows.map {
            "\($0.address) \([UInt8]($0.publicKey)) \($0.poolTypeTag) \($0.addressIndex) \($0.derivationPath) "
                + "used:\($0.isUsed) seen:\($0.lastSeenHeight)"
        })
    }

    func testShouldKeepEveryRowOfAV6StoreAndGiveBackWhatAnotherNetworkTook() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("v6.store")
        try autoreleasepool { try writeDamagedV6Store(at: url) }

        func check(_ container: ModelContainer) throws {
            XCTAssertEqual(describe(try coreRows(container, testnetId)), [
                "yPaid [0] 1 0 m/0 used:false seen:40", "yOther [1] 1 1 m/1 used:true seen:41",
                "yInvitation [2] 1 2 m/2 used:false seen:42",
            ])
            // Used where devnet holds a coin, whatever testnet's flag says.
            // The invitation address is not given back.
            XCTAssertEqual(describe(try coreRows(container, devnetId)), [
                "yPaid [0] 1 0 m/0 used:true seen:0", "yOther [1] 1 1 m/1 used:false seen:0",
            ])
            let all = try ModelContext(container).fetch(FetchDescriptor<PersistentCoreAddress>())
            XCTAssertEqual(all.count, 7)
            XCTAssertTrue(all.allSatisfy { $0.walletId == $0.account?.wallet.walletId ?? Data() })
            XCTAssertEqual(all.filter { $0.address == "XMainnet" }.count, 1)
            XCTAssertEqual(all.filter { $0.address == "yNoAccount" }.map(\.walletId), [Data()])

            let coins = try coins(container)
            XCTAssertEqual(coins.count, 4)
            XCTAssertEqual(coins[1]?.coreAddress?.walletId, devnetId)
            XCTAssertEqual(coins[2]?.coreAddress?.walletId, testnetId)
            XCTAssertNil(try XCTUnwrap(coins[3]).coreAddress)
            XCTAssertEqual(coins[4]?.coreAddress?.walletId, devnetId)
            XCTAssertTrue(coins.values.allSatisfy { $0.account != nil })
            XCTAssertTrue(try coreRows(container, otherId).isEmpty)

            // The stored balance stays, as one of unknown height. The copy
            // starts without one.
            XCTAssertEqual(
                describe(try platformRows(container, testnetId)), ["tdash [9] 0 6 m/p used:true 77/2/0 own:true"])
            XCTAssertEqual(
                describe(try platformRows(container, devnetId)), ["tdash [9] 0 6 m/p used:false 0/0/0 own:true"])
            XCTAssertEqual(
                describe(try platformRows(container, mainnetId)), ["dash1 [9] 0 6 m/p used:true 77/2/9000 own:true"])
            XCTAssertTrue(try platformRows(container, otherId).isEmpty)
            XCTAssertEqual(
                try ModelContext(container).fetch(FetchDescriptor<PersistentPlatformAddressesSyncState>())
                    .map(\.walletId), [mainnetId])
        }
        try autoreleasepool { try check(try DashModelContainer.create(url: url)) }
        // Opening again changes nothing.
        let container = try DashModelContainer.create(url: url)
        try check(container)

        // Both keys hold in the migrated store, not only in a new one.
        let devnet = handler(container, devnetId)
        let address = try platformAddress()
        try round(devnet, devnetId) {
            emit(devnet, devnetId, "yInvitation")
            emit(devnet, devnetId, "yPaid", isUsed: true)
            emit(devnet, devnetId, address, type: 14)
            try devnet.persistAddressBalances(walletId: devnetId, entries: [(0, platformHash, 500, 1, 0, 6, 12)])
        }
        XCTAssertEqual(try coreRows(container, devnetId).count, 3)
        XCTAssertEqual(try coreRows(container, testnetId).count, 3)
        XCTAssertEqual(try platformRows(container, devnetId).map(\.balance), [500])
        XCTAssertEqual(try platformRows(container, testnetId).map(\.balance), [77])
        // The height a scan stored after the upgrade stays at the next open.
        XCTAssertEqual(
            try platformRows(try DashModelContainer.create(url: url), devnetId).map(\.lastSeenHeight), [12])

        try handler(container, testnetId).deleteWalletData(walletId: testnetId)
        XCTAssertEqual(try coins(container).keys.sorted(), [1, 3, 4])
        XCTAssertEqual(try coreRows(container, devnetId).count, 3)
        XCTAssertEqual(try platformRows(container, devnetId).map(\.balance), [500])
    }

    /// The wallet whose balance it was can be deleted by now, so a wallet
    /// that is alone in the store is no proof that its balances are its own.
    func testShouldScanPlatformBalancesOfAV6StoreWithOneWalletAgain() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("v6.store")
        try autoreleasepool {
            try writeDamagedV6Store(at: url)
            let schema = Schema(versionedSchema: DashSchemaV6.self)
            let context = ModelContext(try ModelContainer(for: schema, configurations: [
                ModelConfiguration(schema: schema, url: url, allowsSave: true, cloudKitDatabase: .none)
            ]))
            for wallet in try context.fetch(FetchDescriptor<V6.PersistentWallet>())
            where wallet.walletId != testnetId { context.delete(wallet) }
            try context.save()
        }
        let container = try DashModelContainer.create(url: url)
        XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentWallet>()), 1)
        XCTAssertEqual(try coreRows(container, testnetId).count, 3)
        XCTAssertEqual(
            describe(try platformRows(container, testnetId)), ["tdash [9] 0 6 m/p used:true 77/2/0 own:true"])
        XCTAssertNil(handler(container, testnetId).loadCachedSyncState(walletId: testnetId))
    }

    /// An upgrade cut off after the schema changed is finished by the next
    /// open, whether it stopped before the repair or between the repair and
    /// the last rows without their wallet.
    func testShouldFinishAnInterruptedUpgradeAtTheNextOpen() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("interrupted.store")
        try autoreleasepool { try writeDamagedV6Store(at: url) }
        try autoreleasepool {
            let schema = DashModelContainer.schema
            let migratedOnly = try ModelContainer(
                for: schema, migrationPlan: DashMigrationPlan.self,
                configurations: [ModelConfiguration(schema: schema, url: url, cloudKitDatabase: .none)])
            let rows = try ModelContext(migratedOnly).fetch(FetchDescriptor<PersistentCoreAddress>())
            XCTAssertEqual(rows.map(\.walletId), Array(repeating: Data(), count: 5))
        }
        func openAndCheck() throws {
            let container = try DashModelContainer.create(url: url)
            XCTAssertEqual(try coreRows(container, devnetId).map(\.walletId), [devnetId, devnetId])
            XCTAssertEqual(try coreRows(container, testnetId).map(\.walletId), Array(repeating: testnetId, count: 3))
            XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentCoreAddress>()), 7)
            XCTAssertEqual(try coins(container)[1]?.coreAddress?.walletId, devnetId)
            XCTAssertEqual(try coins(container)[2]?.coreAddress?.walletId, testnetId)
        }
        try autoreleasepool {
            try openAndCheck()
            let context = ModelContext(try DashModelContainer.create(url: url))
            let id = testnetId
            for row in try context.fetch(FetchDescriptor<PersistentCoreAddress>(
                predicate: #Predicate { $0.walletId == id })) { row.walletId = Data() }
            try context.save()
        }
        try openAndCheck()
    }
}
