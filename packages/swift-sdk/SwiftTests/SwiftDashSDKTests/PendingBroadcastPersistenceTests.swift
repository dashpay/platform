import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// The signed transactions Rust stores before it sends them round-trip
/// through SwiftData and the persistence extension's C shims.
final class PendingBroadcastPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 42, count: 32)
    private let otherWalletId = Data(repeating: 43, count: 32)

    private typealias Pending = PlatformWalletPersistenceHandler.PendingBroadcast
    private typealias Change = PlatformWalletPersistenceHandler.PendingBroadcastChange

    private func pending(_ byte: UInt8, data: Data? = nil, at ms: UInt64 = 1_700_000_000_123) -> Pending {
        Pending(
            txid: Data(repeating: byte, count: 32),
            transactionData: data ?? Data([byte, 0, 255, byte]), storedAtMs: ms)
    }

    private func makeHandler() throws -> (ModelContainer, PlatformWalletPersistenceHandler) {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        context.insert(PersistentWallet(walletId: otherWalletId, network: .testnet))
        try context.save()
        return (container, PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet))
    }

    private func round(
        _ handler: PlatformWalletPersistenceHandler,
        _ changes: [Change],
        wallet: Data? = nil,
        success: Bool = true
    ) throws {
        let wallet = wallet ?? walletId
        handler.beginChangeset(walletId: wallet)
        try handler.persistWalletChangesetPendingBroadcasts(walletId: wallet, changes: changes)
        XCTAssertEqual(handler.endChangeset(walletId: wallet, success: success), success)
    }

    private func storedRows(_ container: ModelContainer) throws -> [PersistentPendingBroadcast] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentPendingBroadcast>())
    }

    private func loaded(_ handler: PlatformWalletPersistenceHandler, _ wallet: Data? = nil) throws -> [Pending] {
        try handler.loadWalletPendingBroadcasts(walletId: wallet ?? walletId)
            .sorted { $0.txid.lexicographicallyPrecedes($1.txid) }
    }

    func testShouldStoreAndDeleteARowWithItsRound() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11)), .store(pending(0x22))])
        XCTAssertEqual(try loaded(handler), [pending(0x11), pending(0x22)])
        XCTAssertEqual(Set(try storedRows(container).map(\.networkRaw)), [Network.testnet.rawValue])

        // Storing a transaction again keeps its one row.
        try round(handler, [.store(pending(0x11, at: 9))])
        XCTAssertEqual(try loaded(handler), [pending(0x11, at: 9), pending(0x22)])

        // A rolled-back round leaves the rows as they were.
        try round(handler, [.store(pending(0x33)), .delete(txid: pending(0x22).txid)], success: false)
        XCTAssertEqual(try loaded(handler), [pending(0x11, at: 9), pending(0x22)])

        // Deleting a row that is not there changes nothing.
        try round(handler, [.delete(txid: pending(0x11).txid), .delete(txid: pending(0x44).txid)])
        XCTAssertEqual(try loaded(handler), [pending(0x22)])
    }

    func testShouldHandBackTheRowsOfTheAskedWalletAndNetworkOnly() throws {
        let (container, handler) = try makeHandler()
        // A payment from one wallet of the device to another is one
        // transaction, and each wallet decides about its own row.
        try round(handler, [.store(pending(0x11))])
        try round(handler, [.store(pending(0x11)), .store(pending(0x66))], wallet: otherWalletId)
        try round(handler, [.delete(txid: pending(0x11).txid)], wallet: otherWalletId)

        XCTAssertEqual(try loaded(handler), [pending(0x11)])
        XCTAssertEqual(try loaded(handler, otherWalletId), [pending(0x66)])
        XCTAssertEqual(try loaded(handler, Data(repeating: 44, count: 32)), [])
        let mainnet = PlatformWalletPersistenceHandler(modelContainer: container, network: .mainnet)
        XCTAssertEqual(try loaded(mainnet), [])
    }

    func testShouldDeleteAWalletsRowsWithItsData() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        try round(handler, [.store(pending(0x66))], wallet: otherWalletId)

        try handler.deleteWalletData(walletId: walletId)

        XCTAssertEqual(try storedRows(container).map(\.walletId), [otherWalletId])
    }

    /// A wipe saves more than once, and the wallet restores for as long as its
    /// accounts are stored. Wherever a wipe stops, the payments are there if
    /// the accounts are, and gone if they are gone.
    func testShouldKeepTheRowsForAsLongAsAWipedWalletRestores() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        let setup = ModelContext(container)
        let id = walletId
        let wallet = try XCTUnwrap(
            setup.fetch(FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == id })).first)
        setup.insert(PersistentAccount(wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard"))
        // Deleted in a save of its own, before the accounts.
        let identity = PersistentIdentity(identityId: Data(repeating: 7, count: 32), network: .testnet)
        setup.insert(identity)
        identity.wallet = wallet
        try setup.save()

        var saves: [(accounts: Int, payments: Int)] = []
        let observer = NotificationCenter.default.addObserver(
            forName: ModelContext.didSave, object: nil, queue: nil
        ) { _ in
            let reader = ModelContext(container)
            saves.append((
                (try? reader.fetchCount(FetchDescriptor<PersistentAccount>())) ?? -1,
                (try? reader.fetchCount(FetchDescriptor<PersistentPendingBroadcast>())) ?? -1))
        }
        defer { NotificationCenter.default.removeObserver(observer) }
        try handler.deleteWalletData(walletId: walletId)

        XCTAssertTrue(saves.contains { $0.accounts == 1 }, "no save was seen before the accounts went")
        XCTAssertGreaterThan(saves.filter { $0.accounts == 0 }.count, 1, "no save was seen after the accounts went")
        for save in saves {
            XCTAssertEqual(save.payments, save.accounts, "\(saves)")
        }
    }

    /// Rows a stopped wipe left behind go on the next try, wallet row or not.
    func testShouldDeleteRowsWhoseWalletRowIsGone() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        let context = ModelContext(container)
        let id = walletId
        try context.delete(model: PersistentWallet.self, where: #Predicate { $0.walletId == id })
        try context.save()

        try handler.deleteWalletData(walletId: walletId)

        XCTAssertTrue(try storedRows(container).isEmpty)
    }

    /// A handler with no network of its own reads the wallet's. When that
    /// read fails, no answer is not the same as no payments.
    func testShouldFailTheLoadWhenTheNetworkOfTheWalletCannotBeRead() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        let noNetwork = PlatformWalletPersistenceHandler(
            modelContainer: container, network: nil,
            modelFetcher: FetchFaultInjector(faulting: PersistentWallet.self, faultLimit: 1))

        XCTAssertThrowsError(try loaded(noNetwork))
        XCTAssertEqual(try loaded(noNetwork), [pending(0x11)])
    }

    /// Rust sends a transaction only after its row is stored, so a row with
    /// nowhere to go has to be refused, not skipped.
    func testShouldRefuseARowItCannotKeep() throws {
        let (container, handler) = try makeHandler()
        let store = [Change.store(pending(0x11))]
        XCTAssertThrowsError(
            try handler.persistWalletChangesetPendingBroadcasts(walletId: walletId, changes: store),
            "outside a changeset")

        let gone = Data(repeating: 44, count: 32)
        handler.beginChangeset(walletId: gone)
        XCTAssertThrowsError(
            try handler.persistWalletChangesetPendingBroadcasts(walletId: gone, changes: store),
            "a wallet with no row")
        _ = handler.endChangeset(walletId: gone, success: false)
        // There is nothing to delete for it, which is no failure.
        try round(handler, [.delete(txid: pending(0x11).txid)], wallet: gone)
        XCTAssertTrue(try storedRows(container).isEmpty)

        let unknown = try DashModelContainer.createInMemory()
        let context = ModelContext(unknown)
        context.insert(PersistentWallet(walletId: walletId))
        try context.save()
        let noNetwork = PlatformWalletPersistenceHandler(modelContainer: unknown)
        noNetwork.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(
            try noNetwork.persistWalletChangesetPendingBroadcasts(walletId: walletId, changes: store),
            "no network known")
        _ = noNetwork.endChangeset(walletId: walletId, success: false)
        XCTAssertEqual(try loaded(noNetwork), [])
    }

    /// A row is what a killed app leaves, so it has to be in the file, not
    /// only in the context that wrote it.
    func testShouldFindTheRowsAfterAReopen() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("pending.store")
        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let context = ModelContext(container)
            context.insert(PersistentWallet(walletId: walletId, network: .testnet))
            try context.save()
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            try round(handler, [.store(pending(0x11))])
        }
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: try DashModelContainer.create(url: url), network: .testnet)
        XCTAssertEqual(try loaded(handler), [pending(0x11)])
    }

    /// The C shims Rust calls, with the capability declared alongside them.
    func testShouldDeclareTheCapabilityAndRoundTripThroughTheCallbackShims() throws {
        let (container, handler) = try makeHandler()
        XCTAssertNotEqual(
            handler.makePersistenceCapabilities().bits & PlatformWalletPersistenceCapabilities.pendingBroadcasts, 0)
        XCTAssertEqual(
            PlatformWalletPersistenceCapabilities.pendingBroadcasts,
            UInt64(PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PENDING_BROADCASTS))
        let ext = handler.makePersistenceCallbacksExtension()
        let persist = try XCTUnwrap(ext.on_persist_wallet_changeset_pending_broadcasts_fn)
        let load = try XCTUnwrap(ext.on_load_wallet_pending_broadcasts_fn)
        let free = try XCTUnwrap(ext.on_load_wallet_pending_broadcasts_free_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()

        func persistRound(_ txid: Data, _ bytes: Data?, at ms: UInt64) -> Int32 {
            var entry = PendingBroadcastFFI()
            Swift.withUnsafeMutableBytes(of: &entry.txid) { _ = txid.copyBytes(to: $0) }
            entry.stored_at_ms = ms
            handler.beginChangeset(walletId: walletId)
            let rc = walletId.withUnsafeBytes { id in
                (bytes ?? Data()).withUnsafeBytes { buffer in
                    if let bytes {
                        entry.tx_bytes = buffer.bindMemory(to: UInt8.self).baseAddress
                        entry.tx_bytes_len = UInt(bytes.count)
                    }
                    return persist(context, id.bindMemory(to: UInt8.self).baseAddress, &entry, 1)
                }
            }
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: rc == 0))
            return rc
        }
        func loadRows() throws -> [Pending] {
            // Stale values: the shim resets both before it reads the store.
            var rows: UnsafePointer<PendingBroadcastFFI>? = UnsafePointer(bitPattern: 8)
            var count: UInt = 7
            let rc = walletId.withUnsafeBytes { id in
                load(context, id.bindMemory(to: UInt8.self).baseAddress, &rows, &count)
            }
            XCTAssertEqual(rc, 0)
            guard count > 0 else {
                XCTAssertNil(rows)
                return []
            }
            let copied = try UnsafeBufferPointer(start: XCTUnwrap(rows), count: Int(count)).map {
                Pending(
                    txid: hashData($0.txid),
                    transactionData: Data(bytes: try XCTUnwrap($0.tx_bytes), count: Int($0.tx_bytes_len)),
                    storedAtMs: $0.stored_at_ms)
            }
            free(context, rows, count)
            return copied
        }

        // A txid with distinct bytes: its byte order survives the trip.
        let txid = Data((0..<32).map { UInt8($0) })
        let bytes = Data((0..<250).map { UInt8($0) })
        XCTAssertEqual(persistRound(txid, bytes, at: 1_700_000_000_123), 0)
        XCTAssertEqual(
            try loadRows(), [Pending(txid: txid, transactionData: bytes, storedAtMs: 1_700_000_000_123)])
        XCTAssertEqual(
            try storedRows(container).first?.txidHex,
            txid.reversed().map { String(format: "%02x", $0) }.joined())

        XCTAssertEqual(persistRound(txid, nil, at: 0), 0)
        XCTAssertEqual(try loadRows(), [])
    }

    /// A round that brings the record of the payment `txid`, which spends
    /// output 0 of `fundingTxid`, and deletes its row. Whether it was committed.
    private func recordRound(
        _ handler: PlatformWalletPersistenceHandler, txid: Data, spending fundingTxid: Data
    ) -> Bool {
        let name = strdup("Standard { index: 0 }")
        defer { free(name) }
        var input = OutPointFFI()
        Swift.withUnsafeMutableBytes(of: &input.txid) { _ = fundingTxid.copyBytes(to: $0) }
        var record = TransactionRecordFFI()
        Swift.withUnsafeMutableBytes(of: &record.txid) { _ = txid.copyBytes(to: $0) }
        record.first_seen = 1_700_000_000
        record.input_outpoints_count = 1

        handler.beginChangeset(walletId: walletId)
        var success = withUnsafeMutablePointer(to: &input) { inputPointer in
            record.input_outpoints = inputPointer
            return withUnsafeMutablePointer(to: &record) { recordPointer in
                var account = AccountChangeSetFFI()
                account.account_type_name = name
                account.transactions = recordPointer
                account.transactions_count = 1
                return withUnsafeMutablePointer(to: &account) { accountPointer in
                    var changes = WalletChangeSetFFI()
                    changes.accounts = accountPointer
                    changes.accounts_count = 1
                    return handler.persistWalletChangeset(walletId: walletId, changeset: &changes)
                }
            }
        }
        XCTAssertTrue(success)
        do {
            try handler.persistWalletChangesetPendingBroadcasts(walletId: walletId, changes: [.delete(txid: txid)])
        } catch {
            success = false
        }
        return handler.endChangeset(walletId: walletId, success: success)
    }

    /// The next load finds a recorded payment by the link from the coin it
    /// spends. If the coin could not be read there is no link, so the row has
    /// to stay, and nothing of the record.
    func testShouldKeepTheRowWhenTheCoinOfTheRecordCannotBeRead() throws {
        let (container, _) = try makeHandler()
        let setup = ModelContext(container)
        let fundingTxid = Data(repeating: 0x51, count: 32)
        let funding = PersistentTransaction(txid: fundingTxid, transactionData: Data([4]))
        setup.insert(funding)
        let coin = PersistentTxo(transaction: funding, vout: 0, amount: 1_000, address: "coin")
        coin.walletId = walletId
        setup.insert(coin)
        try setup.save()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentTxo.self, faultLimit: 1))
        let payment = pending(0x11)
        try round(handler, [.store(payment)])
        func spender() throws -> Data? {
            try ModelContext(container).fetch(FetchDescriptor<PersistentTxo>()).first?.spendingTransaction?.txid
        }

        XCTAssertFalse(recordRound(handler, txid: payment.txid, spending: fundingTxid))

        XCTAssertEqual(try loaded(handler), [payment])
        let reader = ModelContext(container)
        XCTAssertEqual(try reader.fetch(FetchDescriptor<PersistentTransaction>()).map(\.txid), [fundingTxid])
        XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentPendingInput>()), 0)
        XCTAssertNil(try spender())

        XCTAssertTrue(recordRound(handler, txid: payment.txid, spending: fundingTxid))
        XCTAssertEqual(try loaded(handler), [])
        XCTAssertEqual(try spender(), payment.txid)
    }

    /// A launch replaces the row of an unfinished payment with its record. The
    /// age of the payment goes on from the row's time, not from the launch.
    func testShouldRecordAStoredPaymentWithTheTimeRustGives() throws {
        let (container, handler) = try makeHandler()
        let txid = pending(0x11).txid
        try round(handler, [.store(pending(0x11))])

        XCTAssertTrue(recordRound(handler, txid: txid, spending: Data(repeating: 0x51, count: 32)))

        XCTAssertEqual(try loaded(handler), [])
        let records = try ModelContext(container).fetch(FetchDescriptor<PersistentTransaction>())
        XCTAssertEqual(records.map(\.txid), [txid])
        XCTAssertEqual(records.map(\.firstSeen), [1_700_000_000])
    }

    /// Rust deletes a row by its txid. One it cannot name would stay for
    /// good, so the load fails like one of an unreadable store.
    func testShouldFailTheLoadOnAStoredTxidOfAnotherLength() throws {
        let (container, handler) = try makeHandler()
        let context = ModelContext(container)
        context.insert(PersistentPendingBroadcast(
            networkRaw: Network.testnet.rawValue, walletId: walletId,
            txid: Data(repeating: 9, count: 31), transactionData: Data([1]), storedAtMs: 1))
        try context.save()

        let load = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_load_wallet_pending_broadcasts_fn)
        var rows: UnsafePointer<PendingBroadcastFFI>?
        var count: UInt = 0
        let rc = walletId.withUnsafeBytes { wallet in
            load(
                Unmanaged.passUnretained(handler).toOpaque(),
                wallet.bindMemory(to: UInt8.self).baseAddress, &rows, &count)
        }
        XCTAssertNotEqual(rc, 0)
        XCTAssertNil(rows)
        XCTAssertEqual(count, 0)
    }
}
