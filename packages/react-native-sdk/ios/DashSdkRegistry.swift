import Combine
import Foundation
import SwiftData

/// One manager `openManager` opened: the SDK, its `PlatformWalletManager`,
/// the SwiftData container both were configured with, and the subscriptions
/// that forward the manager's signals as events.
@MainActor
final class DashSdkManagerEntry {
    let id: String
    let network: Network
    let sdk: SDK
    let manager: PlatformWalletManager
    let modelContainer: ModelContainer
    var subscriptions: [AnyCancellable] = []

    init(id: String, network: Network, sdk: SDK, manager: PlatformWalletManager, modelContainer: ModelContainer) {
        self.id = id
        self.network = network
        self.sdk = sdk
        self.manager = manager
        self.modelContainer = modelContainer
    }
}

/// The managers of the process, by the `ManagerId` the module issued.
///
/// `PlatformWalletManager` is `@MainActor` and there is one per network per
/// process, so the registry lives on the main actor and outlives a module
/// instance: a JavaScript reload invalidates the module, which starts every
/// manager's shutdown, and the next instance's `openManager` for that network
/// waits for that shutdown to finish before it opens the network again.
@MainActor
final class DashSdkRegistry {
    static let shared = DashSdkRegistry()

    private var entries: [String: DashSdkManagerEntry] = [:]

    /// Shutdowns in progress, by manager id.
    private var closing: [String: (network: Network, task: Task<Void, Never>)] = [:]

    /// SwiftData containers by store location (`""` for the SDK's default
    /// location). `DashModelContainer` asks callers that share a store to
    /// share one container, so managers of different networks on the same
    /// store use the same one, as SwiftExampleApp's managers do.
    private var containers: [String: Task<ModelContainer, Error>] = [:]

    /// Where events go: the `emitOnEvent` of the live module instance.
    private var emitter: (token: UUID, emit: @Sendable (NSDictionary) -> Void)?

    /// Counts invalidations. An open that started before one does not
    /// register its manager: nothing in JavaScript holds its id any more.
    private var generation: UInt64 = 0

    private init() {}

    // MARK: - Module instances

    func attach(token: UUID, emit: @escaping @Sendable (NSDictionary) -> Void) {
        emitter = (token, emit)
    }

    /// The module instance `token` is going away (`invalidate`): stop
    /// delivering events to it and shut every manager down. The shutdowns are
    /// not awaited; a later `openManager` of the same network waits for them.
    func invalidate(token: UUID) {
        if emitter?.token == token {
            emitter = nil
        }
        generation &+= 1
        for id in Array(entries.keys) {
            _ = beginClose(id)
        }
    }

    // MARK: - Managers

    /// Creates the SDK and its manager for `network` and returns the new
    /// manager's id.
    ///
    /// One manager per network per process: a second one would share the
    /// first one's SwiftData store and shielded store, and the Swift SDK
    /// refuses a second manager only on the same SDK object (and not at all
    /// for a `trusted` one). So an open of a network that already has an
    /// open manager is refused here, before anything is created.
    func open(
        network: Network,
        contextProvider: SDK.ContextProviderKind?,
        storePath: String?
    ) async throws -> String {
        let startedIn = generation
        try await refuseIfOpen(network)
        let container = try await modelContainer(storePath: storePath)
        // Checked again: the container open suspended, and another open or
        // close of this network, or an invalidation, may have run meanwhile.
        try await refuseIfOpen(network)
        guard generation == startedIn else {
            throw DashSdkBridgeError("the module was invalidated while the manager was being opened")
        }

        // Nothing below suspends until the entry is registered, so no other
        // open of this network can interleave.
        let sdk: SDK
        if let contextProvider {
            sdk = try SDK(network: network, contextProvider: contextProvider)
        } else {
            sdk = try SDK(network: network)
        }
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)

        let id = UUID().uuidString
        let entry = DashSdkManagerEntry(
            id: id, network: network, sdk: sdk, manager: manager, modelContainer: container)
        entry.subscriptions = subscribe(managerId: id, manager: manager)
        entries[id] = entry
        return id
    }

    /// Shuts the manager down and releases it. Resolves once
    /// `PlatformWalletManager.shutdown()` has returned.
    func close(_ id: String) async throws {
        guard let task = beginClose(id) else {
            throw unknownManager(id)
        }
        await task.value
    }

    func entry(_ id: String) throws -> DashSdkManagerEntry {
        guard let entry = entries[id] else {
            throw unknownManager(id)
        }
        return entry
    }

    /// The wallet `walletId` of the manager. The SDK's wallet calls are made
    /// on a loaded wallet; an id the manager has not loaded (`loadWallets`,
    /// `createWallet`) is refused here.
    func wallet(_ entry: DashSdkManagerEntry, _ walletId: Data) throws -> ManagedPlatformWallet {
        guard let wallet = entry.manager.wallet(for: walletId) else {
            throw DashSdkBridgeError(
                "no wallet \(DashSdkMarshal.hex(walletId)) is loaded in manager \(entry.id)")
        }
        return wallet
    }

    private func unknownManager(_ id: String) -> DashSdkBridgeError {
        DashSdkBridgeError("unknown manager id \"\(id)\"")
    }

    /// Removes the entry, cancels its event subscriptions and starts its
    /// shutdown. `nil` when no such manager is open.
    private func beginClose(_ id: String) -> Task<Void, Never>? {
        guard let entry = entries.removeValue(forKey: id) else {
            return nil
        }
        entry.subscriptions.forEach { $0.cancel() }
        entry.subscriptions.removeAll()
        let manager = entry.manager
        let sdk = entry.sdk
        let task = Task { @MainActor [weak self] in
            _ = await manager.shutdown()
            // The SDK outlives its manager's native teardown.
            withExtendedLifetime(sdk) {}
            self?.closing[id] = nil
        }
        // Set before the task can run: it runs on this actor after this
        // synchronous section.
        closing[id] = (entry.network, task)
        return task
    }

    /// Waits for every shutdown of `network` in progress, then refuses when
    /// a manager of `network` is open (see `open`).
    private func refuseIfOpen(_ network: Network) async throws {
        while let pending = closing.values.first(where: { $0.network == network }) {
            await pending.task.value
        }
        if let existing = entries.values.first(where: { $0.network == network }) {
            throw DashSdkBridgeError(
                "manager \(existing.id) is already open for this network; close it before opening it again")
        }
    }

    /// The container of `storePath` (`DashModelContainer.createAsync(url:)`),
    /// or of the SDK's default location (`DashModelContainer.create()`),
    /// opened off the main actor, once per location.
    private func modelContainer(storePath: String?) async throws -> ModelContainer {
        let key = storePath ?? ""
        if let pending = containers[key] {
            return try await pending.value
        }
        let task = Task.detached(priority: .userInitiated) { () async throws -> ModelContainer in
            if let storePath {
                return try await DashModelContainer.createAsync(url: URL(fileURLWithPath: storePath))
            }
            return try DashModelContainer.create()
        }
        containers[key] = task
        do {
            return try await task.value
        } catch {
            // A failed open is not kept, so a later call opens it again.
            if containers[key] == task {
                containers[key] = nil
            }
            throw error
        }
    }

    // MARK: - Events

    private func emit(_ event: [String: Any]) {
        emitter?.emit(event as NSDictionary)
    }

    /// Forwards the manager's published signals as `NativeEvent`s
    /// (`DashSdkEvent` in `src/types.ts`). Each publisher replays its
    /// current value on subscription; that replay is not a signal and is
    /// dropped.
    private func subscribe(managerId: String, manager: PlatformWalletManager) -> [AnyCancellable] {
        var subscriptions: [AnyCancellable] = []

        // `shieldedBalances` publishes the whole dictionary; each wallet whose
        // update differs from the one published before is one event.
        var previous = manager.shieldedBalances
        subscriptions.append(
            manager.$shieldedBalances.dropFirst().sink { [weak self] balances in
                for (walletId, update) in balances where previous[walletId] != update {
                    var event = DashSdkMarshal.balanceUpdate(update)
                    event["type"] = "shieldedBalance"
                    event["managerId"] = managerId
                    self?.emit(event)
                }
                previous = balances
            })

        // The SDK sets the two values of each pair together, in this order,
        // in one main-actor turn, so zipping pairs them exactly. A pair of
        // `nil`s is the SDK clearing them between passes.
        subscriptions.append(
            manager.$currentShieldedSyncScanned
                .zip(manager.$currentShieldedSyncBlockHeight)
                .dropFirst()
                .sink { [weak self] scanned, blockHeight in
                    guard let scanned, let blockHeight else { return }
                    self?.emit([
                        "type": "shieldedSyncProgress",
                        "managerId": managerId,
                        "scanned": DashSdkMarshal.decimal(scanned),
                        "blockHeight": DashSdkMarshal.decimal(blockHeight),
                    ])
                })
        subscriptions.append(
            manager.$currentShieldedTreeCommitted
                .zip(manager.$currentShieldedTreeTotal)
                .dropFirst()
                .sink { [weak self] committed, total in
                    guard let committed, let total else { return }
                    self?.emit([
                        "type": "shieldedTreeProgress",
                        "managerId": managerId,
                        "committed": DashSdkMarshal.decimal(committed),
                        "total": DashSdkMarshal.decimal(total),
                    ])
                })

        subscriptions.append(
            manager.$lastShieldedSyncEvent.dropFirst().sink { [weak self] event in
                guard let event else { return }
                self?.emit([
                    "type": "shieldedSyncCompleted",
                    "managerId": managerId,
                    "syncUnixSeconds": DashSdkMarshal.decimal(event.syncUnixSeconds),
                    "walletCount": NSNumber(value: event.walletResults.count),
                ])
            })

        subscriptions.append(
            manager.$dashPaySyncIsSyncing.dropFirst().sink { [weak self] syncing in
                self?.emit([
                    "type": "dashPaySyncing",
                    "managerId": managerId,
                    "syncing": syncing,
                ])
            })

        return subscriptions
    }
}
