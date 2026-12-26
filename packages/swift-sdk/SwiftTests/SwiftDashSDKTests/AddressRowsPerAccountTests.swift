import DashSDKFFI
import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// Two identities of one wallet that are each other's contacts. The account
/// Alice receives on from Bob and the account Bob pays Alice from have the
/// same addresses, and each keeps its own `PersistentCoreAddress` rows.
@MainActor
final class AddressRowsPerAccountTests: XCTestCase {
    private typealias Handler = PlatformWalletPersistenceHandler
    private typealias V6 = DashSchemaSnapshotV6

    private let walletId = Data(repeating: 0xA0, count: 32)
    private let alice = Data(repeating: 0xA1, count: 32)
    private let bob = Data(repeating: 0xB0, count: 32)
    private let first = "ySharedAddress0"
    private let second = "ySharedAddress1"

    /// The account Alice receives Bob's payments on.
    private var receiving: Handler.AccountLookupKey { key(12, user: alice, friend: bob) }
    /// The account Bob pays Alice from.
    private var outbound: Handler.AccountLookupKey { key(13, user: bob, friend: alice) }

    private func key(_ type: UInt32, user: Data, friend: Data) -> Handler.AccountLookupKey {
        .init(typeTag: type, index: 0, standardTag: 0, registrationIndex: 0, keyClass: 0,
              userIdentityId: user, friendIdentityId: friend)
    }

    // MARK: - Fixtures

    private func makeStore(modelFetcher: ModelFetching = LiveModelFetcher()) throws -> (Handler, ModelContainer) {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        for key in [receiving, outbound] {
            let account = PersistentAccount(
                wallet: wallet, accountType: key.typeTag, accountIndex: 0, accountTypeName: "\(key.typeTag)")
            account.userIdentityId = key.userIdentityId
            account.friendIdentityId = key.friendIdentityId
            // Without one the loader leaves the account out.
            account.accountExtendedPubKeyBytes = Data(repeating: UInt8(key.typeTag), count: 78)
            context.insert(account)
        }
        try context.save()
        return (Handler(modelContainer: container, network: .testnet, modelFetcher: modelFetcher), container)
    }

    private func round(_ handler: Handler, _ body: () throws -> Void) rethrows {
        handler.beginChangeset(walletId: walletId)
        try body()
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    /// One pool write of `account`, as Rust sends it: the used flag and the
    /// path are the account's own.
    private func emit(_ handler: Handler, _ account: Handler.AccountLookupKey, _ addresses: [(String, Bool)]) {
        XCTAssertTrue(handler.persistAccountAddresses(
            walletId: walletId, accountKey: account,
            entries: addresses.enumerated().map { index, entry in
                .init(address: entry.0, publicKey: Data(count: 33), keyType: 0, poolTypeTag: 2,
                      addressIndex: UInt32(index), isUsed: entry.1, derivationPath: "m/\(account.typeTag)/\(index)")
            }))
    }

    /// Stages an unspent output of the receiving account. Rust reports a coin
    /// at a contact's address for no account but that one.
    private func receive(_ handler: Handler, txid: UInt8, at address: String) {
        let addressPtr = strdup(address)
        defer { free(addressPtr) }
        var utxo = UtxoEntryFFI()
        Swift.withUnsafeMutableBytes(of: &utxo.outpoint.txid) { $0.copyBytes(from: Data(repeating: txid, count: 32)) }
        utxo.amount = 1_000
        utxo.address = addressPtr
        utxo.is_confirmed = true
        let stored = withUnsafeMutablePointer(to: &utxo) { utxoPtr in
            var account = AccountChangeSetFFI()
            account.type_tag = UInt8(receiving.typeTag)
            Swift.withUnsafeMutableBytes(of: &account.user_identity_id) { $0.copyBytes(from: alice) }
            Swift.withUnsafeMutableBytes(of: &account.friend_identity_id) { $0.copyBytes(from: bob) }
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

    /// What the store holds: account type, address, used flag and path.
    private func storedRows(_ container: ModelContainer) throws -> [String] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentCoreAddress>()).map {
            "\($0.account.map { "\($0.accountType)" } ?? "none") \($0.address) \($0.isUsed) \($0.derivationPath)"
        }.sorted()
    }

    /// What a restart hands Rust, in the same words.
    private func loadedRows(_ container: ModelContainer) throws -> [String] {
        let handler = Handler(modelContainer: container, network: .testnet)
        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored)
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        let pools = UnsafeBufferPointer(
            start: entries[0].core_address_pools, count: Int(entries[0].core_address_pools_count))
        return pools.flatMap { pool in
            UnsafeBufferPointer(start: pool.addresses_ptr, count: Int(pool.addresses_count)).map {
                "\(pool.account.type_tag) \(String(cString: $0.address_base58)) \($0.is_used) "
                    + String(cString: $0.derivation_path)
            }
        }.sorted()
    }

    /// The type of the account whose row each coin is linked to, by txid.
    private func linkedAccounts(_ container: ModelContainer) throws -> [UInt8: UInt32?] {
        Dictionary(uniqueKeysWithValues: try ModelContext(container)
            .fetch(FetchDescriptor<PersistentTxo>()).map { ($0.outpoint[0], $0.coreAddress?.account?.accountType) })
    }

    // MARK: - Pools

    /// Before, the address had one row and the last write took it.
    func testShouldKeepBothAccountsRowsWhenTheirPoolsAreWrittenInTurn() throws {
        let (handler, container) = try makeStore()
        round(handler) { emit(handler, receiving, [(first, false), (second, false)]) }
        round(handler) { emit(handler, outbound, [(first, false)]) }
        round(handler) { emit(handler, receiving, [(first, true)]) }
        round(handler) { emit(handler, outbound, [(first, false), (second, false)]) }

        let expected = [
            "12 \(first) true m/12/0", "12 \(second) false m/12/1",
            "13 \(first) false m/13/0", "13 \(second) false m/13/1",
        ]
        XCTAssertEqual(try storedRows(container), expected)
        XCTAssertEqual(try loadedRows(container), expected)
    }

    /// Finding the outbound row reads the store. The receiving row the same
    /// round already changed is at the same address, and a read that matched
    /// it again would put its stored values back.
    func testShouldKeepWhatARoundWroteToOneAccountWhenItWritesTheOther() throws {
        let fetcher = FetchFaultInjector()
        let (handler, container) = try makeStore(modelFetcher: fetcher)
        round(handler) {
            emit(handler, receiving, [(first, false)])
            emit(handler, outbound, [(first, false)])
        }
        let before = fetcher.readCount(of: PersistentCoreAddress.self)
        round(handler) {
            emit(handler, receiving, [(first, true)])
            emit(handler, outbound, [(first, false)])
        }
        XCTAssertEqual(try storedRows(container), ["12 \(first) true m/12/0", "13 \(first) false m/13/0"])
        XCTAssertEqual(fetcher.readCount(of: PersistentCoreAddress.self) - before, 1)
    }

    /// Outside a round there is no index, and the lookup reads the store.
    func testShouldKeepBothAccountsRowsWhenWrittenOutsideARound() throws {
        let (handler, container) = try makeStore()
        for _ in 0..<2 {
            emit(handler, receiving, [(first, true)])
            emit(handler, outbound, [(first, false)])
        }
        XCTAssertEqual(try storedRows(container), ["12 \(first) true m/12/0", "13 \(first) false m/13/0"])
    }

    /// Bob's outbound account is registered again after Alice rotated her
    /// key. Its old pool goes. Alice still receives on those addresses.
    func testShouldKeepTheReceivingRowsWhenTheOutboundPoolIsReset() throws {
        let (handler, container) = try makeStore()
        round(handler) {
            emit(handler, receiving, [(first, true), (second, false)])
            emit(handler, outbound, [(first, true), (second, false)])
            receive(handler, txid: 1, at: first)
        }
        try round(handler) {
            try handler.resetAccountAddressPools(walletId: walletId, keys: [outbound])
            emit(handler, receiving, [(first, true)])
            emit(handler, outbound, [("yRotatedAddress0", false)])
        }
        let expected = [
            "12 \(first) true m/12/0", "12 \(second) false m/12/1", "13 yRotatedAddress0 false m/13/0",
        ]
        XCTAssertEqual(try storedRows(container), expected)
        XCTAssertEqual(try loadedRows(container), expected)
        XCTAssertEqual(try linkedAccounts(container), [1: 12])
    }

    // MARK: - Coins

    /// A coin is linked to the row of the account it was received on,
    /// whichever pool is stored first and also when the coin is there first.
    func testShouldLinkACoinToTheReceivingAccountsRow() throws {
        let (handler, container) = try makeStore()
        round(handler) {
            emit(handler, outbound, [(first, true)])
            receive(handler, txid: 1, at: first)
        }
        XCTAssertEqual(try linkedAccounts(container), [1: nil])
        round(handler) { emit(handler, outbound, [(first, true)]) }
        XCTAssertEqual(try linkedAccounts(container), [1: nil])
        round(handler) {
            emit(handler, receiving, [(first, true)])
            emit(handler, outbound, [(first, true)])
            receive(handler, txid: 2, at: first)
        }
        XCTAssertEqual(try linkedAccounts(container), [1: 12, 2: 12])
    }

    /// A coin stored without an account takes whichever row there is, and
    /// the row of its own account once Rust names that.
    func testShouldLinkACoinAgainWhenItsAccountBecomesKnown() throws {
        let (handler, container) = try makeStore()
        let context = ModelContext(container)
        let transaction = PersistentTransaction(txid: Data(repeating: 3, count: 32), transactionData: Data())
        context.insert(transaction)
        let coin = PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: first)
        coin.walletId = walletId
        context.insert(coin)
        try context.save()

        round(handler) {
            emit(handler, outbound, [(first, true)])
            emit(handler, receiving, [(first, true)])
        }
        XCTAssertEqual(try linkedAccounts(container), [3: 13])
        round(handler) { receive(handler, txid: 3, at: first) }
        XCTAssertEqual(try linkedAccounts(container), [3: 12])
    }

    /// The coin reconcile stores a coin only where its own account has the
    /// address, which the last write of the outbound pool used to take away.
    func testShouldHealAReceivedCoinAfterTheOutboundPoolWasWritten() throws {
        let (handler, container) = try makeStore()
        round(handler) { emit(handler, receiving, [(first, true)]) }
        round(handler) { emit(handler, outbound, [(first, true)]) }
        let coin = CoreEngineUtxo(
            account: CoreAccountKey(
                typeTag: 12, standardTag: 0, index: 0, registrationIndex: 0, keyClass: 0,
                userIdentityId: alice, friendIdentityId: bob),
            txid: Data(repeating: 4, count: 32), vout: 0, amount: 1_000, address: first,
            scriptPubKey: Data([0x76]), height: 100, isConfirmed: true, isInstantLocked: false,
            isCoinbase: false, isLocked: false)
        guard case .done(let counts) = handler.reconcileHealMissingTxos(
            walletId: walletId, rows: [CoreTxoHealRow(utxo: coin, verdict: .eligible)], isCancelled: { false })
        else { return XCTFail("the step must run") }
        XCTAssertEqual(counts.inserted, 1)
        XCTAssertEqual(counts.skippedMissingAddress, 0)
        XCTAssertEqual(try linkedAccounts(container), [4: 12])
    }

    // MARK: - Upgrade

    /// The V6 store of such a wallet has one row per address, with the
    /// account written last: here the outbound one, which holds Alice's coin
    /// too. The row stays where it is. The receiving account's next pool
    /// write gives it its own, and the coin moves there, so a reset or
    /// removal of the outbound rows cannot touch it.
    func testShouldGiveTheReceivingAccountItsOwnRowInAMigratedV6Store() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("v6.store")
        try autoreleasepool {
            let schema = Schema(versionedSchema: DashSchemaV6.self)
            let context = ModelContext(try ModelContainer(for: schema, configurations: [
                ModelConfiguration(schema: schema, url: url, allowsSave: true, cloudKitDatabase: .none)
            ]))
            let wallet = V6.PersistentWallet(walletId: walletId, network: .testnet)
            context.insert(wallet)
            var accounts: [UInt32: V6.PersistentAccount] = [:]
            for key in [receiving, outbound] {
                let account = V6.PersistentAccount(
                    wallet: wallet, accountType: key.typeTag, accountIndex: 0, accountTypeName: "\(key.typeTag)")
                account.userIdentityId = key.userIdentityId
                account.friendIdentityId = key.friendIdentityId
                account.accountExtendedPubKeyBytes = Data(repeating: UInt8(key.typeTag), count: 78)
                context.insert(account)
                accounts[key.typeTag] = account
            }
            let row = V6.PersistentCoreAddress(
                address: first, publicKey: Data(count: 33), keyType: 0, poolTypeTag: 2,
                addressIndex: 0, derivationPath: "m/13/0", isUsed: true)
            context.insert(row)
            row.account = accounts[13]
            let transaction = V6.PersistentTransaction(
                txid: Data(repeating: 5, count: 32), transactionData: Data())
            context.insert(transaction)
            let coin = V6.PersistentTxo(transaction: transaction, vout: 0, amount: 1_000, address: first)
            coin.walletId = walletId
            context.insert(coin)
            coin.account = accounts[12]
            coin.coreAddress = row
            try context.save()
        }

        let container = try DashModelContainer.create(url: url)
        XCTAssertEqual(try storedRows(container), ["13 \(first) true m/13/0"])
        XCTAssertEqual(try linkedAccounts(container), [5: 13])

        let handler = Handler(modelContainer: container, network: .testnet)
        round(handler) { emit(handler, receiving, [(first, true)]) }
        XCTAssertEqual(try storedRows(container), ["12 \(first) true m/12/0", "13 \(first) true m/13/0"])
        XCTAssertEqual(try linkedAccounts(container), [5: 12])

        try round(handler) { try handler.resetAccountAddressPools(walletId: walletId, keys: [outbound]) }
        XCTAssertEqual(try storedRows(container), ["12 \(first) true m/12/0"])
        XCTAssertEqual(try linkedAccounts(container), [5: 12])
    }
}
