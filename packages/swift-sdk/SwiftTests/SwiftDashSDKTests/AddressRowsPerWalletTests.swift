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
            round(handler, id) {
                handler.persistAddressBalances(walletId: id, entries: [(0, platformHash, balance, 3, 0, 0, 90)])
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

    private final class OneMnemonicStorage: WalletStorage, @unchecked Sendable {
        let owner: Data
        init(owner: Data) {
            self.owner = owner
            super.init()
        }
        override func mnemonicAvailability(for walletId: Data) -> MnemonicAvailability {
            walletId == owner ? .present : .absent
        }
    }

    /// The signer is asked by hash alone. It must not stop at the row of a
    /// wallet whose phrase is not on the device.
    func testShouldSignForAnAddressWithTheWalletThatHasAMnemonic() throws {
        let container = try makeStore()
        let context = ModelContext(container)
        for id in [devnetId, testnetId] {
            context.insert(PersistentPlatformAddress(
                address: "tdash1shared", addressType: 0, addressHash: platformHash, accountIndex: 0,
                addressIndex: 0, derivationPath: "m/9'/1'/17'/0'/0'/0", walletId: id))
        }
        try context.save()
        XCTAssertEqual(try context.fetchCount(FetchDescriptor<PersistentPlatformAddress>()), 2)
        for (owner, signs) in [(devnetId, true), (testnetId, true), (Data(count: 32), false)] {
            let signer = KeychainSigner(
                modelContainer: container, network: .testnet, storage: OneMnemonicStorage(owner: owner))
            XCTAssertEqual(signer.canSign(publicKey: platformHash, keyType: 0xFF), signs)
        }
    }

    // MARK: - Stores of schema V6

    private typealias V6 = DashSchemaSnapshotV6

    /// A V6 store in which testnet took devnet's rows: both wallets have the
    /// Standard and the identity invitation account, testnet owns every
    /// address, and devnet's coins link to testnet's rows. Beside them a
    /// mainnet wallet of the phrase, and a row and a coin without an account.
    private func writeDamagedV6Store(at url: URL) throws {
        let schema = Schema(versionedSchema: DashSchemaV6.self)
        let container = try ModelContainer(for: schema, configurations: [
            ModelConfiguration(schema: schema, url: url, allowsSave: true, cloudKitDatabase: .none)
        ])
        let context = ModelContext(container)
        var accounts: [String: V6.PersistentAccount] = [:]
        for (id, network, name) in [
            (devnetId, Network.devnet, "devnet"), (testnetId, .testnet, "testnet"),
            (Data(repeating: 0xAA, count: 32), .mainnet, "mainnet"),
        ] {
            let wallet = V6.PersistentWallet(walletId: id, walletGroupId: phraseId, network: network)
            context.insert(wallet)
            for type: UInt32 in [0, 5, 14] {
                let account = V6.PersistentAccount(
                    wallet: wallet, accountType: type, accountIndex: 0, accountTypeName: "\(type)")
                account.userIdentityId = Data(count: 32)
                account.friendIdentityId = Data(count: 32)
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
        let platform = V6.PersistentPlatformAddress(
            address: "tdash1shared", addressType: 0, addressHash: platformHash, accountIndex: 0,
            addressIndex: 0, derivationPath: "m/p", balance: 77, nonce: 2, walletId: testnetId)
        context.insert(platform)
        platform.account = accounts["testnet14"]
        try context.save()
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
            XCTAssertEqual(try platformRows(container, testnetId).map(\.balance), [77])
            XCTAssertEqual(try platformRows(container, testnetId).map(\.nonce), [2])
        }
        try autoreleasepool { try check(try DashModelContainer.create(url: url)) }
        // Opening again changes nothing.
        let container = try DashModelContainer.create(url: url)
        try check(container)

        // Both keys hold in the migrated store, not only in a new one.
        let devnet = handler(container, devnetId)
        let address = try XCTUnwrap(Bech32m.encode(
            hrp: Bech32m.platformHrp(mainnet: false), data: Data([0xb0]) + platformHash))
        round(devnet, devnetId) {
            emit(devnet, devnetId, "yInvitation")
            emit(devnet, devnetId, "yPaid", isUsed: true)
            emit(devnet, devnetId, address, type: 14)
        }
        XCTAssertEqual(try coreRows(container, devnetId).count, 3)
        XCTAssertEqual(try coreRows(container, testnetId).count, 3)
        XCTAssertEqual(try platformRows(container, devnetId).map(\.balance), [0])
        XCTAssertEqual(try platformRows(container, testnetId).map(\.balance), [77])

        try handler(container, testnetId).deleteWalletData(walletId: testnetId)
        XCTAssertEqual(try coins(container).keys.sorted(), [1, 3, 4])
        XCTAssertEqual(try coreRows(container, devnetId).count, 3)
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
