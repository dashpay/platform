import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// How the SwiftData store follows a chain fork. Each fork runs through Rust,
/// which opens the round, plans the fork from the rows the store hands it and
/// closes the round, as for a wallet.
///
/// The fork keeps block 100. "Above" is a height it replaced.
@MainActor
final class ChainTruncationPersistTests: XCTestCase {

    private let fork: UInt32 = 100
    private let above: UInt32 = 101

    private let walletA = Data(repeating: 0x0A, count: 32)
    private let walletB = Data(repeating: 0x0B, count: 32)

    private func txid(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func outpoint(_ byte: UInt8, _ vout: UInt32 = 0) -> Data {
        PersistentTxo.makeOutpoint(txid: txid(byte), vout: vout)
    }

    // MARK: - Store

    /// One store with the handler Rust would talk to.
    private struct Store {
        let container: ModelContainer
        let handler: PlatformWalletPersistenceHandler
        /// Rows are seeded and read through contexts of their own, so a test
        /// sees only what is saved.
        var context: ModelContext { ModelContext(container) }
    }

    private func open(
        _ url: URL? = nil, fetcher: ModelFetching = LiveModelFetcher()
    ) throws -> Store {
        let container: ModelContainer
        if let url {
            container = try ModelContainer(
                for: DashModelContainer.schema,
                migrationPlan: DashMigrationPlan.self,
                configurations: [ModelConfiguration(schema: DashModelContainer.schema, url: url)]
            )
        } else {
            container = try DashModelContainer.createInMemory()
        }
        return Store(
            container: container,
            handler: PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet, modelFetcher: fetcher
            )
        )
    }

    // MARK: - Fixtures

    /// Inserts rows into one context and saves them together.
    private final class Seed {
        let context: ModelContext
        private(set) var accounts: [Data: PersistentAccount] = [:]
        private(set) var transactions: [Data: PersistentTransaction] = [:]

        init(_ store: Store) { context = store.context }

        @discardableResult
        func wallet(_ walletId: Data, synced: UInt32) -> PersistentWallet {
            let wallet = PersistentWallet(walletId: walletId, network: .testnet, syncedHeight: synced)
            context.insert(wallet)
            let account = PersistentAccount(
                wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "Standard"
            )
            // Only a wallet with an account key is restored, and no two
            // accounts can have the same one.
            account.accountExtendedPubKeyBytes = Data(repeating: walletId[0], count: 78)
            context.insert(account)
            accounts[walletId] = account
            return wallet
        }

        /// A transaction of `wallets`, mined at `height` unless it is 0.
        /// `spends` are the outpoints its bytes claim.
        @discardableResult
        func transaction(
            _ txid: Data, height: UInt32, context raw: UInt32? = nil,
            spends: [Data] = [], of wallets: [Data]
        ) -> PersistentTransaction {
            let row = PersistentTransaction(
                txid: txid,
                transactionData: Seed.serialized(spends: spends),
                context: raw ?? (height == 0 ? 0 : 2),
                blockHeight: height
            )
            if height > 0 {
                row.blockHash = Data(repeating: 0x08, count: 32)
                row.blockTimestamp = 1_700_000_000
                row.blockPosition = 3
                row.hasBlockPosition = true
            }
            context.insert(row)
            for wallet in wallets {
                row.involvedAccounts.append(accounts[wallet]!)
                context.insert(PersistentTransactionAccounting(
                    walletId: wallet, txid: txid, netAmount: 1, direction: 0, fee: nil, transaction: row
                ))
            }
            transactions[txid] = row
            return row
        }

        /// Output `vout` of a seeded transaction, a coin of `wallet`.
        @discardableResult
        func coin(
            _ txid: Data, _ vout: UInt32 = 0, of wallet: Data,
            spentBy spender: Data? = nil, isSpent: Bool? = nil, locked: Bool = false
        ) -> PersistentTxo {
            let parent = transactions[txid]!
            let coin = PersistentTxo(
                transaction: parent, vout: vout, amount: 1_000, address: "yCoin",
                scriptPubKey: Data([0x76, 0xa9]), height: parent.blockHeight
            )
            coin.account = accounts[wallet]
            coin.walletId = wallet
            coin.isConfirmed = parent.blockHeight > 0
            coin.isInstantLocked = locked
            if let spender {
                let row = transactions[spender]!
                coin.spendingTransaction = row
                coin.spendingInputIndex = 0
                // As the store writes it: only a mined spender sets the flag.
                coin.isSpent = row.context >= 2
            }
            if let isSpent { coin.isSpent = isSpent }
            context.insert(coin)
            return coin
        }

        func pending(_ outpoint: Data, spentBy spender: Data, of wallet: Data) {
            context.insert(PersistentPendingInput(
                outpoint: outpoint, inputIndex: 0, spendingTxid: spender,
                spendingTransaction: transactions[spender]!, walletId: wallet
            ))
        }

        func tombstone(_ outpoint: Data, winner: Data, of wallet: Data, minedAt: UInt32? = nil) {
            let hold = PersistentPendingInput(
                outpoint: outpoint, inputIndex: 0, spendingTxid: winner,
                spendingTransaction: nil, walletId: wallet
            )
            hold.isSweptTombstone = true
            hold.winnerMinedHeight = minedAt
            context.insert(hold)
        }

        func identity(_ id: Data, of wallet: Data) -> PersistentIdentity {
            let identity = PersistentIdentity(identityId: id, network: .testnet)
            context.insert(identity)
            identity.wallet = accounts[wallet]!.wallet
            return identity
        }

        func payment(
            _ txid: Data, owner: PersistentIdentity,
            _ direction: DashPayPaymentDirection, _ status: DashPayPaymentStatus
        ) {
            context.insert(PersistentDashpayPayment(
                owner: owner, counterpartyIdentityId: Data(repeating: 0xCC, count: 32),
                amountDuffs: 5, direction: direction, status: status, txid: Seed.hex(txid)
            ))
        }

        func assetLock(fundedBy txid: Data, statusRaw: Int, of wallet: Data) {
            context.insert(PersistentAssetLock(
                outPointHex: PersistentAssetLock.encodeOutPoint(rawBytes: txid + Data(count: 4)),
                walletId: wallet, transactionBytes: Seed.serialized(spends: []), fundingTypeRaw: 0,
                identityIndexRaw: 0, amountDuffs: 1_000, statusRaw: statusRaw
            ))
        }

        func save() throws { try context.save() }

        /// The display hex Rust keys payments by.
        static func hex(_ txid: Data) -> String {
            txid.reversed().map { String(format: "%02x", $0) }.joined()
        }

        /// A plain transaction with one output. Its real txid is not the row's
        /// key, which nothing in the store compares.
        static func serialized(spends: [Data]) -> Data {
            var bytes = Data([2, 0, 0, 0, UInt8(spends.count)])
            for outpoint in spends {
                bytes.append(outpoint)
                bytes.append(contentsOf: [0x00, 0xff, 0xff, 0xff, 0xff])
            }
            bytes.append(contentsOf: [1, 0xe8, 3, 0, 0, 0, 0, 0, 0, 0x00, 0, 0, 0, 0])
            return bytes
        }
    }

    private func seed(_ store: Store, _ fill: (Seed) throws -> Void) throws {
        let seed = Seed(store)
        try fill(seed)
        try seed.save()
    }

    // MARK: - The round

    /// A fork as the wallet reports it.
    private struct Fork {
        var height: UInt32
        /// Transactions the wallet dropped with their blocks.
        var txids: [Data] = []
        /// Transactions the wallet kept as unconfirmed.
        var unconfirmedTxids: [Data] = []
        /// Coins the wallet holds again.
        var restoredOutpoints: [Data] = []
    }

    private struct Answer: Equatable {
        /// What Rust makes of the round: 0 when it is stored.
        var rc: Int32
        var follows: Bool
        var removed: Set<Data>
    }

    private static func raw(_ txid: Data) -> FFIByteTuple32 {
        txid.withUnsafeBytes { $0.loadUnaligned(as: FFIByteTuple32.self) }
    }

    private static func rawOutpoint(_ key: Data) -> OutPointFFI {
        var entry = OutPointFFI()
        entry.txid = raw(Data(key.prefix(32)))
        entry.vout = Data(key.suffix(4)).withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) }
        return entry
    }

    @discardableResult
    private func follow(
        _ store: Store, _ fork: Fork, wallet: Data,
        change: (inout PersistenceCallbacks) -> Void = { _ in }
    ) -> Answer {
        var callbacks = store.handler.makeCallbacks()
        change(&callbacks)
        var declared = store.handler.makePersistenceCapabilities()
        var slots = store.handler.makePersistenceCallbacksExtension()
        let txids = fork.txids.map(Self.raw)
        let unconfirmed = fork.unconfirmedTxids.map(Self.raw)
        let restored = fork.restoredOutpoints.map(Self.rawOutpoint)
        var follows = false
        var removed = IdentifierArray()
        let rc = platform_wallet_test_host_chain_fork(
            &callbacks, &declared, &slots, Array(wallet), fork.height,
            txids, UInt(txids.count),
            unconfirmed, UInt(unconfirmed.count),
            restored, UInt(restored.count),
            &follows, &removed
        )
        defer { platform_wallet_identifier_array_free(&removed) }
        return Answer(
            rc: rc, follows: follows,
            removed: Set(UnsafeBufferPointer(start: removed.items, count: Int(removed.count)).map(hashData))
        )
    }

    private func gone(_ txids: Data...) -> Answer {
        Answer(rc: 0, follows: true, removed: Set(txids))
    }

    // MARK: - What is stored

    private func transaction(_ store: Store, _ byte: UInt8) throws -> PersistentTransaction? {
        let key = txid(byte)
        return try store.context.fetch(
            FetchDescriptor<PersistentTransaction>(predicate: #Predicate { $0.txid == key })
        ).first
    }

    private func coin(_ store: Store, _ byte: UInt8, _ vout: UInt32 = 0) throws -> PersistentTxo? {
        let key = outpoint(byte, vout)
        return try store.context.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.outpoint == key })
        ).first
    }

    private func height(_ store: Store, _ walletId: Data) throws -> UInt32 {
        try XCTUnwrap(store.context.fetch(
            FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == walletId })
        ).first).syncedHeight
    }

    private func paymentStatus(_ store: Store, _ byte: UInt8, owner: Data) throws -> DashPayPaymentStatus {
        let key = Seed.hex(txid(byte))
        return try XCTUnwrap(store.context.fetch(FetchDescriptor<PersistentDashpayPayment>(
            predicate: #Predicate { $0.txid == key && $0.ownerIdentityId == owner }
        )).first).status
    }

    private func short(_ data: Data?) -> String {
        data.map { $0.prefix(1).map { String(format: "%02x", $0) }.joined() + ":\($0.count)" } ?? "-"
    }

    /// Every row a fork can touch, one line each, without its timestamps.
    private func contents(_ store: Store) throws -> [String] {
        let context = store.context
        var lines: [String] = []
        for row in try context.fetch(FetchDescriptor<PersistentTransaction>()) {
            let wallets = row.involvedAccounts.map { short($0.wallet.walletId) }.sorted()
            lines.append("tx \(short(row.txid)) ctx \(row.context) at \(row.blockHeight) "
                + "\(short(row.blockHash)) \(row.blockTimestamp) \(row.blockPosition) "
                + "\(row.hasBlockPosition) of \(wallets) bytes \(row.transactionData.count)")
        }
        for row in try context.fetch(FetchDescriptor<PersistentTxo>()) {
            lines.append("coin \(short(row.outpoint)).\(row.vout) of \(short(row.walletId)) "
                + "at \(row.height) confirmed \(row.isConfirmed) locked \(row.isInstantLocked) "
                + "spent \(row.isSpent) by \(short(row.spendingTransaction?.txid)) "
                + "vin \(row.spendingInputIndex.map(String.init) ?? "-") "
                + "held \(short(row.supersededByTxid)) in \(short(row.transaction?.txid))")
        }
        for row in try context.fetch(FetchDescriptor<PersistentPendingInput>()) {
            lines.append("input \(short(row.outpoint)) by \(short(row.spendingTxid)) "
                + "link \(short(row.spendingTransaction?.txid)) of \(short(row.walletId)) "
                + "hold \(row.isSweptTombstone) \(row.winnerMinedHeight.map(String.init) ?? "-")")
        }
        for row in try context.fetch(FetchDescriptor<PersistentTransactionAccounting>()) {
            lines.append("accounting \(short(row.txid)) of \(short(row.walletId))")
        }
        for row in try context.fetch(FetchDescriptor<PersistentDashpayPayment>()) {
            lines.append("payment \(row.txid.prefix(2)) of \(short(row.ownerIdentityId)) "
                + "\(row.directionRaw) \(row.statusRaw)")
        }
        for row in try context.fetch(FetchDescriptor<PersistentWallet>()) {
            lines.append("wallet \(short(row.walletId)) synced \(row.syncedHeight)")
        }
        return lines.sorted()
    }

    /// The part of `contents` that belongs to one wallet.
    private func contents(_ store: Store, of wallet: Data) throws -> [String] {
        try contents(store).filter {
            $0.contains("of \(short(wallet))") || $0.hasPrefix("wallet \(short(wallet))")
        }
    }

    // MARK: - What Rust stores between forks

    /// One round of the wallet's account: a transaction, a coin it creates, and
    /// the InstantSend locks Rust sends after them.
    private func store(
        _ store: Store, wallet: Data, _ byte: UInt8, context: UInt32, height: UInt32,
        spends: [Data] = [], coin: Bool = true, vout: UInt32 = 0, locks: [Data] = []
    ) {
        store.handler.beginChangeset(walletId: wallet)
        put(
            store, wallet: wallet, byte, context: context, height: height, spends: spends,
            coin: coin, vout: vout
        )
        if !locks.isEmpty { XCTAssertEqual(sendLocks(store, wallet: wallet, locks), 0) }
        XCTAssertTrue(store.handler.endChangeset(walletId: wallet, success: true))
    }

    /// The record of `store`, inside whatever round is open.
    private func put(
        _ store: Store, wallet: Data, _ byte: UInt8, context: UInt32, height: UInt32,
        spends: [Data] = [], coin: Bool = true, vout: UInt32 = 0
    ) {
        let name = strdup("Standard")
        let address = strdup("yCoin")
        defer {
            free(name)
            free(address)
        }
        let bytes = Array(Seed.serialized(spends: spends))
        let inputs = spends.map(Self.rawOutpoint)
        bytes.withUnsafeBufferPointer { bytes in
            inputs.withUnsafeBufferPointer { inputs in
                var record = TransactionRecordFFI()
                record.txid = Self.raw(txid(byte))
                record.context = context
                record.block_height = height
                if height > 0 { record.block_hash = Self.raw(Data(repeating: 0x09, count: 32)) }
                record.tx_data = UnsafeMutablePointer(mutating: bytes.baseAddress)
                record.tx_data_len = UInt(bytes.count)
                record.input_outpoints = UnsafeMutablePointer(mutating: inputs.baseAddress)
                record.input_outpoints_count = UInt(inputs.count)

                var utxo = UtxoEntryFFI()
                utxo.outpoint.txid = Self.raw(txid(byte))
                utxo.outpoint.vout = vout
                utxo.amount = 1_000
                utxo.address = address
                utxo.height = height
                utxo.is_confirmed = context >= 2
                // As `record_new_utxos_ffi` sets it: false once it is mined.
                utxo.is_instantlocked = context == 1

                withUnsafeMutablePointer(to: &record) { record in
                    withUnsafeMutablePointer(to: &utxo) { utxo in
                        var account = AccountChangeSetFFI()
                        account.account_type_name = name
                        account.transactions = record
                        account.transactions_count = 1
                        account.utxos_added = utxo
                        account.utxos_added_count = coin ? 1 : 0
                        withUnsafeMutablePointer(to: &account) { account in
                            var changes = WalletChangeSetFFI()
                            changes.accounts = account
                            changes.accounts_count = 1
                            XCTAssertTrue(store.handler.persistWalletChangeset(
                                walletId: wallet, changeset: &changes
                            ))
                        }
                    }
                }
            }
        }
    }

    /// The C slot for InstantSend locks, inside whatever round is open.
    private func sendLocks(_ store: Store, wallet: Data, _ txids: [Data]) -> Int32 {
        guard let slot = store.handler.makePersistenceCallbacksExtension()
            .on_persist_wallet_changeset_instant_locks_fn
        else { return -99 }
        return slot(
            Unmanaged.passUnretained(store.handler).toOpaque(), Array(wallet),
            txids.map(Self.raw), UInt(txids.count)
        )
    }

    /// The context and height Rust reads for one wallet through the C callback.
    private func record(_ store: Store, _ byte: UInt8, for wallet: Data) throws -> [UInt32]? {
        try store.handler.coreTxRecord(walletId: wallet, txid: txid(byte)).map {
            XCTAssertFalse($0.transactionData.isEmpty, "the body is every wallet's")
            return [$0.context, $0.blockHeight]
        }
    }

    // MARK: - What a restart hands Rust

    private struct RestoredCoin: Equatable {
        var outpoint: Data
        var height: UInt32
        var confirmed: Bool
        var locked: Bool
        var parentContext: UInt32
        var parentHeight: UInt32
    }

    private struct RestoredWallet: Equatable {
        var synced: UInt32
        var processed: UInt32
        var coins: [RestoredCoin]
        var replayedSends: Int
        var payments: [String: UInt8]
    }

    private func restored(_ store: Store, _ wallet: Data) throws -> RestoredWallet {
        let (entries, count, errored) = store.handler.loadWalletList()
        XCTAssertFalse(errored)
        let first = try XCTUnwrap(entries)
        defer { store.handler.loadWalletListFree(entries: UnsafeRawPointer(first)) }
        let entry = try XCTUnwrap(
            UnsafeBufferPointer(start: first, count: count).first { hashData($0.wallet_id) == wallet }
        )
        var payments: [String: UInt8] = [:]
        for identity in UnsafeBufferPointer(start: entry.identities, count: Int(entry.identities_count)) {
            for row in UnsafeBufferPointer(start: identity.payments, count: Int(identity.payments_count)) {
                payments[String(cString: row.txid)] = row.status_raw
            }
        }
        return RestoredWallet(
            synced: entry.synced_height,
            processed: entry.last_processed_height,
            coins: UnsafeBufferPointer(start: entry.utxos, count: Int(entry.utxos_count)).map {
                RestoredCoin(
                    outpoint: PersistentTxo.makeOutpoint(txid: hashData($0.prev_txid), vout: $0.vout),
                    height: $0.height, confirmed: $0.is_confirmed, locked: $0.is_instantlocked,
                    parentContext: $0.parent_context, parentHeight: $0.parent_block_height
                )
            }.sorted { $0.outpoint.lexicographicallyPrecedes($1.outpoint) },
            replayedSends: Int(entry.unconfirmed_outgoing_tx_records_count),
            payments: payments
        )
    }

    private func temporaryStore() -> URL {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("chain-fork-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: folder) }
        return folder.appendingPathComponent("wallet.store")
    }

    // MARK: - After a restart

    /// A restart hands the wallet its coins without the transactions behind
    /// them, so a fork that follows it names none. The store finds the
    /// replaced blocks by height, and says what it removed.
    func testShouldFollowAForkThatNamesNothingAfterAReload() throws {
        let url = temporaryStore()
        let payer = Data(repeating: 0xD1, count: 32)
        try autoreleasepool {
            let before = try open(url)
            try seed(before) { seed in
                seed.wallet(walletA, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
                seed.transaction(txid(0x03), height: above, spends: [outpoint(0x01, 1)], of: [walletA])
                // Spent by the one that goes, by the one that stays, and by none.
                seed.coin(txid(0x01), 0, of: walletA, spentBy: txid(0x02))
                seed.coin(txid(0x01), 1, of: walletA, spentBy: txid(0x03))
                seed.coin(txid(0x01), 2, of: walletA)
                seed.coin(txid(0x02), of: walletA)
                seed.coin(txid(0x03), of: walletA, locked: true)
                let owner = seed.identity(payer, of: walletA)
                seed.payment(txid(0x02), owner: owner, .sent, .confirmed)
                seed.payment(txid(0x03), owner: owner, .sent, .confirmed)
            }
        }

        let store = try open(url)
        let truncation = Fork(height: fork)
        XCTAssertEqual(follow(store, truncation, wallet: walletA), gone(txid(0x02)))

        XCTAssertNil(try transaction(store, 0x02))
        XCTAssertNil(try coin(store, 0x02))
        let kept = try XCTUnwrap(transaction(store, 0x03))
        XCTAssertEqual(kept.context, TransactionContextType.instantSend.rawValue)
        XCTAssertEqual(kept.blockHeight, 0)
        XCTAssertNil(kept.blockHash)
        XCTAssertFalse(kept.hasBlockPosition)

        // What the wallet gets at the next launch: the coin nobody spent and
        // the locked one, but neither spent coin, with the heights of the fork.
        let wallet = RestoredWallet(
            synced: fork, processed: fork,
            coins: [
                RestoredCoin(
                    outpoint: outpoint(0x01, 2), height: 90, confirmed: true, locked: false,
                    parentContext: 2, parentHeight: 90
                ),
                RestoredCoin(
                    outpoint: outpoint(0x03), height: 0, confirmed: false, locked: true,
                    parentContext: 1, parentHeight: 0
                ),
            ],
            replayedSends: 0,
            payments: [Seed.hex(txid(0x02)): 0, Seed.hex(txid(0x03)): 1]
        )
        XCTAssertEqual(try restored(store, walletA), wallet)

        // The same fork again changes nothing more.
        let once = try contents(store)
        XCTAssertEqual(follow(store, truncation, wallet: walletA), gone())
        XCTAssertEqual(try contents(store), once)
        XCTAssertEqual(try restored(open(url), walletA), wallet)
    }

    // MARK: - What goes and what stays

    func testShouldKeepATransactionTheWalletKeptWithItsCoins() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
            seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            // The store itself knows of no lock.
            seed.coin(txid(0x02), of: walletA)
        }

        let truncation = Fork(height: fork, unconfirmedTxids: [txid(0x02)])
        XCTAssertEqual(follow(store, truncation, wallet: walletA), gone())

        let kept = try XCTUnwrap(transaction(store, 0x02))
        XCTAssertEqual(kept.context, TransactionContextType.instantSend.rawValue)
        XCTAssertEqual(kept.blockHeight, 0)
        let change = try XCTUnwrap(coin(store, 0x02))
        XCTAssertFalse(change.isConfirmed)
        XCTAssertTrue(change.isInstantLocked)
        XCTAssertEqual(change.height, 0)
        let input = try XCTUnwrap(coin(store, 0x01))
        XCTAssertTrue(input.isSpent)
        XCTAssertEqual(input.spendingTransaction?.txid, txid(0x02))
    }

    /// Rust names a lock only until the transaction is mined, so the store has
    /// to remember it for the fork.
    func testShouldRememberALockOnceTheTransactionIsMined() throws {
        let store = try open()
        try seed(store) { $0.wallet(walletA, synced: above) }
        self.store(store, wallet: walletA, 0x02, context: 1, height: 0)
        self.store(store, wallet: walletA, 0x02, context: 2, height: above)
        XCTAssertEqual(try transaction(store, 0x02)?.context, 2)

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())

        XCTAssertEqual(try transaction(store, 0x02)?.context, 1)
        XCTAssertEqual(try coin(store, 0x02)?.isInstantLocked, true)
    }

    /// No record shows a lock that comes after the block, or in one round with
    /// it. A fork that names nothing then finds only the coin's mark.
    func testShouldKeepATransactionLockedAfterItsBlockOrInOneRoundWithIt() throws {
        for lockedLater in [true, false] {
            let store = try open()
            try seed(store) { $0.wallet(walletA, synced: above) }
            if lockedLater {
                self.store(store, wallet: walletA, 0x02, context: 2, height: above)
                XCTAssertEqual(try coin(store, 0x02)?.isInstantLocked, false)
                store.handler.beginChangeset(walletId: walletA)
                XCTAssertEqual(sendLocks(store, wallet: walletA, [txid(0x02)]), 0)
                XCTAssertTrue(store.handler.endChangeset(walletId: walletA, success: true))
            } else {
                self.store(
                    store, wallet: walletA, 0x02, context: 2, height: above, locks: [txid(0x02)]
                )
            }
            XCTAssertEqual(try transaction(store, 0x02)?.context, 2, "a mined one keeps its block")
            XCTAssertEqual(try coin(store, 0x02)?.isInstantLocked, true)

            XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())

            XCTAssertEqual(try transaction(store, 0x02)?.context, 1, "locked later: \(lockedLater)")
            XCTAssertEqual(try coin(store, 0x02)?.isConfirmed, false)
        }
    }

    func testShouldMarkOnlyTheWalletsOwnCoinsOfALockedTransaction() throws {
        let store = try open()
        try seedShared(store)
        store.handler.beginChangeset(walletId: walletA)
        // One the store does not have, and one it has.
        XCTAssertEqual(sendLocks(store, wallet: walletA, [txid(0x7F), txid(0x02)]), 0)
        XCTAssertTrue(store.handler.endChangeset(walletId: walletA, success: true))
        XCTAssertEqual(try coin(store, 0x02, 0)?.isInstantLocked, true)
        XCTAssertEqual(try coin(store, 0x02, 1)?.isInstantLocked, false)
        XCTAssertEqual(try coin(store, 0x01)?.isInstantLocked, false)
    }

    func testShouldFailTheRoundWhenALockCannotBeStored() throws {
        let store = try open(
            fetcher: FetchFaultInjector(faulting: PersistentTransaction.self, faultLimit: 1)
        )
        try seedShared(store)
        store.handler.beginChangeset(walletId: walletA)
        XCTAssertEqual(sendLocks(store, wallet: walletA, [txid(0x02)]), 1)
        XCTAssertFalse(store.handler.endChangeset(walletId: walletA, success: false))
    }

    /// Such a transaction can have no output of the wallet's own, so its lock
    /// is all the store has.
    func testShouldKeepATransactionThatFundsALockedAssetLock() throws {
        for (status, stays) in [(1, false), (2, true), (4, true)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
                seed.assetLock(fundedBy: txid(0x02), statusRaw: status, of: walletA)
            }

            follow(store, Fork(height: fork), wallet: walletA)

            XCTAssertEqual(try transaction(store, 0x02)?.context, stays ? 1 : nil, "status \(status)")
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true, "status \(status)")
        }
    }

    /// The wallet has the coins back that it spent, so its word comes first.
    func testShouldRemoveANamedTransactionEvenIfTheStoreKnowsItsLock() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
            seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x02), of: walletA, locked: true)
        }

        let answer = follow(
            store,
            Fork(
                height: fork, txids: [txid(0x02), txid(0x7F)], restoredOutpoints: [outpoint(0x01)]
            ),
            wallet: walletA
        )

        // One the store never had is named all the same.
        XCTAssertEqual(answer, gone(txid(0x02), txid(0x7F)))
        XCTAssertNil(try transaction(store, 0x02))
        XCTAssertNil(try coin(store, 0x02))
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
    }

    /// A stub row has no height of its own: only its coin says which block it
    /// is in.
    func testShouldFindAReplacedTransactionByTheHeightOfItsCoin() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            let stub = seed.transaction(txid(0x02), height: 0, of: [])
            stub.transactionData = Data()
            let coin = seed.coin(txid(0x02), of: walletA)
            coin.height = above
            coin.isConfirmed = true
            // Its own transaction says this one is in a block the fork keeps.
            seed.transaction(txid(0x03), height: 95, of: [walletA])
            seed.coin(txid(0x03), of: walletA).height = above
        }

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone(txid(0x02)))
        XCTAssertNil(try coin(store, 0x02))
        XCTAssertNotNil(try coin(store, 0x03))
    }

    // MARK: - Spent coins

    func testShouldUnspendOnlyTheCoinsTheWalletHasBack() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            let spends = [outpoint(0x01, 0), outpoint(0x01, 1)]
            seed.transaction(txid(0x02), height: above, spends: spends, of: [walletA])
            // Dropped before it was mined, so its spend was only a link.
            seed.transaction(txid(0x04), height: 0, context: 1, spends: [outpoint(0x01, 2)], of: [walletA])
            seed.coin(txid(0x01), 0, of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x01), 1, of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x01), 2, of: walletA, spentBy: txid(0x04))
            // Spent by a transaction the store never had.
            seed.coin(txid(0x01), 3, of: walletA, isSpent: true)
        }
        XCTAssertEqual(try coin(store, 0x01, 2)?.isSpent, false)

        follow(
            store,
            Fork(
                height: fork, txids: [txid(0x02), txid(0x04)], restoredOutpoints: [outpoint(0x01, 0)]
            ),
            wallet: walletA
        )

        for vout: UInt32 in 0..<4 {
            let coin = try XCTUnwrap(coin(store, 0x01, vout))
            XCTAssertEqual(coin.isSpent, vout != 0, "output \(vout)")
            XCTAssertNil(coin.spendingTransaction, "output \(vout)")
            XCTAssertNil(coin.spendingInputIndex, "output \(vout)")
        }
        XCTAssertEqual(try restored(store, walletA).coins.map(\.outpoint), [outpoint(0x01, 0)])
    }

    /// The wallet can have forgotten a settled spender, the store has not. An
    /// unconfirmed one can be dead for long, and holds nothing.
    func testShouldKeepACoinSpentThatASettledTransactionStillSpends() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x01), height: 80, of: [walletA])
            // Linked to its coin with its bytes never stored, claiming one by
            // its bytes alone, and unconfirmed.
            seed.transaction(txid(0x05), height: 90, of: [walletA]).transactionData = Data()
            seed.transaction(txid(0x06), height: 0, context: 1, spends: [outpoint(0x01, 1)], of: [walletA])
            seed.transaction(txid(0x07), height: 0, context: 0, spends: [outpoint(0x01, 2)], of: [walletA])
            seed.transaction(
                txid(0x02), height: above, spends: [outpoint(0x01, 1), outpoint(0x01, 2)], of: [walletA]
            )
            seed.coin(txid(0x01), 0, of: walletA, spentBy: txid(0x05))
            seed.coin(txid(0x01), 1, of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x01), 2, of: walletA, spentBy: txid(0x02))
        }

        follow(
            store,
            Fork(
                height: fork, txids: [txid(0x02)], restoredOutpoints: (0..<3).map { outpoint(0x01, $0) }
            ),
            wallet: walletA
        )

        XCTAssertEqual(try coin(store, 0x01, 0)?.isSpent, true, "a linked spender keeps it")
        XCTAssertEqual(try coin(store, 0x01, 0)?.spendingTransaction?.txid, txid(0x05))
        XCTAssertEqual(try coin(store, 0x01, 1)?.isSpent, true, "so does one the coin does not link")
        XCTAssertEqual(try coin(store, 0x01, 2)?.isSpent, false, "an unconfirmed one does not")
    }

    /// The wallet often never sees such a transaction again, so its row stays in
    /// the mempool while the asset lock says that its inputs are gone.
    func testShouldKeepACoinSpentThatFundedALockedAssetLock() throws {
        for (status, spent) in [(1, false), (2, true)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.transaction(txid(0x01), height: 80, of: [walletA])
                seed.transaction(txid(0x03), height: 0, spends: [outpoint(0x01)], of: [walletA])
                seed.assetLock(fundedBy: txid(0x03), statusRaw: status, of: walletA)
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            }

            follow(
                store,
                Fork(height: fork, txids: [txid(0x02)], restoredOutpoints: [outpoint(0x01)]),
                wallet: walletA
            )

            XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent, "status \(status)")
        }
    }

    /// The parent goes back to the mempool, its locked child stays. The coin
    /// between them is gone until the parent is mined again, and must come
    /// back spent.
    func testShouldKeepTheClaimOfAKeptTransactionOnACoinThatIsMinedAgain() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x02), height: above, of: [walletA])
            seed.transaction(txid(0x03), height: above, spends: [outpoint(0x02)], of: [walletA])
            seed.coin(txid(0x02), of: walletA, spentBy: txid(0x03))
            seed.coin(txid(0x03), of: walletA, locked: true)
        }

        let truncation = Fork(
            height: fork, txids: [txid(0x02)], unconfirmedTxids: [txid(0x03)]
        )
        XCTAssertEqual(follow(store, truncation, wallet: walletA), gone(txid(0x02)))
        XCTAssertNil(try coin(store, 0x02))
        let once = try contents(store)
        follow(store, truncation, wallet: walletA)
        XCTAssertEqual(try contents(store), once, "a second time changes nothing more")

        self.store(store, wallet: walletA, 0x02, context: 2, height: above + 1)
        XCTAssertEqual(try coin(store, 0x02)?.spendingTransaction?.txid, txid(0x03))
        XCTAssertEqual(try restored(store, walletA).replayedSends, 1, "the child is replayed over it")

        self.store(
            store, wallet: walletA, 0x03, context: 2, height: above + 1, spends: [outpoint(0x02)]
        )
        XCTAssertEqual(try coin(store, 0x02)?.isSpent, true)
    }

    func testShouldStoreATransactionOnceWhenItIsMinedAgain() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA])
            seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x02), of: walletA)
        }
        follow(
            store,
            Fork(height: fork, txids: [txid(0x02)], restoredOutpoints: [outpoint(0x01)]),
            wallet: walletA
        )

        self.store(
            store, wallet: walletA, 0x02, context: 2, height: above + 2, spends: [outpoint(0x01)]
        )

        XCTAssertEqual(try store.context.fetchCount(FetchDescriptor<PersistentTransaction>()), 2)
        XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, above + 2)
        XCTAssertEqual(try coin(store, 0x02)?.height, above + 2)
        XCTAssertEqual(try coin(store, 0x02)?.isSpent, false)
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
        XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x02))
    }

    // MARK: - Sweep holds

    func testShouldDropOnlyTheHoldsOfTransactionsThatWent() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.wallet(walletB, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, of: [walletA])
            // Holds on coins that were never funded: for the one that goes, for
            // one the store does not record, and another wallet's.
            seed.tombstone(outpoint(0x61), winner: txid(0x02), of: walletA, minedAt: above)
            seed.tombstone(outpoint(0x62), winner: txid(0x71), of: walletA, minedAt: above)
            seed.tombstone(outpoint(0x63), winner: txid(0x72), of: walletA)
            seed.tombstone(outpoint(0x64), winner: txid(0x02), of: walletB, minedAt: above)
            // And one the wallet says is free.
            seed.tombstone(outpoint(0x65), winner: txid(0x71), of: walletA, minedAt: 90)
            seed.coin(txid(0x01), 0, of: walletA, isSpent: true).supersededByTxid = txid(0x02)
            seed.coin(txid(0x01), 1, of: walletA, isSpent: true).supersededByTxid = txid(0x71)
        }

        follow(
            store, Fork(height: fork, restoredOutpoints: [outpoint(0x65)]), wallet: walletA
        )

        let holds = try store.context.fetch(FetchDescriptor<PersistentPendingInput>())
        XCTAssertEqual(
            Set(holds.map(\.outpoint)), [outpoint(0x62), outpoint(0x63), outpoint(0x64)]
        )
        // A coin that is there stays spent: only the wallet can give it back.
        XCTAssertEqual(try coin(store, 0x01, 0)?.isSpent, true)
        XCTAssertNil(try coin(store, 0x01, 0)?.supersededByTxid)
        XCTAssertEqual(try coin(store, 0x01, 1)?.isSpent, true)
        XCTAssertEqual(try coin(store, 0x01, 1)?.supersededByTxid, txid(0x71))
    }

    // MARK: - Payments

    func testShouldMakeOnlySentPaymentsOfRemovedTransactionsPendingAgain() throws {
        let store = try open()
        let ours = Data(repeating: 0xD1, count: 32)
        let theirs = Data(repeating: 0xD2, count: 32)
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.wallet(walletB, synced: above)
            for byte: UInt8 in 0x02...0x05 {
                seed.transaction(txid(byte), height: byte == 0x05 ? 90 : above, of: [walletA])
            }
            let owner = seed.identity(ours, of: walletA)
            seed.payment(txid(0x02), owner: owner, .sent, .confirmed)
            seed.payment(txid(0x03), owner: owner, .sent, .failed)
            seed.payment(txid(0x04), owner: owner, .received, .confirmed)
            seed.payment(txid(0x05), owner: owner, .sent, .confirmed)
            // Named by the wallet, and not in the store.
            seed.payment(txid(0x7F), owner: owner, .sent, .confirmed)
            seed.payment(txid(0x02), owner: seed.identity(theirs, of: walletB), .sent, .confirmed)
        }

        follow(store, Fork(height: fork, txids: [txid(0x7F)]), wallet: walletA)

        XCTAssertEqual(try paymentStatus(store, 0x02, owner: ours), .pending)
        XCTAssertEqual(try paymentStatus(store, 0x03, owner: ours), .failed)
        XCTAssertEqual(try paymentStatus(store, 0x04, owner: ours), .confirmed)
        XCTAssertEqual(try paymentStatus(store, 0x05, owner: ours), .confirmed)
        XCTAssertEqual(try paymentStatus(store, 0x7F, owner: ours), .pending)
        XCTAssertEqual(try paymentStatus(store, 0x02, owner: theirs), .confirmed)
        XCTAssertEqual(try restored(store, walletA).payments[Seed.hex(txid(0x02))], 0)
    }

    // MARK: - Heights

    func testShouldLowerTheStoredHeightToTheForkAndNeverRaiseIt() throws {
        for (stored, after) in [(above, fork), (fork, fork), (40, 40), (0, 0)] as [(UInt32, UInt32)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: stored)
                seed.wallet(walletB, synced: above)
            }
            XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())
            XCTAssertEqual(try height(store, walletA), after, "stored \(stored)")
            XCTAssertEqual(try height(store, walletB), above, "stored \(stored)")
        }
    }

    /// The scan that goes on from the fork watches every contact the DashPay
    /// backfill record covers, so the record stays true.
    func testShouldKeepTheDashPayBackfillRecordOfAWalletThatForks() throws {
        let covered = Data(repeating: 0x07, count: DashPayBackfillCoverSet.entrySize)
        let store = try open()
        try seed(store) { seed in
            let wallet = seed.wallet(walletA, synced: above)
            wallet.dashpayBackfillFloor = 40
            wallet.dashpayBackfillRewoundFrom = above
            wallet.dashpayBackfillCovered = covered
        }
        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())
        XCTAssertEqual(try height(store, walletA), fork)
        let wallet = try XCTUnwrap(store.context.fetch(FetchDescriptor<PersistentWallet>()).first)
        XCTAssertEqual(wallet.dashpayBackfillFloor, 40)
        XCTAssertEqual(wallet.dashpayBackfillRewoundFrom, above)
        XCTAssertEqual(wallet.dashpayBackfillCovered, covered)
    }

    // MARK: - Shared transactions

    /// `walletA` pays `walletB` at a height the fork replaced: one row with a
    /// coin, an involvement and an accounting of each.
    private func seedShared(_ store: Store, locked: Bool = false, syncedB: UInt32? = nil) throws {
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.wallet(walletB, synced: syncedB ?? above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA, walletB])
            seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            seed.coin(txid(0x02), 0, of: walletA, locked: locked)
            seed.coin(txid(0x02), 1, of: walletB, locked: locked)
            seed.pending(outpoint(0x60), spentBy: txid(0x02), of: walletA)
            seed.pending(outpoint(0x60), spentBy: txid(0x02), of: walletB)
        }
    }

    func testShouldTakeOnlyTheForkingWalletsPartOfASharedTransaction() throws {
        let store = try open()
        try seedShared(store)
        let others = try contents(store, of: walletB).filter { !$0.hasPrefix("tx") }

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone(txid(0x02)))

        XCTAssertNil(try coin(store, 0x02, 0))
        let row = try XCTUnwrap(transaction(store, 0x02), "the other wallet still has a part in it")
        XCTAssertEqual(row.involvedAccounts.map(\.wallet.walletId), [walletB])
        XCTAssertEqual(row.walletAccounting.map(\.walletId), [walletB])
        XCTAssertEqual(row.pendingInputs.map(\.walletId), [walletB])
        XCTAssertEqual(row.blockHeight, above, "the height the other wallet will find it by")
        XCTAssertEqual(try contents(store, of: walletB).filter { !$0.hasPrefix("tx") }, others)
        let once = try contents(store)
        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())
        XCTAssertEqual(try contents(store), once)

        // The row goes with the last part.
        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletB), gone(txid(0x02)))
        XCTAssertNil(try transaction(store, 0x02))
        XCTAssertNil(try coin(store, 0x02, 1))
        XCTAssertEqual(try store.context.fetchCount(FetchDescriptor<PersistentPendingInput>()), 0)
    }

    func testShouldKeepASharedLockedTransactionForEachWalletInItsOwnRound() throws {
        let store = try open()
        try seedShared(store, locked: true)

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())
        XCTAssertEqual(try coin(store, 0x02, 0)?.isConfirmed, false)
        XCTAssertEqual(try coin(store, 0x02, 1)?.isConfirmed, true, "not this wallet's coin")

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletB), gone())
        XCTAssertEqual(try coin(store, 0x02, 1)?.isConfirmed, false)
        XCTAssertEqual(try coin(store, 0x02, 1)?.height, 0)
        XCTAssertEqual(try transaction(store, 0x02)?.context, 1)
    }

    /// A wallet that has not scanned the replaced blocks gets no fork, so
    /// nothing later would take the block off the row the two share, and it
    /// would confirm the transaction to whoever reads it.
    func testShouldTakeTheBlockOffASharedRowWhenNoOtherWalletWill() throws {
        for (locked, context) in [(false, UInt32(0)), (true, UInt32(1))] {
            let store = try open()
            try seedShared(store, locked: locked, syncedB: fork)

            follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletA)

            let row = try XCTUnwrap(transaction(store, 0x02))
            XCTAssertEqual(row.context, context)
            XCTAssertEqual(row.blockHeight, 0)
            XCTAssertNil(row.blockHash)
        }
    }

    /// The row keeps the replaced block for the wallet that has yet to follow.
    /// To the other it would confirm a payment the fork just made pending.
    func testShouldShowTheReplacedBlockOnlyToTheWalletThatHasYetToFollow() throws {
        for (locked, context) in [(false, UInt32(0)), (true, 1)] {
            let store = try open()
            try seedShared(store, locked: locked)
            XCTAssertEqual(try record(store, 0x02, for: walletA), [2, above])

            // Named, so it goes for this wallet even if it is locked.
            follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletA)

            XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, above)
            XCTAssertEqual(try record(store, 0x02, for: walletA), [context, 0])
            XCTAssertEqual(try record(store, 0x02, for: walletB), [2, above])
        }
    }

    /// The record the wallet sees next replaces the block on the shared row, and
    /// the wallet that has yet to follow finds the transaction by its coin.
    func testShouldTakeTheNextRecordOfATransactionAsEvidenceAgain() throws {
        let store = try open()
        try seedShared(store)
        follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletA)

        self.store(store, wallet: walletA, 0x02, context: 0, height: 0, spends: [outpoint(0x01)])
        XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, 0)
        XCTAssertEqual(try record(store, 0x02, for: walletA), [0, 0])
        XCTAssertEqual(try coin(store, 0x02, 1)?.height, above, "the other wallet's coin is not touched")

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletB), gone(txid(0x02)))
        XCTAssertNil(try coin(store, 0x02, 1))
        XCTAssertNotNil(try coin(store, 0x02, 0), "the first wallet has a part in it again")

        self.store(
            store, wallet: walletA, 0x02, context: 2, height: above + 1, spends: [outpoint(0x01)]
        )
        XCTAssertEqual(try record(store, 0x02, for: walletA), [2, above + 1])
    }

    /// Another wallet keeps the replaced block of a spender on the shared row,
    /// for good if its own fork round failed. A later fork that hands the coin
    /// back must not take that block for one it keeps. A lock does count.
    func testShouldNotLetABlockAnotherWalletKeepsHoldACoinSpent() throws {
        for (locked, spent) in [(false, false), (true, true)] {
            let store = try open()
            try seedShared(store, locked: locked)
            follow(
                store,
                Fork(height: fork, txids: [txid(0x02)], restoredOutpoints: [outpoint(0x01)]),
                wallet: walletA
            )
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
            self.store(store, wallet: walletA, 0x03, context: 2, height: 112, spends: [outpoint(0x01)])
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)

            follow(
                store,
                Fork(height: 110, txids: [txid(0x03)], restoredOutpoints: [outpoint(0x01)]),
                wallet: walletA
            )

            XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, above, "kept for the other wallet")
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent, "locked \(locked)")
        }
    }

    /// The counterpart: the wallet recorded the spender itself and the fork
    /// keeps its block. The coin links another spender, so only the row says it.
    func testShouldKeepACoinSpentByASharedTransactionTheWalletHasAPartIn() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: 112)
            seed.wallet(walletB, synced: 112)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA, walletB])
            seed.transaction(txid(0x03), height: 112, spends: [outpoint(0x01)], of: [walletA])
            seed.coin(txid(0x01), of: walletA, spentBy: txid(0x03))
            seed.coin(txid(0x02), 1, of: walletB)
        }

        follow(
            store,
            Fork(height: 110, txids: [txid(0x03)], restoredOutpoints: [outpoint(0x01)]),
            wallet: walletA
        )

        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
    }

    /// No fork replaces a chain-locked block, so it says the same to every wallet.
    func testShouldTakeAChainLockedBlockAsEvidenceForEveryWallet() throws {
        for (context, spent) in [(UInt32(2), false), (3, true)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 112)
                seed.wallet(walletB, synced: 112)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(
                    txid(0x02), height: above, context: context, spends: [outpoint(0x01)], of: [walletB]
                )
                seed.transaction(txid(0x03), height: 112, spends: [outpoint(0x01)], of: [walletA])
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x03))
            }
            XCTAssertEqual(try record(store, 0x02, for: walletA), spent ? [3, above] : [0, 0])

            follow(
                store,
                Fork(height: 110, txids: [txid(0x03)], restoredOutpoints: [outpoint(0x01)]),
                wallet: walletA
            )

            XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent, "context \(context)")
        }
    }

    /// Rust frees a coin that was never funded here. The hold's winner is in a
    /// block only for the wallet that recorded it.
    func testShouldReleaseAHoldWhoseWinnerIsMinedForAnotherWalletAlone() throws {
        for (parts, held) in [([walletB], false), ([walletA, walletB], true)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x61)], of: parts)
                seed.pending(outpoint(0x61), spentBy: txid(0x02), of: walletB)
                seed.tombstone(outpoint(0x61), winner: txid(0x02), of: walletA, minedAt: above)
            }

            release(store, outpoint(0x61), wallet: walletA)

            let holds = try store.context.fetch(FetchDescriptor<PersistentPendingInput>())
                .filter(\.isSweptTombstone)
            XCTAssertEqual(!holds.isEmpty, held, "\(parts.count) wallets")

            // The coin arrives as Rust released it.
            self.store(store, wallet: walletA, 0x61, context: 2, height: above + 1)
            XCTAssertEqual(try coin(store, 0x61)?.isSpent, held, "\(parts.count) wallets")
        }
    }

    /// A coin can arrive after another wallet recorded its spend. The block of
    /// that record is not this wallet's to believe, its lock is, and this
    /// wallet's own record settles it either way.
    func testShouldNotSpendAnArrivingCoinOnAnotherWalletsBlock() throws {
        for locked in [false, true] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletB])
                seed.coin(txid(0x02), 1, of: walletB, locked: locked)
                seed.pending(outpoint(0x01), spentBy: txid(0x02), of: walletB)
            }

            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)

            XCTAssertEqual(try coin(store, 0x01)?.isSpent, locked)
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, locked ? txid(0x02) : nil)
            XCTAssertEqual(
                try store.context.fetchCount(FetchDescriptor<PersistentPendingInput>()), locked ? 0 : 1,
                "the other wallet keeps a claim that is not adopted"
            )

            self.store(
                store, wallet: walletA, 0x02, context: 2, height: above, spends: [outpoint(0x01)],
                coin: false
            )
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x02))
        }
    }

    /// A finished asset lock is often the only sign of its funding transaction's
    /// lock, and the row stays at mempool for good. Rust answers a locked record
    /// with a miss, so the row must go back as it is stored, with its body.
    func testShouldHandBackAMempoolRecordWithItsBodyWhateverItsLock() throws {
        for (stored, finished, coinLocked) in [
            (UInt32(0), true, false), (0, false, true), (0, false, false), (1, true, false),
        ] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(
                    txid(0x02), height: 0, context: stored, spends: [outpoint(0x01)], of: [walletA]
                )
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
                seed.coin(txid(0x02), of: walletA, locked: coinLocked)
                if finished { seed.assetLock(fundedBy: txid(0x02), statusRaw: 2, of: walletA) }
            }

            let read = try XCTUnwrap(readRecord(store, 0x02, for: walletA))

            XCTAssertEqual(read.context, stored, "finished \(finished), coin locked \(coinLocked)")
            XCTAssertEqual(read.bytes, Seed.serialized(spends: [outpoint(0x01)]))
        }
    }

    /// What the C slot hands Rust for a transaction, `nil` when it finds none.
    private func readRecord(
        _ store: Store, _ byte: UInt8, for wallet: Data
    ) throws -> (context: UInt32, bytes: Data)? {
        let callbacks = store.handler.makeCallbacks()
        let read = try XCTUnwrap(callbacks.on_get_core_tx_record_fn)
        let free = try XCTUnwrap(callbacks.on_get_core_tx_record_free_fn)
        var kind: UInt8 = 0
        var height: UInt32 = 0
        var hash = [UInt8](repeating: 0, count: 32)
        var time: UInt32 = 0
        var bytes: UnsafePointer<UInt8>?
        var count: UInt = 0
        var found = false
        XCTAssertEqual(read(
            callbacks.context, Array(wallet), Array(txid(byte)),
            &kind, &height, &hash, &time, &bytes, &count, &found
        ), 0)
        guard found, let bytes else { return nil }
        defer { free(callbacks.context, bytes, count) }
        return (UInt32(kind), Data(bytes: bytes, count: Int(count)))
    }

    /// The coin goes with its replaced block, while the transaction that spends
    /// it stays. That leaves a claim of every wallet that recorded the spender,
    /// and of no other: tagged with one that did not, another wallet's block
    /// would spend the coin when it is mined again.
    func testShouldLeaveAClaimOnAGoneCoinToAWalletThatRecordedItsSpender() throws {
        for (mine, other, shared) in [
            (walletA, walletB, false), (walletA, walletB, true), (walletB, walletA, true),
        ] {
            let parts = shared ? [mine, other] : [other]
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: above, of: [mine])
                // In a block the fork keeps for a wallet that recorded it.
                seed.transaction(txid(0x02), height: fork, spends: [outpoint(0x01)], of: parts)
                seed.coin(txid(0x01), of: mine, spentBy: txid(0x02), isSpent: shared)
                seed.coin(txid(0x02), 1, of: other)
            }

            follow(store, Fork(height: fork, txids: [txid(0x01)]), wallet: mine)

            XCTAssertNil(try coin(store, 0x01))
            XCTAssertEqual(try claims(store).map(\.walletId).sorted(by: before), shared ? [walletA, walletB] : [other])

            self.store(store, wallet: mine, 0x01, context: 2, height: above + 1)
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, shared, "\(parts.count) wallets")

            // Its own record settles it either way.
            self.store(
                store, wallet: mine, 0x02, context: 2, height: above + 1, spends: [outpoint(0x01)],
                coin: false
            )
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
            XCTAssertEqual(
                try claims(store).count, shared ? 0 : 1, "another wallet's claim is not this one's to erase"
            )

            // The coin goes once more. By now both recorded the spender, and one
            // claim is there already.
            follow(
                store, Fork(height: fork, txids: [txid(0x01)], unconfirmedTxids: [txid(0x02)]), wallet: mine
            )
            XCTAssertEqual(try claims(store).map(\.walletId).sorted(by: before), [walletA, walletB])
        }
    }

    private func before(_ one: Data, _ other: Data) -> Bool { one.lexicographicallyPrecedes(other) }

    /// The accounting backfill writes a row for every stored transaction that
    /// links a coin of the wallet, so such a row does not say who recorded it.
    func testShouldNotTakeAnAccountingRowForTheWalletsOwnRecord() throws {
        for (parts, spent) in [([walletB], false), ([walletA, walletB], true)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: parts)
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            }
            let slots = store.handler.makePersistenceCallbacksExtension()
            let account = try XCTUnwrap(slots.on_persist_transaction_accounting_fn)
            var row = TransactionAccountingFFI()
            row.txid = Self.raw(txid(0x02))
            store.handler.beginChangeset(walletId: walletA)
            XCTAssertEqual(
                account(Unmanaged.passUnretained(store.handler).toOpaque(), Array(walletA), &row, 1), 0
            )
            XCTAssertTrue(store.handler.endChangeset(walletId: walletA, success: true))
            XCTAssertEqual(
                try transaction(store, 0x02)?.walletAccounting.contains { $0.walletId == walletA }, true
            )

            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)

            XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent, "\(parts.count) wallets")
        }
    }

    /// A sweep holds a coin that has yet to arrive for its own wallet only,
    /// however final its winner is.
    func testShouldHoldAnArrivingCoinOnlyForASweepOfItsOwnWallet() throws {
        for (holder, spent) in [(walletA, true), (walletB, false)] {
            for minedAt in [above, nil] {
                let store = try open()
                try seed(store) { seed in
                    seed.wallet(walletA, synced: 95)
                    seed.wallet(walletB, synced: above)
                    seed.transaction(txid(0x02), height: above, context: 3, of: [walletA, walletB])
                    seed.tombstone(outpoint(0x01), winner: txid(0x02), of: holder, minedAt: minedAt)
                }

                self.store(store, wallet: walletA, 0x01, context: 2, height: 90)

                XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent)
                XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, spent ? txid(0x02) : nil)
                XCTAssertEqual(try claims(store).count, spent ? 0 : 1, "the other wallet keeps its hold")
            }
        }
    }

    /// The first wallet has yet to reach the block another one recorded, so no
    /// fork of its own comes to undo that spend.
    func testShouldNotSpendTheCoinOfAWalletThatHasYetToReachTheBlock() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: 95)
            seed.wallet(walletB, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.coin(txid(0x01), of: walletA)
        }

        self.store(
            store, wallet: walletB, 0x02, context: 2, height: above, spends: [outpoint(0x01)], vout: 1
        )
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
        XCTAssertEqual(try restored(store, walletA).coins.map(\.outpoint), [outpoint(0x01)])

        follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletB)
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
        let row = try XCTUnwrap(transaction(store, 0x02))
        XCTAssertEqual([row.context, row.blockHeight], [0, 0])

        // Its own record settles it.
        self.store(
            store, wallet: walletA, 0x02, context: 2, height: above, spends: [outpoint(0x01)], coin: false
        )
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
    }

    /// A record the store took late can bring back a block the first wallet has
    /// already left. It must not spend the coin again, and the block goes with
    /// the wallet that recorded it, however far the first one is by then.
    func testShouldNotSpendACoinAgainOnALateRecordOfAnotherWallet() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above + 2)
            seed.wallet(walletB, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.coin(txid(0x01), of: walletA)
        }

        self.store(
            store, wallet: walletB, 0x02, context: 2, height: above, spends: [outpoint(0x01)], vout: 1
        )
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)

        follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletB)
        XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, 0)
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
    }

    /// The wallet's own fork leaves a transaction it never recorded alone. It
    /// says nothing about the coin, which only another wallet's record links.
    func testShouldNotSpendACoinInAForkOverATransactionOnlyAnotherWalletRecorded() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above + 1)
            seed.wallet(walletB, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.coin(txid(0x01), of: walletA)
        }
        self.store(
            store, wallet: walletB, 0x02, context: 2, height: above, spends: [outpoint(0x01)], vout: 1
        )

        XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())

        XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
        XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, above, "the other wallet finds it by this")
    }

    /// The link names what spent the coin, and refuses to release it while that
    /// is settled. A block only another wallet recorded settles nothing here, so
    /// it must not hold the link against the spender this wallet saw mined.
    func testShouldLinkACoinToTheSpenderItsOwnWalletSawMined() throws {
        for (parts, spender) in [([walletB], UInt8(0x03)), ([walletA, walletB], 0x02)] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: parts)
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02), isSpent: false)
            }

            self.store(
                store, wallet: walletA, 0x03, context: 2, height: above, spends: [outpoint(0x01)],
                coin: false
            )
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(spender))

            release(store, outpoint(0x01), wallet: walletA)
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true, "\(parts.count) wallets")
        }
    }

    /// The wallet hands its coin back while the row links it to a spender.
    /// Only a block the wallet recorded, a chain-locked one or a lock refuses.
    func testShouldTakeACoinBackFromASpenderOnlyAnotherWalletRecorded() throws {
        for (parts, context, locked, spent) in [
            ([walletB], UInt32(2), false, false),
            ([walletB], 2, true, true),
            ([walletB], 3, false, true),
            ([walletA, walletB], 2, false, true),
        ] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: above)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(
                    txid(0x02), height: above, context: context, spends: [outpoint(0x01)], of: parts
                )
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02), isSpent: true)
                seed.coin(txid(0x02), 1, of: walletB, locked: locked)
            }

            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)

            XCTAssertEqual(
                try coin(store, 0x01)?.isSpent, spent,
                "\(parts.count) wallets, context \(context), locked \(locked)"
            )
        }
    }

    /// The other wallet recorded the spend too, but its sync height is not that
    /// far yet. The block goes, and the spend is a link again.
    func testShouldUnmarkTheCoinsOfTheOthersWhenASharedRowLosesItsBlock() throws {
        for locked in [false, true] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(
                    txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletA, walletB]
                )
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
                // The only mark of the lock is a coin that goes.
                seed.coin(txid(0x02), 1, of: walletB, locked: locked)
            }

            follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletB)

            let row = try XCTUnwrap(transaction(store, 0x02))
            XCTAssertEqual([row.context, row.blockHeight], [locked ? 1 : 0, 0])
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, locked)
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x02))
        }
    }

    /// Another wallet's sweep holds nothing here, however final the winner is and
    /// whoever recorded it. The coin only loses the link to a row that goes.
    func testShouldNotHoldAnotherWalletsCoinWhateverTheWinner() throws {
        for (parts, context) in [
            ([walletB], UInt32(1)), ([walletB], 2), ([walletB], 3), ([walletA, walletB], 2), ([], 0),
        ] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.transaction(txid(0x02), height: 0, spends: [outpoint(0x01)], of: [walletB])
                if !parts.isEmpty {
                    seed.transaction(
                        txid(0x03), height: context >= 2 ? above : 0, context: context,
                        spends: [outpoint(0x01)], of: parts
                    )
                }
                seed.coin(txid(0x01), of: walletA, spentBy: txid(0x02))
            }

            sweep(
                store, txid(0x02), winner: txid(0x03), wallet: walletB,
                minedAt: context >= 2 ? above : nil
            )

            XCTAssertNil(try transaction(store, 0x02))
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false, "\(parts.count) wallets, \(context)")
            XCTAssertNil(try coin(store, 0x01)?.supersededByTxid)
            XCTAssertNil(try coin(store, 0x01)?.spendingTransaction)
            XCTAssertEqual(try detached(store, walletA), 1)
        }
    }

    /// A round that sweeps `loser`, through the C slot. `records` is what the
    /// same round stores before.
    private func sweep(
        _ store: Store, _ loser: Data, winner: Data, wallet: Data, minedAt: UInt32? = nil,
        released: [Data] = [], records: () -> Void = {}
    ) {
        guard let slot = store.handler.makePersistenceCallbacksExtension()
            .on_persist_wallet_changeset_sweeps_fn
        else { return XCTFail("the store takes no sweeps") }
        store.handler.beginChangeset(walletId: wallet)
        records()
        withUnsafePointer(to: Self.raw(loser)) { losers in
            released.map(Self.rawOutpoint).withUnsafeBufferPointer { released in
                var batch = SweepBatchFFI()
                batch.superseded_by = Self.raw(winner)
                batch.txids = losers
                batch.txids_count = 1
                batch.released_outpoints = released.baseAddress
                batch.released_outpoints_count = UInt(released.count)
                batch.has_winner_mined_height = minedAt != nil
                batch.winner_mined_height = minedAt ?? 0
                XCTAssertEqual(slot(
                    Unmanaged.passUnretained(store.handler).toOpaque(), Array(wallet), &batch, 1
                ), 0)
            }
        }
        XCTAssertTrue(store.handler.endChangeset(walletId: wallet, success: true))
    }

    /// A sweep round that only frees `outpoint`, through the C slot.
    private func release(_ store: Store, _ outpoint: Data, wallet: Data) {
        guard let slot = store.handler.makePersistenceCallbacksExtension()
            .on_persist_wallet_changeset_sweeps_fn
        else { return XCTFail("the store takes no sweeps") }
        store.handler.beginChangeset(walletId: wallet)
        withUnsafePointer(to: Self.rawOutpoint(outpoint)) { released in
            var batch = SweepBatchFFI()
            batch.superseded_by = Self.raw(txid(0x7E))
            batch.released_outpoints = released
            batch.released_outpoints_count = 1
            XCTAssertEqual(
                slot(Unmanaged.passUnretained(store.handler).toOpaque(), Array(wallet), &batch, 1), 0
            )
        }
        XCTAssertTrue(store.handler.endChangeset(walletId: wallet, success: true))
    }

    // MARK: - Sweeps of a loser two wallets recorded

    /// 2 is the loser. 3 beat it, and took coin 1 of `A` and coin 4 of `B`. With
    /// `leaves`, 2 also spends coin 0x11 of `A` and coin 0x14 of `B`, which 3
    /// did not take. `recorded` are the wallets that recorded 2.
    private func loser(
        _ seed: Seed, aHasCoin: Bool = true, leaves: Bool = false, synced: UInt32 = 95,
        recorded: [Data]? = nil
    ) {
        let ofA: [UInt8] = leaves ? [0x01, 0x11] : [0x01]
        let ofB: [UInt8] = leaves ? [0x04, 0x14] : [0x04]
        seed.wallet(walletA, synced: synced)
        seed.wallet(walletB, synced: synced)
        if aHasCoin { ofA.forEach { seed.transaction(txid($0), height: 90, of: [walletA]) } }
        ofB.forEach { seed.transaction(txid($0), height: 90, of: [walletB]) }
        seed.transaction(
            txid(0x02), height: 0, spends: (ofA + ofB).map { outpoint($0) },
            of: recorded ?? [walletA, walletB]
        )
        for byte in ofA {
            if aHasCoin {
                seed.coin(txid(byte), of: walletA, spentBy: txid(0x02))
            } else {
                seed.pending(outpoint(byte), spentBy: txid(0x02), of: walletA)
            }
        }
        ofB.forEach { seed.coin(txid($0), of: walletB, spentBy: txid(0x02)) }
    }

    private var taken: [Data] { [outpoint(0x01), outpoint(0x04)] }

    private func claims(_ store: Store) throws -> [PersistentPendingInput] {
        try store.context.fetch(FetchDescriptor<PersistentPendingInput>())
    }

    /// The claims of a loser whose row is gone, of one wallet or of all.
    private func detached(_ store: Store, _ wallet: Data? = nil) throws -> Int {
        try claims(store).filter {
            !$0.isSweptTombstone && $0.spendingTransaction == nil
                && (wallet == nil || $0.walletId == wallet)
        }.count
    }

    /// The first byte of each coin a load gives `wallet`.
    private func handedBack(_ store: Store, _ wallet: Data) throws -> [UInt8] {
        try restored(store, wallet).coins.map { $0.outpoint[0] }
    }

    /// The same rows under a new handler, as after a restart.
    private func restart(_ store: Store) -> Store {
        Store(
            container: store.container,
            handler: PlatformWalletPersistenceHandler(modelContainer: store.container, network: .testnet)
        )
    }

    /// The walk through every way a sweep of a shared loser reaches the store:
    /// each kind of winner, both orders of the wallets' rounds, the coin there,
    /// coming in between or after both, and a restart after either round. `A` knows
    /// the loser from its own record, or from a load that offered it the spender
    /// of its coin which only `B` recorded.
    ///
    /// In every one: a coin the network has consumed is never handed back after
    /// its wallet's own round, and one the winner left is never held.
    func testShouldNeverHandBackAConsumedCoinAfterItsWalletsOwnRound() throws {
        // How the winner got there, and the context `B` records it in, if it pays `B`.
        let winners: [(kind: String, mined: Bool, bRecords: UInt32?)] = [
            ("mined, paying nobody here", true, nil), ("mined, paying B", true, 2),
            ("in a chain-locked block, paying B", true, 3), ("InstantSend-locked", false, nil),
        ]
        var walks = 0
        for (kind, mined, bRecords) in winners {
            for order in [[walletA, walletB], [walletB, walletA]] {
                for coinComes in ["loaded", "before", "between", "after"] {
                    for restartAfter in 0...2 {
                        walks += 1
                        try walk(
                            "\(kind), \(short(order[0])) first, coin \(coinComes), restart after \(restartAfter)",
                            mined: mined, bRecords: bRecords, order: order,
                            coinComes: coinComes, restartAfter: restartAfter
                        )
                    }
                }
            }
        }
        XCTAssertEqual(walks, 96)
    }

    private func walk(
        _ name: String, mined: Bool, bRecords: UInt32?, order: [Data], coinComes: String,
        restartAfter: Int
    ) throws {
        var store = try open()
        let fromLoad = coinComes == "loaded"
        try seed(store) {
            loser(
                $0, aHasCoin: fromLoad || coinComes == "before", leaves: true,
                recorded: fromLoad ? [walletB] : nil
            )
        }
        if fromLoad {
            store = restart(store)
            XCTAssertEqual(try restored(store, walletA).replayedSends, 1, name)
        }
        // A wallet loaded again knows only what the store has, which the loser
        // is not any more.
        var knowsLoser = true
        var swept: [Data] = []
        func check() throws {
            for wallet in swept {
                let coin: UInt8 = wallet == walletA ? 1 : 4
                XCTAssertFalse(try handedBack(store, wallet).contains(coin), "\(name): coin \(coin)")
            }
            if try coin(store, 0x11) != nil {
                XCTAssertTrue(try handedBack(store, walletA).contains(0x11), "\(name): A's other coin")
            }
            XCTAssertTrue(try handedBack(store, walletB).contains(0x14), "\(name): B's other coin")
        }
        for (round, wallet) in order.enumerated() {
            let records = wallet == walletB ? bRecords : nil
            if knowsLoser {
                sweep(
                    store, txid(0x02), winner: txid(0x03), wallet: wallet, minedAt: mined ? above : nil,
                    released: [outpoint(0x11), outpoint(0x14)]
                ) {
                    guard let records else { return }
                    put(store, wallet: wallet, 0x03, context: records, height: above, spends: taken, vout: 1)
                }
            } else {
                // To this wallet the winner is a plain spend of its coin, which
                // is gone once it is mined.
                if !mined {
                    self.store(store, wallet: wallet, 0x03, context: 1, height: 0, spends: taken, coin: false)
                }
                self.store(
                    store, wallet: wallet, 0x03, context: records ?? 2, height: above, spends: taken,
                    coin: false
                )
            }
            swept.append(wallet)
            try check()
            if restartAfter == round + 1 {
                store = restart(store)
                try check()
                if round == 0 { knowsLoser = false }
            }
            if coinComes == "between" && round == 0 || coinComes == "after" && round == 1 {
                for byte: UInt8 in [0x01, 0x11] {
                    self.store(store, wallet: walletA, byte, context: 2, height: 96)
                }
                try check()
            }
        }
        // The wallet that forgot the loser is told nothing about the coin the
        // winner left.
        XCTAssertEqual(try detached(store), knowsLoser ? 0 : 1, "\(name): claims left")
        store = restart(store)
        try check()
    }

    /// What another wallet's sweep leaves: the coin as its wallet knew it, and
    /// one claim for that wallet's own sweep. The claim says nothing else.
    func testShouldLeaveAnotherWalletsCoinAsItKnewItWithAClaimThatSaysNothingElse() throws {
        for winnerPaysB in [false, true] {
            let store = try open()
            try seed(store) { loser($0) }
            // The winner's own record takes the coin's link before the sweep looks.
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above) {
                guard winnerPaysB else { return }
                put(store, wallet: walletB, 0x03, context: 2, height: above, spends: taken, vout: 1)
            }
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
            XCTAssertNil(try coin(store, 0x01)?.supersededByTxid)
            XCTAssertEqual(try detached(store, walletA), 1, "winner pays B: \(winnerPaysB)")
            XCTAssertEqual(try claims(store).count, 1)
            XCTAssertEqual(try handedBack(store, walletA), [1], "it does not withhold the coin")

            // The coin is handed over once more, which does not use the claim up.
            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)
            XCTAssertEqual(try detached(store, walletA), 1)

            // An unrelated sweep passes it by.
            self.store(store, wallet: walletB, 0x05, context: 2, height: 90)
            self.store(
                store, wallet: walletB, 0x06, context: 0, height: 0, spends: [outpoint(0x05)], coin: false
            )
            sweep(store, txid(0x06), winner: txid(0x07), wallet: walletB, minedAt: above)
            XCTAssertEqual(try coin(store, 0x05)?.supersededByTxid, txid(0x07))
            XCTAssertEqual(try detached(store, walletA), 1)
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)

            // A release needs no more than this wallet's own word.
            sweep(
                store, txid(0x02), winner: txid(0x03), wallet: walletA, minedAt: above,
                released: [outpoint(0x01)]
            )
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)
            XCTAssertEqual(try detached(store), 0)
        }

        // The other wallet sees the loser mined after all. The claim is no
        // record of this one's.
        let store = try open()
        try seed(store) { loser($0) }
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
        self.store(
            store, wallet: walletB, 0x02, context: 2, height: above, spends: [outpoint(0x04)], coin: false
        )
        XCTAssertEqual(try detached(store, walletA), 1)
        XCTAssertEqual(try record(store, 0x02, for: walletB), [2, above])
        XCTAssertEqual(try record(store, 0x02, for: walletA), [0, 0])
    }

    /// A third wallet's sweep, and a winner that loses to another, before the
    /// coin's wallet has its round.
    func testShouldKeepAClaimThroughFurtherSweepsUntilTheWalletsOwn() throws {
        let walletC = Data(repeating: 0x0C, count: 32)
        for present in [true, false] {
            let store = try open()
            try seed(store) {
                loser($0, aHasCoin: present)
                $0.wallet(walletC, synced: 95)
            }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above) {
                put(store, wallet: walletB, 0x03, context: 2, height: above, spends: taken, vout: 1)
            }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletC, minedAt: above)
            XCTAssertEqual(try detached(store, walletA), 1)
            // 3 loses to 5, which only its own block says.
            sweep(store, txid(0x03), winner: txid(0x05), wallet: walletB, minedAt: above)
            XCTAssertNil(try transaction(store, 0x03))
            // The coin was linked to 3 as well, so there is a claim for each.
            let losers = present ? ["02:32", "03:32"] : ["02:32"]
            func ours() throws -> [String] {
                try claims(store).filter { $0.walletId == walletA }.map { short($0.spendingTxid) }.sorted()
            }
            XCTAssertEqual(try ours(), losers)
            XCTAssertEqual(try detached(store, walletA), losers.count)

            sweep(store, txid(0x02), winner: txid(0x05), wallet: walletA, minedAt: above)
            if !present { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
            XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, txid(0x05))
            XCTAssertEqual(try ours(), Array(losers.dropFirst()))
        }
    }

    /// The winner did not take the coin, so another wallet's sweep holds nothing
    /// there: not before a restart that keeps the wallet from its own round, and
    /// not when a third wallet meets the claim that was left.
    func testShouldNotHoldACoinTheWinnerLeft() throws {
        let walletC = Data(repeating: 0x0C, count: 32)
        let released = [outpoint(0x01)]
        for minedAt in [nil, above] {
            for present in [true, false] {
                for restarts in [true, false] {
                    let name = "mined \(minedAt != nil), coin there \(present), restart \(restarts)"
                    var store = try open()
                    try seed(store) {
                        loser($0, aHasCoin: present)
                        $0.wallet(walletC, synced: 95)
                    }
                    func sweep(by wallet: Data) {
                        self.sweep(
                            store, txid(0x02), winner: txid(0x03), wallet: wallet, minedAt: minedAt,
                            released: released
                        )
                    }
                    sweep(by: walletB)
                    XCTAssertEqual(try detached(store, walletA), 1, name)
                    if restarts { store = restart(store) }
                    if !present { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
                    XCTAssertEqual(try handedBack(store, walletA), [1], name)

                    sweep(by: walletC)
                    XCTAssertEqual(try handedBack(store, walletA), [1], name)
                    XCTAssertNil(try coin(store, 0x01)?.supersededByTxid, name)
                    XCTAssertEqual(try detached(store, walletA), 1, name)

                    if !restarts { sweep(by: walletA) }
                    XCTAssertEqual(try handedBack(store, walletA), [1], name)
                    XCTAssertEqual(try detached(store, walletA), restarts ? 1 : 0, name)
                }
            }
        }
    }

    /// Another wallet's release is no word on a coin that is gone for its own
    /// wallet, by a transaction only that one knows: a winner of its own sweep,
    /// a spender it recorded, or a hold it has.
    func testShouldKeepACoinSpentThatOnlyItsOwnWalletKnowsIsGone() throws {
        for how in ["sweep", "record", "hold"] {
            for minedAt in [nil, above] {
                for present in [true, false] {
                    let name = "\(how), mined \(minedAt != nil), coin there \(present)"
                    var store = try open()
                    try seed(store) {
                        loser($0, aHasCoin: present)
                        if how == "hold" {
                            $0.transaction(txid(0x08), height: 0, spends: [outpoint(0x01)], of: [walletA])
                        }
                    }
                    if how == "record" {
                        self.store(
                            store, wallet: walletA, 0x09, context: 2, height: above,
                            spends: [outpoint(0x01)], coin: false
                        )
                    }
                    if how == "hold" {
                        sweep(store, txid(0x08), winner: txid(0x09), wallet: walletA, minedAt: above)
                    }
                    sweep(
                        store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: minedAt,
                        released: [outpoint(0x01)]
                    )
                    if how == "sweep" {
                        sweep(store, txid(0x02), winner: txid(0x09), wallet: walletA, minedAt: above)
                    }
                    if !present { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }

                    XCTAssertEqual(try handedBack(store, walletA), [], name)
                    store = restart(store)
                    XCTAssertEqual(try handedBack(store, walletA), [], name)
                    XCTAssertEqual(try coin(store, 0x01)?.isSpent, true, name)
                }
            }
        }
    }

    /// The wallet's own round records the locked winner, which only links the
    /// coin, and sweeps the loser.
    func testShouldHoldACoinForAWinnerItsWalletRecordsInTheRoundOfItsSweep() throws {
        let store = try open()
        try seed(store) { loser($0) }
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletA) {
            put(store, wallet: walletA, 0x03, context: 1, height: 0, spends: taken, coin: false)
        }
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
        XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, txid(0x03))
        XCTAssertEqual(try detached(store), 0)
    }

    /// A record of another spender says more than the claim does. Without a
    /// sweep in its round, the claim goes with it.
    func testShouldDropAClaimOnceItsWalletRecordsAnotherSpender() throws {
        for present in [true, false] {
            let store = try open()
            try seed(store) { loser($0, aHasCoin: present) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            XCTAssertEqual(try detached(store, walletA), 1)
            self.store(
                store, wallet: walletA, 0x03, context: 2, height: above, spends: taken, coin: false
            )
            XCTAssertEqual(try detached(store), 0, "present \(present)")
            if !present { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
        }
    }

    /// The loser comes back in a chain-locked block, and the wallet records it
    /// again.
    func testShouldLeaveOneLinkOrClaimWhenTheLoserComesBack() throws {
        for present in [true, false] {
            let store = try open()
            try seed(store) { loser($0, aHasCoin: present) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            XCTAssertEqual(try detached(store, walletA), 1)

            self.store(
                store, wallet: walletA, 0x02, context: 3, height: above, spends: taken, coin: false
            )

            XCTAssertEqual(try detached(store), 0, "no claim is detached any more")
            func ours() throws -> Int { try claims(store).filter { $0.walletId == walletA }.count }
            // Coin 4 is there, so only coin 1 can need one.
            XCTAssertEqual(try ours(), present ? 0 : 1, "present \(present)")
            if !present { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x02))
            XCTAssertEqual(try ours(), 0)
        }
    }

    /// No load drops a claim, and one that is left says nothing to the wallet
    /// loaded again. It goes with its wallet.
    func testShouldLoadTheSameWithAClaimNobodyWillSweep() throws {
        for present in [true, false] {
            var store = try open()
            try seed(store) { loser($0, aHasCoin: present) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            store = restart(store)
            let coins = try handedBack(store, walletA)
            XCTAssertEqual(coins, present ? [1] : [])
            XCTAssertEqual(try detached(store, walletA), 1)

            // The wallet gets its coin, spends it, and sees the spend mined.
            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)
            XCTAssertEqual(try handedBack(store, walletA), [1])
            self.store(
                store, wallet: walletA, 0x08, context: 2, height: above, spends: [outpoint(0x01)], coin: false
            )
            XCTAssertEqual(try handedBack(store, walletA), [])
            XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x08))
            XCTAssertEqual(try detached(store), 0)
        }

        let store = try open()
        try seed(store) { loser($0) }
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
        XCTAssertEqual(try detached(store, walletA), 1)
        try store.handler.deleteWalletData(walletId: walletA)
        XCTAssertEqual(try detached(store), 0)
    }

    /// The other wallet records the loser once more and sweeps it again, with
    /// the coin coming in before or after that. Its wallet has known the loser
    /// all along, and its own sweep still finds the coin.
    func testShouldKeepAClaimWhileTheOtherWalletSeesTheLoserAgain() throws {
        for arrivesFirst in [false, true] {
            let store = try open()
            try seed(store) { loser($0, aHasCoin: false) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            if arrivesFirst { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
            self.store(store, wallet: walletB, 0x02, context: 0, height: 0, spends: taken, coin: false)
            if !arrivesFirst { self.store(store, wallet: walletA, 0x01, context: 2, height: 96) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, false)

            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletA, minedAt: above)

            XCTAssertEqual(try coin(store, 0x01)?.isSpent, true, "coin first \(arrivesFirst)")
            XCTAssertEqual(try detached(store), 0)
        }
    }

    /// A load offers a wallet the unconfirmed spenders of its coins, whoever
    /// recorded them. So its own sweep can name a loser it never recorded, and
    /// still has to find the coin.
    func testShouldHoldACoinWhoseLoserItsWalletKnowsOnlyFromALoad() throws {
        for coinFirst in [true, false] {
            for chained in [false, true] {
                for minedAt in [above, nil] {
                    let name = "coin first \(coinFirst), chained \(chained), mined \(minedAt != nil)"
                    var store = try open()
                    try seed(store) { seed in
                        seed.wallet(walletA, synced: 95)
                        seed.wallet(walletB, synced: 95)
                    }
                    if coinFirst { self.store(store, wallet: walletA, 0x01, context: 2, height: 90) }
                    self.store(store, wallet: walletB, 0x02, context: 0, height: 0, spends: taken)
                    if !coinFirst { self.store(store, wallet: walletA, 0x01, context: 2, height: 90) }
                    if chained {
                        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB) {
                            put(store, wallet: walletB, 0x03, context: 1, height: 0, spends: taken, vout: 1)
                        }
                    }
                    let known = txid(chained ? 0x03 : 0x02)
                    store = restart(store)
                    XCTAssertEqual(try restored(store, walletA).replayedSends, 1, name)

                    sweep(store, known, winner: txid(0x07), wallet: walletB, minedAt: minedAt)
                    XCTAssertEqual(try coin(store, 0x01)?.isSpent, false, name)
                    sweep(store, known, winner: txid(0x07), wallet: walletA, minedAt: minedAt)

                    store = restart(store)
                    XCTAssertEqual(try handedBack(store, walletA), [], name)
                    XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, txid(0x07), name)
                }
            }
        }
    }

    /// A claim whose wallet never knew the loser says nothing: not at a load, not
    /// against a release, and not to a fork. It goes with the wallet's next
    /// spender of the coin, with a fork that hands the coin back, and with a
    /// sweep that names the loser after all.
    func testShouldTakeNothingFromAClaimOfAWalletThatNeverKnewTheLoser() throws {
        for next in ["record", "fork", "restoring fork", "sweep", "release"] {
            var store = try open()
            try seed(store) { loser($0, synced: above, recorded: [walletB]) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            XCTAssertEqual(try detached(store, walletA), 1, next)
            store = restart(store)
            XCTAssertEqual(try restored(store, walletA).replayedSends, 0, next)
            XCTAssertEqual(try handedBack(store, walletA), [1], next)

            var held: Data?
            switch next {
            case "record":
                self.store(
                    store, wallet: walletA, 0x08, context: 2, height: above, spends: [outpoint(0x01)],
                    coin: false
                )
                XCTAssertEqual(try coin(store, 0x01)?.spendingTransaction?.txid, txid(0x08))
            case "fork":
                XCTAssertEqual(follow(store, Fork(height: fork), wallet: walletA), gone())
            case "restoring fork":
                follow(store, Fork(height: fork, restoredOutpoints: [outpoint(0x01)]), wallet: walletA)
            case "sweep":
                sweep(store, txid(0x02), winner: txid(0x03), wallet: walletA, minedAt: above)
                held = txid(0x03)
            default:
                // The store has the loser again, and it is locked.
                try seed(store) { $0.transaction(txid(0x02), height: 0, context: 1, spends: taken, of: []) }
                release(store, outpoint(0x01), wallet: walletA)
            }
            let spent = next == "record" || next == "sweep"
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, spent, next)
            XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, held, next)
            XCTAssertEqual(try handedBack(store, walletA), spent ? [] : [1], next)
            XCTAssertEqual(try detached(store, walletA), next == "fork" || next == "release" ? 1 : 0, next)
        }
    }

    /// One claim per coin, loser and wallet, however many sweeps name the loser.
    func testShouldLeaveOneClaimForEachLoserOfACoin() throws {
        let store = try open()
        let walletC = Data(repeating: 0x0C, count: 32)
        try seed(store) {
            loser($0)
            $0.wallet(walletC, synced: 95)
            // The wallet has an ordinary claim beside its coin.
            $0.pending(outpoint(0x01), spentBy: txid(0x02), of: walletA)
            $0.transaction(txid(0x05), height: 0, spends: [outpoint(0x01)], of: [walletB])
        }
        for wallet in [walletB, walletC] {
            sweep(store, txid(0x02), winner: txid(0x03), wallet: wallet)
            sweep(store, txid(0x05), winner: txid(0x03), wallet: wallet)
        }
        self.store(store, wallet: walletB, 0x02, context: 0, height: 0, spends: taken, coin: false)
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB)
        XCTAssertEqual(try claims(store).map { short($0.spendingTxid) }.sorted(), ["02:32", "05:32"])
        XCTAssertEqual(try detached(store, walletA), 2)

        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletA)
        sweep(store, txid(0x05), winner: txid(0x03), wallet: walletA)
        XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, txid(0x03))
        XCTAssertEqual(try claims(store).count, 0)
    }

    /// The lock of an unmined winner no record names is lost with a restart
    /// between the two rounds. The coin then shows as spendable until the winner
    /// is mined, which its wallet records as a plain spend.
    func testShouldShowACoinOnlyUntilItsLockedWinnerIsMinedAfterARestart() throws {
        var store = try open()
        try seed(store) { loser($0) }
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB)
        XCTAssertEqual(try handedBack(store, walletB), [], "the wallet that swept it holds its own")

        store = restart(store)
        XCTAssertEqual(try handedBack(store, walletA), [1])

        self.store(store, wallet: walletA, 0x03, context: 2, height: above, spends: taken, coin: false)
        XCTAssertEqual(try handedBack(store, walletA), [])
        store = restart(store)
        XCTAssertEqual(try handedBack(store, walletA), [])
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
        XCTAssertEqual(try detached(store), 0)
    }

    /// A read that fails is no miss: the round fails and changes nothing, so the
    /// wallet sweeps again.
    func testShouldFailTheSweepWhenAReadFails() throws {
        /// What the round finds: the loser, or the claim another wallet's sweep
        /// left of it, or a coin the round only releases, which a locked
        /// transaction still spends, or one only its asset lock shows as locked.
        enum Finds { case loser, claim, release, assetLockRelease }
        let reads: [(Finds, any PersistentModel.Type, Int)] = [
            (.loser, PersistentPendingInput.self, 0), (.loser, PersistentPendingInput.self, 1),
            (.loser, PersistentTransaction.self, 0), (.loser, PersistentTxo.self, 0),
            (.claim, PersistentPendingInput.self, 0), (.claim, PersistentPendingInput.self, 1),
            (.claim, PersistentTransaction.self, 0), (.claim, PersistentTxo.self, 0),
            (.release, PersistentPendingInput.self, 0), (.release, PersistentPendingInput.self, 1),
            (.release, PersistentTransaction.self, 0), (.release, PersistentTxo.self, 0),
            (.assetLockRelease, PersistentAssetLock.self, 0),
        ]
        for (finds, model, served) in reads {
            let releases = finds == .release || finds == .assetLockRelease
            let good = try open()
            try seed(good) { seed in
                loser(seed)
                guard releases else { return }
                seed.transaction(
                    txid(0x08), height: 0, context: finds == .release ? 1 : 0, spends: [outpoint(0x01)],
                    of: [walletA]
                )
                seed.transactions[txid(0x01)]!.outputs[0].spendingTransaction = seed.transactions[txid(0x08)]
                if finds == .assetLockRelease {
                    seed.assetLock(fundedBy: txid(0x08), statusRaw: 2, of: walletA)
                }
            }
            if finds == .claim {
                sweep(good, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            }
            let before = try contents(good)
            let store = Store(
                container: good.container,
                handler: PlatformWalletPersistenceHandler(
                    modelContainer: good.container, network: .testnet,
                    modelFetcher: FetchFaultInjector(faulting: model, afterServing: served)
                )
            )
            let slot = try XCTUnwrap(
                store.handler.makePersistenceCallbacksExtension().on_persist_wallet_changeset_sweeps_fn
            )
            store.handler.beginChangeset(walletId: walletA)
            let code = withUnsafePointer(to: Self.raw(txid(0x02))) { losers in
                withUnsafePointer(to: Self.rawOutpoint(outpoint(0x01))) { released in
                    var batch = SweepBatchFFI()
                    batch.superseded_by = Self.raw(txid(0x03))
                    if releases {
                        batch.released_outpoints = released
                        batch.released_outpoints_count = 1
                    } else {
                        batch.txids = losers
                        batch.txids_count = 1
                    }
                    return slot(
                        Unmanaged.passUnretained(store.handler).toOpaque(), Array(walletA), &batch, 1
                    )
                }
            }
            XCTAssertNotEqual(code, 0, "\(finds), \(model) after \(served)")
            XCTAssertFalse(store.handler.endChangeset(walletId: walletA, success: false))
            XCTAssertEqual(try contents(good), before)

            if releases {
                release(good, outpoint(0x01), wallet: walletA)
                XCTAssertEqual(try coin(good, 0x01)?.isSpent, true, "the claimant refuses the release")
            } else {
                sweep(good, txid(0x02), winner: txid(0x03), wallet: walletA, minedAt: above)
            }
            XCTAssertEqual(try handedBack(good, walletA), [])
        }
    }

    /// The record before a sweep takes a failed read of the claims for none. The
    /// sweep of the round reads them itself.
    func testShouldFindAClaimTheRecordOfItsRoundCouldNotRead() throws {
        let good = try open()
        try seed(good) { loser($0, aHasCoin: false) }
        sweep(good, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
        let store = Store(
            container: good.container,
            handler: PlatformWalletPersistenceHandler(
                modelContainer: good.container, network: .testnet,
                modelFetcher: FetchFaultInjector(faulting: PersistentPendingInput.self, faultLimit: 1)
            )
        )
        sweep(store, txid(0x02), winner: txid(0x03), wallet: walletA, minedAt: above) {
            put(store, wallet: walletA, 0x08, context: 0, height: 0, spends: [outpoint(0x01)], coin: false)
        }
        self.store(store, wallet: walletA, 0x01, context: 2, height: 96)
        XCTAssertEqual(try coin(store, 0x01)?.isSpent, true)
        XCTAssertEqual(try coin(store, 0x01)?.supersededByTxid, txid(0x03))
    }

    /// A hold an older version wrote for a coin the winner left comes free like
    /// any other: with the wallet's own release, or with the coin handed over
    /// once more.
    func testShouldFreeAnOldHoldOnACoinTheWinnerLeft() throws {
        for released in [true, false] {
            let store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.tombstone(outpoint(0x01), winner: txid(0x03), of: walletA)
            }
            if released { release(store, outpoint(0x01), wallet: walletA) }
            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)
            XCTAssertEqual(try coin(store, 0x01)?.isSpent, !released)
            self.store(store, wallet: walletA, 0x01, context: 2, height: 90)
            XCTAssertEqual(try handedBack(store, walletA), [1])
            XCTAssertNil(try coin(store, 0x01)?.supersededByTxid)
        }
    }

    /// A fork that drops the winner gives its wallet the coin back, and changes
    /// nothing for the other.
    func testShouldFollowAForkThatDropsTheWinnerOfASweep() throws {
        for order in [[walletA, walletB], [walletB, walletA], [walletB]] {
            let store = try open()
            try seed(store) { loser($0, synced: above) }
            for wallet in order {
                sweep(store, txid(0x02), winner: txid(0x03), wallet: wallet, minedAt: above)
            }
            for wallet in order {
                follow(
                    store, Fork(height: fork, restoredOutpoints: [outpoint(wallet == walletA ? 1 : 4)]),
                    wallet: wallet
                )
            }
            for wallet in order { XCTAssertEqual(try handedBack(store, wallet).count, 1) }
            if order.count == 2 {
                XCTAssertEqual(try claims(store).count, 0, "nothing is left of the sweep")
            } else {
                // The first wallet had not got there. It meets the block that
                // came instead.
                XCTAssertEqual(try detached(store, walletA), 1)
                sweep(store, txid(0x02), winner: txid(0x05), wallet: walletA, minedAt: above)
                XCTAssertEqual(try handedBack(store, walletA), [])
                XCTAssertEqual(try handedBack(store, walletB), [4], "the other one's coin stays free")
            }
        }
    }

    /// The wallet's own fork takes its claim along: with the coin it hands back,
    /// or with the loser it names.
    func testShouldDropTheClaimsOfAWalletThatForks() throws {
        for named in [false, true] {
            let store = try open()
            try seed(store) { loser($0, synced: above) }
            sweep(store, txid(0x02), winner: txid(0x03), wallet: walletB, minedAt: above)
            XCTAssertEqual(try detached(store, walletA), 1)
            follow(
                store,
                named ? Fork(height: fork, txids: [txid(0x02)])
                    : Fork(height: fork, restoredOutpoints: [outpoint(0x01)]),
                wallet: walletA
            )
            XCTAssertEqual(try detached(store), 0, "named \(named)")
            XCTAssertEqual(try handedBack(store, walletA), [1])
        }
    }

    /// A lock that comes after the block settles the spend for every wallet,
    /// also after a restart.
    func testShouldNotHandBackACoinWhoseSpenderWasLockedAfterAnotherWalletSawItMined() throws {
        for locked in [false, true] {
            var store = try open()
            try seed(store) { seed in
                seed.wallet(walletA, synced: 95)
                seed.wallet(walletB, synced: above)
                seed.transaction(txid(0x01), height: 90, of: [walletA])
                seed.coin(txid(0x01), of: walletA)
            }
            self.store(
                store, wallet: walletB, 0x02, context: 2, height: above, spends: [outpoint(0x01)], vout: 1
            )
            XCTAssertEqual(try handedBack(store, walletA), [1])
            if locked {
                store.handler.beginChangeset(walletId: walletB)
                XCTAssertEqual(sendLocks(store, wallet: walletB, [txid(0x02)]), 0)
                XCTAssertTrue(store.handler.endChangeset(walletId: walletB, success: true))
            }
            store = restart(store)
            XCTAssertEqual(try handedBack(store, walletA), locked ? [] : [1], "locked \(locked)")
        }
    }

    /// One wallet's record leaves the other's claim and hold on the coin alone.
    func testShouldLeaveAnotherWalletsClaimsOnACoinItRecordsASpendOf() throws {
        let store = try open()
        try seed(store) { seed in
            seed.wallet(walletA, synced: above)
            seed.wallet(walletB, synced: above)
            seed.transaction(txid(0x01), height: 90, of: [walletA])
            seed.transaction(txid(0x02), height: above, spends: [outpoint(0x01)], of: [walletB])
            seed.coin(txid(0x01), of: walletA)
            seed.pending(outpoint(0x01), spentBy: txid(0x02), of: walletB)
            seed.tombstone(outpoint(0x01), winner: txid(0x02), of: walletB, minedAt: above + 1)
        }
        self.store(
            store, wallet: walletA, 0x03, context: 0, height: 0, spends: [outpoint(0x01)], coin: false
        )
        XCTAssertEqual(try claims(store).map(\.walletId), [walletB, walletB])
    }

    /// The record of an unfinished asset lock comes back at load by its txid
    /// alone, and one in a block would finish the lock.
    func testShouldRestoreAnUnfinishedLocksRecordWithoutABlockTheForkTook() throws {
        let store = try open()
        try seedShared(store)
        try seed(store) { $0.assetLock(fundedBy: txid(0x02), statusRaw: 1, of: walletA) }
        XCTAssertEqual(try restoredLockRecords(store, walletA), [[2, above]])

        follow(store, Fork(height: fork, txids: [txid(0x02)]), wallet: walletA)

        XCTAssertEqual(try transaction(store, 0x02)?.blockHeight, above)
        XCTAssertEqual(try restoredLockRecords(store, walletA), [[0, 0]])
    }

    /// The context and height of each record restored for an unfinished lock.
    private func restoredLockRecords(_ store: Store, _ wallet: Data) throws -> [[UInt32]] {
        let (entries, count, errored) = store.handler.loadWalletList()
        XCTAssertFalse(errored)
        let first = try XCTUnwrap(entries)
        defer { store.handler.loadWalletListFree(entries: UnsafeRawPointer(first)) }
        let entry = try XCTUnwrap(
            UnsafeBufferPointer(start: first, count: count).first { hashData($0.wallet_id) == wallet }
        )
        return UnsafeBufferPointer(
            start: entry.unresolved_asset_lock_tx_records,
            count: Int(entry.unresolved_asset_lock_tx_records_count)
        ).map { [$0.context_raw, $0.block_height] }
    }

    func testShouldLeaveARowNobodyElseSharesAloneWhenAnotherWalletForks() throws {
        let store = try open()
        try seedShared(store)
        try seed(store) { $0.wallet(Data(repeating: 0x0C, count: 32), synced: above) }
        let before = try contents(store).filter { !$0.hasPrefix("wallet 0c") }

        let answer = follow(
            store, Fork(height: fork, txids: [txid(0x02)]),
            wallet: Data(repeating: 0x0C, count: 32)
        )

        XCTAssertEqual(answer, gone(txid(0x02)))
        XCTAssertEqual(try contents(store).filter { !$0.hasPrefix("wallet 0c") }, before)
    }

    // MARK: - All or nothing

    /// A store with a row of every kind a fork touches, and the fork that
    /// touches them all.
    private func seedEverything(_ store: Store) throws -> Fork {
        try seedShared(store)
        try seed(store) { seed in
            let context = seed.context
            let a = walletA
            let wallet = try XCTUnwrap(context.fetch(
                FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == a })
            ).first)
            let owner = PersistentIdentity(identityId: Data(repeating: 0xD1, count: 32), network: .testnet)
            context.insert(owner)
            owner.wallet = wallet
            seed.payment(txid(0x02), owner: owner, .sent, .confirmed)
            seed.tombstone(outpoint(0x61), winner: txid(0x02), of: walletA, minedAt: above)
        }
        return Fork(
            height: fork, txids: [txid(0x02)], restoredOutpoints: [outpoint(0x01)]
        )
    }

    func testShouldRollBackTheWholeForkWhenTheRoundFails() throws {
        let store = try open(temporaryStore())
        let truncation = try seedEverything(store)
        let before = try contents(store)

        // The host's end callback cannot save.
        let answer = follow(store, truncation, wallet: walletA) {
            $0.on_changeset_end_fn = { context, walletId, _ in
                let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context!)
                    .takeUnretainedValue()
                handler.endChangeset(walletId: Data(bytes: walletId!, count: 32), success: false)
                return 1
            }
        }
        XCTAssertEqual(answer, Answer(rc: 1, follows: false, removed: []))
        XCTAssertEqual(try contents(store), before)

        // The same fork can still be stored.
        XCTAssertEqual(follow(store, truncation, wallet: walletA), gone(txid(0x02)))
        XCTAssertNotEqual(try contents(store), before)
    }

    /// Each kind of read fails once. None is a miss, and none is reported as
    /// a failure that can pass: Rust would hold back every wallet for it.
    func testShouldFailTheRoundWhenAReadFails() throws {
        let reads: [any PersistentModel.Type] = [
            PersistentAssetLock.self, PersistentTransaction.self, PersistentTxo.self,
            PersistentDashpayPayment.self, PersistentWallet.self,
        ]
        for model in reads {
            var served = 0
            var faulted = 0
            while true {
                let fetcher = FetchFaultInjector(faulting: model, afterServing: served, faultLimit: 1)
                let store = try open(fetcher: fetcher)
                let truncation = try seedEverything(store)
                let before = try contents(store)
                let answer = follow(store, truncation, wallet: walletA)
                if fetcher.readCount(of: model) <= served {
                    XCTAssertEqual(answer, gone(txid(0x02)), "\(model)")
                    break
                }
                faulted += 1
                XCTAssertEqual(answer, Answer(rc: 1, follows: false, removed: []), "\(model) \(served)")
                XCTAssertEqual(try contents(store), before, "\(model) \(served)")
                served += 1
            }
            XCTAssertGreaterThan(faulted, 0, "\(model) is not read")
        }
    }

    /// A deleted wallet took its rows along. There is nothing to do, which is
    /// not a failure.
    func testShouldAcceptAForkOfAWalletTheStoreNoLongerHas() throws {
        let store = try open()
        try seedShared(store)
        let before = try contents(store)

        let answer = follow(
            store, Fork(height: fork, txids: [txid(0x02)]),
            wallet: Data(repeating: 0x0F, count: 32)
        )

        XCTAssertEqual(answer, gone(txid(0x02)))
        XCTAssertEqual(try contents(store), before)
    }
}
