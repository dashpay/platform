import CryptoKit
import DashSDKFFI
import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// The Platform-address-recipient sidecar of a tracked asset lock: the
/// addresses an external Platform-address funding (funding type 4) was built
/// to pay. Rust stores them with the lock's row and reloads them on restore.
/// If they were lost, the lock would resume as the wallet's own top-up and
/// take someone else's payment back, so they must survive a store reopen byte
/// for byte, never change, and fail a load that cannot read them.
@MainActor
final class AssetLockPlatformAddressRecipientsPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 42, count: 32)
    private let outPointHex = String(repeating: "31", count: 32) + ":0"
    private var rawOutPoint: Data { Data(repeating: 0x31, count: 32) + Data(repeating: 0, count: 4) }
    private let maxLength = Int(PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN)

    /// A record in the form `PlatformAddressRecipients::to_bytes` writes:
    /// format 1, two recipients in address order. A 21-byte P2PKH payee of
    /// 500,000 credits, then a 33-byte P2PQKH remainder.
    private let recipients = Data(
        [0x01, 0x00, 0x02]
            + [0x00] + [UInt8](repeating: 0x44, count: 20)
            + [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0xa1, 0x20]
            + [0x02] + [UInt8](repeating: 0x55, count: 32) + [0x00])
    /// The same record paying one credit more.
    private var otherRecipients: Data {
        var other = recipients
        other[32] = 0x21
        return other
    }

    private func snapshot(
        status: Int, proof: Data? = nil
    ) -> PlatformWalletPersistenceHandler.AssetLockEntrySnapshot {
        .init(outPointHex: outPointHex, transactionBytes: Data([3, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
              fundingTypeRaw: 4, identityIndexRaw: 0, accountIndexRaw: 0,
              amountDuffs: 50_500, statusRaw: status, proofBytes: proof)
    }

    private func handler(_ container: ModelContainer) -> PlatformWalletPersistenceHandler {
        PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
    }

    /// Calls the persist C shim as Rust does and returns its code.
    private func persist(_ handler: PlatformWalletPersistenceHandler, _ record: Data) throws -> Int32 {
        let callback = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_persist_asset_lock_platform_address_recipients_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        // An empty `Data` has no base address; Rust never sends one, and the
        // length check must refuse it rather than the null check.
        let bytes = [UInt8](record) + [0]
        return try walletId.withUnsafeBytes { wallet in
            try rawOutPoint.withUnsafeBytes { outPoint in
                callback(context,
                         try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress),
                         try XCTUnwrap(outPoint.bindMemory(to: UInt8.self).baseAddress),
                         bytes, UInt(record.count))
            }
        }
    }

    private struct Loaded: Equatable {
        let code: Int32
        let found: Bool
        let length: Int
        let buffer: Data
    }

    /// Calls the load C shim as Rust does, with every output set to a value
    /// the shim must overwrite or leave alone.
    private func load(_ handler: PlatformWalletPersistenceHandler, capacity: Int? = nil) throws -> Loaded {
        let callback = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_load_asset_lock_platform_address_recipients_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        var found = true
        var length: UInt = 77
        var buffer = [UInt8](repeating: 0xEE, count: maxLength)
        let code = try walletId.withUnsafeBytes { wallet in
            try rawOutPoint.withUnsafeBytes { outPoint in
                callback(context,
                         try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress),
                         try XCTUnwrap(outPoint.bindMemory(to: UInt8.self).baseAddress),
                         &found, &buffer, UInt(capacity ?? maxLength), &length)
            }
        }
        return Loaded(code: code, found: found, length: Int(length), buffer: Data(buffer))
    }

    /// The record the load shim hands back; `nil` when it reports none.
    private func loadedRecord(_ handler: PlatformWalletPersistenceHandler) throws -> Data? {
        let loaded = try load(handler)
        XCTAssertEqual(loaded.code, 0)
        return loaded.found ? loaded.buffer.prefix(loaded.length) : nil
    }

    /// One store round: the row's upsert, then (optionally) its recipients,
    /// as Rust delivers them.
    private func round(
        _ handler: PlatformWalletPersistenceHandler, status: Int, recipients: Data? = nil, proof: Data? = nil
    ) throws {
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(
            walletId: walletId, upserts: [snapshot(status: status, proof: proof)], removed: []))
        if let recipients { XCTAssertEqual(try persist(handler, recipients), 0) }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func withStoreURL(_ body: (URL) throws -> Void) throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        try body(directory.appendingPathComponent("wallet.store"))
    }

    /// Recorded with the row, kept through later snapshots that carry none,
    /// and handed back byte for byte after the store is reopened, up to the
    /// largest record the contract allows.
    func testShouldHandBackTheRecordedBytesAfterAStoreReopen() throws {
        let largest = Data((0..<maxLength).map { UInt8(truncatingIfNeeded: $0 &* 31) })
        for record in [recipients, largest] {
            try withStoreURL { url in
                try autoreleasepool {
                    let handler = handler(try DashModelContainer.create(url: url))
                    try round(handler, status: 0, recipients: record)
                    try round(handler, status: 1)
                    try round(handler, status: 3)
                }
                let handler = handler(try DashModelContainer.create(url: url))
                let loaded = try load(handler)
                XCTAssertEqual(loaded.code, 0)
                XCTAssertTrue(loaded.found)
                XCTAssertEqual(loaded.length, record.count)
                XCTAssertEqual(loaded.buffer.prefix(record.count), record)
                XCTAssertEqual(
                    loaded.buffer.dropFirst(record.count), Data(repeating: 0xEE, count: maxLength - record.count),
                    "nothing is written past the record")
                let row = try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first)
                XCTAssertEqual(row.platformAddressRecipients, record)
                XCTAssertEqual(row.statusRaw, 3)
            }
        }
    }

    /// An owned funding, or a lock tracked before recipients were recorded.
    func testShouldLoadARowWithoutRecipientsAsNone() throws {
        try withStoreURL { url in
            try autoreleasepool { try round(handler(try DashModelContainer.create(url: url)), status: 1) }
            let handler = handler(try DashModelContainer.create(url: url))
            let loaded = try load(handler)
            XCTAssertEqual(loaded.code, 0)
            XCTAssertFalse(loaded.found)
            XCTAssertEqual(loaded.length, 0)
            XCTAssertNil(try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first).platformAddressRecipients)
        }
    }

    /// The recorded bytes store again; a second, different record is refused
    /// as a constraint violation and the first one stays, whether it comes as
    /// the sidecar or on the snapshot.
    func testShouldAcceptTheSameRecordAgainAndRefuseADifferentOne() throws {
        let handler = handler(try DashModelContainer.createInMemory())
        try round(handler, status: 1, recipients: recipients)
        try round(handler, status: 1, recipients: recipients)

        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: 2)], removed: []))
        XCTAssertEqual(try persist(handler, otherRecipients), PlatformWalletPersistRC.constraint)
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertEqual(try loadedRecord(handler), recipients)

        var conflicting = snapshot(status: 2)
        conflicting.platformAddressRecipients = otherRecipients
        handler.beginChangeset(walletId: walletId)
        XCTAssertFalse(handler.persistAssetLocks(walletId: walletId, upserts: [conflicting], removed: []))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertEqual(try loadedRecord(handler), recipients)
        XCTAssertEqual(try handler.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, 1)
    }

    /// The row and its payees commit together or not at all: a row left
    /// without them would resume as the wallet's own top-up.
    func testShouldCommitTheRowOnlyTogetherWithItsRecipients() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = handler(container)
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: 0)], removed: []))
        XCTAssertEqual(try persist(handler, recipients), 0)
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertTrue(try ModelContext(container).fetch(FetchDescriptor<PersistentAssetLock>()).isEmpty)
    }

    /// Unlike an identity recipient, recipients are never assigned to a stored
    /// row, so a round that does not upsert the row is refused. So are a call
    /// outside a round, a missing row, and a record of a size the contract
    /// does not allow.
    func testShouldRefuseRecipientsWithoutTheirRowOrOfAnImpossibleSize() throws {
        let handler = handler(try DashModelContainer.createInMemory())
        XCTAssertEqual(try persist(handler, recipients), -1, "outside a round")
        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(try persist(handler, recipients), PlatformWalletPersistRC.constraint, "no row")
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertNotEqual(try load(handler).code, 0, "a missing row is a failed read, not a lock without recipients")

        try round(handler, status: 1)
        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(try persist(handler, recipients), -1, "no upsert in the round")
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: 1)], removed: []))
        XCTAssertEqual(try persist(handler, Data()), -1, "empty")
        XCTAssertEqual(try persist(handler, Data(repeating: 1, count: maxLength + 1)), -1, "over the limit")
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertNil(try loadedRecord(handler))
    }

    /// A row consumed before the round is terminal: a snapshot naming other
    /// recipients is stale and skipped whole, as the SQLite store skips it. A
    /// round that itself consumes a live row is not that case and is refused.
    func testShouldSkipAConflictingSnapshotOnlyOnARowAlreadyConsumed() throws {
        for terminal in [4, 6, 7] {
            let handler = handler(try DashModelContainer.createInMemory())
            try round(handler, status: 1, recipients: recipients)
            try round(handler, status: terminal, proof: Data([1, 1, 1]))
            try round(handler, status: terminal, recipients: otherRecipients, proof: Data([2, 2, 2]))
            let row = try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first)
            XCTAssertEqual(row.platformAddressRecipients, recipients)
            XCTAssertEqual(row.proofBytes, Data([1, 1, 1]), "the whole snapshot is skipped")

            let live = self.handler(try DashModelContainer.createInMemory())
            try round(live, status: 1, recipients: recipients)
            live.beginChangeset(walletId: walletId)
            XCTAssertTrue(live.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: terminal)], removed: []))
            XCTAssertEqual(try persist(live, otherRecipients), PlatformWalletPersistRC.constraint)
            XCTAssertFalse(live.endChangeset(walletId: walletId, success: false))
            XCTAssertEqual(try live.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, 1)
        }
    }

    /// A refunded lock (7) ends like a drained one (6): it loads, nothing
    /// replaces its status, generic Consumed (4) included, and it keeps the
    /// recipients that were not paid. Read as consumed, its row would say that
    /// they were. All of it survives a store reopen.
    func testShouldKeepARefundedLockAndItsUnpaidRecipientsForGood() throws {
        for before in [1, 4] {
            try withStoreURL { url in
                try autoreleasepool {
                    let handler = handler(try DashModelContainer.create(url: url))
                    try round(handler, status: 1, recipients: recipients)
                    if before == 4 { try round(handler, status: 4) }
                    try round(handler, status: 7)
                    for stale in [0, 1, 2, 3, 4, 5, 6] {
                        try round(handler, status: stale, recipients: recipients, proof: Data([9]))
                        let row = try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first)
                        XCTAssertEqual(row.statusRaw, 7, "\(stale) after a refund")
                        XCTAssertNil(row.proofBytes, "the whole snapshot is skipped")
                    }
                    handler.beginChangeset(walletId: walletId)
                    XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [], removed: [rawOutPoint]))
                    XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
                }
                let reopened = handler(try DashModelContainer.create(url: url))
                let row = try XCTUnwrap(reopened.loadCachedAssetLocks(walletId: walletId).first)
                XCTAssertEqual(row.statusRaw, 7)
                XCTAssertEqual(row.platformAddressRecipients, recipients)
                XCTAssertEqual(try loadedRecord(reopened), recipients)
            }
        }
    }

    /// Both receipts are final, so neither replaces the other.
    func testShouldNotReplaceADrainReceiptWithARefund() throws {
        let handler = handler(try DashModelContainer.createInMemory())
        try round(handler, status: 6)
        try round(handler, status: 7)
        XCTAssertEqual(try handler.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, 6)
    }

    /// A status this SDK does not know fails the load: read as another one, a
    /// lock that is used up could be offered again.
    func testShouldFailTheLoadOfAStatusItDoesNotKnow() throws {
        let handler = handler(try DashModelContainer.createInMemory())
        try round(handler, status: 8)
        XCTAssertThrowsError(try handler.loadCachedAssetLocks(walletId: walletId))
    }

    /// The raw values are Rust's (`status_to_u8`).
    func testShouldNameEveryStatusRustReports() {
        let expected: [ManagedAssetLockManager.AssetLockStatus] = [
            .built, .broadcast, .instantSendLocked, .chainLocked, .consumed, .recoveredFromChain,
            .drainCompleted, .refunded,
        ]
        XCTAssertEqual((0...7).map { ManagedAssetLockManager.AssetLockStatus(rawValue: $0) }, expected)
        XCTAssertNil(ManagedAssetLockManager.AssetLockStatus(rawValue: 8))
    }

    /// A stored record that cannot be handed over fails the load instead of
    /// reading as a lock without recipients, and is never written past the
    /// caller's buffer.
    func testShouldFailTheLoadOfARecordItCannotHandOver() throws {
        let handler = handler(try DashModelContainer.createInMemory())
        try round(handler, status: 1, recipients: recipients)
        let short = try load(handler, capacity: recipients.count - 1)
        XCTAssertEqual(
            short, Loaded(code: -1, found: false, length: 0, buffer: Data(repeating: 0xEE, count: maxLength)))

        for corrupt in [Data(), Data(repeating: 1, count: maxLength + 1)] {
            let container = try DashModelContainer.createInMemory()
            let context = ModelContext(container)
            context.insert(PersistentAssetLock(
                outPointHex: outPointHex, walletId: walletId, transactionBytes: Data([1]),
                fundingTypeRaw: 4, identityIndexRaw: 0, amountDuffs: 50_500, statusRaw: 1,
                identityRecipient: nil, platformAddressRecipients: corrupt))
            try context.save()
            let handler = self.handler(container)
            let loaded = try load(handler)
            XCTAssertEqual(loaded.code, -1)
            XCTAssertFalse(loaded.found)
            XCTAssertThrowsError(try handler.loadCachedAssetLocks(walletId: walletId))
        }
    }

    /// The bit Rust requires before it builds an external Platform-address
    /// funding, declared together with everything it is honoured with.
    func testShouldDeclareTheCapabilityExternalFundingsNeed() {
        XCTAssertEqual(PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients, 1 << 19)
        XCTAssertEqual(
            PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients,
            UInt64(PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS))
        let declared = PlatformWalletPersistenceCapabilities(
            version: 1,
            bits: PlatformWalletPersistenceHandler(
                modelContainer: try! DashModelContainer.createInMemory(), network: .testnet
            ).makePersistenceCapabilities().bits)
        XCTAssertTrue(declared.contains(
            PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients
                | PlatformWalletPersistenceCapabilities.atomicChangesets
                | PlatformWalletPersistenceCapabilities.assetLockFundingIndices
                | PlatformWalletPersistenceCapabilities.walletRestore
                | PlatformWalletPersistenceCapabilities.trackedAssetLocks))
    }

    /// The whole way round with a native wallet: Rust honours the declared
    /// bit, restores the locks from SwiftData after a restart, lists the one
    /// with a record as someone else's payment with its payees, and resumes
    /// to recorded recipients only a lock that has them. A refunded lock comes
    /// back as refunded and can be neither checked nor refunded again.
    func testShouldRestoreTheRecipientsIntoTheNativeWallet() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let first = PlatformWalletManager()
        try first.configure(sdk: sdk, modelContainer: container)
        XCTAssertTrue(
            first.persistenceCapabilities.contains(
                PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients),
            "Rust honours the declaration")
        let created = try await first.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: sdk.network)
        let context = ModelContext(container)
        var txids: [Data] = []
        for (input, record, status) in [
            (UInt8(0x21), recipients, 1), (UInt8(0x22), nil, 1), (UInt8(0x23), recipients, 7),
        ] {
            let transaction = assetLockTransaction(spending: input)
            let txid = Data(SHA256.hash(data: Data(SHA256.hash(data: transaction))))
            txids.append(txid)
            context.insert(PersistentAssetLock(
                outPointHex: PersistentAssetLock.encodeOutPoint(rawBytes: txid + Data(count: 4)),
                walletId: created.walletId, transactionBytes: transaction,
                fundingTypeRaw: 4, identityIndexRaw: 0, amountDuffs: 100_000, statusRaw: status,
                identityRecipient: nil, platformAddressRecipients: record))
        }
        try context.save()
        _ = await first.shutdown()

        let second = PlatformWalletManager()
        try second.configure(sdk: sdk, modelContainer: container)
        let restored: [ManagedPlatformWallet] = try await second.loadFromPersistor()
        let wallet = try XCTUnwrap(restored.first)
        let expected = [txids[0]: true, txids[1]: false, txids[2]: true]
        let tracked = try wallet.assetLockManager().listTrackedLocks()
        XCTAssertEqual(
            Dictionary(uniqueKeysWithValues: tracked.map { ($0.txid, $0.hasPlatformAddressRecipients) }),
            expected)
        XCTAssertEqual(
            Dictionary(uniqueKeysWithValues: tracked.map { ($0.txid, $0.status) }),
            [txids[0]: .broadcast, txids[1]: .broadcast, txids[2]: .refunded])
        XCTAssertEqual(
            Dictionary(uniqueKeysWithValues: try second.trackedAssetLocks(for: wallet.walletId)
                .map { ($0.outpointTxid, $0.hasPlatformAddressRecipients) }),
            expected)

        let payees = try XCTUnwrap(wallet.assetLockPlatformAddressRecipients(txid: txids[0], vout: 0))
        XCTAssertEqual(
            payees.map(\.destination.storageBytes),
            [Data([0] + [UInt8](repeating: 0x44, count: 20)), Data([2] + [UInt8](repeating: 0x55, count: 32))])
        XCTAssertEqual(payees.map(\.credits), [500_000, nil])
        XCTAssertNil(try wallet.assetLockPlatformAddressRecipients(txid: txids[1], vout: 0), "records none")
        XCTAssertNil(try wallet.assetLockPlatformAddressRecipients(txid: txids[0], vout: 1), "not tracked")

        // Both are refused before the network is asked: the recorded
        // remainder is no address of this wallet, and the other lock has no
        // recipients to pay.
        let addresses = try wallet.platformAddressWallet()
        let signer = KeychainSigner(modelContainer: container, network: sdk.network)
        for (txid, records) in expected where txid != txids[2] {
            do {
                try await addresses.resumeFundFromAssetLockToRecordedRecipients(
                    outPointTxid: txid, outPointVout: 0, signer: signer)
                XCTFail("neither lock can be resumed")
            } catch let error as PlatformWalletError {
                switch error {
                case .unknown(let message, _) where records:
                    XCTAssertTrue(
                        message.contains("is in no platform payment account of this wallet"), message)
                case .invalidParameter(let message, _) where !records:
                    XCTAssertTrue(message.contains("records no recipients"), message)
                default:
                    XCTFail("records recipients: \(records), refused with \(error)")
                }
                let held = AssetLockBuiltOutPoint(rawBytes: txid + Data(count: 4))
                guard case .lockHeld(let outPoint) = error.payment?.delivery else {
                    XCTFail("the lock is kept for a resume: \(error)")
                    continue
                }
                XCTAssertEqual(outPoint, held)
            }
        }

        // Rust answers these two locks from their rows, before it asks the
        // network: one records nobody to leave unpaid, the other is used up.
        let calls: [(name: String, run: (Data) async throws -> Void)] = [
            ("check", { _ = try await addresses.externalFundingIsUnpayable(outPointTxid: $0, outPointVout: 0) }),
            ("refund", {
                try await addresses.refundUnpayableExternalFunding(
                    outPointTxid: $0, outPointVout: 0, confirmedRecipients: payees, signer: signer)
            }),
        ]
        for (name, run) in calls {
            do {
                try await run(txids[1])
                XCTFail("\(name): the lock records no recipients")
            } catch PlatformWalletError.invalidParameter(let message, _) {
                XCTAssertTrue(message.contains("records no recipients"), message)
            }
            do {
                try await run(txids[2])
                XCTFail("\(name): the lock was refunded already")
            } catch PlatformWalletError.assetLockAlreadyConsumed {
            }
        }
        _ = await second.shutdown()
    }

    /// An asset-lock transaction (special transaction type 8) with one credit
    /// output of 100,000 duffs, enough for Rust to restore a tracked lock.
    private func assetLockTransaction(spending input: UInt8) -> Data {
        let value: [UInt8] = [0xA0, 0x86, 0x01, 0, 0, 0, 0, 0]
        var creditScript: [UInt8] = [0x76, 0xa9, 0x14]
        creditScript += [UInt8](repeating: 0x33, count: 20)
        creditScript += [0x88, 0xac]
        // Payload version 1 with one credit output.
        var payload: [UInt8] = [1, 1]
        payload += value
        payload.append(UInt8(creditScript.count))
        payload += creditScript

        // Version 3, type 8, one unsigned input, one OP_RETURN output.
        var transaction: [UInt8] = [3, 0, 8, 0, 1]
        transaction += [UInt8](repeating: input, count: 32)
        transaction += [0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1]
        transaction += value
        transaction += [2, 0x6a, 0x00, 0, 0, 0, 0]
        transaction.append(UInt8(payload.count))
        transaction += payload
        return Data(transaction)
    }

    /// `address_len` bytes are the address and the rest is padding: a P2PQKH
    /// address is 33 bytes, so none may be cut to the 21 of a P2PKH one.
    func testShouldReadARecordedRecipientOfEitherAddressLength() {
        for (type, length) in [(UInt8(0), 21), (UInt8(2), 33)] {
            let address = Data([type] + [UInt8](repeating: 0x7A, count: length - 1))
            var row = AssetLockPlatformAddressRecipientFFI()
            withUnsafeMutableBytes(of: &row.address) { $0.copyBytes(from: address) }
            row.address_len = UInt8(length)
            row.has_amount = true
            row.amount_credits = 500_001
            let payee = ManagedPlatformWallet.recordedRecipient(row)
            XCTAssertEqual(payee.destination.storageBytes, address)
            XCTAssertEqual(payee.credits, 500_001)
            row.has_amount = false
            XCTAssertNil(ManagedPlatformWallet.recordedRecipient(row).credits, "the remainder has no amount")
        }
    }
}
