import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// One recovery phrase on two test networks is two wallets with the same
/// address strings. Each wallet must keep its own address rows and coins,
/// also when the other is imported or deleted, and a store an earlier version
/// damaged must not lose more.
@MainActor
final class SharedTestNetworkAddressTests: XCTestCase {
    private let devnetId = Data(repeating: 0xD0, count: 32)
    private let testnetId = Data(repeating: 0x70, count: 32)
    private let groupId = Data(repeating: 0x99, count: 32)
    private let addresses = ["ySharedAddress0", "ySharedAddress1", "ySharedAddress2"]

    // MARK: - Fixtures

    private func addWallets(to container: ModelContainer, accountType: UInt32 = 0) throws {
        let context = ModelContext(container)
        for (id, network) in [(devnetId, Network.devnet), (testnetId, .testnet)] {
            let wallet = PersistentWallet(walletId: id, walletGroupId: groupId, network: network)
            context.insert(wallet)
            let account = PersistentAccount(
                wallet: wallet, accountType: accountType, accountIndex: 0,
                accountTypeName: "Standard { index: 0 }")
            account.userIdentityId = Data(count: 32)
            account.friendIdentityId = Data(count: 32)
            account.accountExtendedPubKeyBytes = id
            context.insert(account)
        }
        try context.save()
    }

    private func handler(_ container: ModelContainer, _ network: Network) -> PlatformWalletPersistenceHandler {
        PlatformWalletPersistenceHandler(modelContainer: container, network: network)
    }

    private func key(_ typeTag: UInt32 = 0) -> PlatformWalletPersistenceHandler.AccountLookupKey {
        .init(typeTag: typeTag, index: 0, standardTag: 0, registrationIndex: 0, keyClass: 0,
              userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32))
    }

    private func emit(
        _ container: ModelContainer, _ network: Network, _ walletId: Data, _ addresses: [String],
        typeTag: UInt32 = 0, used: Bool = false
    ) {
        let handler = handler(container, network)
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAccountAddresses(
            walletId: walletId, accountKey: key(typeTag),
            entries: addresses.enumerated().map { index, address in
                .init(address: address, publicKey: Data(repeating: 2, count: 33), keyType: 0, poolTypeTag: 0,
                      addressIndex: UInt32(index), isUsed: used, derivationPath: "m/44'/1'/0'/0/\(index)")
            }))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    /// Stores a coin the way the wallet's changeset does.
    private func receive(
        _ container: ModelContainer, _ network: Network, _ walletId: Data, at address: String, txid: UInt8
    ) {
        let handler = handler(container, network)
        let name = strdup("Standard { index: 0 }")
        let addressPtr = strdup(address)
        defer { free(name); free(addressPtr) }
        var utxo = UtxoEntryFFI()
        withUnsafeMutableBytes(of: &utxo.outpoint.txid) { $0.copyBytes(from: Data(repeating: txid, count: 32)) }
        utxo.amount = 1_000
        utxo.address = addressPtr
        utxo.is_confirmed = true
        handler.beginChangeset(walletId: walletId)
        withUnsafeMutablePointer(to: &utxo) { utxoPtr in
            var account = AccountChangeSetFFI()
            account.account_type_name = name
            account.utxos_added = utxoPtr
            account.utxos_added_count = 1
            withUnsafeMutablePointer(to: &account) { accountPtr in
                var changeset = WalletChangeSetFFI()
                changeset.accounts = accountPtr
                changeset.accounts_count = 1
                withUnsafePointer(to: &changeset) {
                    XCTAssertTrue(handler.persistWalletChangeset(walletId: walletId, changeset: $0))
                }
            }
        }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    /// A store as schema V6 left it: the testnet import took the devnet
    /// wallet's rows, and with them the devnet coin at address 1.
    private func damagedStore() throws -> ModelContainer {
        let container = try DashModelContainer.createInMemory()
        try addWallets(to: container)
        try damage(container)
        return container
    }

    private func damage(_ container: ModelContainer) throws {
        let context = ModelContext(container)
        let accounts = try context.fetch(FetchDescriptor<PersistentAccount>())
        let testnet = try XCTUnwrap(accounts.first { $0.wallet.walletId == testnetId })
        let devnet = try XCTUnwrap(accounts.first { $0.wallet.walletId == devnetId })
        var rows: [PersistentCoreAddress] = []
        for (index, address) in addresses.enumerated() {
            let row = PersistentCoreAddress(
                address: address, publicKey: Data([UInt8(index)]), poolTypeTag: 0,
                addressIndex: UInt32(index), derivationPath: "m/\(index)", isUsed: index == 0)
            context.insert(row)
            row.account = testnet
            rows.append(row)
        }
        let transaction = PersistentTransaction(txid: Data(repeating: 1, count: 32), transactionData: Data())
        context.insert(transaction)
        let coin = PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: addresses[1])
        coin.walletId = devnetId
        context.insert(coin)
        coin.account = devnet
        coin.coreAddress = rows[1]
        try context.save()
    }

    // MARK: - Reads

    private func rows(_ container: ModelContainer, _ walletId: Data) throws -> [PersistentCoreAddress] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentCoreAddress>())
            .filter { $0.account?.wallet.walletId == walletId }
            .sorted { $0.addressIndex < $1.addressIndex }
    }

    private func coins(_ container: ModelContainer, _ walletId: Data) throws -> [PersistentTxo] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentTxo>(
            predicate: #Predicate { $0.walletId == walletId }))
    }

    // MARK: - New stores

    func testShouldKeepBothWalletsRowsAndCoinsAfterImportAndDelete() throws {
        let container = try DashModelContainer.createInMemory()
        try addWallets(to: container)
        emit(container, .devnet, devnetId, addresses)
        receive(container, .devnet, devnetId, at: addresses[1], txid: 1)

        emit(container, .testnet, testnetId, addresses, used: true)
        receive(container, .testnet, testnetId, at: addresses[1], txid: 2)

        for (walletId, used) in [(devnetId, false), (testnetId, true)] {
            XCTAssertEqual(try rows(container, walletId).map(\.address), addresses)
            XCTAssertEqual(try rows(container, walletId).map(\.isUsed), [used, used, used])
            let coin = try XCTUnwrap(coins(container, walletId).first)
            XCTAssertEqual(coin.coreAddress?.address, addresses[1])
            XCTAssertEqual(coin.coreAddress?.account?.wallet.walletId, walletId)
        }

        try handler(container, .testnet).deleteWalletData(walletId: testnetId)

        XCTAssertEqual(try rows(container, devnetId).map(\.address), addresses)
        XCTAssertEqual(try coins(container, devnetId).count, 1)
        XCTAssertEqual(try coins(container, testnetId).count, 0)
        XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentCoreAddress>()), 3)
    }

    /// A coin stored before its address row waits for its own wallet's row.
    func testShouldNotLinkACoinToAnotherWalletsRow() throws {
        let container = try DashModelContainer.createInMemory()
        try addWallets(to: container)
        receive(container, .devnet, devnetId, at: addresses[0], txid: 1)

        emit(container, .testnet, testnetId, addresses)
        XCTAssertNil(try XCTUnwrap(coins(container, devnetId).first).coreAddress)

        emit(container, .devnet, devnetId, addresses)
        XCTAssertEqual(
            try XCTUnwrap(coins(container, devnetId).first).coreAddress?.account?.wallet.walletId, devnetId)
    }

    func testShouldKeepBothWalletsPlatformAddresses() throws {
        let container = try DashModelContainer.createInMemory()
        try addWallets(to: container, accountType: 14)
        let hash = Data(repeating: 7, count: 20)
        let address = try XCTUnwrap(Bech32m.encode(
            hrp: Bech32m.platformHrp(mainnet: false), data: Data([0xb0]) + hash))
        emit(container, .devnet, devnetId, [address], typeTag: 14)
        handler(container, .devnet).persistAddressBalances(
            walletId: devnetId, entries: [(0, hash, 500, 1, 0, 0, 10)])
        emit(container, .devnet, devnetId, [address], typeTag: 14)
        emit(container, .testnet, testnetId, [address], typeTag: 14)

        let stored = try ModelContext(container).fetch(FetchDescriptor<PersistentPlatformAddress>())
        XCTAssertEqual(Set(stored.map(\.walletId)), [devnetId, testnetId])
        XCTAssertEqual(stored.count, 2)

        try handler(container, .testnet).deleteWalletData(walletId: testnetId)
        XCTAssertEqual(
            try ModelContext(container).fetch(FetchDescriptor<PersistentPlatformAddress>()).map(\.walletId),
            [devnetId])
    }

    /// The two rows are made unusable in different ways, so the error names
    /// the row the signer took.
    func testShouldSignWithThePlatformRowOfTheSignersNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let hash = Data(repeating: 7, count: 20)
        for (network, walletId, path) in [
            (Network.devnet, Data([1]), "m/0"), (.testnet, testnetId, ""),
        ] {
            let wallet = PersistentWallet(walletId: walletId, network: network)
            context.insert(wallet)
            let account = PersistentAccount(
                wallet: wallet, accountType: 14, accountIndex: 0, accountTypeName: "PlatformPayment")
            context.insert(account)
            let row = PersistentPlatformAddress(
                address: "tdash1shared", addressType: 0, addressHash: hash, accountIndex: 0,
                addressIndex: 0, derivationPath: path, walletId: walletId)
            context.insert(row)
            row.account = account
        }
        try context.save()

        func failure(_ network: Network) -> KeychainSigner.Error? {
            let signer = KeychainSigner(
                modelContainer: container, network: network,
                keychain: KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)"))
            guard case .failure(let error) = signer.signOnDemand(
                publicKey: hash, keyType: 0xFF, data: Data([1])) else { return nil }
            return error
        }
        guard case .walletIdInvalidLength = failure(.devnet) else { return XCTFail("not the devnet row") }
        guard case .derivationPathMissing = failure(.testnet) else { return XCTFail("not the testnet row") }
        guard case .some = failure(.regtest) else { return XCTFail("no row") }
        if case .platformAddressNotFound = failure(.regtest) {
            XCTFail("a store that holds only another network's row still names the key")
        }
    }

    // MARK: - Stores damaged by an earlier version

    func testShouldKeepTheOtherWalletsCoinsWhenTheWalletHoldingThemIsDeleted() throws {
        let container = try damagedStore()

        try handler(container, .testnet).deleteWalletData(walletId: testnetId)

        let coin = try XCTUnwrap(coins(container, devnetId).first)
        XCTAssertNil(coin.coreAddress)
        XCTAssertEqual(coin.account?.wallet.walletId, devnetId)

        emit(container, .devnet, devnetId, addresses)
        XCTAssertEqual(
            try XCTUnwrap(coins(container, devnetId).first).coreAddress?.account?.wallet.walletId, devnetId)
    }

    func testShouldMoveACoinToItsOwnWalletsRowWhenThatIsStored() throws {
        let container = try damagedStore()

        emit(container, .devnet, devnetId, addresses)

        XCTAssertEqual(try rows(container, devnetId).map(\.address), addresses)
        XCTAssertEqual(try rows(container, testnetId).map(\.address), addresses)
        XCTAssertEqual(
            try XCTUnwrap(coins(container, devnetId).first).coreAddress?.account?.wallet.walletId, devnetId)
    }

    /// Both managers stay alive while the app switches networks, so the
    /// testnet one deletes its wallet with an old view of the devnet coin.
    func testShouldKeepWhatAnotherHandlerWroteSinceThisOneLoaded() throws {
        let container = try damagedStore()
        let testnet = handler(container, .testnet)
        let loaded = testnet.loadWalletList()
        XCTAssertFalse(loaded.errored)
        testnet.loadWalletListFree(entries: loaded.entries.map { UnsafeRawPointer($0) })
        emit(container, .devnet, devnetId, addresses, used: true)
        let elsewhere = ModelContext(container)
        let spent = try XCTUnwrap(elsewhere.fetch(FetchDescriptor<PersistentTxo>()).first)
        spent.isSpent = true
        try elsewhere.save()

        try testnet.deleteWalletData(walletId: testnetId)

        XCTAssertEqual(try rows(container, devnetId).map(\.address), addresses)
        XCTAssertEqual(try rows(container, devnetId).map(\.isUsed), [true, true, true])
        let coin = try XCTUnwrap(coins(container, devnetId).first)
        XCTAssertEqual(coin.coreAddress?.account?.wallet.walletId, devnetId)
        XCTAssertTrue(coin.isSpent, "the delete must not write its old view of the coin")
        XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentCoreAddress>()), 3)
    }
}
