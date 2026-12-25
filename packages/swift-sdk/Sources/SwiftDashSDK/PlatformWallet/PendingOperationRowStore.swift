import Foundation
import SwiftData
import DashSDKFFI

/// The wallet's pending operations, kept in SwiftData for Rust.
///
/// Rust decides everything about a pending operation; this class stores,
/// replaces, deletes and returns rows when Rust asks, through the callbacks
/// of `PendingOperationStoreCallbacksFFI`. It interprets nothing: what an
/// operation is and where it stands is asked of Rust
/// (`PlatformWalletManager.pendingOperations(walletId:)`).
///
/// What Rust relies on:
/// - Every callback saves before it returns. Rust sends an operation's bytes
///   right after the save that records the dispatch.
/// - `insert` looks for an open row of the wallet with the same intent key
///   or gate key and inserts only when there is none, as one step: every
///   callback runs on one serial queue with its own `ModelContext`.
/// - No callback calls back into the wallet.
/// - One configured manager per network uses the rows at a time. The
///   manager retires its store once its native teardown has ended
///   (`retire()`): a worker that outlived the teardown is then refused, so
///   it cannot write over the rows of the manager configured next.
///
/// ## What a saved row survives
///
/// A row saved here survives the process being killed and the app crashing.
/// It is **not** guaranteed to survive power loss or a kernel panic: SwiftData
/// opens its SQLite store in WAL mode and gives no way to ask for a full
/// sync of a save. If the save that recorded a dispatch is lost that way,
/// the bytes may still execute and the wallet has no record of them.
///
/// To narrow that window, after every save the store asks the system for a
/// full sync (`F_FULLFSYNC`) of the store's file and its write-ahead log.
/// The request is issued and the store keeps working with it; whether a row
/// then survives power loss was not measured, so the guarantee above is the
/// one to rely on. A sync that cannot be issued does not fail the save.
///
/// Rows are kept per network: a manager sees only its own network's rows.
// `@unchecked Sendable`: every stored property is immutable or confined to
// `queue`.
final class PendingOperationRowStore: @unchecked Sendable {
    private let queue = DispatchQueue(
        label: "org.dash.platform-wallet.pending-operations",
        qos: .userInitiated
    )
    /// Confined to `queue`.
    private var context: ModelContext
    private let modelContainer: ModelContainer
    private let networkRaw: UInt32
    /// Whether the store was retired. Confined to `queue`.
    private var retired = false
    /// Test seam, confined to `queue`: the error every save fails with.
    private var saveFailure: Error?
    /// The store's file and its write-ahead log; empty for a store in memory.
    private let storeFiles: [String]
    /// How many full syncs the system accepted. Confined to `queue`.
    private var fullSyncs = 0

    init(modelContainer: ModelContainer, network: Network) {
        self.modelContainer = modelContainer
        self.context = Self.makeContext(modelContainer)
        self.networkRaw = network.rawValue
        self.storeFiles = modelContainer.configurations
            .filter { !$0.isStoredInMemoryOnly }
            .flatMap { [$0.url.path, $0.url.path + "-wal"] }
    }

    /// How many full syncs of the store's files the system has accepted.
    var fullSyncsIssued: Int { queue.sync { fullSyncs } }

    /// Refuse every later call: the manager this store served is gone. What
    /// is still running for it gets an error and stores nothing.
    func retire() {
        queue.sync { retired = true }
    }

    private static func makeContext(_ container: ModelContainer) -> ModelContext {
        let context = ModelContext(container)
        context.autosaveEnabled = false
        return context
    }

    /// Make every save fail with `error` until it is set back to `nil`.
    func failSaves(with error: Error?) {
        queue.sync { saveFailure = error }
    }

    /// The table to hand to Rust. Its context holds a reference to this
    /// store that Rust gives up through `release_fn`; a table Rust is never
    /// handed must be balanced with `releaseCallbacks(_:)`.
    func makeCallbacks() -> PendingOperationStoreCallbacksFFI {
        var callbacks = PendingOperationStoreCallbacksFFI()
        callbacks.struct_size = UInt(MemoryLayout<PendingOperationStoreCallbacksFFI>.size)
        callbacks.context = Unmanaged.passRetained(self).toOpaque()
        callbacks.insert_fn = pendingOperationStoreInsert
        callbacks.put_fn = pendingOperationStorePut
        callbacks.delete_fn = pendingOperationStoreDelete
        callbacks.get_fn = pendingOperationStoreGet
        callbacks.list_fn = pendingOperationStoreList
        callbacks.purge_wallet_fn = pendingOperationStorePurgeWallet
        callbacks.release_fn = pendingOperationStoreRelease
        return callbacks
    }

    /// Give up the reference of a table that was never passed to Rust.
    static func releaseCallbacks(_ callbacks: PendingOperationStoreCallbacksFFI) {
        guard let context = callbacks.context else { return }
        Unmanaged<PendingOperationRowStore>.fromOpaque(context).release()
    }

    // MARK: - Rows

    /// A row as Rust passed it, copied out of the borrowed pointers.
    struct Row {
        let id: Data
        let walletId: Data
        let intentKey: String
        let isOpen: Bool
        let createdAt: Int64
        let closedAt: Int64?
        let gateKeys: [Data]
        let body: Data

        init(
            id: Data, walletId: Data, intentKey: String, isOpen: Bool, createdAt: Int64,
            closedAt: Int64?, gateKeys: [Data], body: Data
        ) {
            self.id = id
            self.walletId = walletId
            self.intentKey = intentKey
            self.isOpen = isOpen
            self.createdAt = createdAt
            self.closedAt = closedAt
            self.gateKeys = gateKeys
            self.body = body
        }

        init?(_ row: PendingOperationRowFFI) {
            let intent = UnsafeBufferPointer(start: row.intent_key, count: Int(row.intent_key_len))
            guard let intentKey = String(bytes: intent, encoding: .utf8),
                  let createdAt = Int64(exactly: row.created_at),
                  let closedAt = Int64(exactly: row.closed_at) else { return nil }
            self.id = withUnsafeBytes(of: row.id) { Data($0) }
            self.walletId = withUnsafeBytes(of: row.wallet_id) { Data($0) }
            self.intentKey = intentKey
            self.isOpen = row.is_open
            self.createdAt = createdAt
            self.closedAt = row.has_closed_at ? closedAt : nil
            self.gateKeys = UnsafeBufferPointer(start: row.gate_keys, count: Int(row.gate_keys_count))
                .map { Data(UnsafeBufferPointer(start: $0.ptr, count: Int($0.len))) }
            self.body = Data(UnsafeBufferPointer(start: row.body, count: Int(row.body_len)))
        }
    }

    enum InsertOutcome: Equatable {
        case inserted
        case intentHeld(by: Data)
        case gateHeld(index: Int, by: Data)
    }

    enum StoreError: Error {
        /// A row with this id is already stored.
        case idTaken
    }

    func insert(_ row: Row) throws -> InsertOutcome {
        try onQueue {
            let (walletId, network) = (row.walletId, networkRaw)
            let open = try context.fetch(FetchDescriptor<PersistentPendingOperation>(
                predicate: #Predicate {
                    $0.walletId == walletId && $0.networkRaw == network && $0.isOpen
                }))
            if let holder = open.first(where: { $0.intentKey == row.intentKey }) {
                return .intentHeld(by: holder.operationId)
            }
            // The first of the row's keys that is held, in the row's order.
            for (index, key) in row.gateKeys.enumerated() {
                if let holder = open.first(where: { $0.gates.contains { $0.key == key } }) {
                    return .gateHeld(index: index, by: holder.operationId)
                }
            }
            // `operationId` is unique, and SwiftData replaces on a clash.
            guard try stored(row.id) == nil else { throw StoreError.idTaken }
            let model = PersistentPendingOperation(
                operationId: row.id,
                networkRaw: network,
                walletId: walletId,
                intentKey: row.intentKey,
                isOpen: row.isOpen,
                createdAt: row.createdAt,
                closedAt: row.closedAt,
                body: row.body
            )
            context.insert(model)
            for key in row.gateKeys {
                context.insert(PersistentPendingOperationGate(key: key, operation: model))
            }
            try save()
            return .inserted
        }
    }

    /// Replace the row with `row.id`; `false` when there is none.
    func put(_ row: Row) throws -> Bool {
        try onQueue {
            guard let model = try stored(row.id) else { return false }
            model.intentKey = row.intentKey
            model.isOpen = row.isOpen
            model.createdAt = row.createdAt
            model.closedAt = row.closedAt
            model.body = row.body
            if model.gates.map(\.key) != row.gateKeys {
                for gate in model.gates { context.delete(gate) }
                for key in row.gateKeys {
                    context.insert(PersistentPendingOperationGate(key: key, operation: model))
                }
            }
            try save()
            return true
        }
    }

    /// Remove the row with `id`; `false` when there is none.
    func delete(_ id: Data) throws -> Bool {
        try onQueue {
            guard let model = try stored(id) else { return false }
            context.delete(model)
            try save()
            return true
        }
    }

    func body(_ id: Data) throws -> Data? {
        try onQueue { try stored(id)?.body }
    }

    func bodies(walletId: Data?, openOnly: Bool) throws -> [Data] {
        try onQueue {
            let network = networkRaw
            let rows: [PersistentPendingOperation]
            if let walletId {
                rows = try context.fetch(FetchDescriptor(predicate: #Predicate {
                    $0.walletId == walletId && $0.networkRaw == network
                }))
            } else {
                rows = try context.fetch(FetchDescriptor(predicate: #Predicate {
                    $0.networkRaw == network
                }))
            }
            return rows.filter { !openOnly || $0.isOpen }.map(\.body)
        }
    }

    /// Remove every row of the wallet, answering how many there were.
    func purgeWallet(_ walletId: Data) throws -> Int {
        try onQueue {
            let network = networkRaw
            let rows = try context.fetch(FetchDescriptor<PersistentPendingOperation>(
                predicate: #Predicate { $0.walletId == walletId && $0.networkRaw == network }))
            for row in rows { context.delete(row) }
            try save()
            return rows.count
        }
    }

    // MARK: - Queue

    /// Run `body` on the store's queue; what it left unsaved when it throws
    /// is discarded, so a failed call stores nothing. The whole context is
    /// replaced, not rolled back: a context rolled back after it deleted a
    /// row with gates can trap in SwiftData the next time it reads them.
    private func onQueue<T>(_ body: () throws -> T) throws -> T {
        try queue.sync {
            // The caller is a Rust thread, which has no pool of its own.
            try autoreleasepool {
                if retired { throw Self.retiredError }
                do {
                    return try body()
                } catch {
                    context = Self.makeContext(modelContainer)
                    throw error
                }
            }
        }
    }

    /// What a retired store answers every call with. Rust reports a host
    /// error by its domain and code.
    static let retiredError = NSError(
        domain: "SwiftDashSDK.PendingOperationRowStore.retired", code: 1)

    private func stored(_ id: Data) throws -> PersistentPendingOperation? {
        let network = networkRaw
        var descriptor = FetchDescriptor<PersistentPendingOperation>(
            predicate: #Predicate { $0.operationId == id && $0.networkRaw == network })
        descriptor.fetchLimit = 1
        return try context.fetch(descriptor).first
    }

    private func save() throws {
        if let saveFailure { throw saveFailure }
        try context.save()
        for path in storeFiles {
            let descriptor = open(path, O_RDONLY)
            guard descriptor >= 0 else { continue }
            if fcntl(descriptor, F_FULLFSYNC) == 0 { fullSyncs += 1 }
            close(descriptor)
        }
    }

    /// Why a call failed, for Rust's error message. An error's description
    /// can carry rows and paths, so only its domain and code are passed on.
    static func reason(_ error: Error) -> String {
        if case StoreError.idTaken = error { return "a row with this id is already stored" }
        let nsError = error as NSError
        return "\(nsError.domain) \(nsError.code)"
    }
}

// MARK: - C callbacks

private func store(_ context: UnsafeMutableRawPointer?) -> PendingOperationRowStore? {
    context.map { Unmanaged<PendingOperationRowStore>.fromOpaque($0).takeUnretainedValue() }
}

private func emit(_ data: Data, _ sink: UnsafeMutableRawPointer?, _ emit: PendingOperationSinkFn?) {
    guard let emit else { return }
    data.withUnsafeBytes { bytes in
        emit(sink, bytes.bindMemory(to: UInt8.self).baseAddress, UInt(bytes.count))
    }
}

/// Answer a failed call: its reason goes to the sink.
private func failed(
    _ reason: String, _ sink: UnsafeMutableRawPointer?, _ sinkFn: PendingOperationSinkFn?
) -> Int32 {
    emit(Data(reason.utf8), sink, sinkFn)
    return PENDING_OPERATION_STORE_FAILED
}

private func id(_ pointer: UnsafePointer<UInt8>?, count: Int) -> Data? {
    pointer.map { Data(bytes: $0, count: count) }
}

private let pendingOperationStoreRelease: @convention(c) (UnsafeMutableRawPointer?) -> Void = { context in
    guard let context else { return }
    Unmanaged<PendingOperationRowStore>.fromOpaque(context).release()
}

private let pendingOperationStoreInsert: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<PendingOperationRowFFI>?,
    UnsafeMutablePointer<UInt8>?, UnsafeMutablePointer<UInt>?,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, row, outHolderId, outGateIndex, sink, sinkFn in
    guard let store = store(context), let row = row.flatMap({ PendingOperationRowStore.Row($0.pointee) }) else {
        return failed("the row could not be read", sink, sinkFn)
    }
    do {
        switch try store.insert(row) {
        case .inserted:
            return PENDING_OPERATION_STORE_OK
        case .intentHeld(let holder):
            holder.copyBytes(to: outHolderId!, count: min(holder.count, 16))
            return PENDING_OPERATION_STORE_INTENT_HELD
        case .gateHeld(let index, let holder):
            holder.copyBytes(to: outHolderId!, count: min(holder.count, 16))
            outGateIndex?.pointee = UInt(index)
            return PENDING_OPERATION_STORE_GATE_HELD
        }
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}

private let pendingOperationStorePut: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<PendingOperationRowFFI>?,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, row, sink, sinkFn in
    guard let store = store(context), let row = row.flatMap({ PendingOperationRowStore.Row($0.pointee) }) else {
        return failed("the row could not be read", sink, sinkFn)
    }
    do {
        return try store.put(row) ? PENDING_OPERATION_STORE_OK : PENDING_OPERATION_STORE_NOT_FOUND
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}

private let pendingOperationStoreDelete: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<UInt8>?,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, operationId, sink, sinkFn in
    guard let store = store(context), let operationId = id(operationId, count: 16) else {
        return failed("the id could not be read", sink, sinkFn)
    }
    do {
        return try store.delete(operationId) ? PENDING_OPERATION_STORE_OK : PENDING_OPERATION_STORE_NOT_FOUND
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}

private let pendingOperationStoreGet: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<UInt8>?,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, operationId, sink, sinkFn in
    guard let store = store(context), let operationId = id(operationId, count: 16) else {
        return failed("the id could not be read", sink, sinkFn)
    }
    do {
        guard let body = try store.body(operationId) else { return PENDING_OPERATION_STORE_NOT_FOUND }
        emit(body, sink, sinkFn)
        return PENDING_OPERATION_STORE_OK
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}

private let pendingOperationStoreList: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Bool,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, walletId, openOnly, sink, sinkFn in
    guard let store = store(context) else {
        return failed("the store is gone", sink, sinkFn)
    }
    do {
        for body in try store.bodies(walletId: id(walletId, count: 32), openOnly: openOnly) {
            emit(body, sink, sinkFn)
        }
        return PENDING_OPERATION_STORE_OK
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}

private let pendingOperationStorePurgeWallet: @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, UnsafeMutablePointer<UInt64>?,
    UnsafeMutableRawPointer?, PendingOperationSinkFn?
) -> Int32 = { context, walletId, outCount, sink, sinkFn in
    guard let store = store(context), let walletId = id(walletId, count: 32) else {
        return failed("the wallet id could not be read", sink, sinkFn)
    }
    do {
        outCount?.pointee = UInt64(try store.purgeWallet(walletId))
        return PENDING_OPERATION_STORE_OK
    } catch {
        return failed(PendingOperationRowStore.reason(error), sink, sinkFn)
    }
}
