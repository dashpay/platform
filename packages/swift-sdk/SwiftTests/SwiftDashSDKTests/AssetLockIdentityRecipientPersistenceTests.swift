import DashSDKFFI
import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// The identity-recipient sidecar of a tracked asset lock: the identity an
/// unbound identity top-up (funding type 2) was built or assigned to pay.
/// Rust stores it with the lock's row and reloads it on restore, so it must
/// survive store reopen, never change once recorded, and fail a load whose
/// row is missing or malformed rather than report "no recipient".
@MainActor
final class AssetLockIdentityRecipientPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 42, count: 32)
    private let recipient = Data((0..<32).map { UInt8($0 &+ 1) })
    private let otherRecipient = Data(repeating: 9, count: 32)
    private let outPointHex = String(repeating: "31", count: 32) + ":0"
    private var rawOutPoint: Data { Data(repeating: 0x31, count: 32) + Data(repeating: 0, count: 4) }

    private func snapshot(
        status: Int, proof: Data? = nil
    ) -> PlatformWalletPersistenceHandler.AssetLockEntrySnapshot {
        .init(outPointHex: outPointHex, transactionBytes: Data([3, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
              fundingTypeRaw: 2, identityIndexRaw: 0, accountIndexRaw: 0,
              amountDuffs: 50_500, statusRaw: status, proofBytes: proof)
    }

    /// One store round: the row's upsert, then (optionally) its recipient,
    /// as Rust delivers them.
    private func round(
        _ handler: PlatformWalletPersistenceHandler, status: Int, recipient: Data? = nil, proof: Data? = nil
    ) throws {
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(
            walletId: walletId, upserts: [snapshot(status: status, proof: proof)], removed: []))
        if let recipient {
            try handler.persistAssetLockIdentityRecipient(
                walletId: walletId, outPoint: rawOutPoint, identityId: recipient)
        }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func withStoreURL(_ body: (URL) throws -> Void) throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        try body(directory.appendingPathComponent("wallet.store"))
    }

    func testShouldKeepTheRecipientThroughLaterSnapshotsAndAStoreReopen() throws {
        try withStoreURL { url in
            try autoreleasepool {
                let handler = PlatformWalletPersistenceHandler(
                    modelContainer: try DashModelContainer.create(url: url), network: .testnet)
                try round(handler, status: 0, recipient: recipient)
                // Later snapshots carry no recipient (a status advance, a
                // reconstruction); they must not erase it.
                try round(handler, status: 1)
                try round(handler, status: 3)
            }
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: try DashModelContainer.create(url: url), network: .testnet)
            let rows = try handler.loadCachedAssetLocks(walletId: walletId)
            XCTAssertEqual(rows.count, 1)
            XCTAssertEqual(rows.first?.identityRecipient, recipient)
            XCTAssertEqual(rows.first?.statusRaw, 3)
            XCTAssertEqual(
                try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
        }
    }

    func testShouldAcceptTheSameRecipientAgainAndRefuseADifferentOne() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 1, recipient: recipient)
        // A later snapshot carrying the recorded recipient stores again.
        try round(handler, status: 1, recipient: recipient)

        handler.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: otherRecipient))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertEqual(
            try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    /// A snapshot row that names a recipient cannot replace a stored one:
    /// the stored value wins on every upsert.
    func testShouldNotLetAnUpsertReplaceARecordedRecipient() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 1, recipient: recipient)
        var conflicting = snapshot(status: 2)
        conflicting.identityRecipient = otherRecipient
        handler.beginChangeset(walletId: walletId)
        XCTAssertFalse(handler.persistAssetLocks(walletId: walletId, upserts: [conflicting], removed: []))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        XCTAssertEqual(
            try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    /// A consumed row is terminal: a snapshot whose recipient names another
    /// identity is stale and skipped whole for that row instead of failing
    /// the round, as the SQLite store skips the row. Neither its recipient nor
    /// any field its upsert staged (the proof here) reaches the row, whether
    /// the recipient comes as the sidecar after the upsert (the native order)
    /// or on the snapshot itself.
    func testShouldSkipAConflictingConsumedSnapshotWhole() throws {
        let storedProof = Data([1, 1, 1])
        for terminal in [4, 6, 7] {
            for inline in [false, true] {
                let container = try DashModelContainer.createInMemory()
                let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
                try round(handler, status: 1, recipient: recipient)
                try round(handler, status: terminal, proof: storedProof)
                let stored = try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first)
                let storedUpdatedAt = try XCTUnwrap(
                    ModelContext(container).fetch(FetchDescriptor<PersistentAssetLock>()).first?.updatedAt)
                // Every column the upsert writes differs from the stored row
                // (funding type 2), and the upsert stamps `updatedAt` anew.
                var stale = PlatformWalletPersistenceHandler.AssetLockEntrySnapshot(
                    outPointHex: outPointHex, transactionBytes: Data([3, 0, 0, 0, 9, 9, 9, 9, 9, 9]),
                    fundingTypeRaw: 3, identityIndexRaw: 7, accountIndexRaw: 3,
                    amountDuffs: 99_999, statusRaw: terminal, proofBytes: Data([2, 2, 2]))
                handler.beginChangeset(walletId: walletId)
                if inline {
                    stale.identityRecipient = otherRecipient
                    XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [stale], removed: []))
                } else {
                    XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [stale], removed: []))
                    try handler.persistAssetLockIdentityRecipient(
                        walletId: walletId, outPoint: rawOutPoint, identityId: otherRecipient)
                }
                XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
                let row = try XCTUnwrap(handler.loadCachedAssetLocks(walletId: walletId).first)
                let label = "terminal \(terminal), inline \(inline)"
                XCTAssertEqual(row.statusRaw, terminal, label)
                XCTAssertEqual(row.proofBytes, stored.proofBytes, label)
                XCTAssertEqual(row.transactionBytes, stored.transactionBytes, label)
                XCTAssertEqual(row.amountDuffs, stored.amountDuffs, label)
                XCTAssertEqual(row.identityIndexRaw, stored.identityIndexRaw, label)
                XCTAssertEqual(row.accountIndexRaw, stored.accountIndexRaw, label)
                XCTAssertEqual(row.fundingTypeRaw, stored.fundingTypeRaw, label)
                XCTAssertEqual(row.identityRecipient, recipient, label)
                let updatedAt = try XCTUnwrap(
                    ModelContext(container).fetch(FetchDescriptor<PersistentAssetLock>()).first?.updatedAt)
                XCTAssertEqual(updatedAt, storedUpdatedAt, label)
            }
        }
    }

    /// The consumed exception counts only a row consumed before the round. A
    /// round whose upsert consumes a live row and whose sidecar names another
    /// identity is refused as a conflict, as SQLite judges the row before the
    /// update: it must not commit the consumed status with the old recipient.
    func testShouldRefuseAConflictingRecipientInTheRoundThatConsumesALiveRow() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 1, recipient: recipient)

        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: 4)], removed: []))
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: otherRecipient))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))

        let row = try handler.loadCachedAssetLocks(walletId: walletId).first
        XCTAssertEqual(row?.statusRaw, 1, "the live row is not consumed")
        XCTAssertEqual(
            try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    /// A row the round itself inserts has no stored state to fall back to: a
    /// sidecar naming another identity than the one its snapshot carried is
    /// refused, even when that snapshot is consumed.
    func testShouldRefuseAConflictingRecipientOnARowInsertedInTheRound() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        var inserted = snapshot(status: 4)
        inserted.identityRecipient = recipient
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [inserted], removed: []))
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: otherRecipient))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
    }

    /// An assignment is a round of its own with no upsert of the row: it
    /// fills a live row that records no recipient, at every live status, and
    /// a repeat changes nothing else.
    func testShouldAssignARecipientToALiveRowInARoundOfItsOwn() throws {
        for status in [0, 1, 2, 3, 5] {
            let container = try DashModelContainer.createInMemory()
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            try round(handler, status: status)
            XCTAssertNil(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint))
            for _ in 0..<2 {
                handler.beginChangeset(walletId: walletId)
                try handler.persistAssetLockIdentityRecipient(
                    walletId: walletId, outPoint: rawOutPoint, identityId: recipient)
                XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
            }
            let row = try handler.loadCachedAssetLocks(walletId: walletId).first
            XCTAssertEqual(row?.identityRecipient, recipient)
            XCTAssertEqual(row?.statusRaw, status)
        }
    }

    /// A terminal row is never given a recipient: not a first one, nor another one. Repeating the one it records
    /// succeeds and changes nothing, as the SQLite store answers `AlreadyRecorded`. An upsert in an earlier round
    /// does not count.
    func testShouldRefuseAnAssignmentOnAConsumedRow() throws {
        for terminal in [4, 6, 7] {
            for recorded in [nil, recipient] {
                for assigned in [recipient, otherRecipient] {
                    let container = try DashModelContainer.createInMemory()
                    let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
                    try round(handler, status: 1, recipient: recorded)
                    try round(handler, status: terminal)
                    handler.beginChangeset(walletId: walletId)
                    if recorded == assigned {
                        XCTAssertNoThrow(try handler.persistAssetLockIdentityRecipient(
                            walletId: walletId, outPoint: rawOutPoint, identityId: assigned))
                        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
                        XCTAssertEqual(try handler.loadCachedAssetLocks(walletId: walletId).first?.statusRaw, terminal,
                                       "the row stays terminal")
                    } else {
                        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
                            walletId: walletId, outPoint: rawOutPoint, identityId: assigned))
                        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
                    }
                    XCTAssertEqual(
                        try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint),
                        recorded)
                }
            }
        }
    }

    /// A live snapshot dropped on a consumed row takes its recipient with it,
    /// as the SQLite upsert's terminal guard does; one that applies (a row
    /// consumed again) keeps it.
    func testShouldDropTheRecipientOfAStaleSnapshotOnAConsumedRow() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 4)
        try round(handler, status: 1, recipient: recipient)
        XCTAssertNil(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint))
        try round(handler, status: 4, recipient: recipient)
        XCTAssertEqual(
            try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    func testShouldFailClosedWithoutARowAChangesetOrAWellFormedValue() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        // No row: a read is a failure, not a lock without a recipient.
        XCTAssertThrowsError(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint))
        // Outside a store round nothing is written.
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: recipient))
        handler.beginChangeset(walletId: walletId)
        // No row to attach it to.
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: recipient))
        XCTAssertTrue(handler.persistAssetLocks(walletId: walletId, upserts: [snapshot(status: 0)], removed: []))
        XCTAssertThrowsError(try handler.persistAssetLockIdentityRecipient(
            walletId: walletId, outPoint: rawOutPoint, identityId: Data(repeating: 1, count: 31)))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
    }

    func testShouldFailTheLoadOfAMalformedStoredRecipient() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentAssetLock(
            outPointHex: outPointHex, walletId: walletId, transactionBytes: Data([1]),
            fundingTypeRaw: 2, identityIndexRaw: 0, amountDuffs: 50_500, statusRaw: 1,
            identityRecipient: Data(repeating: 1, count: 31)))
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertThrowsError(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint))
        XCTAssertThrowsError(try handler.loadCachedAssetLocks(walletId: walletId))
    }

    /// The C shims Rust calls: wired in the extension, writing through to the
    /// row and reading it back; a lock without a recipient reports not found.
    func testShouldRoundTripTheRecipientThroughTheExtensionCallbacks() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let callbacks = handler.makePersistenceCallbacksExtension()
        let persist = try XCTUnwrap(callbacks.on_persist_asset_lock_identity_recipient_fn)
        let load = try XCTUnwrap(callbacks.on_load_asset_lock_identity_recipient_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        try round(handler, status: 0)

        try walletId.withUnsafeBytes { wallet in
            try rawOutPoint.withUnsafeBytes { outPoint in
                let walletBytes = try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress)
                let outPointBytes = try XCTUnwrap(outPoint.bindMemory(to: UInt8.self).baseAddress)
                var found = true
                var loaded = [UInt8](repeating: 0xEE, count: 32)
                XCTAssertEqual(load(context, walletBytes, outPointBytes, &found, &loaded), 0)
                XCTAssertFalse(found)

                handler.beginChangeset(walletId: walletId)
                let stored = try recipient.withUnsafeBytes { identity in
                    persist(context, walletBytes, outPointBytes,
                            try XCTUnwrap(identity.bindMemory(to: UInt8.self).baseAddress))
                }
                XCTAssertEqual(stored, 0)
                XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

                XCTAssertEqual(load(context, walletBytes, outPointBytes, &found, &loaded), 0)
                XCTAssertTrue(found)
                XCTAssertEqual(Data(loaded), recipient)

                handler.beginChangeset(walletId: walletId)
                let refused = try otherRecipient.withUnsafeBytes { identity in
                    persist(context, walletBytes, outPointBytes,
                            try XCTUnwrap(identity.bindMemory(to: UInt8.self).baseAddress))
                }
                XCTAssertEqual(refused, PlatformWalletPersistRC.constraint)
                XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
                XCTAssertEqual(load(nil, walletBytes, outPointBytes, &found, &loaded), -1)
            }
        }
    }

    /// Calls the identity-recipient C shim as Rust does and returns its code.
    private func assignThroughCallback(_ handler: PlatformWalletPersistenceHandler, identity: Data) throws -> Int32 {
        let persist = try XCTUnwrap(handler.makePersistenceCallbacksExtension().on_persist_asset_lock_identity_recipient_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        return try walletId.withUnsafeBytes { wallet in
            try rawOutPoint.withUnsafeBytes { outPoint in
                try identity.withUnsafeBytes { identityBytes in
                    persist(context,
                            try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress),
                            try XCTUnwrap(outPoint.bindMemory(to: UInt8.self).baseAddress),
                            try XCTUnwrap(identityBytes.bindMemory(to: UInt8.self).baseAddress))
                }
            }
        }
    }

    /// Calls the changeset-end C shim as Rust does and returns its code.
    private func endThroughCallback(_ handler: PlatformWalletPersistenceHandler, success: Bool) throws -> Int32 {
        let callbacks = handler.makeCallbacks()
        let end = try XCTUnwrap(callbacks.on_changeset_end_fn)
        return try walletId.withUnsafeBytes { wallet in
            end(callbacks.context, try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress), success)
        }
    }

    /// Each refusal the persistence contract names (a missing row, a row
    /// recording another identity, a consumed row recording none) reaches Rust
    /// as `PlatformWalletPersistRC.constraint`, and the rollback that follows
    /// answers `0`, so Rust keeps that classification instead of reading an
    /// unknown disposition. A call outside a round is not a verdict on the
    /// data and stays a plain failure.
    func testShouldReportEachRefusedAssignmentAsAConstraintViolation() throws {
        let refusals: [(String, (PlatformWalletPersistenceHandler) throws -> Void)] = [
            ("missing row", { _ in }),
            ("another identity recorded", { try self.round($0, status: 1, recipient: self.recipient) }),
            ("consumed row recording none", { try self.round($0, status: 1); try self.round($0, status: 4) }),
        ]
        for (name, setUp) in refusals {
            let container = try DashModelContainer.createInMemory()
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
            try setUp(handler)
            handler.beginChangeset(walletId: walletId)
            XCTAssertEqual(try assignThroughCallback(handler, identity: otherRecipient),
                           PlatformWalletPersistRC.constraint, name)
            XCTAssertEqual(try endThroughCallback(handler, success: false), 0, name)
        }

        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 1)
        XCTAssertEqual(try assignThroughCallback(handler, identity: recipient), -1)
    }

    /// The changeset-end shim answers a commit with `0` and a rollback with `0`
    /// (it always completes), and the assignment a rolled-back round staged is
    /// gone.
    func testShouldAnswerACompletedRollbackWithZero() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        try round(handler, status: 1)
        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(try assignThroughCallback(handler, identity: recipient), 0)
        XCTAssertEqual(try endThroughCallback(handler, success: false), 0)
        XCTAssertNil(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint))

        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(try assignThroughCallback(handler, identity: recipient), 0)
        XCTAssertEqual(try endThroughCallback(handler, success: true), 0)
        XCTAssertEqual(try handler.loadAssetLockIdentityRecipient(walletId: walletId, outPoint: rawOutPoint), recipient)
    }

    func testShouldDeclareIdentityRecipientsAsBit18() {
        XCTAssertEqual(PlatformWalletPersistenceCapabilities.assetLockIdentityRecipients, 1 << 18)
        XCTAssertEqual(
            PlatformWalletPersistenceCapabilities.assetLockIdentityRecipients,
            UInt64(PLATFORM_WALLET_PERSISTENCE_CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS))
    }
}
