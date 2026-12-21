import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// The Swift store persists the per-wallet accounting `rs-platform-wallet`
/// computes and displays it; it never derives it. The rule itself is tested
/// in Rust (`platform_wallet::changeset::wallet_accounting`); here `compute`
/// stands in for `platform_wallet_compute_history_accounting`.
@MainActor
final class TransactionAccountingTests: XCTestCase {
    private let walletA = Data(repeating: 1, count: 32)
    private let walletB = Data(repeating: 2, count: 32)
    private let txid = Data(repeating: 3, count: 32)

    private func makeStore() throws -> (ModelContainer, PlatformWalletPersistenceHandler) {
        let container = try DashModelContainer.createInMemory()
        container.mainContext.insert(PersistentWallet(walletId: walletA, network: .testnet))
        container.mainContext.insert(PersistentWallet(walletId: walletB, network: .testnet))
        try container.mainContext.save()
        return (container, PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet))
    }

    private func row(_ txid: Data, net: Int64, direction: UInt32, fee: UInt64? = nil) -> TransactionAccountingFFI {
        var row = TransactionAccountingFFI()
        withUnsafeMutableBytes(of: &row.txid) { $0.copyBytes(from: txid) }
        row.net_amount = net
        row.direction = direction
        row.fee = fee ?? 0
        row.has_fee = fee != nil
        return row
    }

    /// Hand the handler live `rows` the way Rust's extension slot does:
    /// inside a round.
    @discardableResult
    private func account(
        _ handler: PlatformWalletPersistenceHandler, walletId: Data,
        _ rows: [TransactionAccountingFFI]
    ) -> Bool {
        handler.beginChangeset(walletId: walletId)
        let stored = rows.withUnsafeBufferPointer {
            handler.persistTransactionAccounting(walletId: walletId, rows: $0.baseAddress, count: UInt($0.count))
        }
        _ = handler.endChangeset(walletId: walletId, success: true)
        return stored
    }

    /// Run the load-time backfill with `compute` standing in for Rust,
    /// recording what it was offered.
    @discardableResult
    private func backfill(
        _ handler: PlatformWalletPersistenceHandler, walletId: Data,
        _ compute: (_ unaccounted: [Data], _ funding: [Data]) throws -> WalletHistoryAccounting.Result
    ) -> [(unaccounted: [Data], funding: [Data])] {
        var offers: [(unaccounted: [Data], funding: [Data])] = []
        handler.backfillTransactionAccounting(walletId: walletId) { unaccounted, funding in
            offers.append((unaccounted, funding))
            return try compute(unaccounted, funding)
        }
        return offers
    }

    private func isBackfilled(_ container: ModelContainer, _ walletId: Data) throws -> Bool {
        try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentWallet>()).first {
            $0.walletId == walletId
        }).transactionAccountingBackfilled
    }

    private func accountingRows(_ container: ModelContainer) throws -> [PersistentTransactionAccounting] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentTransactionAccounting>())
    }

    private func transaction(_ container: ModelContainer, _ txid: Data) throws -> PersistentTransaction {
        try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentTransaction>()).first { $0.txid == txid })
    }

    private func persist(
        _ handler: PlatformWalletPersistenceHandler, walletId: Data, txid: Data,
        bytes: Data? = nil, net: Int64 = 0, kind: UInt8 = 0,
        inputTxids: [Data] = [], outputs: [(Data, UInt64)] = []
    ) {
        let name = strdup("Standard { index: 0 }")
        let address = strdup("")
        defer { free(name); free(address) }
        var record = TransactionRecordFFI()
        withUnsafeMutableBytes(of: &record.txid) { $0.copyBytes(from: txid) }
        record.context = 2
        record.net_amount = net
        record.transaction_type_kind = kind
        var inputs = inputTxids.map { txid -> OutPointFFI in
            var result = OutPointFFI()
            withUnsafeMutableBytes(of: &result.txid) { $0.copyBytes(from: txid) }
            return result
        }
        var txos = outputs.map { txid, amount -> UtxoEntryFFI in
            var result = UtxoEntryFFI()
            withUnsafeMutableBytes(of: &result.outpoint.txid) { $0.copyBytes(from: txid) }
            result.amount = amount
            result.address = address
            return result
        }
        var raw = Array(bytes ?? Data())
        handler.beginChangeset(walletId: walletId)
        raw.withUnsafeMutableBufferPointer { rawPtr in
            inputs.withUnsafeMutableBufferPointer { inputPtr in
                txos.withUnsafeMutableBufferPointer { txoPtr in
                    record.tx_data = rawPtr.baseAddress
                    record.tx_data_len = UInt(rawPtr.count)
                    record.input_outpoints = inputPtr.baseAddress
                    record.input_outpoints_count = UInt(inputPtr.count)
                    withUnsafeMutablePointer(to: &record) { recordPtr in
                        var account = AccountChangeSetFFI()
                        account.account_type_name = name
                        account.transactions = recordPtr
                        account.transactions_count = bytes == nil ? 0 : 1
                        account.utxos_added = txoPtr.baseAddress
                        account.utxos_added_count = UInt(txoPtr.count)
                        withUnsafeMutablePointer(to: &account) { accountPtr in
                            var changeset = WalletChangeSetFFI()
                            changeset.accounts = accountPtr
                            changeset.accounts_count = 1
                            withUnsafePointer(to: &changeset) { ptr in
                                XCTAssertTrue(handler.persistWalletChangeset(walletId: walletId, changeset: ptr))
                            }
                        }
                    }
                }
            }
        }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    func testShouldStoreEachWalletsEmittedAccountingSeparately() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: -100)
        persist(handler, walletId: walletB, txid: txid, bytes: Data([1]), net: 90)
        account(handler, walletId: walletA, [row(txid, net: -100, direction: CoreDirectionCode.outgoing, fee: 10)])
        account(handler, walletId: walletB, [row(txid, net: 90, direction: CoreDirectionCode.incoming)])

        let stored = try transaction(container, txid)
        XCTAssertEqual(stored.walletAccounting.count, 2)
        XCTAssertEqual(stored.netAmount(for: walletA), -100)
        XCTAssertEqual(stored.direction(for: walletA), CoreDirectionCode.outgoing)
        XCTAssertEqual(stored.fee(for: walletA), 10)
        XCTAssertEqual(stored.netAmount(for: walletB), 90)
        XCTAssertEqual(stored.direction(for: walletB), CoreDirectionCode.incoming)
        XCTAssertNil(stored.fee(for: walletB), "a wallet that funded nothing knows no fee")
        XCTAssertEqual(stored.displayFormattedAmount(for: walletB), "+0.00000090 DASH")
    }

    func testShouldUpdateTheWalletsRowInsteadOfAddingAnother() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        account(handler, walletId: walletA, [row(txid, net: 40, direction: CoreDirectionCode.incoming)])
        account(handler, walletId: walletA, [row(txid, net: -60, direction: CoreDirectionCode.outgoing)])

        let stored = try transaction(container, txid)
        XCTAssertEqual(stored.walletAccounting.count, 1)
        XCTAssertEqual(stored.netAmount(for: walletA), -60)
        XCTAssertEqual(stored.direction(for: walletA), CoreDirectionCode.outgoing)
    }

    func testShouldIgnoreAccountingForATransactionTheStoreDoesNotHold() throws {
        let (container, handler) = try makeStore()

        XCTAssertTrue(account(handler, walletId: walletA, [row(txid, net: 5, direction: CoreDirectionCode.incoming)]))

        XCTAssertTrue(try ModelContext(container).fetch(FetchDescriptor<PersistentTransactionAccounting>()).isEmpty)
    }

    /// A record Rust re-emits without accounting (an asset lock restored from
    /// its bytes, promoted by a chain lock) overwrites only the shared
    /// scalar; the wallet's row, which Rust did not resend, still answers.
    func testShouldKeepTheWalletsRowWhenARecordArrivesWithoutAccounting() throws {
        let (container, handler) = try makeStore()
        let assetLock = TransactionTypeKind.assetLock.rawValue
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: -100, kind: assetLock)
        account(handler, walletId: walletA, [row(txid, net: -100, direction: CoreDirectionCode.internalTransfer)])
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 0, kind: assetLock)

        let stored = try transaction(container, txid)
        XCTAssertEqual(stored.netAmount, 0, "the shared scalar is written as delivered")
        XCTAssertEqual(stored.netAmount(for: walletA), -100)
        XCTAssertEqual(stored.direction(for: walletA), CoreDirectionCode.internalTransfer)
    }

    /// Without a row for the wallet there is no amount to show for it; the
    /// shared scalar answers only unscoped views.
    func testShouldShowNoAccountingWithoutAWalletRow() {
        let tx = PersistentTransaction(
            txid: txid, transactionData: Data(), direction: CoreDirectionCode.incoming, netAmount: 25
        )
        XCTAssertNil(tx.netAmount(for: walletA))
        XCTAssertNil(tx.direction(for: walletA))
        XCTAssertEqual(tx.formattedAmount(for: walletA), PersistentTransaction.noAccounting)
        XCTAssertEqual(tx.displayNetAmount(for: nil), 25)
        XCTAssertEqual(tx.displayDirectionCode(for: nil), CoreDirectionCode.incoming)
    }

    /// Rust's live slot is the only accounting callback the handler wires;
    /// it upserts through the shim exactly like the direct call.
    func testShouldStoreLiveAccountingThroughTheExtensionShim() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1, 2]), net: 40)
        let callbacks = handler.makePersistenceCallbacksExtension()
        let persistRows = try XCTUnwrap(callbacks.on_persist_transaction_accounting_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        let rows = [row(txid, net: -60, direction: CoreDirectionCode.outgoing, fee: 5)]

        try walletA.withUnsafeBytes { wallet in
            let walletBytes = try XCTUnwrap(wallet.bindMemory(to: UInt8.self).baseAddress)
            handler.beginChangeset(walletId: walletA)
            XCTAssertEqual(rows.withUnsafeBufferPointer {
                persistRows(context, walletBytes, $0.baseAddress, UInt($0.count))
            }, 0)
            XCTAssertTrue(handler.endChangeset(walletId: walletA, success: true))
        }
        XCTAssertEqual(try transaction(container, txid).fee(for: walletA), 5)
    }

    /// Only this wallet's transactions lacking its row are accounted; its
    /// other stored transactions are their funding set. Another wallet's
    /// history and stub rows without bytes are not offered.
    func testShouldOfferUnaccountedTransactionsAndTheWalletsOtherHistoryAsFunding() throws {
        let (_, handler) = try makeStore()
        let unaccounted = Data(repeating: 4, count: 32)
        let stub = Data(repeating: 6, count: 32)
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1, 2]), net: 40)
        persist(handler, walletId: walletA, txid: unaccounted, bytes: Data([7, 8, 9]), net: -40)
        persist(handler, walletId: walletA, txid: Data(repeating: 9, count: 32), outputs: [(stub, 5)])
        persist(handler, walletId: walletB, txid: Data(repeating: 5, count: 32), bytes: Data([5]), net: 1)
        account(handler, walletId: walletA, [row(txid, net: 40, direction: CoreDirectionCode.incoming)])

        let offers = backfill(handler, walletId: walletA) { _, _ in .init(rows: [], complete: false) }

        XCTAssertEqual(offers.count, 1)
        XCTAssertEqual(offers.first?.unaccounted, [Data([7, 8, 9])])
        XCTAssertEqual(offers.first?.funding, [Data([1, 2])])
    }

    func testShouldInsertBackfilledRowsOnlyWhereTheWalletHasNone() throws {
        let (container, handler) = try makeStore()
        let unaccounted = Data(repeating: 4, count: 32)
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        persist(handler, walletId: walletA, txid: unaccounted, bytes: Data([2]), net: -40)
        account(handler, walletId: walletA, [row(txid, net: 40, direction: CoreDirectionCode.incoming)])

        backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [
                row(txid, net: 1, direction: CoreDirectionCode.outgoing),
                row(unaccounted, net: -40, direction: CoreDirectionCode.outgoing, fee: 2),
            ], complete: true)
        }

        XCTAssertEqual(try accountingRows(container).count, 2)
        XCTAssertEqual(try transaction(container, txid).netAmount(for: walletA), 40)
        XCTAssertEqual(try transaction(container, unaccounted).netAmount(for: walletA), -40)
        XCTAssertEqual(try transaction(container, unaccounted).fee(for: walletA), 2)
    }

    /// A live row that lands while Rust computes the backfill is newer and
    /// is kept.
    func testShouldNotOverwriteALiveRowCommittedWhileTheBackfillComputed() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)

        backfill(handler, walletId: walletA) { _, _ in
            self.account(handler, walletId: self.walletA,
                         [row(self.txid, net: -60, direction: CoreDirectionCode.outgoing)])
            return .init(rows: [row(self.txid, net: 40, direction: CoreDirectionCode.incoming)], complete: true)
        }

        let stored = try transaction(container, txid)
        XCTAssertEqual(stored.walletAccounting.count, 1)
        XCTAssertEqual(stored.netAmount(for: walletA), -60)
        XCTAssertEqual(stored.direction(for: walletA), CoreDirectionCode.outgoing)
        XCTAssertTrue(try isBackfilled(container, walletA))
    }

    /// Saving inside an open round would commit its staged writes early, so
    /// the backfill's write waits for the round to end.
    func testShouldParkTheBackfillWriteWhileARoundIsOpen() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)

        handler.beginChangeset(walletId: walletB)
        backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [row(self.txid, net: 40, direction: CoreDirectionCode.incoming)], complete: true)
        }
        XCTAssertTrue(try accountingRows(container).isEmpty)
        XCTAssertFalse(try isBackfilled(container, walletA))
        XCTAssertTrue(handler.endChangeset(walletId: walletB, success: true))

        XCTAssertEqual(try transaction(container, txid).netAmount(for: walletA), 40)
        XCTAssertTrue(try isBackfilled(container, walletA))
    }

    /// An incomplete pass stores what Rust could account and leaves the
    /// wallet for the next load; a complete one ends the backfill for good.
    func testShouldSetTheMarkerOnlyWhenComplete() throws {
        let (container, handler) = try makeStore()
        let unresolved = Data(repeating: 4, count: 32)
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        persist(handler, walletId: walletA, txid: unresolved, bytes: Data([2]), net: -40)

        var offers = backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [row(self.txid, net: 40, direction: CoreDirectionCode.incoming)], complete: false)
        }
        XCTAssertEqual(offers.first?.unaccounted.count, 2)
        XCTAssertEqual(try accountingRows(container).count, 1)
        XCTAssertFalse(try isBackfilled(container, walletA))

        offers = backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [row(unresolved, net: -40, direction: CoreDirectionCode.outgoing)], complete: true)
        }
        XCTAssertEqual(offers.first?.unaccounted, [Data([2])])
        XCTAssertEqual(offers.first?.funding, [Data([1])])
        XCTAssertTrue(try isBackfilled(container, walletA))

        offers = backfill(handler, walletId: walletA) { _, _ in .init(rows: [], complete: true) }
        XCTAssertTrue(offers.isEmpty, "a backfilled wallet is skipped")
        XCTAssertEqual(try accountingRows(container).count, 2)
    }

    func testShouldMarkAWalletWithNothingToAccountWithoutAskingRust() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        account(handler, walletId: walletA, [row(txid, net: 40, direction: CoreDirectionCode.incoming)])

        let offers = backfill(handler, walletId: walletA) { _, _ in .init(rows: [], complete: false) }

        XCTAssertTrue(offers.isEmpty)
        XCTAssertTrue(try isBackfilled(container, walletA))
    }

    /// A failed history read is not an empty history: nothing is computed
    /// and the wallet stays unmarked.
    func testShouldWriteNothingWhenTheHistoryReadFails() throws {
        let (container, setup) = try makeStore()
        persist(setup, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentTxo.self))

        let offers = backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [row(self.txid, net: 40, direction: CoreDirectionCode.incoming)], complete: true)
        }

        XCTAssertTrue(offers.isEmpty)
        XCTAssertTrue(try accountingRows(container).isEmpty)
        XCTAssertFalse(try isBackfilled(container, walletA))
    }

    func testShouldWriteNothingWhenTheComputationFails() throws {
        struct ComputeFailure: Error {}
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)

        backfill(handler, walletId: walletA) { _, _ in throw ComputeFailure() }

        XCTAssertTrue(try accountingRows(container).isEmpty)
        XCTAssertFalse(try isBackfilled(container, walletA))
    }

    /// The rows and the marker commit together: a write whose transaction
    /// lookup fails stores neither.
    func testShouldStoreNeitherRowsNorMarkerWhenTheWriteFails() throws {
        let (container, setup) = try makeStore()
        persist(setup, walletId: walletA, txid: txid, bytes: Data([1]), net: 40)
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentTransaction.self))

        backfill(handler, walletId: walletA) { _, _ in
            .init(rows: [row(self.txid, net: 40, direction: CoreDirectionCode.incoming)], complete: true)
        }

        XCTAssertTrue(try accountingRows(container).isEmpty)
        XCTAssertFalse(try isBackfilled(container, walletA))
    }

    func testShouldDeleteOnlyTheDepartingWalletsRows() throws {
        let (container, handler) = try makeStore()
        persist(handler, walletId: walletA, txid: txid, bytes: Data([1]), net: -100)
        persist(handler, walletId: walletB, txid: txid, bytes: Data([1]), net: 90)
        account(handler, walletId: walletA, [row(txid, net: -100, direction: CoreDirectionCode.outgoing)])
        account(handler, walletId: walletB, [row(txid, net: 90, direction: CoreDirectionCode.incoming)])

        try handler.deleteWalletData(walletId: walletA)

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentTransactionAccounting>())
        XCTAssertEqual(rows.map(\.walletId), [walletB])
        XCTAssertEqual(rows.first?.netAmount, 90)
    }

    /// A wipe retried after the wallet row is gone still purges the wallet's
    /// accounting rows.
    func testShouldPurgeTheAccountingRowsWhenTheWalletRowIsAlreadyGone() throws {
        let (container, handler) = try makeStore()
        let departed = Data(repeating: 9, count: 32)
        persist(handler, walletId: walletB, txid: txid, bytes: Data([1]), net: 90)
        account(handler, walletId: walletB, [row(txid, net: 90, direction: CoreDirectionCode.incoming)])
        let context = ModelContext(container)
        let stored = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTransaction>()).first { $0.txid == txid })
        let orphan = PersistentTransactionAccounting(
            walletId: departed, txid: txid, netAmount: -90,
            direction: CoreDirectionCode.outgoing, fee: nil, transaction: nil
        )
        context.insert(orphan)
        stored.walletAccounting.append(orphan)
        try context.save()

        try handler.deleteWalletData(walletId: departed)

        XCTAssertEqual(try accountingRows(container).map(\.walletId), [walletB])
    }

    func testShouldFormatSignedDuffsWithoutTrappingOnInt64Min() {
        XCTAssertEqual(PersistentTransaction.format(duffs: 150_000_000), "+1.50000000 DASH")
        XCTAssertEqual(PersistentTransaction.format(duffs: -100), "-0.00000100 DASH")
        XCTAssertTrue(PersistentTransaction.format(duffs: .min).hasPrefix("-92233720368."))
    }
}
