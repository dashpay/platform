import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// Coverage for the selection rule behind `unconfirmed_outgoing_tx_records`.
///
/// The spend effect of an unconfirmed outgoing send is never persisted —
/// `spendIsInBlock` withholds `isSpent` from an input whose spender is only
/// in the mempool, because that sighting is reversible by eviction. The UTXO
/// restore therefore hands the input back as spendable, and unless the send
/// is replayed at load the balance re-counts the coin. For a send that never
/// reached the network there is nothing to re-observe, so it stays wrong.
///
/// What these tests pin down is *which* rows are handed over. A send is offered
/// while one of the wallet's own coins names it as its spender and is still
/// unspent, so one whose coins all went to another transaction drops out on its
/// own. Which of the offered sends is replayed is Rust's decision, from the
/// wallet's other unconfirmed transactions and the rows of the coins.
@MainActor
final class UnconfirmedOutgoingSendRestoreTests: XCTestCase {

    private let walletId = Data(repeating: 0x07, count: 32)
    private let fundingTxid = Data(repeating: 0x51, count: 32)
    private let sendTxid = Data(repeating: 0x52, count: 32)
    private let rivalTxid = Data(repeating: 0x53, count: 32)
    private let fundingVout: UInt32 = 0

    private func makeHandler(
        modelFetcher: ModelFetching = LiveModelFetcher()
    ) throws -> (PlatformWalletPersistenceHandler, ModelContainer) {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet, modelFetcher: modelFetcher)
        return (handler, container)
    }

    /// A plain version-2 transaction spending `input` — the shape
    /// `TransactionDecoder` parses, so the fixture cannot drift from what the
    /// load path actually reads.
    private func serializedSpend(of inputs: (txid: Data, vout: UInt32)...) -> Data {
        var bytes = Data()
        bytes.append(contentsOf: withUnsafeBytes(of: UInt32(2).littleEndian) { Data($0) })
        bytes.append(UInt8(inputs.count))
        for input in inputs {
            bytes.append(input.txid)
            bytes.append(contentsOf: withUnsafeBytes(of: input.vout.littleEndian) { Data($0) })
            bytes.append(0x00)
            bytes.append(contentsOf: [0xff, 0xff, 0xff, 0xff])
        }
        bytes.append(0x01)
        bytes.append(contentsOf: withUnsafeBytes(of: UInt64(9_000).littleEndian) { Data($0) })
        bytes.append(0x00)
        bytes.append(contentsOf: [0x00, 0x00, 0x00, 0x00])
        return bytes
    }

    /// One funded coin, and one transaction recorded as spending it.
    ///
    /// - `sendContext`/`sendHeight`: the spender's settlement state.
    /// - `inputStillOurs`: whether the coin still points at that spender and
    ///   is still unspent — `false` models a send that lost a conflict, where
    ///   the winning spender flipped the row.
    /// - `legacyTxoWalletId`: a row migrated from the schema that never
    ///   backfilled `walletId`, whose ownership resolves through the account.
    private func seed(
        in container: ModelContainer,
        sendContext: UInt32 = 0,
        sendHeight: UInt32 = 0,
        inputStillOurs: Bool = true,
        legacyTxoWalletId: Bool = false
    ) throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet,
            accountType: 0,
            accountIndex: 0,
            accountTypeName: "Standard"
        )
        // A wallet only reaches the restore path with at least one account
        // carrying an xpub — that is what Rust rebuilds the watch-only
        // wallet from.
        account.accountExtendedPubKeyBytes = Data(repeating: 0x30, count: 78)
        context.insert(account)

        let funding = PersistentTransaction(
            txid: fundingTxid,
            transactionData: Data(repeating: 0x01, count: 10),
            context: 2,
            blockHeight: 100,
            netAmount: 10_000
        )
        context.insert(funding)

        let send = PersistentTransaction(
            txid: sendTxid,
            transactionData: serializedSpend(of: (txid: fundingTxid, vout: fundingVout)),
            context: sendContext,
            blockHeight: sendHeight,
            netAmount: -10_000
        )
        context.insert(send)

        let coin = PersistentTxo(
            transaction: funding,
            vout: fundingVout,
            amount: 10_000,
            address: "yFundAddr",
            height: 100
        )
        coin.account = account
        coin.walletId = legacyTxoWalletId ? Data() : walletId

        if inputStillOurs {
            coin.isSpent = false
            coin.spendingTransaction = send
        } else {
            // A different, settled transaction took the coin first. The
            // winner's flip is what retires our send.
            let rival = PersistentTransaction(
                txid: rivalTxid,
                transactionData: Data(repeating: 0x02, count: 10),
                context: 2,
                blockHeight: 101,
                netAmount: -10_000
            )
            context.insert(rival)
            coin.isSpent = true
            coin.spendingTransaction = rival
        }
        context.insert(coin)

        try context.save()
    }

    /// Drive the real load path and report how many sends were offered.
    private func offeredCount(_ handler: PlatformWalletPersistenceHandler) -> Int {
        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored, "the load must not fail")
        guard let entries = loaded.entries, loaded.count > 0 else { return -1 }
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        return Int(entries[0].unconfirmed_outgoing_tx_records_count)
    }

    /// The case the fix exists for: an unconfirmed send whose input is still
    /// ours and still unspent is offered for replay.
    func testUnconfirmedSendIsOffered() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container)

        XCTAssertEqual(offeredCount(handler), 1)
    }

    /// A send that already lost its only coin must never be offered: replaying
    /// it would re-spend a coin this wallet no longer owns, and
    /// re-dispatching it would put a dead transaction back on the wire.
    func testSendThatLostAConflictIsNotOffered() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container, inputStillOurs: false)

        XCTAssertEqual(
            offeredCount(handler),
            0,
            "the winning spender flipped the input; our send is dead and must not be replayed"
        )
    }

    /// An InstantSend-locked send is still unconfirmed as far as the store is
    /// concerned — `spendIsInBlock` withholds `isSpent` for every context
    /// below `inBlock`, so its input is handed back as spendable exactly like
    /// a mempool send's. Filtering on `context == 0` covered only half of
    /// that rule and left IS-locked sends out of the replay.
    func testInstantSendLockedSendIsOffered() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container, sendContext: 1)

        XCTAssertEqual(
            offeredCount(handler),
            1,
            "an IS-locked send has not reached a block, so its spend is not persisted either"
        )
    }

    /// A settled send needs no replay: the chain already carries the spend,
    /// and the ordinary restore path reconstructs it.
    func testConfirmedSendIsNotOffered() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container, sendContext: 2, sendHeight: 101)

        XCTAssertEqual(offeredCount(handler), 0)
    }

    /// A row migrated from the older schema, where `walletId` was never
    /// backfilled. Comparing that column raw would discard exactly these
    /// rows and silently leave the balance wrong for the wallets most likely
    /// to be carrying history — ownership has to resolve through the account,
    /// which is why this pass consumes the caller's bucketed rows rather than
    /// running its own `walletId` query.
    func testLegacyTxoWithNoWalletIdIsStillOffered() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container, legacyTxoWalletId: true)

        XCTAssertEqual(
            offeredCount(handler),
            1,
            "a legacy TXO resolving to this wallet through its account must not be discarded"
        )
    }

    // MARK: - What Rust decides from

    private struct HandedOver: Equatable {
        var sends: [Data]
        var related: [Data]
        var coins: [Coin]
    }

    private struct Coin: Equatable {
        var outpoint: Data
        var spender: Data
        var context: UInt32
        var height: UInt32
    }

    private func handedOver(_ handler: PlatformWalletPersistenceHandler) throws -> HandedOver {
        let loaded = handler.loadWalletList()
        XCTAssertFalse(loaded.errored, "the load must not fail")
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }
        let entry = try XCTUnwrap(
            UnsafeBufferPointer(start: entries, count: loaded.count).first { hashData($0.wallet_id) == walletId }
        )
        func txids(_ records: UnsafePointer<UnconfirmedOutgoingTxRecordFFI>?, _ count: UInt) -> [Data] {
            UnsafeBufferPointer(start: records, count: Int(count))
                .map { hashData($0.txid) }
                .sorted { $0.lexicographicallyPrecedes($1) }
        }
        return HandedOver(
            sends: txids(entry.unconfirmed_outgoing_tx_records, entry.unconfirmed_outgoing_tx_records_count),
            related: txids(entry.unconfirmed_related_tx_records, entry.unconfirmed_related_tx_records_count),
            coins: UnsafeBufferPointer(
                start: entry.unconfirmed_input_coins, count: Int(entry.unconfirmed_input_coins_count)
            ).map { row in
                Coin(
                    outpoint: withUnsafeBytes(of: row.outpoint) { Data($0) },
                    spender: hashData(row.spending_txid),
                    context: row.spender_context,
                    height: row.spender_block_height
                )
            }.sorted { $0.outpoint.lexicographicallyPrecedes($1.outpoint) }
        )
    }

    private func outpoint(_ vout: UInt32) -> Data {
        PersistentTxo.makeOutpoint(txid: fundingTxid, vout: vout)
    }

    /// The send still holds coin 0, and a mined transaction took coin 1. Only
    /// the row of coin 1, which is spent and not restored, shows that the send
    /// can never confirm.
    func testShouldHandOverWhoSpentEachCoinOfASend() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container)
        let context = ModelContext(container)
        let coin = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
        let funding = try XCTUnwrap(coin.transaction)
        let send = try XCTUnwrap(coin.spendingTransaction)
        send.transactionData = serializedSpend(
            of: (txid: fundingTxid, vout: 0), (txid: fundingTxid, vout: 1), (txid: fundingTxid, vout: 2))
        let rival = PersistentTransaction(
            txid: rivalTxid, transactionData: Data(repeating: 0x02, count: 10), context: 2, blockHeight: 101)
        context.insert(rival)
        // Coin 2 has a row but no spender, as after a release.
        for (vout, spender) in [(UInt32(1), rival), (2, nil)] {
            let other = PersistentTxo(
                transaction: funding, vout: vout, amount: 10_000, address: "yFundAddr", height: 100)
            other.account = coin.account
            other.walletId = walletId
            other.isSpent = spender != nil
            other.spendingTransaction = spender
            context.insert(other)
        }
        try context.save()

        XCTAssertEqual(
            try handedOver(handler),
            HandedOver(
                sends: [sendTxid],
                related: [],
                coins: [
                    Coin(outpoint: outpoint(0), spender: sendTxid, context: 0, height: 0),
                    Coin(outpoint: outpoint(1), spender: rivalTxid, context: 2, height: 101),
                ]
            )
        )
    }

    /// All wallets share the row of a transaction. A fork can take its block
    /// from this wallet while the row keeps it for another, and then it is no
    /// proof here that the send lost a coin.
    func testShouldNotHandOverABlockThatCountsForAnotherWalletOnly() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container)
        let context = ModelContext(container)
        let coin = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
        let funding = try XCTUnwrap(coin.transaction)
        let send = try XCTUnwrap(coin.spendingTransaction)
        send.transactionData = serializedSpend(
            of: (txid: fundingTxid, vout: 0), (txid: fundingTxid, vout: 1))
        let otherWallet = PersistentWallet(walletId: Data(repeating: 0x08, count: 32), network: .testnet)
        context.insert(otherWallet)
        let otherAccount = PersistentAccount(
            wallet: otherWallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        context.insert(otherAccount)
        let rival = PersistentTransaction(
            txid: rivalTxid, transactionData: Data(repeating: 0x02, count: 10), context: 2, blockHeight: 101)
        context.insert(rival)
        rival.involvedAccounts = [otherAccount]
        let taken = PersistentTxo(
            transaction: funding, vout: 1, amount: 10_000, address: "yFundAddr", height: 100)
        taken.account = coin.account
        taken.walletId = walletId
        taken.spendingTransaction = rival
        context.insert(taken)
        try context.save()

        XCTAssertEqual(
            try handedOver(handler).coins,
            [
                Coin(outpoint: outpoint(0), spender: sendTxid, context: 0, height: 0),
                Coin(outpoint: outpoint(1), spender: rivalTxid, context: 0, height: 0),
            ]
        )
    }

    /// Rust gives a send up for its age, and only this time tells it. Without
    /// one the send counts as recent and is broadcast at every launch.
    func testShouldHandOverWhenTheStoreFirstHadASend() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container)
        let context = ModelContext(container)
        let send = try XCTUnwrap(
            context.fetch(FetchDescriptor<PersistentTransaction>()).first { $0.txid == sendTxid })
        send.firstSeen = 1_700_000_000
        try context.save()

        let loaded = handler.loadWalletList()
        let entries = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entries)) }

        XCTAssertEqual(entries[0].unconfirmed_outgoing_tx_records_count, 1)
        XCTAssertEqual(entries[0].unconfirmed_outgoing_tx_records?[0].first_seen, 1_700_000_000)
    }

    /// A payment built on a dead one is dead too, also when the dead one is no
    /// longer offered or was received. So the wallet's other unconfirmed
    /// transactions go along, but not another wallet's and no stub row.
    func testShouldHandOverTheWalletsOtherUnconfirmedTransactions() throws {
        let (handler, container) = try makeHandler()
        // Its only coin went to the rival, so it is not offered.
        try seed(in: container, inputStillOurs: false)
        let receivedTxid = Data(repeating: 0x54, count: 32)
        let stubTxid = Data(repeating: 0x55, count: 32)
        let foreignTxid = Data(repeating: 0x56, count: 32)
        let context = ModelContext(container)
        let account = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentAccount>()).first)
        let lost = try XCTUnwrap(
            context.fetch(FetchDescriptor<PersistentTransaction>()).first { $0.txid == sendTxid })
        lost.involvedAccounts.append(account)
        let other = PersistentWallet(walletId: Data(repeating: 0x08, count: 32), network: .testnet)
        context.insert(other)
        let otherAccount = PersistentAccount(
            wallet: other, accountType: 0, accountIndex: 0, accountTypeName: "Standard")
        otherAccount.accountExtendedPubKeyBytes = Data(repeating: 0x31, count: 78)
        context.insert(otherAccount)
        let foreignParent = (txid: Data(repeating: 0x57, count: 32), vout: UInt32(0))
        for (txid, body, owner) in [
            (receivedTxid, serializedSpend(of: foreignParent), account),
            (stubTxid, Data(), account),
            (foreignTxid, serializedSpend(of: foreignParent), otherAccount),
        ] {
            let transaction = PersistentTransaction(txid: txid, transactionData: body, context: 0)
            context.insert(transaction)
            let output = PersistentTxo(
                transaction: transaction, vout: 0, amount: 1_000, address: "yFundAddr", height: 0)
            output.account = owner
            output.walletId = owner.wallet.walletId
            context.insert(output)
        }
        try context.save()

        XCTAssertEqual(
            try handedOver(handler),
            HandedOver(
                sends: [],
                related: [sendTxid, receivedTxid],
                coins: [Coin(outpoint: outpoint(0), spender: rivalTxid, context: 2, height: 101)]
            )
        )
    }

    /// The funding transaction of an asset lock is offered like a send. Rust
    /// knows it by the lock's row and keeps it out of the replay.
    func testShouldLeaveItToRustToKeepALockTransactionOutOfTheReplay() throws {
        let (handler, container) = try makeHandler()
        try seed(in: container)
        let context = ModelContext(container)
        context.insert(PersistentAssetLock(
            outPointHex: PersistentAssetLock.encodeOutPoint(
                rawBytes: PersistentTxo.makeOutpoint(txid: sendTxid, vout: 0)),
            walletId: walletId,
            transactionBytes: serializedSpend(of: (txid: fundingTxid, vout: fundingVout)),
            fundingTypeRaw: 1,
            identityIndexRaw: 0,
            amountDuffs: 9_000,
            statusRaw: 1
        ))
        try context.save()

        let loaded = handler.loadWalletList()
        let entry = try XCTUnwrap(loaded.entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entry)) }
        XCTAssertEqual(entry[0].unconfirmed_outgoing_tx_records_count, 1)
        XCTAssertEqual(entry[0].tracked_asset_locks_count, 1)
        XCTAssertEqual(
            withUnsafeBytes(of: try XCTUnwrap(entry[0].tracked_asset_locks)[0].out_point) { Data($0.prefix(32)) },
            sendTxid
        )
    }

    /// Without these rows Rust would replay a dead send and hold its other
    /// coins, so a failed read must not look like a wallet without any.
    func testShouldRejectTheLoadWhenARowRustDecidesFromCannotBeRead() throws {
        for (fetcher, model, reads) in [
            (FetchFaultInjector(faulting: PersistentTransaction.self), PersistentTransaction.self, 1),
            // The first read is that of the unspent coins.
            (FetchFaultInjector(faulting: PersistentTxo.self, afterServing: 1), PersistentTxo.self, 2),
        ] as [(FetchFaultInjector, any PersistentModel.Type, Int)] {
            let (handler, container) = try makeHandler(modelFetcher: fetcher)
            try seed(in: container)

            XCTAssertTrue(handler.loadWalletList().errored, "\(model)")
            XCTAssertEqual(fetcher.readCount(of: model), reads)
        }
    }
}
