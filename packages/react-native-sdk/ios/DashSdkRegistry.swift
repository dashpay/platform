import Combine
import Foundation
import SwiftData

/// An open devnet: the name SPV announces, and the quorum service the SDK was
/// created with.
struct DashSdkOpenDevnet: Equatable, Sendable {
    let name: String
    let quorumURL: String
}

/// One manager `openManager` opened: the SDK, its `PlatformWalletManager`,
/// the SwiftData container both were configured with, and the subscriptions
/// that forward the manager's signals as events.
@MainActor
final class DashSdkManagerEntry {
    let id: String
    let network: Network
    /// `nil` on every network but a devnet.
    let devnet: DashSdkOpenDevnet?
    let sdk: SDK
    let manager: PlatformWalletManager
    let modelContainer: ModelContainer
    var subscriptions: [AnyCancellable] = []
    /// How often `stopSpv` was called: a start still looking its peers up
    /// then gives up (`DashSdkSyncImpl.peers`).
    var spvStops = 0

    /// What runs when the manager's close begins; `nil` once it has begun.
    private var closeHooks: [@MainActor () -> Void]? = []

    init(
        id: String, network: Network, devnet: DashSdkOpenDevnet?, sdk: SDK,
        manager: PlatformWalletManager, modelContainer: ModelContainer
    ) {
        self.id = id
        self.network = network
        self.devnet = devnet
        self.sdk = sdk
        self.manager = manager
        self.modelContainer = modelContainer
    }

    /// Runs `hook` when the manager's close begins (`closeManager`, or the
    /// invalidation of the `DashSdk` instance that opened it), before the
    /// SDK's shutdown starts; at once when it has already begun. An area
    /// module cancels here what it started for this manager: its event
    /// subscriptions, its loops.
    func onClose(_ hook: @escaping @MainActor () -> Void) {
        guard closeHooks != nil else {
            hook()
            return
        }
        closeHooks?.append(hook)
    }

    /// Runs the close hooks once, in the order they were added.
    fileprivate func runCloseHooks() {
        let hooks = closeHooks ?? []
        closeHooks = nil
        hooks.forEach { $0() }
    }
}

/// What the managers of every module instance in the process share: the open
/// managers, the networks that have one, the shutdowns in progress, and the
/// SwiftData containers.
///
/// There is one manager per network per process, whichever React Native
/// instance opened it: a second one would share the first one's SwiftData
/// store and shielded store. Every devnet is the one network `devnet` there,
/// whatever its name.
@MainActor
final class DashSdkProcess {
    static let shared = DashSdkProcess()

    /// The manager id of each network that has an open manager.
    private var openNetworks: [Network: String] = [:]

    /// Every open manager, whichever `DashSdk` instance opened it, by id:
    /// what the area modules look managers up in (`DashSdkCalls.entry`).
    /// Recorded once its open has succeeded, forgotten when its close begins.
    private var openEntries: [String: DashSdkManagerEntry] = [:]

    /// Shutdowns in progress, by manager id.
    private var closing: [String: (network: Network, task: Task<Void, Never>)] = [:]

    /// SwiftData containers by store (see `storeKey`). `DashModelContainer`
    /// asks callers that share a store to share one container, so managers
    /// of different networks on one store use the same one, as
    /// SwiftExampleApp's managers do.
    private var containers: [String: Task<ModelContainer, Error>] = [:]

    private init() {}

    /// Waits for every shutdown of `network` in progress, then refuses when
    /// `network` has an open manager.
    func refuseIfOpen(_ network: Network) async throws {
        while let pending = closing.values.first(where: { $0.network == network }) {
            await pending.task.value
        }
        if let existing = openNetworks[network] {
            throw DashSdkBridgeError(
                "manager \(existing) is already open for this network; close it before opening it again")
        }
    }

    /// Records `entry` as the open manager of its network.
    func claim(_ entry: DashSdkManagerEntry) {
        openNetworks[entry.network] = entry.id
        openEntries[entry.id] = entry
    }

    /// The open manager `id` names, whichever module instance opened it.
    func entry(_ id: String) throws -> DashSdkManagerEntry {
        guard let entry = openEntries[id] else {
            throw DashSdkBridgeError("managerId names no open manager")
        }
        return entry
    }

    /// Forgets the entry, runs its close hooks, frees its network and starts
    /// its manager's shutdown. A later open of the network waits for the
    /// shutdown to finish.
    func beginShutdown(of entry: DashSdkManagerEntry) -> Task<Void, Never> {
        let id = entry.id
        openEntries[id] = nil
        entry.runCloseHooks()
        if openNetworks[entry.network] == id {
            openNetworks[entry.network] = nil
        }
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

    /// The container of `storePath` (`DashModelContainer.createAsync(url:)`),
    /// or of the SDK's default location (`DashModelContainer.create()`),
    /// opened off the main actor, once per store.
    func modelContainer(storePath: String?) async throws -> ModelContainer {
        let key = storePath.map(Self.storeKey) ?? ""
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

    /// One key per store file, however its path is spelled: the
    /// standardized path with symbolic links resolved. A store that does not
    /// exist yet is keyed by its resolved folder and its name.
    nonisolated static func storeKey(_ storePath: String) -> String {
        let url = URL(fileURLWithPath: storePath).standardizedFileURL
        if FileManager.default.fileExists(atPath: url.path) {
            return url.resolvingSymlinksInPath().path
        }
        return url.deletingLastPathComponent().resolvingSymlinksInPath()
            .appendingPathComponent(url.lastPathComponent).path
    }
}

/// The managers one module instance opened, by the `ManagerId` it issued, and
/// where that instance's events go.
///
/// `PlatformWalletManager` is `@MainActor`, so the registry is too. When
/// React Native invalidates the module (a JavaScript reload, for example) it
/// starts the shutdown of this instance's managers only; the next instance's
/// `openManager` of a network waits for that shutdown to finish.
@MainActor
final class DashSdkRegistry {
    private var entries: [String: DashSdkManagerEntry] = [:]

    /// This instance's shutdowns in progress, so a second `closeManager` of
    /// the same id waits for the same shutdown.
    private var closing: [String: Task<Void, Never>] = [:]

    /// Set by `invalidate`. An open still in progress then does not register
    /// its manager: nothing in JavaScript holds its id any more.
    private var invalidated = false

    /// Delivers one `NativeEvent` to this instance's JavaScript.
    private let emit: @Sendable (NSDictionary) -> Void

    nonisolated init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        self.emit = emit
    }

    /// Starts the shutdown of every manager of this instance. The shutdowns
    /// are not awaited.
    func invalidate() {
        invalidated = true
        for id in Array(entries.keys) {
            _ = beginClose(id)
        }
    }

    // MARK: - Managers

    /// Creates the SDK and its manager for `network` and returns the new
    /// manager's id. `storesPostQuantumAddresses` given picks
    /// `configure(sdk:modelContainer:storesP2pqkhAddresses:)`; omitted,
    /// `configure(sdk:modelContainer:)`.
    ///
    /// An open of a network that already has an open manager, in this or
    /// another module instance, is refused before anything is created: the
    /// Swift SDK refuses a second manager only on the same SDK object (and
    /// not at all for a `trusted` one), and a second manager would share the
    /// first one's stores.
    func open(
        network: Network,
        devnet: DashSdkDevnetOptions?,
        contextProvider: SDK.ContextProviderKind?,
        storePath: String?,
        storesPostQuantumAddresses: Bool?
    ) async throws -> String {
        let process = DashSdkProcess.shared
        try refuseIfInvalidated()
        try await process.refuseIfOpen(network)
        let container = try await process.modelContainer(storePath: storePath)
        // The SDK is created off the main actor: on a devnet the Swift SDK
        // looks the DAPI nodes up first, which blocks for seconds when the
        // quorum service does not answer.
        let (sdk, openDevnet) = try await Task.detached(priority: .userInitiated) {
            try Self.createSdk(network: network, devnet: devnet, contextProvider: contextProvider)
        }.value
        // Checked again: the two opens above suspended, and another open or
        // close of this network, or an invalidation, may have run meanwhile.
        try await process.refuseIfOpen(network)
        try refuseIfInvalidated()

        // Nothing below suspends until the network is claimed, so no other
        // open of this network can interleave.
        let manager = PlatformWalletManager()
        if let storesPostQuantumAddresses {
            try manager.configure(
                sdk: sdk, modelContainer: container, storesP2pqkhAddresses: storesPostQuantumAddresses)
        } else {
            try manager.configure(sdk: sdk, modelContainer: container)
        }

        let id = UUID().uuidString
        let entry = DashSdkManagerEntry(
            id: id, network: network, devnet: openDevnet, sdk: sdk, manager: manager,
            modelContainer: container)
        entry.subscriptions = subscribe(managerId: id, manager: manager)
        entries[id] = entry
        process.claim(entry)
        return id
    }

    /// The SDK `open` asks for. An omitted option is left out of the call, so
    /// the Swift SDK's own default applies.
    nonisolated private static func createSdk(
        network: Network, devnet: DashSdkDevnetOptions?, contextProvider: SDK.ContextProviderKind?
    ) throws -> (SDK, DashSdkOpenDevnet?) {
        let openDevnet = try devnet.map { devnet in
            // The name is checked by the SDK also when a URL is given: SPV
            // uses it.
            let ownURL = try SDK.devnetQuorumBaseURL(name: devnet.name)
            return DashSdkOpenDevnet(name: devnet.name, quorumURL: devnet.quorumURL ?? ownURL)
        }
        let quorumURL = openDevnet?.quorumURL
        if let contextProvider {
            return (
                try SDK(network: network, contextProvider: contextProvider, quorumURL: quorumURL), openDevnet)
        }
        return (try SDK(network: network, quorumURL: quorumURL), openDevnet)
    }

    /// Shuts the manager down and releases it. Resolves once
    /// `PlatformWalletManager.shutdown()` has returned; a second call while
    /// that shutdown runs waits for the same one.
    func close(_ id: String) async throws {
        guard let task = beginClose(id) ?? closing[id] else {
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

    private func unknownManager(_ id: String) -> DashSdkBridgeError {
        DashSdkBridgeError("managerId names no open manager of this module")
    }

    private func refuseIfInvalidated() throws {
        if invalidated {
            throw DashSdkBridgeError("the module was invalidated; no manager is opened")
        }
    }

    /// Removes the entry, cancels its event subscriptions and starts its
    /// shutdown. `nil` when this instance has no such open manager.
    private func beginClose(_ id: String) -> Task<Void, Never>? {
        guard let entry = entries.removeValue(forKey: id) else {
            return nil
        }
        entry.subscriptions.forEach { $0.cancel() }
        entry.subscriptions.removeAll()
        let shutdown = DashSdkProcess.shared.beginShutdown(of: entry)
        let task = Task { @MainActor [weak self] in
            await shutdown.value
            self?.closing[id] = nil
        }
        // Set before the task can run, as in `beginShutdown`.
        closing[id] = task
        return task
    }

    // MARK: - Events

    private func send(_ event: [String: Any]) {
        emit(event as NSDictionary)
    }

    /// Forwards the manager's published signals as `NativeEvent`s
    /// (`DashSdkEvent` in `src/types.ts`). Each publisher replays its
    /// current value on subscription; that replay is a state, not a signal,
    /// and is dropped. The current balance is read with `shieldedBalance`.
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
                    self?.send(event)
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
                    self?.send([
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
                    self?.send([
                        "type": "shieldedTreeProgress",
                        "managerId": managerId,
                        "committed": DashSdkMarshal.decimal(committed),
                        "total": DashSdkMarshal.decimal(total),
                    ])
                })

        subscriptions.append(
            manager.$lastShieldedSyncEvent.dropFirst().sink { [weak self] event in
                guard let event else { return }
                self?.send([
                    "type": "shieldedSyncCompleted",
                    "managerId": managerId,
                    "syncUnixSeconds": DashSdkMarshal.decimal(event.syncUnixSeconds),
                    "walletCount": NSNumber(value: event.walletResults.count),
                ])
            })

        subscriptions.append(
            manager.$dashPaySyncIsSyncing.dropFirst().sink { [weak self] syncing in
                self?.send([
                    "type": "dashPaySyncing",
                    "managerId": managerId,
                    "syncing": syncing,
                ])
            })

        // A `nil` is the SDK clearing the value as the manager shuts down.
        subscriptions.append(
            manager.$lastResolvedPendingOperation.dropFirst().sink { [weak self] operation in
                guard let operation else { return }
                self?.send([
                    "type": "pendingOperationResolved",
                    "managerId": managerId,
                    "operation": DashSdkWalletMarshal.pendingOperation(operation),
                ])
            })

        return subscriptions
    }
}
