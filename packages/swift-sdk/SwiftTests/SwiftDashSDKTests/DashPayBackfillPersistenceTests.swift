import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Rust's DashPay backfill record round-trips through SwiftData: stored with
/// the cursor it vouches for, and handed back when the wallet is loaded, so a
/// relaunch does not scan the same blocks again
/// (https://github.com/dashpay/platform/issues/5864).
final class DashPayBackfillPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 0x21, count: 32)

    /// A cover set entry in plain values.
    private struct Covered: Equatable {
        let owner: UInt8
        let contact: UInt8
        let accountIndex: UInt32
        let coveredFrom: UInt32
    }

    private let first = Covered(owner: 0x0A, contact: 0x0B, accountIndex: 0x0102_0304, coveredFrom: 0x0506_0708)
    private let second = Covered(owner: 0x0A, contact: 0x0C, accountIndex: 0, coveredFrom: 2_167_092)
    private let third = Covered(owner: 0x01, contact: 0x02, accountIndex: 1, coveredFrom: 90)

    private func ffi(_ entry: Covered) -> DashPayBackfillCoveredContactFFI {
        var row = DashPayBackfillCoveredContactFFI()
        Swift.withUnsafeMutableBytes(of: &row.owner_identity_id) { bytes in
            for index in bytes.indices { bytes[index] = entry.owner }
        }
        Swift.withUnsafeMutableBytes(of: &row.contact_identity_id) { bytes in
            for index in bytes.indices { bytes[index] = entry.contact }
        }
        row.account_index = entry.accountIndex
        row.covered_from = entry.coveredFrom
        return row
    }

    private func encoded(_ entries: [Covered]) -> Data {
        entries.map(ffi).withUnsafeBufferPointer { DashPayBackfillCoverSet.encode($0) }
    }

    /// A handler over a store with one wallet the load hands back: it needs
    /// an account with an extended public key.
    private func makeHandler() throws -> (ModelContainer, PlatformWalletPersistenceHandler) {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet, syncedHeight: 1_000)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)
        try context.save()
        return (container, PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet))
    }

    /// The wallet row as a reader outside the handler sees it.
    private func storedWallet(_ container: ModelContainer) throws -> PersistentWallet {
        try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentWallet>()).first)
    }

    private func assertStored(
        _ container: ModelContainer, floor: UInt32?, rewoundFrom: UInt32?, covered: Data?,
        file: StaticString = #filePath, line: UInt = #line
    ) throws {
        let wallet = try storedWallet(container)
        XCTAssertEqual(wallet.dashpayBackfillFloor, floor, file: file, line: line)
        XCTAssertEqual(wallet.dashpayBackfillRewoundFrom, rewoundFrom, file: file, line: line)
        XCTAssertEqual(wallet.dashpayBackfillCovered, covered, file: file, line: line)
    }

    private func moveCursor(
        _ handler: PlatformWalletPersistenceHandler, to cursor: UInt32
    ) {
        var changeset = WalletChangeSetFFI()
        changeset.has_chain = true
        changeset.chain.has_synced_height = true
        changeset.chain.synced_height = cursor
        XCTAssertTrue(handler.persistWalletChangeset(walletId: walletId, changeset: &changeset))
    }

    /// A round as Rust sends it: the changeset with the lowered cursor when
    /// there is one, then the record.
    private func round(
        _ handler: PlatformWalletPersistenceHandler, loweredTo cursor: UInt32? = nil,
        floor: UInt32, rewoundFrom: UInt32, _ covered: [Covered], success: Bool = true
    ) throws {
        handler.beginChangeset(walletId: walletId)
        if let cursor { moveCursor(handler, to: cursor) }
        try handler.persistWalletDashPayBackfill(
            walletId: walletId, floor: floor, rewoundFrom: rewoundFrom, covered: encoded(covered))
        XCTAssertEqual(handler.endChangeset(walletId: walletId, success: success), success)
    }

    /// The record on the wallet's restore entry, read out of the buffer
    /// `loadWalletList()` hands to Rust, or `nil` when it says there is none.
    private func handedBack(
        _ handler: PlatformWalletPersistenceHandler
    ) throws -> (cursor: UInt32, floor: UInt32, rewoundFrom: UInt32, covered: [Covered])? {
        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored)
        let entries = try XCTUnwrap(loaded.entries, "the seeded wallet must be restorable")
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        XCTAssertEqual(loaded.count, 1)
        let entry = entries[0]
        guard entry.has_dashpay_backfill else {
            XCTAssertEqual(entry.dashpay_backfill_floor, 0)
            XCTAssertEqual(entry.dashpay_backfill_rewound_from, 0)
            XCTAssertNil(entry.dashpay_backfill_covered)
            XCTAssertEqual(entry.dashpay_backfill_covered_count, 0)
            return nil
        }
        let rows = UnsafeBufferPointer(
            start: entry.dashpay_backfill_covered, count: Int(entry.dashpay_backfill_covered_count))
        let covered = try rows.map { row in
            let owner = hashData(row.owner_identity_id)
            let contact = hashData(row.contact_identity_id)
            XCTAssertEqual(Set(owner).count, 1)
            XCTAssertEqual(Set(contact).count, 1)
            return Covered(
                owner: try XCTUnwrap(owner.first), contact: try XCTUnwrap(contact.first),
                accountIndex: row.account_index, coveredFrom: row.covered_from)
        }
        return (
            entry.synced_height, entry.dashpay_backfill_floor, entry.dashpay_backfill_rewound_from, covered
        )
    }

    func testShouldStoreTheRecordInTheRoundThatLowersTheCursor() throws {
        let (container, handler) = try makeHandler()
        try round(handler, loweredTo: 90, floor: 90, rewoundFrom: 1_000, [first, second])
        XCTAssertEqual(try storedWallet(container).syncedHeight, 90)
        try assertStored(container, floor: 90, rewoundFrom: 1_000, covered: encoded([first, second]))
    }

    func testShouldDropTheRecordAndTheCursorTogetherWhenTheRoundFails() throws {
        let (container, handler) = try makeHandler()
        try round(handler, loweredTo: 90, floor: 90, rewoundFrom: 1_000, [first], success: false)
        XCTAssertEqual(try storedWallet(container).syncedHeight, 1_000)
        try assertStored(container, floor: nil, rewoundFrom: nil, covered: nil)
        XCTAssertNil(try handedBack(handler))
    }

    /// An empty record is how Rust clears coverage the store still holds, so
    /// it overwrites the old one like any other.
    func testShouldReplaceTheRecordAndNeverMergeIt() throws {
        let (container, handler) = try makeHandler()
        try round(handler, floor: 90, rewoundFrom: 1_000, [first, second])
        try round(handler, floor: 80, rewoundFrom: 1_200, [third])
        try assertStored(container, floor: 80, rewoundFrom: 1_200, covered: encoded([third]))

        try round(handler, floor: 0, rewoundFrom: 0, [])
        try assertStored(container, floor: 0, rewoundFrom: 0, covered: Data())
        let record = try XCTUnwrap(handedBack(handler))
        XCTAssertEqual(record.floor, 0)
        XCTAssertEqual(record.rewoundFrom, 0)
        XCTAssertEqual(record.covered, [])
    }

    /// `third` sorts before the others: the order is Rust's, not Swift's.
    func testShouldHandTheRecordBackOnLoadInStoredOrder() throws {
        let (container, handler) = try makeHandler()
        try round(handler, loweredTo: 90, floor: 90, rewoundFrom: 1_000, [first, second, third])

        // The stored form: the ids, then both numbers little-endian.
        let stored = try XCTUnwrap(storedWallet(container).dashpayBackfillCovered)
        XCTAssertEqual(stored.count, 3 * DashPayBackfillCoverSet.entrySize)
        XCTAssertEqual(
            stored.prefix(DashPayBackfillCoverSet.entrySize),
            Data(repeating: 0x0A, count: 32) + Data(repeating: 0x0B, count: 32)
                + Data([0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05]))

        // Through a second handler, as after a relaunch.
        let relaunched = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let record = try XCTUnwrap(handedBack(relaunched))
        XCTAssertEqual(record.floor, 90)
        XCTAssertEqual(record.rewoundFrom, 1_000)
        XCTAssertEqual(record.covered, [first, second, third])
    }

    /// An app ended while the scan runs goes on from the height it reached.
    /// The record alone would keep Rust from scanning the rest, so the height
    /// must come back as low as it was, not as the one the scan started from.
    func testShouldHandBackTheHeightAnInterruptedScanReachedWithTheRecord() throws {
        let (container, handler) = try makeHandler()
        try round(handler, loweredTo: 90, floor: 90, rewoundFrom: 1_000, [first])
        handler.beginChangeset(walletId: walletId)
        moveCursor(handler, to: 400)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let relaunched = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let record = try XCTUnwrap(handedBack(relaunched))
        XCTAssertEqual(record.cursor, 400)
        XCTAssertEqual(record.floor, 90)
        XCTAssertEqual(record.rewoundFrom, 1_000)
        XCTAssertEqual(record.covered, [first])
    }

    /// A wallet with no record, as every row an older build wrote.
    func testShouldHandBackNoRecordForAWalletWithoutOneAndThenTakeItsFirst() throws {
        let (container, handler) = try makeHandler()
        XCTAssertNil(try handedBack(handler))

        // The record needs all three columns.
        let context = ModelContext(container)
        let wallet = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentWallet>()).first)
        wallet.dashpayBackfillFloor = 90
        wallet.dashpayBackfillRewoundFrom = 1_000
        try context.save()
        let relaunched = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertNil(try handedBack(relaunched))

        try round(relaunched, floor: 90, rewoundFrom: 1_000, [first])
        XCTAssertEqual(try handedBack(relaunched)?.covered, [first])
    }

    func testShouldHandBackNoRecordWhenTheCoverSetIsNotWholeEntries() throws {
        let (_, handler) = try makeHandler()
        handler.beginChangeset(walletId: walletId)
        try handler.persistWalletDashPayBackfill(
            walletId: walletId, floor: 90, rewoundFrom: 1_000, covered: encoded([first]).dropLast())
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        XCTAssertNil(try handedBack(handler))
    }

    /// The C shim Rust calls, through the slot it reads from the extension.
    func testShouldStoreTheRecordThroughTheCallbackShim() throws {
        let (container, handler) = try makeHandler()
        let persist = try XCTUnwrap(
            handler.makePersistenceCallbacksExtension().on_persist_wallet_dashpay_backfill_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        func call(
            _ rows: [DashPayBackfillCoveredContactFFI]?, count: Int, wallet: Data? = nil
        ) -> Int32 {
            (wallet ?? walletId).withUnsafeBytes { id in
                let id = id.bindMemory(to: UInt8.self).baseAddress
                guard let rows else { return persist(context, id, 90, 1_000, nil, UInt(count)) }
                return rows.withUnsafeBufferPointer {
                    persist(context, id, 90, 1_000, $0.baseAddress, UInt(count))
                }
            }
        }

        // Outside a round nothing would commit the write, so it is refused.
        XCTAssertNotEqual(call([ffi(first)], count: 1), 0)

        handler.beginChangeset(walletId: walletId)
        XCTAssertNotEqual(call(nil, count: 1), 0, "a count without an array")
        XCTAssertNotEqual(persist(nil, nil, 90, 1_000, nil, 0), 0)
        XCTAssertEqual(
            call([ffi(first)], count: 1, wallet: Data(repeating: 0x44, count: 32)), 0,
            "a wallet deleted since is not a failure")
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        try assertStored(container, floor: nil, rewoundFrom: nil, covered: nil)

        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(call([ffi(first), ffi(second)], count: 2), 0)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        try assertStored(container, floor: 90, rewoundFrom: 1_000, covered: encoded([first, second]))

        // Rust sends an empty cover set as a null array.
        handler.beginChangeset(walletId: walletId)
        XCTAssertEqual(call(nil, count: 0), 0)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        try assertStored(container, floor: 90, rewoundFrom: 1_000, covered: Data())
    }

    /// Rust relies on the record only on a host that declares both: atomic
    /// rounds, and the account writes `assetLockFundingIndices` stands for.
    func testShouldDeclareWhatRustNeedsToRelyOnTheRecord() throws {
        let (_, handler) = try makeHandler()
        let needed = PlatformWalletPersistenceCapabilities.atomicChangesets
            | PlatformWalletPersistenceCapabilities.assetLockFundingIndices
        XCTAssertEqual(handler.makePersistenceCapabilities().bits & needed, needed)
    }
}
