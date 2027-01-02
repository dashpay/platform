import XCTest
import SQLite3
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

    /// What a round driven through the C callbacks, as Rust drives it, answers:
    /// the callback of the rows, and the one that commits or rolls back.
    private struct Answers: Equatable {
        var rows: Int32
        var end: Int32
    }

    private func persistRows(
        _ handler: PlatformWalletPersistenceHandler, _ changes: [Change], wallet: Data? = nil
    ) -> Int32 {
        var buffers: [UnsafeMutableBufferPointer<UInt8>] = []
        defer { buffers.forEach { $0.deallocate() } }
        let rows = changes.map { change in
            var entry = PendingBroadcastFFI()
            func setTxid(_ txid: Data) {
                Swift.withUnsafeMutableBytes(of: &entry.txid) { _ = txid.copyBytes(to: $0) }
            }
            switch change {
            case .delete(let txid): setTxid(txid)
            case .store(let pending):
                setTxid(pending.txid)
                let bytes = UnsafeMutableBufferPointer<UInt8>.allocate(capacity: pending.transactionData.count)
                _ = bytes.initialize(from: pending.transactionData)
                buffers.append(bytes)
                entry.stored_at_ms = pending.storedAtMs
                entry.tx_bytes = UnsafePointer(bytes.baseAddress)
                entry.tx_bytes_len = UInt(bytes.count)
            }
            return entry
        }
        let persist = handler.makePersistenceCallbacksExtension().on_persist_wallet_changeset_pending_broadcasts_fn
        return (wallet ?? walletId).withUnsafeBytes { id in
            persist!(
                Unmanaged.passUnretained(handler).toOpaque(), id.bindMemory(to: UInt8.self).baseAddress,
                rows, UInt(rows.count))
        }
    }

    /// One round. `record` stages what comes before the rows, if anything.
    private func deliver(
        _ handler: PlatformWalletPersistenceHandler, _ changes: [Change], wallet: Data? = nil,
        record: () -> Bool = { true }
    ) -> Answers {
        let wallet = wallet ?? walletId
        let callbacks = handler.makeCallbacks()
        let context = Unmanaged.passUnretained(handler).toOpaque()
        return wallet.withUnsafeBytes { bytes in
            let id = bytes.bindMemory(to: UInt8.self).baseAddress
            XCTAssertEqual(callbacks.on_changeset_begin_fn!(context, id), 0)
            let recorded = record()
            let rows = persistRows(handler, changes, wallet: wallet)
            return Answers(rows: rows, end: callbacks.on_changeset_end_fn!(context, id, recorded && rows == 0))
        }
    }

    /// A round that brings the record of the payment `txid`, which spends
    /// output 0 of `fundingTxid`, and deletes its row.
    private func recordRound(
        _ handler: PlatformWalletPersistenceHandler, txid: Data, spending fundingTxid: Data
    ) -> Answers {
        deliver(handler, [.delete(txid: txid)]) {
            let name = strdup("Standard { index: 0 }")
            defer { free(name) }
            var input = OutPointFFI()
            Swift.withUnsafeMutableBytes(of: &input.txid) { _ = fundingTxid.copyBytes(to: $0) }
            var record = TransactionRecordFFI()
            Swift.withUnsafeMutableBytes(of: &record.txid) { _ = txid.copyBytes(to: $0) }
            record.first_seen = 1_700_000_000
            record.input_outpoints_count = 1
            return withUnsafeMutablePointer(to: &input) { inputPointer in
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
        }
    }

    /// The load callback's answer, for a load that hands nothing back.
    private func loadAnswer(_ handler: PlatformWalletPersistenceHandler) -> Int32 {
        var rows: UnsafePointer<PendingBroadcastFFI>?
        var count: UInt = 0
        let load = handler.makePersistenceCallbacksExtension().on_load_wallet_pending_broadcasts_fn
        let answer = walletId.withUnsafeBytes { id in
            load!(
                Unmanaged.passUnretained(handler).toOpaque(), id.bindMemory(to: UInt8.self).baseAddress,
                &rows, &count)
        }
        XCTAssertNil(rows)
        XCTAssertEqual(count, 0)
        return answer
    }

    /// A handler over a store in a file, with the wallet in it.
    private func withStoreFile(_ body: (URL, PlatformWalletPersistenceHandler) throws -> Void) throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("pending.store")
        let container = try DashModelContainer.create(url: url)
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        try body(url, PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet))
    }

    /// Has SQLite fail every `statement` on the table of the rows, and so the
    /// `save()` it is part of. Not by `RAISE(ABORT)`: Core Data takes that for
    /// a conflict of two writers, and tries again until the process dies.
    private func refuse(_ statement: String, at url: URL) throws {
        var database: OpaquePointer?
        defer { sqlite3_close(database) }
        XCTAssertEqual(sqlite3_open(url.path, &database), SQLITE_OK)
        let trigger = """
            CREATE TRIGGER refuse_\(statement) BEFORE \(statement) ON ZPERSISTENTPENDINGBROADCAST
            BEGIN SELECT * FROM no_such_table; END
            """
        XCTAssertEqual(sqlite3_exec(database, trigger, nil, nil, nil), SQLITE_OK)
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

    // MARK: - What a failure answers

    // Rust frees the coins of a payment at once when nothing of it was kept,
    // and only after it has deleted the row when something may be. So each
    // failure has to say which of the two it is.

    func testShouldAnswerWithTheCodesRustReads() {
        XCTAssertEqual(PlatformWalletPersistRC.transient, PLATFORM_WALLET_PERSIST_RC_TRANSIENT)
        XCTAssertEqual(PlatformWalletPersistRC.constraint, PLATFORM_WALLET_PERSIST_RC_CONSTRAINT)
    }

    /// The store could not be read, so nothing was written, and trying again
    /// may work.
    func testShouldAnswerAFailedReadAsOneThatKeptNothing() throws {
        let unreadable: [any PersistentModel.Type] = [PersistentWallet.self, PersistentPendingBroadcast.self]
        for model in unreadable {
            let (container, working) = try makeHandler()
            try round(working, [.store(pending(0x11))])
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet,
                modelFetcher: FetchFaultInjector(faulting: model, faultLimit: 1))
            let changes = [Change.store(pending(0x22)), .delete(txid: pending(0x11).txid)]

            XCTAssertEqual(
                deliver(handler, changes), Answers(rows: PlatformWalletPersistRC.transient, end: 0), "\(model)")
            XCTAssertEqual(try loaded(working), [pending(0x11)], "\(model)")

            XCTAssertEqual(deliver(handler, changes), Answers(rows: 0, end: 0), "\(model)")
            XCTAssertEqual(try loaded(working), [pending(0x22)], "\(model)")
        }
    }

    /// Rust sends a transaction only after its row is stored, so a row with
    /// nowhere to go has to be refused, not skipped.
    func testShouldRefuseForGoodARowItCannotKeep() throws {
        let (container, handler) = try makeHandler()
        let store = [Change.store(pending(0x11))]
        let refused = PlatformWalletPersistRC.constraint
        XCTAssertEqual(persistRows(handler, store), refused, "outside a changeset")

        let gone = Data(repeating: 44, count: 32)
        XCTAssertEqual(deliver(handler, store, wallet: gone), Answers(rows: refused, end: 0), "a wallet with no row")
        // There is nothing to delete for it, which is no failure.
        XCTAssertEqual(
            deliver(handler, [.delete(txid: pending(0x11).txid)], wallet: gone), Answers(rows: 0, end: 0))

        let persist = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_persist_wallet_changeset_pending_broadcasts_fn)
        XCTAssertEqual(persist(Unmanaged.passUnretained(handler).toOpaque(), nil, nil, 0), refused, "no wallet id")
        XCTAssertTrue(try storedRows(container).isEmpty)

        let unknown = try DashModelContainer.createInMemory()
        let context = ModelContext(unknown)
        context.insert(PersistentWallet(walletId: walletId))
        try context.save()
        let noNetwork = PlatformWalletPersistenceHandler(modelContainer: unknown)
        XCTAssertEqual(deliver(noNetwork, store), Answers(rows: refused, end: 0), "no network known")
        XCTAssertTrue(try storedRows(unknown).isEmpty)
        XCTAssertEqual(try loaded(noNetwork), [])
    }

    /// Only here may something be kept: a restart can find what a failed
    /// commit was writing.
    func testShouldNotPromiseThatAFailedSaveKeptNothing() throws {
        try withStoreFile { url, handler in
            try refuse("INSERT", at: url)
            let answers = deliver(handler, [.store(pending(0x11))])
            XCTAssertEqual(answers.rows, 0)
            XCTAssertFalse(
                [0, PlatformWalletPersistRC.transient, PlatformWalletPersistRC.constraint].contains(answers.end),
                "\(answers)")
            XCTAssertEqual(try loaded(handler), [])
        }
    }

    /// Rust keeps a wallet from storing anything until such a deletion is taken,
    /// so "never" must not be the answer for a row that a load hands back.
    func testShouldNeverRefuseForGoodToDeleteARowItHandsBack() throws {
        let gone = [Change.delete(txid: pending(0x11).txid)]
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        XCTAssertEqual(deliver(handler, gone), Answers(rows: 0, end: 0))
        XCTAssertTrue(try storedRows(container).isEmpty)
        XCTAssertEqual(deliver(handler, gone), Answers(rows: 0, end: 0), "no such row")

        // Refused for good only where no row is handed back either.
        let unknown = try DashModelContainer.createInMemory()
        let context = ModelContext(unknown)
        context.insert(PersistentWallet(walletId: walletId))
        context.insert(PersistentPendingBroadcast(
            networkRaw: Network.testnet.rawValue, walletId: walletId, txid: pending(0x11).txid,
            transactionData: Data([1]), storedAtMs: 1))
        try context.save()
        let noNetwork = PlatformWalletPersistenceHandler(modelContainer: unknown)
        XCTAssertEqual(
            deliver(noNetwork, gone), Answers(rows: PlatformWalletPersistRC.constraint, end: 0))
        XCTAssertEqual(try loaded(noNetwork), [])
    }

    /// A row whose deletion cannot be saved is still read, and other rows are
    /// still saved: Rust may not take the failure for "it cannot come back".
    func testShouldStillHandBackARowWhoseDeletionCannotBeSaved() throws {
        try withStoreFile { url, handler in
            try round(handler, [.store(pending(0x11))])
            try refuse("DELETE", at: url)
            let answers = deliver(handler, [.delete(txid: pending(0x11).txid)])
            XCTAssertEqual(answers, Answers(rows: 0, end: 1))

            let next = PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.create(url: url), network: .testnet)
            XCTAssertEqual(try loaded(next), [pending(0x11)])
            XCTAssertEqual(deliver(next, [.store(pending(0x22))]), Answers(rows: 0, end: 0))
            XCTAssertEqual(try loaded(next), [pending(0x11), pending(0x22)])
        }
    }

    /// No answer is not the same as no payments.
    func testShouldFailTheLoadWhenTheStoreCannotBeRead() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [.store(pending(0x11))])
        // A handler with no network of its own reads the wallet's.
        let reads: [(any PersistentModel.Type, Network?)] = [
            (PersistentWallet.self, nil), (PersistentPendingBroadcast.self, .testnet),
        ]
        for (model, network) in reads {
            let failing = PlatformWalletPersistenceHandler(
                modelContainer: container, network: network,
                modelFetcher: FetchFaultInjector(faulting: model, faultLimit: 1))
            XCTAssertEqual(loadAnswer(failing), PlatformWalletPersistRC.transient, "\(model)")
            XCTAssertEqual(try loaded(failing), [pending(0x11)], "\(model)")
        }
    }

    /// Rust deletes a row by its txid. One it cannot name would stay for
    /// good, so the load fails.
    func testShouldFailTheLoadOnAStoredTxidOfAnotherLength() throws {
        let (container, handler) = try makeHandler()
        let context = ModelContext(container)
        context.insert(PersistentPendingBroadcast(
            networkRaw: Network.testnet.rawValue, walletId: walletId,
            txid: Data(repeating: 9, count: 31), transactionData: Data([1]), storedAtMs: 1))
        try context.save()

        XCTAssertEqual(loadAnswer(handler), PlatformWalletPersistRC.constraint)
        let load = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_load_wallet_pending_broadcasts_fn)
        XCTAssertEqual(
            load(Unmanaged.passUnretained(handler).toOpaque(), nil, nil, nil), PlatformWalletPersistRC.constraint)
    }

    /// A wipe that fails leaves the wallet, and so its payments.
    func testShouldKeepTheRowsWhenAWipeFails() throws {
        try withStoreFile { url, handler in
            try round(handler, [.store(pending(0x11))])
            let container = handler.modelContainer
            let setup = ModelContext(container)
            let wallet = try XCTUnwrap(setup.fetch(FetchDescriptor<PersistentWallet>()).first)
            setup.insert(PersistentAccount(
                wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard"))
            try setup.save()
            func isWhole(_ step: String) throws {
                let reader = ModelContext(container)
                XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentWallet>()), 1, step)
                XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentAccount>()), 1, step)
                XCTAssertEqual(try loaded(handler), [pending(0x11)], step)
            }

            let unreadable = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet,
                modelFetcher: FetchFaultInjector(faulting: PersistentPendingBroadcast.self, faultLimit: 1))
            XCTAssertThrowsError(try unreadable.deleteWalletData(walletId: walletId))
            try isWhole("the rows could not be read")

            try refuse("DELETE", at: url)
            XCTAssertThrowsError(try handler.deleteWalletData(walletId: walletId))
            try isWhole("the save that deletes the rows failed")
        }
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

    /// The next load finds a recorded payment by the link from the coin it
    /// spends. If the coin could not be read there is no link, so the row has
    /// to stay, and nothing of the record.
    func testShouldKeepTheRowWhenTheCoinOfTheRecordCannotBeRead() throws {
        let (container, _) = try makeHandler()
        let fundingTxid = try insertCoin(container)
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentTxo.self, faultLimit: 1))
        let payment = pending(0x11)
        try round(handler, [.store(payment)])

        XCTAssertEqual(
            recordRound(handler, txid: payment.txid, spending: fundingTxid),
            Answers(rows: PlatformWalletPersistRC.transient, end: 0))

        XCTAssertEqual(try loaded(handler), [payment])
        let reader = ModelContext(container)
        XCTAssertEqual(try reader.fetch(FetchDescriptor<PersistentTransaction>()).map(\.txid), [fundingTxid])
        XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentPendingInput>()), 0)
        XCTAssertNil(try spender(container))

        XCTAssertEqual(recordRound(handler, txid: payment.txid, spending: fundingTxid), Answers(rows: 0, end: 0))
        XCTAssertEqual(try loaded(handler), [])
        XCTAssertEqual(try spender(container), payment.txid)
    }

    /// Whichever read of the round fails, the next load finds the payment: by
    /// its row, or by its record and the link from the coin.
    func testShouldNotLoseAPaymentToAnyFailedReadOfItsRecordRound() throws {
        let payment = pending(0x11)
        /// The reads of the round, and whether the row was left.
        func deliver(failing fault: (model: String, index: Int)?) throws -> (reads: [String], kept: Bool) {
            let (container, working) = try makeHandler()
            let fundingTxid = try insertCoin(container)
            try round(working, [.store(payment)])
            let reads = NthReadFault(fault)
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet, modelFetcher: reads)

            let answers = recordRound(handler, txid: payment.txid, spending: fundingTxid)

            let kept = try loaded(working) == [payment]
            let linked = try spender(container) == payment.txid
            XCTAssertNotEqual(kept, linked, "\(String(describing: fault)): \(answers)")
            return (reads.models, kept)
        }

        let (reads, kept) = try deliver(failing: nil)
        XCTAssertFalse(kept)
        XCTAssertTrue(
            Set(reads).isSuperset(of: ["PersistentWallet", "PersistentTxo", "PersistentPendingBroadcast"]), "\(reads)")
        var keptAfterAFault = 0
        for index in reads.indices {
            keptAfterAFault += try deliver(failing: (reads[index], index)).kept ? 1 : 0
        }
        XCTAssertGreaterThanOrEqual(keptAfterAFault, 3)
    }

    /// The coin a payment spends. The txid of the transaction that made it.
    private func insertCoin(_ container: ModelContainer) throws -> Data {
        let context = ModelContext(container)
        let txid = Data(repeating: 0x51, count: 32)
        let funding = PersistentTransaction(txid: txid, transactionData: Data([4]))
        context.insert(funding)
        let coin = PersistentTxo(transaction: funding, vout: 0, amount: 1_000, address: "coin")
        coin.walletId = walletId
        context.insert(coin)
        try context.save()
        return txid
    }

    private func spender(_ container: ModelContainer) throws -> Data? {
        try ModelContext(container).fetch(FetchDescriptor<PersistentTxo>()).first?.spendingTransaction?.txid
    }

    /// A launch replaces the row of an unfinished payment with its record. The
    /// age of the payment goes on from the row's time, not from the launch.
    func testShouldRecordAStoredPaymentWithTheTimeRustGives() throws {
        let (container, handler) = try makeHandler()
        let txid = pending(0x11).txid
        try round(handler, [.store(pending(0x11))])

        XCTAssertEqual(
            recordRound(handler, txid: txid, spending: Data(repeating: 0x51, count: 32)), Answers(rows: 0, end: 0))

        XCTAssertEqual(try loaded(handler), [])
        let records = try ModelContext(container).fetch(FetchDescriptor<PersistentTransaction>())
        XCTAssertEqual(records.map(\.txid), [txid])
        XCTAssertEqual(records.map(\.firstSeen), [1_700_000_000])
    }
}

/// Fails one read, counted over the reads of every model.
private final class NthReadFault: ModelFetching, @unchecked Sendable {
    private let live = LiveModelFetcher()
    private let fault: Int?
    private(set) var models: [String] = []

    init(_ fault: (model: String, index: Int)?) {
        self.fault = fault?.index
    }

    func fetch<T: PersistentModel>(
        _ descriptor: FetchDescriptor<T>, in context: ModelContext
    ) throws -> [T] {
        models.append(String(describing: T.self))
        guard fault != models.count - 1 else { throw FetchFaultInjector.ReadFault() }
        return try live.fetch(descriptor, in: context)
    }
}
