import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// The engine side of a reconcile run, faked: a fixed inventory served in
/// pages, each row with the heal verdict the test gives it (eligible unless
/// told otherwise — the verdict is Rust's, so the fake never derives one
/// from a row's fields), a spend verdict per outpoint, and the engine guard
/// each heal page and classification hands out, tracked so a test can see
/// when it is held and released. The stale-page answer is Rust's own
/// (`platform_wallet_txo_reconcile_retry_stale_page`) unless a test
/// replaces it.
///
/// It keeps the run's place and page budget as `platform-wallet`'s
/// reconciler does: each held read takes one page of the budget (and reads
/// nothing once it is spent), a heal page starts after the last one
/// reported applied, and the applied reports move the wallet's checkpoint,
/// from which `beginRun()` tells the next run where to start.
final class FakeCoreTxoEngine: CoreTxoReconcileEngine, @unchecked Sendable {
    /// Where the wallet's next run picks up; no checkpoint is a new cycle.
    enum Checkpoint: Equatable {
        /// The heal pass, at this inventory index.
        case heal(Int)
        /// The classify pass, after this store cursor.
        case classify(Data)
    }

    private enum Pending {
        /// A heal page; the index after it, or `nil` for the last page.
        case heal(Int?)
        case classify
    }

    private let lock = NSLock()
    private var _inventory: [CoreEngineUtxo]
    private var _healVerdicts: [Data: CoreTxoHealVerdict]
    private var _verdicts: [Data: CoreOutpointClass]
    private var _failPages = false
    private var _failClassify = false
    private var _held = false
    private var _pageCalls = 0
    private var _classifyCalls = 0
    private var _classifiedWhileHeld = 0
    private var _pagedWhileHeld = 0
    private var _releases = 0
    private var _classified: [CoreOutpointOwnershipQuery] = []
    private var _staleAsks: [Int] = []
    private var _events: [String] = []
    private let budget: Int
    private var _pagesLeft: Int
    private var _budgetSpentReads = 0
    private var _healAfter = 0
    private var _pending: Pending?
    private var _checkpoint: Checkpoint?
    private var _healApplied = 0
    private var _classifyApplied: [Data?] = []
    private var _appliedWhileHeld = 0
    /// Runs before each classification, outside the fake's lock — a test's
    /// stand-in for the world moving while the reconcile is between its
    /// engine read and its store write (e.g. a persistence round committing).
    var onClassify: (@Sendable () -> Void)?
    /// Runs after each release of a held guard, outside the fake's lock.
    var onRelease: (@Sendable () -> Void)?
    /// Runs at each applied report, before it is recorded, outside the
    /// fake's lock.
    var onApplied: (@Sendable () -> Void)?
    /// The engine's stale-page answer; Rust's own unless replaced.
    var retryStale: @Sendable (Int) -> Bool = { staleInARow in
        platform_wallet_txo_reconcile_retry_stale_page(UInt32(staleInARow))
    }

    /// `budget` is the pages one run may read; Rust's is 16.
    init(
        inventory: [CoreEngineUtxo] = [],
        healVerdicts: [Data: CoreTxoHealVerdict] = [:],
        verdicts: [Data: CoreOutpointClass] = [:],
        budget: Int = 16
    ) {
        _inventory = inventory
        _healVerdicts = healVerdicts
        _verdicts = verdicts
        self.budget = budget
        _pagesLeft = budget
    }

    var failPages: Bool {
        get { lock.withLock { _failPages } }
        set { lock.withLock { _failPages = newValue } }
    }

    var failClassify: Bool {
        get { lock.withLock { _failClassify } }
        set { lock.withLock { _failClassify = newValue } }
    }

    var pageCalls: Int { lock.withLock { _pageCalls } }
    var classifyCalls: Int { lock.withLock { _classifyCalls } }
    /// Classifications asked for while a previous guard was still held.
    var classifiedWhileHeld: Int { lock.withLock { _classifiedWhileHeld } }
    /// Heal pages asked for while a previous guard was still held.
    var pagedWhileHeld: Int { lock.withLock { _pagedWhileHeld } }
    /// Releases that let a held guard go.
    var releases: Int { lock.withLock { _releases } }
    var isHoldingVerdicts: Bool { lock.withLock { _held } }
    var classified: [CoreOutpointOwnershipQuery] { lock.withLock { _classified } }
    /// Each `staleInARow` the run asked the engine about.
    var staleAsks: [Int] { lock.withLock { _staleAsks } }
    /// `heal`, `classify`, `release`, `healApplied` and `classifyApplied`,
    /// in order.
    var events: [String] { lock.withLock { _events } }
    /// Reads answered "budget spent".
    var budgetSpentReads: Int { lock.withLock { _budgetSpentReads } }
    /// Heal pages reported applied.
    var healApplied: Int { lock.withLock { _healApplied } }
    /// Each classify page reported applied: the store cursor past it, or
    /// `nil` for the store's last page.
    var classifyApplied: [Data?] { lock.withLock { _classifyApplied } }
    /// Applied reports made while a guard was still held.
    var appliedWhileHeld: Int { lock.withLock { _appliedWhileHeld } }
    var checkpoint: Checkpoint? { lock.withLock { _checkpoint } }

    struct Failure: Error {}

    /// What the begin of the wallet's next run grants: a fresh budget, and
    /// the start the checkpoint names.
    func beginRun() -> CoreTxoReconcileStart {
        lock.withLock {
            _pagesLeft = budget
            _pending = nil
            switch _checkpoint {
            case nil:
                _healAfter = 0
                return .heal(resumed: false)
            case .heal(let index):
                _healAfter = index
                return .heal(resumed: true)
            case .classify(let after):
                _healAfter = 0
                return .classify(after: after)
            }
        }
    }

    /// One page of the budget, or `false` once it is spent. Under the lock.
    private func takePage() -> Bool {
        guard _pagesLeft > 0 else {
            _budgetSpentReads += 1
            return false
        }
        _pagesLeft -= 1
        return true
    }

    func healPage(limit: Int) throws -> CoreTxoReconcileRead<(rows: [CoreTxoHealRow], hasMore: Bool)> {
        try lock.withLock {
            _pageCalls += 1
            _events.append("heal")
            if _held { _pagedWhileHeld += 1 }
            if _failPages { throw Failure() }
            guard takePage() else { return .budgetSpent }
            _held = true
            let start = min(_healAfter, _inventory.count)
            let end = min(start + limit, _inventory.count)
            let rows = start < end ? Array(_inventory[start..<end]) : []
            // As the native engine: an empty page is always the last.
            let hasMore = end < _inventory.count && !rows.isEmpty
            _pending = .heal(hasMore ? end : nil)
            return .page((
                rows.map { CoreTxoHealRow(utxo: $0, verdict: _healVerdicts[$0.outpoint] ?? .eligible) },
                hasMore
            ))
        }
    }

    func setVerdict(_ outpoint: Data, _ verdict: CoreOutpointClass) {
        lock.withLock { _verdicts[outpoint] = verdict }
    }

    func classifyHeld(_ queries: [CoreOutpointOwnershipQuery]) throws -> CoreTxoReconcileRead<[CoreOutpointClass]> {
        onClassify?()
        return try lock.withLock {
            _classifyCalls += 1
            _events.append("classify")
            if _held { _classifiedWhileHeld += 1 }
            if _failClassify { throw Failure() }
            guard takePage() else { return .budgetSpent }
            _held = true
            _pending = .classify
            _classified.append(contentsOf: queries)
            return .page(queries.map { _verdicts[$0.outpoint] ?? .unknown })
        }
    }

    func releaseVerdicts() {
        let released = lock.withLock { () -> Bool in
            guard _held else { return false }
            _held = false
            _releases += 1
            _events.append("release")
            return true
        }
        if released { onRelease?() }
    }

    func retryStalePage(staleInARow: Int) -> Bool {
        lock.withLock { _staleAsks.append(staleInARow) }
        return retryStale(staleInARow)
    }

    func healPageApplied() throws -> Bool {
        onApplied?()
        return lock.withLock {
            _events.append("healApplied")
            if _held { _appliedWhileHeld += 1 }
            if case .heal(let next) = _pending {
                _healApplied += 1
                if let next {
                    _healAfter = next
                    _checkpoint = .heal(next)
                } else {
                    _checkpoint = .classify(Data())
                }
            }
            _pending = nil
            return _pagesLeft > 0
        }
    }

    func classifyPageApplied(nextAfter: Data?) throws -> Bool {
        onApplied?()
        return lock.withLock {
            _events.append("classifyApplied")
            if _held { _appliedWhileHeld += 1 }
            if case .classify = _pending {
                _classifyApplied.append(nextAfter)
                _checkpoint = nextAfter.map { .classify($0) }
            }
            _pending = nil
            return _pagesLeft > 0
        }
    }
}

/// Files the address row of `address` under `walletId`'s account of
/// `accountType`, or under no account when `accountType` is `nil` —
/// inserting the row if the store lacks it, re-filing it otherwise. The
/// heal pass inserts a coin only once its address is saved under the
/// coin's own account, so every reconcile fixture that expects a heal
/// files the coin's address first. The wallet and account rows must
/// already be saved.
func fileCoreTxoReconcileAddress(
    in container: ModelContainer,
    walletId: Data,
    address: String,
    underAccountType accountType: UInt32? = 0
) throws {
    let context = ModelContext(container)
    var account: PersistentAccount?
    if let accountType {
        let accounts = try context.fetch(FetchDescriptor<PersistentAccount>(
            predicate: #Predicate { $0.wallet.walletId == walletId && $0.accountType == accountType }
        ))
        account = try XCTUnwrap(accounts.first)
    }
    let existing = try context.fetch(FetchDescriptor<PersistentCoreAddress>(
        predicate: #Predicate { $0.walletId == walletId && $0.address == address }
    )).first
    let row = existing ?? PersistentCoreAddress(
        address: address, poolTypeTag: 0, addressIndex: 0, derivationPath: "m/44'/1'/0'/0/0",
        walletId: walletId
    )
    if existing == nil { context.insert(row) }
    row.account = account
    try context.save()
}

/// Coverage for the store side of the reconcile
/// (`PlatformWalletManager.runCoreTxoReconcile`) against a fake engine,
/// driven exactly the way the manager drives it — engine reads on the
/// calling thread, store steps on the persistence queue. The policy itself
/// (cadence, start gate, heal verdicts, spend verdicts, stale-retry limit)
/// is `platform-wallet`'s and tested there; these tests check that the
/// store follows each answer and keeps its own fences.
///
/// The safety properties under test: a row is marked spent only on the
/// engine's positive `knownUncredited` verdict; a coin the store lacks is
/// inserted only on the engine's eligible verdict and an owning account the
/// store resolves; absence from either side never changes a row; nothing
/// is deleted, nothing is un-marked; each page's engine guard is released
/// before the next page is read; the run is idempotent and wallet-scoped;
/// and a repaired store restores nothing for the repaired coin across
/// relaunches.
@MainActor
final class CoreTxoReconcileTests: XCTestCase {
    private let walletId = Data(repeating: 0x31, count: 32)
    private let otherWalletId = Data(repeating: 0x32, count: 32)
    private let fixtureAddress = "yReconcileFixtureAddr"
    private let coinJoinAddress = "yReconcileCoinJoinAddr"
    private let fixtureScript = Data([0x76, 0xa9, 0x14] + [UInt8](repeating: 0x5a, count: 20) + [0x88, 0xac])

    private var bip44: CoreAccountKey {
        CoreAccountKey(
            typeTag: 0, standardTag: 0, index: 0, registrationIndex: 0, keyClass: 0,
            userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32)
        )
    }

    private var coinJoin: CoreAccountKey {
        CoreAccountKey(
            typeTag: 1, standardTag: 0, index: 0, registrationIndex: 0, keyClass: 0,
            userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32)
        )
    }

    private func txid(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func makeHandler(
        modelFetcher: ModelFetching = LiveModelFetcher()
    ) throws -> (PlatformWalletPersistenceHandler, ModelContainer) {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(
            modelContainer: container,
            network: .testnet,
            modelFetcher: modelFetcher
        )
        return (handler, container)
    }

    private func makeHandler(url: URL) throws -> (PlatformWalletPersistenceHandler, ModelContainer) {
        let configuration = ModelConfiguration(schema: DashModelContainer.schema, url: url)
        let container = try ModelContainer(
            for: DashModelContainer.schema,
            migrationPlan: DashMigrationPlan.self,
            configurations: [configuration]
        )
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        return (handler, container)
    }

    /// A wallet row with a BIP44 account (and, when asked, a CoinJoin one).
    @discardableResult
    private func seedWallet(
        in container: ModelContainer,
        walletId: Data? = nil,
        withCoinJoinAccount: Bool = false
    ) throws -> PersistentWallet {
        let walletId = walletId ?? self.walletId
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "BIP44 Account")
        // Xpub bytes make the wallet restorable: the load path emits a
        // wallet only through accounts it can rebuild keys for.
        account.accountExtendedPubKeyBytes = Data(repeating: walletId[0], count: 78)
        account.userIdentityId = Data(count: 32)
        account.friendIdentityId = Data(count: 32)
        context.insert(account)
        if withCoinJoinAccount {
            let cj = PersistentAccount(wallet: wallet, accountType: 1, accountIndex: 0, accountTypeName: "CoinJoin")
            cj.accountExtendedPubKeyBytes = Data(repeating: walletId[0] &+ 1, count: 78)
            cj.userIdentityId = Data(count: 32)
            cj.friendIdentityId = Data(count: 32)
            context.insert(cj)
        }
        try context.save()
        return wallet
    }

    /// `fileCoreTxoReconcileAddress`, for the fixture wallet and address
    /// unless given.
    private func fileAddress(
        in container: ModelContainer,
        walletId: Data? = nil,
        address: String? = nil,
        underAccountType accountType: UInt32? = 0
    ) throws {
        try fileCoreTxoReconcileAddress(
            in: container,
            walletId: walletId ?? self.walletId,
            address: address ?? fixtureAddress,
            underAccountType: accountType
        )
    }

    /// An unspent, confirmed TXO row of `walletId` under its BIP44 account.
    private func seedUnspentTxo(
        in container: ModelContainer,
        walletId: Data? = nil,
        txid: Data,
        vout: UInt32 = 0,
        amount: UInt64 = 19_549,
        isSpent: Bool = false,
        pendingSpender: Data? = nil,
        legacyEmptyWalletId: Bool = false
    ) throws {
        let walletId = walletId ?? self.walletId
        let context = ModelContext(container)
        let accounts = try context.fetch(FetchDescriptor<PersistentAccount>(
            predicate: #Predicate { $0.wallet.walletId == walletId && $0.accountType == 0 }
        ))
        let account = try XCTUnwrap(accounts.first)
        let tx = PersistentTransaction(
            txid: txid,
            transactionData: Data(repeating: 0x04, count: 10),
            context: 3,
            blockHeight: 2_391_743,
            netAmount: Int64(amount)
        )
        context.insert(tx)
        let txo = PersistentTxo(
            transaction: tx,
            vout: vout,
            amount: amount,
            address: fixtureAddress,
            scriptPubKey: fixtureScript,
            height: 2_391_743
        )
        txo.account = account
        // A legacy row predates the column: its wallet is only its
        // account's.
        txo.walletId = legacyEmptyWalletId ? Data() : walletId
        txo.isConfirmed = true
        txo.isSpent = isSpent
        context.insert(txo)
        if let pendingSpender {
            context.insert(PersistentPendingInput(
                outpoint: txo.outpoint,
                inputIndex: 0,
                spendingTxid: pendingSpender,
                spendingTransaction: nil,
                walletId: walletId
            ))
        }
        try context.save()
    }

    private func engineUtxo(
        account: CoreAccountKey? = nil,
        txid: Data,
        vout: UInt32 = 0,
        amount: UInt64 = 19_549,
        height: UInt32 = 2_391_743,
        address: String? = nil,
        script: Data? = nil,
        isConfirmed: Bool = true
    ) -> CoreEngineUtxo {
        CoreEngineUtxo(
            account: account ?? bip44,
            txid: txid,
            vout: vout,
            amount: amount,
            address: address ?? fixtureAddress,
            scriptPubKey: script ?? fixtureScript,
            height: height,
            isConfirmed: isConfirmed,
            isInstantLocked: false,
            isCoinbase: false,
            isLocked: false
        )
    }

    private func txo(_ container: ModelContainer, txid: Data, vout: UInt32 = 0) throws -> PersistentTxo? {
        let outpoint = PersistentTxo.makeOutpoint(txid: txid, vout: vout)
        return try ModelContext(container).fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.outpoint == outpoint })
        ).first
    }

    private func txoCount(_ container: ModelContainer) throws -> Int {
        try ModelContext(container).fetchCount(FetchDescriptor<PersistentTxo>())
    }

    private func pendingCount(_ container: ModelContainer) throws -> Int {
        try ModelContext(container).fetchCount(FetchDescriptor<PersistentPendingInput>())
    }

    /// One run, started where the fake engine's begin says (the wallet's
    /// checkpoint), with a fresh budget — or at `start` when given.
    private func run(
        _ handler: PlatformWalletPersistenceHandler,
        engine: FakeCoreTxoEngine,
        walletId: Data? = nil,
        pageSize: Int = 2,
        start: CoreTxoReconcileStart? = nil,
        isCancelled: @Sendable @escaping () -> Bool = { false }
    ) -> CoreTxoReconcileReport {
        let granted = engine.beginRun()
        return PlatformWalletManager.runCoreTxoReconcile(
            walletId: walletId ?? self.walletId,
            pageSize: pageSize,
            start: start ?? granted,
            engine: engine,
            handler: handler,
            isCancelled: isCancelled
        )
    }

    /// Drives the FFI load path and returns the restored UTXO count of the
    /// single wallet entry — what the engine would be handed at launch.
    private func restoredUtxoCount(_ handler: PlatformWalletPersistenceHandler) throws -> Int {
        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }
        return Int(entriesPtr[0].utxos_count)
    }

    // MARK: Restore carries the creating transaction's stored context

    /// A coin row can lag its own transaction's row: the transaction was
    /// confirmed through a record that named none of its coins, so only the
    /// transaction row was rewritten. The load hands the coin to the loader
    /// with the transaction row's context and height, copied as-is, so the
    /// loader can raise the coin.
    func testRestoreCarriesTheCreatingTransactionsStoredContext() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x81))
        let context = ModelContext(container)
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x81), vout: 0)
        let coin = try XCTUnwrap(context.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.outpoint == outpoint })
        ).first)
        coin.isConfirmed = false
        coin.height = 0
        let parent = try XCTUnwrap(coin.transaction)
        parent.context = 2
        parent.blockHeight = 500
        try context.save()

        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }
        XCTAssertEqual(entriesPtr[0].utxos_count, 1)
        let restored = try XCTUnwrap(entriesPtr[0].utxos).pointee
        XCTAssertFalse(restored.is_confirmed, "the coin row is handed over as stored")
        XCTAssertEqual(restored.parent_context, 2)
        XCTAssertEqual(restored.parent_block_height, 500)
    }

    /// The same hand-over for a transaction row that is InstantSend-locked.
    func testRestoreCarriesAnInstantLockedTransactionsContext() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x82))
        let context = ModelContext(container)
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x82), vout: 0)
        let coin = try XCTUnwrap(context.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.outpoint == outpoint })
        ).first)
        coin.isConfirmed = false
        coin.height = 0
        let parent = try XCTUnwrap(coin.transaction)
        parent.context = 1
        parent.blockHeight = 0
        try context.save()

        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }
        let restored = try XCTUnwrap(entriesPtr[0].utxos).pointee
        XCTAssertFalse(restored.is_instantlocked, "the coin row is handed over as stored")
        XCTAssertEqual(restored.parent_context, 1)
        XCTAssertEqual(restored.parent_block_height, 0)
    }

    // MARK: 1. Positive engine evidence marks a local unspent row spent

    func testPositiveEngineVerdictMarksALocalUnspentRowSpent() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x71), pendingSpender: txid(0x7f))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x71), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.storeRows, 1)
        XCTAssertEqual(report.flipped, 1)
        XCTAssertEqual(report.flippedDuffs, 19_549)
        XCTAssertEqual(report.inserted, 0)
        let coin = try XCTUnwrap(txo(container, txid: txid(0x71)))
        XCTAssertTrue(coin.isSpent)
        XCTAssertNil(coin.spendingTransaction, "no spender is invented")
        XCTAssertEqual(try pendingCount(container), 0, "claims on a settled coin are dropped")
        XCTAssertEqual(try restoredUtxoCount(handler), 0)
        // The engine was asked about exactly this coin, with the store's
        // own account and script — the ownership it checks.
        XCTAssertEqual(engine.classified.count, 1)
        XCTAssertEqual(engine.classified.first?.account, bip44)
        XCTAssertEqual(engine.classified.first?.scriptPubKey, fixtureScript)
        XCTAssertEqual(engine.releases, 2, "the heal page's and the classified page's guards are released")
        XCTAssertFalse(engine.isHoldingVerdicts)
    }

    /// The engine is asked off the persistence queue and the verdict is
    /// applied on it; a persistence round that opens AND commits in that gap
    /// can re-credit the very coin (a reorg of its spender hands it back in
    /// `utxos_added`). The apply must refuse a verdict read before that
    /// round, and the page is classified again against the store as it is
    /// now — here the engine holds the coin again, so nothing is flipped.
    func testAVerdictReadBeforeAnInterveningRoundIsNotAppliedAndThePageIsReclassified() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x72))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x72), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])
        let walletId = self.walletId
        let classifies = Counter()
        engine.onClassify = {
            // Only the first classify sees the world move: a round commits
            // between this read and the apply, and after it the engine
            // holds the coin again.
            guard classifies.next() == 1 else { return }
            handler.beginChangeset(walletId: walletId)
            _ = handler.endChangeset(walletId: walletId, success: true)
            engine.setVerdict(outpoint, .unspent)
        }

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.staleRetries, 1, "the first verdict was read before the round and refused")
        XCTAssertEqual(engine.classifyCalls, 2, "the page is classified again after the refusal")
        XCTAssertEqual(report.flipped, 0)
        XCTAssertEqual(report.unspent, 1)
        XCTAssertEqual(report.storeRows, 1)
        XCTAssertEqual(engine.staleAsks, [1], "whether to retry the stale page is the engine's call")
        XCTAssertEqual(engine.events, [
            "heal", "release", "healApplied",
            "classify", "release", "classify", "release", "classifyApplied",
        ])
        XCTAssertEqual(engine.classifyApplied, [nil], "only the attempt that applied is reported, as the last page")
        XCTAssertEqual(
            engine.classifiedWhileHeld, 0,
            "the stale page's guard goes before the page is asked about again"
        )
        let coin = try XCTUnwrap(txo(container, txid: txid(0x72)))
        XCTAssertFalse(coin.isSpent, "a coin the engine re-credited in the gap stays unspent")
    }

    /// A round still open when the verdicts come back may already have
    /// staged a re-credit, and the run holds the engine's guard across the
    /// apply, so it must not wait there for the round to close: the page is
    /// stale, the guard goes, and the page is read again — here after the
    /// round closed, so the read is not deferred.
    func testARoundOpenAtTheApplyIsAStalePageNotAWaitUnderTheGuard() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x86))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x86), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])
        let walletId = self.walletId
        let classifies = Counter()
        let releases = Counter()
        engine.onClassify = {
            guard classifies.next() == 1 else { return }
            handler.beginChangeset(walletId: walletId)
        }
        engine.onRelease = {
            // The first release after the first classification; the heal
            // page's release comes before it.
            guard engine.classifyCalls == 1, releases.next() == 1 else { return }
            _ = handler.endChangeset(walletId: walletId, success: true)
        }

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.staleRetries, 1)
        XCTAssertEqual(report.retries, 0, "no store step was deferred: the apply answered a stale page")
        XCTAssertEqual(report.flipped, 1, "the page read after the round closed is applied")
        XCTAssertEqual(engine.events, [
            "heal", "release", "healApplied",
            "classify", "release", "classify", "release", "classifyApplied",
        ])
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0x86))).isSpent)
    }

    /// The stale-retry limit is the engine's: when it says stop, the run
    /// stops incomplete with nothing written, and the guard is released.
    func testTheRunStopsWhenTheEngineDeclinesAnotherStaleRetry() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x87))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x87), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])
        let walletId = self.walletId
        engine.onClassify = {
            handler.beginChangeset(walletId: walletId)
            _ = handler.endChangeset(walletId: walletId, success: true)
        }
        engine.retryStale = { _ in false }

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.staleRetries, 1)
        XCTAssertEqual(engine.staleAsks, [1])
        XCTAssertEqual(report.flipped, 0)
        XCTAssertEqual(engine.classifyCalls, 1)
        XCTAssertTrue(engine.classifyApplied.isEmpty, "a stale page is never reported applied")
        XCTAssertFalse(report.stoppedOnBudget, "the engine's stale limit is not the page budget")
        XCTAssertFalse(engine.isHoldingVerdicts)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x87))).isSpent)
    }

    /// The run asks the engine as many times as the engine allows and no
    /// more: Rust's own limit, through the C API.
    func testTheRunFollowsTheEnginesStaleRetryLimit() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x88))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x88), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])
        let walletId = self.walletId
        engine.onClassify = {
            handler.beginChangeset(walletId: walletId)
            _ = handler.endChangeset(walletId: walletId, success: true)
        }

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        let asks = engine.staleAsks
        XCTAssertEqual(asks, Array(1...asks.count), "counted in a row, one ask per stale page")
        XCTAssertTrue(platform_wallet_txo_reconcile_retry_stale_page(UInt32(asks.count - 1)))
        XCTAssertFalse(
            platform_wallet_txo_reconcile_retry_stale_page(UInt32(asks.count)),
            "the run stopped at the first stale page the engine declined"
        )
        XCTAssertEqual(engine.classifyCalls, asks.count)
        XCTAssertEqual(engine.classifiedWhileHeld, 0)
        XCTAssertFalse(engine.isHoldingVerdicts)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x88))).isSpent)
    }

    private final class Recorder: @unchecked Sendable {
        private let lock = NSLock()
        private var _values: [Int] = []
        func append(_ value: Int) { lock.withLock { _values.append(value) } }
        var values: [Int] { lock.withLock { _values } }
    }

    private final class Counter: @unchecked Sendable {
        private let lock = NSLock()
        private var value = 0
        func next() -> Int { lock.withLock { value += 1; return value } }
    }

    // MARK: 2. Absence from both inventories changes nothing

    func testARowAbsentFromBothInventoriesIsLeftUnchanged() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x72))
        try seedUnspentTxo(in: container, txid: txid(0x73))
        let notOwned = PersistentTxo.makeOutpoint(txid: txid(0x73), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [notOwned: .notOwned])

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.storeRows, 2)
        XCTAssertEqual(report.unknown, 1)
        XCTAssertEqual(report.notOwned, 1)
        XCTAssertEqual(report.mutations, 0)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x72))).isSpent)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x73))).isSpent)
        XCTAssertEqual(try txoCount(container), 2, "nothing is ever deleted")
        XCTAssertEqual(try restoredUtxoCount(handler), 2)
    }

    // MARK: 3. Engine coin missing from the store is inserted, validated

    func testAnEngineCoinMissingFromTheStoreIsInsertedWhenValid() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container, withCoinJoinAccount: true)
        try fileAddress(in: container)
        try fileAddress(in: container, address: coinJoinAddress, underAccountType: 1)
        let valid = engineUtxo(txid: txid(0x74))
        let coinJoinValid = engineUtxo(account: coinJoin, txid: txid(0x75), amount: 100_001, address: coinJoinAddress)
        let engine = FakeCoreTxoEngine(inventory: [valid, coinJoinValid])

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.engineRows, 2)
        XCTAssertEqual(report.inserted, 2)
        XCTAssertEqual(report.insertedDuffs, 19_549 + 100_001)
        let coin = try XCTUnwrap(txo(container, txid: txid(0x74)))
        XCTAssertFalse(coin.isSpent)
        XCTAssertTrue(coin.isConfirmed)
        XCTAssertEqual(coin.amount, 19_549)
        XCTAssertEqual(coin.address, fixtureAddress)
        XCTAssertEqual(coin.scriptPubKey, fixtureScript)
        XCTAssertEqual(coin.height, 2_391_743)
        XCTAssertEqual(coin.walletId, walletId)
        XCTAssertEqual(coin.account?.accountType, 0)
        XCTAssertEqual(coin.coreAddress?.address, fixtureAddress, "linked to its address row")
        XCTAssertEqual(coin.transaction?.txid, txid(0x74), "a stub parent row holds the relationship")
        XCTAssertEqual(coin.transaction?.transactionData, Data())
        let mixed = try XCTUnwrap(txo(container, txid: txid(0x75)))
        XCTAssertEqual(mixed.account?.accountType, 1, "filed under the account the engine named")
        XCTAssertEqual(mixed.coreAddress?.address, coinJoinAddress)
        XCTAssertEqual(try restoredUtxoCount(handler), 2)
    }

    /// Which coins may be healed is the engine's verdict, not the store's:
    /// a deep, confirmed coin the engine calls immature or invalid is left
    /// out, and a shallow one it calls eligible goes in. The store only adds
    /// what needs the store — the account the coin is filed under.
    func testTheHealPassFollowsTheEnginesVerdicts() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container) // BIP44 only: no CoinJoin account row
        try fileAddress(in: container)
        let eligible = engineUtxo(txid: txid(0x76), height: 2_535_890, isConfirmed: false)
        let immature = engineUtxo(txid: txid(0x77))
        let invalid = engineUtxo(txid: txid(0x78))
        let unresolved = engineUtxo(account: coinJoin, txid: txid(0x79))
        let malformed = engineUtxo(txid: Data(repeating: 0x7a, count: 31))
        let engine = FakeCoreTxoEngine(
            inventory: [eligible, immature, invalid, unresolved, malformed],
            healVerdicts: [immature.outpoint: .immature, invalid.outpoint: .invalid]
        )

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.engineRows, 5)
        XCTAssertEqual(report.inserted, 1)
        XCTAssertEqual(report.skippedImmature, 1)
        XCTAssertEqual(report.skippedInvalid, 2, "the engine's invalid verdict, and a txid that does not decode")
        XCTAssertEqual(report.skippedUnresolvedAccount, 1)
        XCTAssertEqual(report.skippedMissingAddress, 0)
        let healed = try XCTUnwrap(txo(container, txid: txid(0x76)))
        XCTAssertTrue(healed.isConfirmed, "an eligible coin is engine-confirmed")
        for byte: UInt8 in [0x77, 0x78, 0x79] {
            XCTAssertNil(try txo(container, txid: txid(byte)), "coin \(byte) must not be healed")
        }
        XCTAssertEqual(try txoCount(container), 1)
    }

    func testTheEnginesCodesMapOntoTheSwiftVerdicts() {
        XCTAssertEqual(CoreTxoHealVerdict(code: UInt8(TXO_HEAL_VERDICT_ELIGIBLE)), .eligible)
        XCTAssertEqual(CoreTxoHealVerdict(code: UInt8(TXO_HEAL_VERDICT_IMMATURE)), .immature)
        XCTAssertEqual(CoreTxoHealVerdict(code: UInt8(TXO_HEAL_VERDICT_INVALID)), .invalid)
        XCTAssertEqual(CoreTxoHealVerdict(code: 0xff), .invalid, "a code this build does not know vouches for nothing")

        let gate: [(UInt8, CoreTxoReconcileSkipReason)] = [
            (UInt8(TXO_RECONCILE_SKIP_WALLET_UNKNOWN), .walletUnknown),
            (UInt8(TXO_RECONCILE_SKIP_ALREADY_RUNNING), .alreadyRunning),
            (UInt8(TXO_RECONCILE_SKIP_NOT_STEADY_STATE), .notSteadyState),
            (UInt8(TXO_RECONCILE_SKIP_TIP_UNAVAILABLE), .tipUnavailable),
            (UInt8(TXO_RECONCILE_SKIP_SYNC_FAULT_DETECTED), .syncFaultDetected),
            (UInt8(TXO_RECONCILE_SKIP_WALLET_BEHIND_TIP), .walletBehindTip),
        ]
        for (code, reason) in gate {
            XCTAssertEqual(CoreTxoReconcileSkipReason(gateCode: code), reason)
        }
        XCTAssertNil(CoreTxoReconcileSkipReason(gateCode: UInt8(TXO_RECONCILE_GATE_RUN)))
        XCTAssertNil(CoreTxoReconcileSkipReason(gateCode: 0xff))
    }

    /// A coin the engine holds and the store lacks, whose outpoint a
    /// pending-input claim already names: the heal inserts the row and the
    /// drain writes it spent on the spot. Nothing was repaired — the engine
    /// still holds the coin — but a row was written, so the run reports it
    /// as a mutation rather than as a clean, all-zero pass.
    func testAHealTheDrainWritesSpentIsReportedAsAMutation() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        // The spender is already a confirmed row of the store; only the coin
        // it consumed is missing (the funding record never reached the
        // store), so its input claim is still pending.
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x7d), vout: 0)
        let context = ModelContext(container)
        let spender = PersistentTransaction(
            txid: txid(0x7e),
            transactionData: Data(repeating: 0x05, count: 10),
            context: 3,
            blockHeight: 2_391_800,
            netAmount: -19_549
        )
        context.insert(spender)
        context.insert(PersistentPendingInput(
            outpoint: outpoint,
            inputIndex: 0,
            spendingTxid: txid(0x7e),
            spendingTransaction: spender,
            walletId: walletId
        ))
        try context.save()
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x7d))])

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.engineRows, 1)
        XCTAssertEqual(report.healedSpent, 1)
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(report.flipped, 0)
        XCTAssertEqual(report.mutations, 1, "a row was written, even though nothing was repaired")
        let coin = try XCTUnwrap(txo(container, txid: txid(0x7d)))
        XCTAssertTrue(coin.isSpent)
        XCTAssertEqual(try pendingCount(container), 0, "the claim was consumed by the drain")
        XCTAssertEqual(try restoredUtxoCount(handler), 0)
    }

    /// A store read that fails inside the heal pass is a failure, not a
    /// skip: the account lookup cannot tell "no such account" from "could
    /// not read", so it must not answer the former when the latter
    /// happened. The run stops, counts the store failure, inserts nothing
    /// — and reports it as incomplete rather than as an unresolved account.
    func testTheRunStopsWhenTheAccountLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentAccount.self)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x83))])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.skippedUnresolvedAccount, 0, "a failed read is not a missing account")
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(engine.healApplied, 0, "a failed page is never reported applied")
        XCTAssertEqual(engine.checkpoint, nil)
        XCTAssertNil(try txo(container, txid: txid(0x83)))
        XCTAssertTrue(injector.observedReads.contains("PersistentAccount"))
    }

    /// A coin whose address has no store row is not healed: the restore
    /// loader rebuilds each account's address pool from its own address
    /// rows, so the coin would come back with no derivation path and fail
    /// every send that selects it. It is counted, and a later run heals it
    /// once the address is saved under the coin's account.
    func testReconcileSkipsHealWhenAddressRowMissing() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x86))])

        let first = run(handler, engine: engine)

        XCTAssertTrue(first.completed)
        XCTAssertEqual(first.engineRows, 1)
        XCTAssertEqual(first.skippedMissingAddress, 1)
        XCTAssertEqual(first.skippedUnresolvedAccount, 0)
        XCTAssertEqual(first.inserted, 0)
        XCTAssertEqual(first.mutations, 0)
        XCTAssertNil(try txo(container, txid: txid(0x86)))
        XCTAssertEqual(try txoCount(container), 0)

        try fileAddress(in: container)
        let second = run(handler, engine: engine)

        XCTAssertTrue(second.completed)
        XCTAssertEqual(second.skippedMissingAddress, 0)
        XCTAssertEqual(second.inserted, 1)
        let coin = try XCTUnwrap(txo(container, txid: txid(0x86)))
        XCTAssertEqual(coin.account?.accountType, 0)
        XCTAssertEqual(coin.coreAddress?.address, fixtureAddress)
        XCTAssertEqual(coin.coreAddress?.account?.accountType, 0, "the address row the restore pool is built from")
    }

    /// The address row must be filed under the coin's own account: a row
    /// under no account, or under another account, is not in the pool the
    /// restore loader rebuilds for the coin's account.
    func testReconcileSkipsHealWhenAddressRowUnderAnotherAccount() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container, withCoinJoinAccount: true)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x87))])

        try fileAddress(in: container, underAccountType: nil)
        let unfiled = run(handler, engine: engine)
        XCTAssertTrue(unfiled.completed)
        XCTAssertEqual(unfiled.skippedMissingAddress, 1, "an address row under no account")
        XCTAssertEqual(unfiled.inserted, 0)
        XCTAssertNil(try txo(container, txid: txid(0x87)))

        try fileAddress(in: container, underAccountType: 1)
        let elsewhere = run(handler, engine: engine)
        XCTAssertTrue(elsewhere.completed)
        XCTAssertEqual(elsewhere.skippedMissingAddress, 1, "an address row under the CoinJoin account")
        XCTAssertEqual(elsewhere.inserted, 0)
        XCTAssertNil(try txo(container, txid: txid(0x87)))

        try fileAddress(in: container, underAccountType: 0)
        let healed = run(handler, engine: engine)
        XCTAssertTrue(healed.completed)
        XCTAssertEqual(healed.skippedMissingAddress, 0)
        XCTAssertEqual(healed.inserted, 1)
        let coin = try XCTUnwrap(txo(container, txid: txid(0x87)))
        XCTAssertEqual(coin.account?.accountType, 0)
        XCTAssertEqual(coin.coreAddress?.address, fixtureAddress)
        XCTAssertEqual(try txoCount(container), 1)
    }

    /// The address lookup cannot tell "no row" from "could not read", so a
    /// failed read must not be counted as a missing address: the step fails
    /// and the run stops before any insert.
    func testTheRunStopsWhenTheAddressLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentCoreAddress.self)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        try fileAddress(in: container)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x88))])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.skippedMissingAddress, 0, "a failed read is not a missing address")
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(engine.healApplied, 0, "a failed page is never reported applied")
        XCTAssertNil(try txo(container, txid: txid(0x88)))
        XCTAssertTrue(injector.observedReads.contains("PersistentCoreAddress"))
    }

    /// The heal looks up the coin's parent transaction before filing it. A
    /// read that fails there must not read as "no record": the heal would
    /// insert an empty stub under the parent's unique txid, and the save
    /// could overwrite the real row's bytes and confirmation context. The
    /// step fails and the run stops before any insert; the parent row keeps
    /// its bytes.
    func testTheRunStopsWhenTheParentTransactionLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentTransaction.self)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        try fileAddress(in: container)
        let parentTxid = txid(0xc1)
        let parentBytes = Data(repeating: 0x06, count: 10)
        let context = ModelContext(container)
        context.insert(PersistentTransaction(
            txid: parentTxid,
            transactionData: parentBytes,
            context: 3,
            blockHeight: 2_391_743,
            netAmount: 19_549
        ))
        try context.save()
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: parentTxid)])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(report.healedSpent, 0)
        XCTAssertEqual(engine.healApplied, 0, "a failed page is never reported applied")
        XCTAssertNil(try txo(container, txid: parentTxid))
        let parents = try ModelContext(container).fetch(FetchDescriptor<PersistentTransaction>(
            predicate: #Predicate { $0.txid == parentTxid }
        ))
        XCTAssertEqual(parents.count, 1)
        XCTAssertEqual(parents.first?.transactionData, parentBytes, "the parent keeps its bytes")
        XCTAssertTrue(injector.observedReads.contains("PersistentTransaction"))
    }

    /// The heal drains any pending spend claim on the coin it files. A read
    /// of those claims that fails must not read as "no claims": the coin
    /// would be written unspent although a pending spend covers it, and be
    /// reported repaired. The step fails, nothing is inserted and the claim
    /// stays for a later run.
    func testTheRunStopsWhenThePendingInputLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentPendingInput.self)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        try fileAddress(in: container)
        let context = ModelContext(container)
        context.insert(PersistentPendingInput(
            outpoint: PersistentTxo.makeOutpoint(txid: txid(0xc2), vout: 0),
            inputIndex: 0,
            spendingTxid: txid(0xc3),
            spendingTransaction: nil,
            walletId: walletId
        ))
        try context.save()
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0xc2))])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(report.healedSpent, 0)
        XCTAssertEqual(engine.healApplied, 0, "a failed page is never reported applied")
        XCTAssertNil(try txo(container, txid: txid(0xc2)))
        XCTAssertEqual(try pendingCount(container), 1, "the claim is not consumed")
        XCTAssertTrue(injector.observedReads.contains("PersistentPendingInput"))
    }

    /// A pending claim whose spender is not linked is resolved by txid. A
    /// read that fails there must not read as "spender not arrived yet": the
    /// drain would delete the claim and leave the coin unspent. The parent
    /// read is served (a miss); the spender read faults. The step fails,
    /// nothing is inserted and the claim stays.
    func testTheRunStopsWhenThePendingSpenderLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentTransaction.self, afterServing: 1)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        try fileAddress(in: container)
        let context = ModelContext(container)
        context.insert(PersistentPendingInput(
            outpoint: PersistentTxo.makeOutpoint(txid: txid(0xc4), vout: 0),
            inputIndex: 0,
            spendingTxid: txid(0xc5),
            spendingTransaction: nil,
            walletId: walletId
        ))
        try context.save()
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0xc4))])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(report.healedSpent, 0)
        XCTAssertEqual(engine.healApplied, 0, "a failed page is never reported applied")
        XCTAssertNil(try txo(container, txid: txid(0xc4)))
        XCTAssertEqual(try pendingCount(container), 1, "the claim is not consumed")
        XCTAssertEqual(injector.readCount(of: PersistentTransaction.self), 2, "parent served, spender faulted")
        let stubTxid = txid(0xc4)
        XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentTransaction>(
            predicate: #Predicate { $0.txid == stubTxid }
        )), 0, "the parent stub was rolled back")
    }

    /// The heal pass asks the store whether it already holds each engine
    /// coin. A read that fails there must not read as "absent": that would
    /// insert a row the store may well hold. The step fails and the run
    /// stops before any insert.
    func testTheRunStopsWhenTheHealCannotReadTheStore() throws {
        let injector = FetchFaultInjector(faulting: PersistentTxo.self)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x84))])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.alreadyPresent, 0, "a failed read is not a hit either")
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(try txoCount(container), 0)
    }

    /// The classify pass re-reads each `knownUncredited` row before it
    /// flips it. A read that fails there must not read as "stale" and let
    /// the step report `.done`: the step fails, nothing staged is kept, and
    /// the row stays as it was. The page read itself is served; only the
    /// per-row lookup behind it faults.
    func testTheRunStopsWhenTheFlipLookupCannotRead() throws {
        let injector = FetchFaultInjector(faulting: PersistentTxo.self, afterServing: 1)
        let (handler, container) = try makeHandler(modelFetcher: injector)
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x85))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x85), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.storeFailures, 1)
        XCTAssertEqual(report.storeRows, 1, "the page itself was read")
        XCTAssertEqual(report.flipped, 0)
        XCTAssertEqual(report.staleRetries, 0, "a failed read is not a stale page either")
        XCTAssertFalse(engine.isHoldingVerdicts, "a failed apply still releases the guard")
        XCTAssertTrue(engine.classifyApplied.isEmpty, "a failed page is never reported applied")
        let coin = try XCTUnwrap(txo(container, txid: txid(0x85)))
        XCTAssertFalse(coin.isSpent)
    }

    // MARK: 4. The manager's own refusals

    func testTheManagerRefusesToReconcileAnUnknownOrUnconfiguredWallet() async throws {
        let unconfigured = PlatformWalletManager()
        let before = try await unconfigured.reconcileCoreTxoStore(for: walletId)
        XCTAssertEqual(before, .skipped(.notConfigured))

        let manager = PlatformWalletManager.makeForTesting(
            handle: 42,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) },
                platformAddressSyncStop: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) },
                shieldedSyncStop: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) },
                dashPaySyncStop: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) },
                dpnsSyncStop: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) },
                destroy: { _ in PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil) }
            )
        )
        // Configured, but no persistence handler and no loaded wallet: the
        // gate refuses before any native read.
        let outcome = try await manager.reconcileCoreTxoStore(for: walletId)
        XCTAssertEqual(outcome, .skipped(.notConfigured))
        _ = await manager.shutdown()
        PlatformWalletManager.destroyQueue.sync {}
    }

    // MARK: 5. Idempotent

    func testASecondRunChangesNothing() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x81))
        let flipped = PersistentTxo.makeOutpoint(txid: txid(0x81), vout: 0)
        let healed = engineUtxo(txid: txid(0x82))
        let engine = FakeCoreTxoEngine(inventory: [healed], verdicts: [flipped: .knownUncredited])

        let first = run(handler, engine: engine)
        XCTAssertEqual(first.mutations, 2)

        let second = run(handler, engine: engine)
        XCTAssertTrue(second.completed)
        XCTAssertEqual(second.mutations, 0)
        XCTAssertEqual(second.alreadyPresent, 1)
        XCTAssertEqual(second.storeRows, 1, "the healed coin is the only unspent row left")
        XCTAssertEqual(second.unknown, 1, "and the fake has no verdict for it")
        XCTAssertEqual(try txoCount(container), 2)
    }

    // MARK: 6. Wallet- and account-scoped

    func testTheReconcileTouchesOnlyTheWalletItWasAskedAbout() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedWallet(in: container, walletId: otherWalletId)
        try seedUnspentTxo(in: container, txid: txid(0x91))
        try seedUnspentTxo(in: container, walletId: otherWalletId, txid: txid(0x92))
        let mine = PersistentTxo.makeOutpoint(txid: txid(0x91), vout: 0)
        let theirs = PersistentTxo.makeOutpoint(txid: txid(0x92), vout: 0)
        // The fake would flip both if asked; only one may be asked.
        let engine = FakeCoreTxoEngine(verdicts: [mine: .knownUncredited, theirs: .knownUncredited])

        let report = run(handler, engine: engine)

        XCTAssertEqual(report.storeRows, 1)
        XCTAssertEqual(report.flipped, 1)
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0x91))).isSpent)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x92))).isSpent, "the other wallet's coin is untouched")
        XCTAssertEqual(engine.classified.map(\.outpoint), [mine])
    }

    // MARK: 8. Repeated restart without rescan does not resurrect repaired funds

    func testRepeatedRelaunchesRestoreNothingForARepairedCoin() throws {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("txo-reconcile-\(UUID().uuidString).sqlite")
        defer {
            for suffix in ["", "-wal", "-shm"] {
                try? FileManager.default.removeItem(at: URL(fileURLWithPath: url.path + suffix))
            }
        }
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0xa1), vout: 0)
        do {
            let (handler, container) = try makeHandler(url: url)
            try seedWallet(in: container)
            try seedUnspentTxo(in: container, txid: txid(0xa1))
            XCTAssertEqual(try restoredUtxoCount(handler), 1, "the phantom the engine would be handed")
            let report = run(handler, engine: FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited]))
            XCTAssertEqual(report.flipped, 1)
            XCTAssertEqual(try restoredUtxoCount(handler), 0)
        }
        for _ in 0..<2 {
            let (handler, container) = try makeHandler(url: url)
            XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0xa1))).isSpent)
            XCTAssertEqual(try restoredUtxoCount(handler), 0, "a relaunch without a rescan restores nothing")
        }
    }

    // MARK: 9. A correct wallet stays untouched

    func testAConsistentStoreYieldsZeroMutations() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0xb1))
        try seedUnspentTxo(in: container, txid: txid(0xb2), isSpent: true)
        let unspent = PersistentTxo.makeOutpoint(txid: txid(0xb1), vout: 0)
        // The engine holds exactly the store's unspent coin, and says so.
        let engine = FakeCoreTxoEngine(
            inventory: [engineUtxo(txid: txid(0xb1))],
            verdicts: [unspent: .unspent]
        )

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.mutations, 0)
        XCTAssertEqual(report.alreadyPresent, 1)
        XCTAssertEqual(report.unspent, 1)
        XCTAssertEqual(report.storeRows, 1, "spent rows are never even asked about")
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0xb1))).isSpent)
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0xb2))).isSpent, "never un-marked")
        XCTAssertEqual(try txoCount(container), 2)
    }

    // MARK: Never un-mark, never delete

    func testASpentRowTheEngineStillHoldsIsNeverUnmarked() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0xc1), isSpent: true)
        // The engine claims to hold the coin the store says is spent: a live
        // spend racing the engine is indistinguishable from lost residue,
        // and un-marking mid-payment would let the wallet double-spend.
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0xc1))])

        let report = run(handler, engine: engine)

        XCTAssertEqual(report.alreadyPresent, 1)
        XCTAssertEqual(report.mutations, 0)
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0xc1))).isSpent)
        XCTAssertEqual(try restoredUtxoCount(handler), 0)
    }

    // MARK: Run shape

    func testTheRunStopsAtTheFirstFailedEngineReadAndKeepsWhatLanded() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        try seedUnspentTxo(in: container, txid: txid(0xd1))
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0xd2))])
        engine.failClassify = true

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertEqual(report.transportFailures, 1)
        XCTAssertFalse(engine.isHoldingVerdicts, "a failed classification holds nothing")
        XCTAssertEqual(report.inserted, 1, "the heal pass landed before the classify pass failed")
        XCTAssertNotNil(try txo(container, txid: txid(0xd2)))
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0xd1))).isSpent)
    }

    func testTheHealPassWalksEveryPageOfTheInventory() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        let inventory = (0..<5).map { engineUtxo(txid: txid(0xe0 + UInt8($0))) }
        let engine = FakeCoreTxoEngine(inventory: inventory)

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertEqual(engine.pageCalls, 3)
        XCTAssertEqual(report.engineRows, 5)
        XCTAssertEqual(report.inserted, 5)
        XCTAssertEqual(try txoCount(container), 5)
    }

    /// Each heal page is read under an engine guard that is held until the
    /// page's rows are written, so no fork can drop a coin the page offers
    /// before it lands; the guard goes before the next page is read.
    func testEachHealPageIsWrittenUnderItsGuardAndReleasedBeforeTheNext() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        let inventory = (0..<5).map { engineUtxo(txid: txid(0x90 + UInt8($0))) }
        let engine = FakeCoreTxoEngine(inventory: inventory)
        let rowsAtRelease = Recorder()
        engine.onRelease = {
            guard engine.classifyCalls == 0 else { return }
            rowsAtRelease.append((try? ModelContext(container).fetchCount(FetchDescriptor<PersistentTxo>())) ?? -1)
        }

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.inserted, 5)
        XCTAssertEqual(rowsAtRelease.values, [2, 4, 5], "each page was written before its guard went")
        XCTAssertEqual(Array(engine.events.prefix(9)), [
            "heal", "release", "healApplied",
            "heal", "release", "healApplied",
            "heal", "release", "healApplied",
        ])
        XCTAssertEqual(engine.pagedWhileHeld, 0)
        XCTAssertFalse(engine.isHoldingVerdicts)
    }

    /// A heal step deferred for an open round must not wait for it under the
    /// guard (the round's writer may need the engine's lock), and the run
    /// does not wait for it at all: the guard goes, the run stops with the
    /// page not reported applied, and the wallet's next run reads it again.
    func testADeferredHealStepReleasesItsGuardAndStopsTheRun() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x9a))])
        let walletId = self.walletId
        handler.beginChangeset(walletId: walletId)
        let report = run(handler, engine: engine)
        _ = handler.endChangeset(walletId: walletId, success: true)

        XCTAssertFalse(report.completed)
        XCTAssertTrue(report.stoppedOnOpenRound)
        XCTAssertFalse(report.stoppedOnBudget)
        XCTAssertEqual(report.retries, 1)
        XCTAssertEqual(report.engineRows, 0, "a deferred page is not walked")
        XCTAssertEqual(report.inserted, 0)
        XCTAssertEqual(engine.pageCalls, 1, "the run does not read the page again itself")
        XCTAssertEqual(engine.healApplied, 0)
        XCTAssertEqual(engine.events, ["heal", "release"], "the guard goes; nothing is reported applied")
        XCTAssertNil(engine.checkpoint, "nothing moved: the next run starts at the same page")
        XCTAssertFalse(engine.isHoldingVerdicts)
        XCTAssertNil(try txo(container, txid: txid(0x9a)))

        // The round closed: the wallet's next run reads the same page and
        // applies it.
        let next = run(handler, engine: engine)

        XCTAssertTrue(next.completed)
        XCTAssertFalse(next.stoppedOnOpenRound)
        XCTAssertEqual(next.inserted, 1)
        XCTAssertEqual(engine.healApplied, 1)
        XCTAssertNotNil(try txo(container, txid: txid(0x9a)))
    }

    func testTheClassifyPassWalksEveryUnspentRowAcrossFlips() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        var verdicts: [Data: CoreOutpointClass] = [:]
        for i in 0..<5 {
            try seedUnspentTxo(in: container, txid: txid(0xf0 + UInt8(i)))
            verdicts[PersistentTxo.makeOutpoint(txid: txid(0xf0 + UInt8(i)), vout: 0)] = .knownUncredited
        }
        let engine = FakeCoreTxoEngine(verdicts: verdicts)

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.storeRows, 5)
        XCTAssertEqual(report.flipped, 5, "flipping rows out of the page does not skip the next ones")
        XCTAssertEqual(try restoredUtxoCount(handler), 0)
        XCTAssertEqual(engine.classifyCalls, 3)
        XCTAssertEqual(engine.releases, 4, "one guard per page, the heal page's included, each released")
        XCTAssertEqual(engine.classifiedWhileHeld, 0)
    }

    /// An unspent row of the wallet with no account carries no claim the
    /// engine could check: it is counted, never asked about, never touched.
    func testAnUnspentRowWithNoAccountIsCountedNotAsked() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x89))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x89), vout: 0)
        do {
            let context = ModelContext(container)
            let row = try XCTUnwrap(context.fetch(
                FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.outpoint == outpoint })
            ).first)
            row.account = nil
            try context.save()
        }
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])

        let report = run(handler, engine: engine)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.unresolvedAccount, 1)
        XCTAssertEqual(report.storeRows, 0)
        XCTAssertEqual(engine.classifyCalls, 1, "the page is still read as one page, with nothing to ask")
        XCTAssertTrue(engine.classified.isEmpty)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x89))).isSpent)
    }

    // MARK: Page budget and resume

    private func cursor(_ offset: Int) -> Data {
        PlatformWalletManager.coreTxoStoreCursor(offset: offset)
    }

    /// A run that has read its budget is told so by its next read: it stops
    /// there, holding nothing. Here every classification comes back stale,
    /// so no classify page is reported applied and the budget runs out on a
    /// read; the next run classifies the page again.
    func testARunStopsWhenAReadSaysTheBudgetIsSpent() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x41))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x41), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited], budget: 3)
        let walletId = self.walletId
        engine.onClassify = {
            handler.beginChangeset(walletId: walletId)
            _ = handler.endChangeset(walletId: walletId, success: true)
        }
        engine.retryStale = { _ in true }

        let report = run(handler, engine: engine)

        XCTAssertFalse(report.completed)
        XCTAssertTrue(report.stoppedOnBudget)
        XCTAssertFalse(report.resumedFromCheckpoint)
        XCTAssertEqual(engine.budgetSpentReads, 1)
        XCTAssertEqual(engine.classifyCalls, 3, "two stale pages, then a read the budget refused")
        XCTAssertEqual(report.staleRetries, 2)
        XCTAssertEqual(report.storeRows, 0, "a page the run never applied is not counted")
        XCTAssertEqual(report.flipped, 0)
        XCTAssertEqual(report.transportFailures, 0, "a spent budget is not a failure")
        XCTAssertTrue(engine.classifyApplied.isEmpty, "no stale page is reported applied")
        XCTAssertFalse(engine.isHoldingVerdicts)
        XCTAssertEqual(engine.checkpoint, .classify(Data()), "the next run classifies from the first row")
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x41))).isSpent)
    }

    /// The classify pass's page read is a guard-free store step: a round
    /// open when it runs stops the run before the page is classified, with
    /// nothing reported applied past the heal pass, and the wallet's next
    /// run starts at the classify pass's first page.
    func testADeferredStorePageReadStopsTheRunBeforeItIsClassified() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x42))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x42), vout: 0)
        let engine = FakeCoreTxoEngine(verdicts: [outpoint: .knownUncredited])
        let walletId = self.walletId
        // The heal page is empty, so it takes no store step and is reported
        // applied; the first store step is the classify pass's page read.
        handler.beginChangeset(walletId: walletId)
        let report = run(handler, engine: engine)
        _ = handler.endChangeset(walletId: walletId, success: true)

        XCTAssertFalse(report.completed)
        XCTAssertTrue(report.stoppedOnOpenRound)
        XCTAssertFalse(report.stoppedOnBudget)
        XCTAssertEqual(report.retries, 1)
        XCTAssertEqual(report.storeRows, 0)
        XCTAssertEqual(engine.classifyCalls, 0, "the deferred page is never classified")
        XCTAssertTrue(engine.classifyApplied.isEmpty, "the deferred page is not reported applied")
        XCTAssertEqual(engine.events, ["heal", "release", "healApplied"])
        XCTAssertEqual(engine.checkpoint, .classify(Data()), "the next run classifies from the first row")
        XCTAssertFalse(engine.isHoldingVerdicts)
        XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x42))).isSpent)

        // The round closed: the next run resumes at the classify pass.
        let next = run(handler, engine: engine)

        XCTAssertTrue(next.completed)
        XCTAssertTrue(next.resumedFromCheckpoint)
        XCTAssertFalse(next.stoppedOnOpenRound)
        XCTAssertEqual(next.flipped, 1)
        XCTAssertEqual(engine.classifyApplied, [nil])
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0x42))).isSpent)
    }

    /// The applied report says whether the run may read another page; when
    /// it says no before the pass's end, the run stops there, on the budget.
    func testARunStopsWhenAnAppliedReportLeavesNoBudgetMidPass() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        let inventory = (0..<5).map { engineUtxo(txid: txid(0x50 + UInt8($0))) }
        let engine = FakeCoreTxoEngine(inventory: inventory, budget: 2)

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertFalse(report.completed)
        XCTAssertTrue(report.stoppedOnBudget)
        XCTAssertEqual(engine.budgetSpentReads, 0, "the applied report said stop; no read was refused")
        XCTAssertEqual(engine.pageCalls, 2)
        XCTAssertEqual(engine.healApplied, 2)
        XCTAssertEqual(engine.classifyCalls, 0)
        XCTAssertEqual(report.engineRows, 4)
        XCTAssertEqual(report.inserted, 4)
        XCTAssertEqual(engine.checkpoint, .heal(4))
        XCTAssertEqual(try txoCount(container), 4, "what landed stays")
    }

    /// A heal pass that reaches the inventory's end with no budget left stops
    /// before the classify pass; the next run starts there.
    func testAHealPassThatEndsWithNoBudgetLeftStopsBeforeTheClassifyPass() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x58))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x58), vout: 0)
        let engine = FakeCoreTxoEngine(
            inventory: [engineUtxo(txid: txid(0x59))],
            verdicts: [outpoint: .knownUncredited],
            budget: 1
        )

        let first = run(handler, engine: engine, pageSize: 4)

        XCTAssertFalse(first.completed)
        XCTAssertTrue(first.stoppedOnBudget)
        XCTAssertEqual(first.inserted, 1)
        XCTAssertEqual(engine.classifyCalls, 0)
        XCTAssertEqual(engine.checkpoint, .classify(Data()))

        let second = run(handler, engine: engine, pageSize: 4)

        XCTAssertTrue(second.completed, "the store's last page ends the cycle, budget or not")
        XCTAssertFalse(second.stoppedOnBudget)
        XCTAssertTrue(second.resumedFromCheckpoint)
        XCTAssertEqual(engine.pageCalls, 1, "the resumed run reads no heal page")
        XCTAssertEqual(second.engineRows, 0)
        XCTAssertEqual(second.storeRows, 2)
        XCTAssertEqual(second.flipped, 1)
        XCTAssertEqual(engine.classifyApplied, [nil], "reported as the store's last page")
        XCTAssertNil(engine.checkpoint, "the cycle ended")
    }

    /// A wallet larger than one run's budget is covered over several runs,
    /// each starting where the last applied page left the wallet, and the
    /// cycle ends on the store's last page.
    func testACycleLargerThanTheBudgetIsCoveredOverSeveralRuns() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        for i in 0..<5 {
            try seedUnspentTxo(in: container, txid: txid(0x60 + UInt8(i)))
        }
        let inventory = (0..<5).map { engineUtxo(txid: txid(0x60 + UInt8($0))) }
        let engine = FakeCoreTxoEngine(inventory: inventory, budget: 2)

        let first = run(handler, engine: engine, pageSize: 2)
        XCTAssertTrue(first.stoppedOnBudget)
        XCTAssertFalse(first.completed)
        XCTAssertFalse(first.resumedFromCheckpoint)
        XCTAssertEqual(first.engineRows, 4)
        XCTAssertEqual(first.alreadyPresent, 4)
        XCTAssertEqual(engine.checkpoint, .heal(4))

        let second = run(handler, engine: engine, pageSize: 2)
        XCTAssertTrue(second.stoppedOnBudget)
        XCTAssertTrue(second.resumedFromCheckpoint)
        XCTAssertEqual(second.engineRows, 1, "the heal pass picked up at the fifth coin")
        XCTAssertEqual(second.storeRows, 2)
        XCTAssertEqual(engine.checkpoint, .classify(cursor(2)))

        let third = run(handler, engine: engine, pageSize: 2)
        XCTAssertTrue(third.completed)
        XCTAssertFalse(third.stoppedOnBudget)
        XCTAssertTrue(third.resumedFromCheckpoint)
        XCTAssertEqual(third.engineRows, 0)
        XCTAssertEqual(third.storeRows, 3, "the classify pass picked up at the third row")
        XCTAssertEqual(engine.pageCalls, 3, "no heal page was read twice")
        XCTAssertEqual(engine.classifyApplied, [cursor(2), cursor(4), nil])
        XCTAssertNil(engine.checkpoint)

        let fourth = run(handler, engine: engine, pageSize: 2)
        XCTAssertFalse(fourth.resumedFromCheckpoint, "a new cycle")
        XCTAssertEqual(fourth.mutations, 0)
    }

    /// The classify pass reads every store page as a page of the run, an
    /// empty one too: here the first page holds only legacy rows (no
    /// wallet id stamped) that resolve to another wallet — the read cannot
    /// exclude them, only the post-filter can — and the second, read
    /// because the first was full, holds none.
    func testAnEmptyStorePageIsStillClassifiedAndReported() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedWallet(in: container, walletId: otherWalletId)
        try seedUnspentTxo(in: container, walletId: otherWalletId, txid: txid(0x70), legacyEmptyWalletId: true)
        try seedUnspentTxo(in: container, walletId: otherWalletId, txid: txid(0x71), legacyEmptyWalletId: true)
        let engine = FakeCoreTxoEngine()

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.storeRows, 0)
        XCTAssertEqual(engine.classifyCalls, 2)
        XCTAssertTrue(engine.classified.isEmpty, "nothing was asked about")
        XCTAssertEqual(engine.classifyApplied, [cursor(2), nil])
        XCTAssertEqual(Array(engine.events.suffix(6)), [
            "classify", "release", "classifyApplied",
            "classify", "release", "classifyApplied",
        ])
    }

    /// Another wallet's unspent rows ahead of this wallet's in the store's
    /// order cost this run nothing: the read is scoped to the wallet (and
    /// legacy rows with no id), so a budget that could not page past three
    /// full pages of the other wallet's rows still reaches and classifies
    /// this wallet's rows in one run, and its legacy row too.
    func testOtherWalletsRowsAheadDoNotSpendTheRunsBudget() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try seedWallet(in: container, walletId: otherWalletId)
        for i in 0..<6 {
            try seedUnspentTxo(in: container, walletId: otherWalletId, txid: txid(0x60 + UInt8(i)))
        }
        try seedUnspentTxo(in: container, txid: txid(0x68))
        try seedUnspentTxo(in: container, txid: txid(0x69), legacyEmptyWalletId: true)
        let mine = PersistentTxo.makeOutpoint(txid: txid(0x68), vout: 0)
        let mineLegacy = PersistentTxo.makeOutpoint(txid: txid(0x69), vout: 0)
        // One heal page (the empty inventory) plus two classify pages — the
        // full page of this wallet's rows and the empty one after it.
        // Walking the other wallet's three pages first would need six.
        let engine = FakeCoreTxoEngine(verdicts: [mine: .knownUncredited], budget: 3)

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertTrue(report.completed)
        XCTAssertFalse(report.stoppedOnBudget)
        XCTAssertEqual(report.storeRows, 2)
        XCTAssertEqual(report.flipped, 1)
        XCTAssertEqual(Set(engine.classified.map(\.outpoint)), [mine, mineLegacy])
        XCTAssertEqual(engine.classifyApplied, [cursor(1), nil], "the flipped row left the set")
        XCTAssertTrue(try XCTUnwrap(txo(container, txid: txid(0x68))).isSpent)
        for i in 0..<6 {
            XCTAssertFalse(try XCTUnwrap(txo(container, txid: txid(0x60 + UInt8(i)))).isSpent)
        }
    }

    /// A run that starts at the classify pass reads no heal page and walks
    /// the store from the offset its start cursor names; a cursor that does
    /// not decode starts at the first row.
    func testTheClassifyPassResumesAtTheStartCursorsOffset() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        for i in 0..<4 {
            try seedUnspentTxo(in: container, txid: txid(0x7a + UInt8(i)))
        }
        let engine = FakeCoreTxoEngine(inventory: [engineUtxo(txid: txid(0x7a))])

        let report = run(handler, engine: engine, pageSize: 2, start: .classify(after: cursor(2)))

        XCTAssertTrue(report.completed)
        XCTAssertTrue(report.resumedFromCheckpoint)
        XCTAssertEqual(engine.pageCalls, 0)
        XCTAssertEqual(report.storeRows, 2, "rows before the offset are not read again")
        XCTAssertEqual(engine.classified.count, 2)
        XCTAssertEqual(engine.classifyApplied, [cursor(4), nil])

        let malformed = FakeCoreTxoEngine()
        let fromStart = run(handler, engine: malformed, pageSize: 2, start: .classify(after: Data([1, 2, 3])))
        XCTAssertTrue(fromStart.completed)
        XCTAssertEqual(fromStart.storeRows, 4)
    }

    func testTheStoreCursorIsTheOffsetAsEightLittleEndianBytes() {
        XCTAssertEqual(cursor(0x0102), Data([0x02, 0x01, 0, 0, 0, 0, 0, 0]))
        for offset in [0, 1, 512, 1 << 40] {
            XCTAssertEqual(PlatformWalletManager.coreTxoStoreOffset(cursor: cursor(offset)), offset)
        }
        XCTAssertLessThanOrEqual(cursor(Int.max).count, CoreTxoReconcileFFI.storeCursorMax)
        XCTAssertEqual(PlatformWalletManager.coreTxoStoreOffset(cursor: Data()), 0, "empty: the first row")
        XCTAssertEqual(PlatformWalletManager.coreTxoStoreOffset(cursor: Data(count: 7)), 0)
        XCTAssertEqual(PlatformWalletManager.coreTxoStoreOffset(cursor: Data(repeating: 1, count: 9)), 0)
        XCTAssertEqual(
            PlatformWalletManager.coreTxoStoreOffset(cursor: Data(repeating: 0xff, count: 8)), 0,
            "an offset past Int.max is malformed"
        )
    }

    /// Each page is reported applied only once its store step has committed
    /// and its guard is released — the report resolves the manager handle,
    /// which must never be waited for under a guard.
    func testEachPageIsReportedAppliedAfterItsStepAndItsRelease() throws {
        let (handler, container) = try makeHandler()
        try seedWallet(in: container)
        try fileAddress(in: container)
        try seedUnspentTxo(in: container, txid: txid(0x80))
        let outpoint = PersistentTxo.makeOutpoint(txid: txid(0x80), vout: 0)
        let inventory = (1...3).map { engineUtxo(txid: txid(0x80 + UInt8($0))) }
        let engine = FakeCoreTxoEngine(inventory: inventory, verdicts: [outpoint: .knownUncredited])
        let seen = StoreSnapshots()
        engine.onApplied = {
            let context = ModelContext(container)
            let rows = (try? context.fetchCount(FetchDescriptor<PersistentTxo>())) ?? -1
            let spent = (try? context.fetchCount(FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { $0.isSpent == true }))) ?? -1
            seen.append("\(rows)/\(spent)")
        }

        let report = run(handler, engine: engine, pageSize: 2)

        XCTAssertTrue(report.completed)
        XCTAssertEqual(report.inserted, 3)
        XCTAssertEqual(report.flipped, 1)
        XCTAssertEqual(
            seen.values, ["3/0", "4/0", "4/1", "4/1", "4/1"],
            "each heal page's rows and the flip were committed before the page was reported"
        )
        XCTAssertEqual(engine.appliedWhileHeld, 0)
        let events = engine.events
        for (index, event) in events.enumerated() where event.hasSuffix("Applied") {
            XCTAssertEqual(events[index - 1], "release", "the guard goes first, at event \(index)")
        }
    }

    /// A run that stopped on its budget or on an open persistence round
    /// having written nothing is an expected state, logged like a clean run;
    /// a write, or any other stop, is a warning.
    func testABudgetStopWithNothingWrittenIsNotAWarning() {
        var clean = CoreTxoReconcileReport()
        XCTAssertEqual(PlatformWalletManager.summarySeverity(clean), .info)
        clean.resumedFromCheckpoint = true
        XCTAssertEqual(PlatformWalletManager.summarySeverity(clean), .info)

        var budget = CoreTxoReconcileReport()
        budget.completed = false
        budget.stoppedOnBudget = true
        XCTAssertEqual(PlatformWalletManager.summarySeverity(budget), .info)
        budget.inserted = 1
        XCTAssertEqual(PlatformWalletManager.summarySeverity(budget), .warning)

        var openRound = CoreTxoReconcileReport()
        openRound.completed = false
        openRound.stoppedOnOpenRound = true
        openRound.retries = 1
        XCTAssertEqual(PlatformWalletManager.summarySeverity(openRound), .info)
        openRound.flipped = 1
        XCTAssertEqual(PlatformWalletManager.summarySeverity(openRound), .warning)

        var failed = CoreTxoReconcileReport()
        failed.completed = false
        failed.transportFailures = 1
        XCTAssertEqual(PlatformWalletManager.summarySeverity(failed), .warning)
    }

    private final class StoreSnapshots: @unchecked Sendable {
        private let lock = NSLock()
        private var _values: [String] = []
        func append(_ value: String) { lock.withLock { _values.append(value) } }
        var values: [String] { lock.withLock { _values } }
    }
}
