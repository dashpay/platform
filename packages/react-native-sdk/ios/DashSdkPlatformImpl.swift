import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkPlatform` (the platform
/// area), for its Objective-C++ class only (`ios/DashSdkPlatform.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkPlatform.ts` first, then makes one SDK call on the
/// main actor, on the `SDK`, the `PlatformWalletManager` or the loaded wallet
/// of the manager `managerId` names, whichever `DashSdk` instance opened it.
/// A call the Swift SDK cannot make rejects with
/// `DashSdkCalls.unavailableOnIOS` once its arguments are read. An answer the
/// Swift SDK gives as parsed JSON (`[String: Any]`, `[[String: Any]]`)
/// resolves as JSON text (`DashSdkPlatformMarshal.jsonText`).
///
/// Event subscriptions are this module's one state: `DashSdkSubscriptions`
/// keeps them per instance and sends their events through the module's
/// emit gate.
@objc(DashSdkPlatformImpl)
public final class DashSdkPlatformImpl: NSObject, Sendable {
    private let subscriptions: DashSdkSubscriptions

    /// `emit` delivers one `NativeSubscriptionEvent` to this instance's JavaScript.
    @objc public init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        subscriptions = DashSdkSubscriptions(emit: emit)
        super.init()
    }

    /// The module is going away: cancel every event subscription it opened.
    /// Nothing else is held per instance.
    @objc public func invalidate() {
        let subscriptions = self.subscriptions
        Task { @MainActor in
            subscriptions.invalidate()
        }
    }

    // MARK: - Shared shapes of a call

    /// Reads `managerId`, then runs `body` with its manager entry.
    private func onManager(
        _ managerId: Any?,
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (DashSdkManagerEntry) async throws -> Any?
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try await body(try DashSdkCalls.entry(manager))
        }
    }

    /// Reads `managerId` and `walletId`, then runs `body` with the manager
    /// entry and the wallet id.
    private func onWalletId(
        _ managerId: Any?,
        _ walletId: Any?,
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (DashSdkManagerEntry, Data) async throws -> Any?
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try await body(try DashSdkCalls.entry(ids.manager), ids.wallet)
        }
    }

    /// Reads `managerId` and `walletId`, then runs `body` with the loaded
    /// wallet.
    private func onWallet(
        _ managerId: Any?,
        _ walletId: Any?,
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (ManagedPlatformWallet) async throws -> Any?
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            try await body(try DashSdkCalls.wallet(entry, walletId))
        }
    }

    /// Reads the arguments with `read`, then rejects: the Swift SDK has no
    /// `sdkCall`.
    private func unavailable(
        _ call: String,
        _ sdkCall: String,
        _ reject: @escaping DashSdkReject,
        _ read: () throws -> Void
    ) {
        guard DashSdkCalls.read(reject, read) != nil else { return }
        DashSdkErrors.reject(DashSdkCalls.unavailableOnIOS(call, sdkCall), with: reject)
    }

    // MARK: - Protocol and version

    @objc(getProtocolVersionUpgradeState:resolve:reject:)
    public func getProtocolVersionUpgradeState(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            try DashSdkPlatformMarshal.jsonText(try await entry.sdk.getProtocolVersionUpgradeState())
        }
    }

    @objc(getProtocolVersionUpgradeVoteStatus:startProTxHash:count:resolve:reject:)
    public func getProtocolVersionUpgradeVoteStatus(
        _ managerId: Any?, startProTxHash: Any?, count: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                start: try DashSdkArguments.optionalString(startProTxHash, "startProTxHash"),
                count: try DashSdkArguments.optionalNumber(count, "count")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkPlatformMarshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.getProtocolVersionUpgradeVoteStatus(
                    startProTxHash: input.start, count: input.count))
        }
    }

    @objc(protocolVersionInfo:resolve:reject:)
    public func protocolVersionInfo(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkPlatformMarshal.protocolVersionInfo(try entry.sdk.protocolVersionInfo())
        }
    }

    // MARK: - Epochs and blocks

    /// The arguments of `getEpochsInfo` and `getFinalizedEpochInfos`.
    private func epochsArgs(_ managerId: Any?, _ args: Any?) throws
        -> (manager: String, start: UInt32?, count: UInt32?, ascending: Bool)
    {
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            start: try given.optionalNumber("startEpoch"),
            count: try given.optionalNumber("count"),
            ascending: try DashSdkPlatformMarshal.bool(args, "ascending", "args")
        )
    }

    @objc(getEpochsInfo:args:resolve:reject:)
    public func getEpochsInfo(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try epochsArgs(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkPlatformMarshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.getEpochsInfo(
                    startEpoch: input.start, count: input.count, ascending: input.ascending))
        }
    }

    @objc(getCurrentEpoch:resolve:reject:)
    public func getCurrentEpoch(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            try DashSdkPlatformMarshal.jsonText(try await entry.sdk.getCurrentEpoch())
        }
    }

    @objc(getFinalizedEpochInfos:args:resolve:reject:)
    public func getFinalizedEpochInfos(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try epochsArgs(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkPlatformMarshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.getFinalizedEpochInfos(
                    startEpoch: input.start, count: input.count, ascending: input.ascending))
        }
    }

    @objc(getEvonodesProposedEpochBlocksByIds:epoch:ids:resolve:reject:)
    public func getEvonodesProposedEpochBlocksByIds(
        _ managerId: Any?, epoch: Any?, ids: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                epoch: try DashSdkArguments.number(epoch, "epoch"),
                ids: try DashSdkPlatformMarshal.strings(ids, "ids")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkPlatformMarshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.getEvonodesProposedEpochBlocksByIds(
                    epoch: input.epoch, ids: input.ids))
        }
    }

    @objc(getEvonodesProposedEpochBlocksByRange:args:resolve:reject:)
    public func getEvonodesProposedEpochBlocksByRange(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(args, "args")
            if DashSdkPlatformMarshal.isGiven(args, "startAt") {
                throw DashSdkBridgeError(
                    "args.startAt is not available on iOS: the Swift SDK's getEvonodesProposedEpochBlocksByRange has no startAt")
            }
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                epoch: try given.number("epoch"),
                limit: try given.optionalNumber("limit"),
                startAfter: try given.optionalString("startAfter"),
                orderAscending: try DashSdkPlatformMarshal.bool(args, "orderAscending", "args")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkPlatformMarshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.getEvonodesProposedEpochBlocksByRange(
                    epoch: input.epoch,
                    limit: input.limit,
                    startAfter: input.startAfter,
                    orderAscending: input.orderAscending))
        }
    }

    @objc(getBlocks:startHeight:count:resolve:reject:)
    public func getBlocks(
        _ managerId: Any?, startHeight: Any?, count: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                startHeight: try DashSdkArguments.uint64(
                    try DashSdkArguments.string(startHeight, "startHeight"), "startHeight"),
                count: try DashSdkArguments.number(count, "count")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkPlatformMarshal.blocks(
                try await DashSdkCalls.entry(input.manager).sdk.getBlocks(
                    startHeight: input.startHeight, count: input.count))
        }
    }

    @objc(getOwnerTransactionsInBlock:height:ownerId:resolve:reject:)
    public func getOwnerTransactionsInBlock(
        _ managerId: Any?, height: Any?, ownerId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                height: try DashSdkArguments.uint64(try DashSdkArguments.string(height, "height"), "height"),
                ownerId: try DashSdkArguments.string(ownerId, "ownerId")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkPlatformMarshal.ownerTransactions(
                try await DashSdkCalls.entry(input.manager).sdk.getOwnerTransactionsInBlock(
                    height: input.height, ownerId: input.ownerId))
        }
    }

    // MARK: - System

    @objc(getStatus:resolve:reject:)
    public func getStatus(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        onManager(managerId, resolve, reject) { entry in
            // The asynchronous overload: the Platform status, untyped.
            let status: [String: Any] = try await entry.sdk.getStatus()
            return try DashSdkPlatformMarshal.jsonText(status)
        }
    }

    @objc(getTotalCreditsInPlatform:resolve:reject:)
    public func getTotalCreditsInPlatform(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkMarshal.decimal(try await entry.sdk.getTotalCreditsInPlatform())
        }
    }

    @objc(getCurrentQuorumsInfo:resolve:reject:)
    public func getCurrentQuorumsInfo(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            try DashSdkPlatformMarshal.jsonText(try await entry.sdk.getCurrentQuorumsInfo())
        }
    }

    @objc(getPrefundedSpecializedBalance:id:resolve:reject:)
    public func getPrefundedSpecializedBalance(
        _ managerId: Any?, id: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"), id: try DashSdkArguments.string(id, "id"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // `null` when Platform holds no balance at this id
            DashSdkMarshal.orNull(
                try await DashSdkCalls.entry(input.manager).sdk.getPrefundedSpecializedBalance(id: input.id)
                    .map(DashSdkMarshal.decimal))
        }
    }

    @objc(getRecentStateTransitionStatus:transitionHash:resolve:reject:)
    public func getRecentStateTransitionStatus(
        _ managerId: Any?, transitionHash: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                hash: try DashSdkArguments.string(transitionHash, "transitionHash")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkPlatformMarshal.nodeTransitionStatus(
                try await DashSdkCalls.entry(input.manager).sdk.getRecentStateTransitionStatus(
                    transitionHash: input.hash))
        }
    }

    @objc(getStateTransitionStatusByHash:transitionHash:resolve:reject:)
    public func getStateTransitionStatusByHash(
        _ managerId: Any?, transitionHash: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                hash: try DashSdkArguments.string(transitionHash, "transitionHash")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkPlatformMarshal.transitionStatusByHash(
                try await DashSdkCalls.entry(input.manager).sdk.getStateTransitionStatusByHash(
                    transitionHash: input.hash))
        }
    }

    // MARK: - The SDK

    @objc(getSdkStatus:resolve:reject:)
    public func getSdkStatus(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        onManager(managerId, resolve, reject) { entry in
            // The synchronous overload: the SDK's own status.
            let status: SDKStatus = try entry.sdk.getStatus()
            return DashSdkPlatformMarshal.sdkStatus(status)
        }
    }

    @objc(quorumSource:resolve:reject:)
    public func quorumSource(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkPlatformMarshal.quorumSource(entry.sdk.quorumSource)
        }
    }

    @objc(setQuorumMode:mode:resolve:reject:)
    public func setQuorumMode(
        _ managerId: Any?, mode: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                mode: try DashSdkPlatformMarshal.quorumMode(try DashSdkArguments.string(mode, "mode"), "mode")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).sdk.setQuorumMode(input.mode)
            return nil
        }
    }

    @objc(sdkVersion:reject:)
    public func sdkVersion(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        unavailable("sdkVersion", "version()", reject) {}
    }

    @objc(hasShielded:reject:)
    public func hasShielded(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        unavailable("hasShielded", "hasShielded()", reject) {}
    }

    // MARK: - Keychain and keystore

    @objc(keychainService:reject:)
    public func keychainService(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        DashSdkCalls.run(resolve, reject) {
            WalletStorage.keychainService
        }
    }

    @objc(listKeychainItems:resolve:reject:)
    public func listKeychainItems(
        _ service: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let name = DashSdkCalls.read(reject, { try DashSdkArguments.string(service, "service") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            KeychainInspector().listItems(service: name).map(DashSdkPlatformMarshal.keychainItem)
        }
    }

    @objc(listWalletStorageEntryNames:resolve:reject:)
    public func listWalletStorageEntryNames(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        unavailable("listWalletStorageEntryNames", "WalletStorage.listEntryNames", reject) {
            _ = try DashSdkArguments.string(managerId, "managerId")
        }
    }

    // MARK: - Local data

    @objc(getDataStatistics:resolve:reject:)
    public func getDataStatistics(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            let stats = try DataManager(modelContext: ModelContext(entry.modelContainer)).getDataStatistics()
            return [
                "identities": DashSdkPlatformMarshal.count(stats.identities),
                "documents": DashSdkPlatformMarshal.count(stats.documents),
                "contracts": DashSdkPlatformMarshal.count(stats.contracts),
                "tokenBalances": DashSdkPlatformMarshal.count(stats.tokenBalances),
            ]
        }
    }

    @objc(countDataCategory:category:resolve:reject:)
    public func countDataCategory(
        _ managerId: Any?, category: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        unavailable("countDataCategory", "DataManager count per category", reject) {
            _ = try DashSdkArguments.string(managerId, "managerId")
            _ = try DashSdkArguments.string(category, "category")
        }
    }

    @objc(clearDataCategory:category:resolve:reject:)
    public func clearDataCategory(
        _ managerId: Any?, category: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        unavailable("clearDataCategory", "public DataManager clear", reject) {
            _ = try DashSdkArguments.string(managerId, "managerId")
            _ = try DashSdkArguments.string(category, "category")
        }
    }

    @objc(clearAllData:resolve:reject:)
    public func clearAllData(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        unavailable("clearAllData", "public DataManager clear", reject) {
            _ = try DashSdkArguments.string(managerId, "managerId")
        }
    }

    @objc(storageCounts:resolve:reject:)
    public func storageCounts(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        onManager(managerId, resolve, reject) { entry in
            let context = ModelContext(entry.modelContainer)
            return try DashModelContainer.modelTypes.map { type in
                try DashSdkPlatformMarshal.storageCount(type, in: context)
            }
        }
    }

    // MARK: - Wallets in memory

    @objc(inMemorySummary:walletId:resolve:reject:)
    public func inMemorySummary(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWallet(managerId, walletId, resolve, reject) { wallet in
            DashSdkPlatformMarshal.inMemorySummary(try wallet.inMemorySummary())
        }
    }

    @objc(inMemoryIdentityIds:walletId:resolve:reject:)
    public func inMemoryIdentityIds(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWallet(managerId, walletId, resolve, reject) { wallet in
            DashSdkMarshal.hexList(try wallet.inMemoryIdentityIds())
        }
    }

    @objc(inMemoryWatchedIdentityIds:walletId:resolve:reject:)
    public func inMemoryWatchedIdentityIds(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWallet(managerId, walletId, resolve, reject) { wallet in
            DashSdkMarshal.hexList(try wallet.inMemoryWatchedIdentityIds())
        }
    }

    @objc(inMemoryIdentityStates:walletId:resolve:reject:)
    public func inMemoryIdentityStates(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        unavailable("inMemoryIdentityStates", "inMemoryIdentityStates", reject) {
            _ = try DashSdkCalls.managerAndWallet(managerId, walletId)
        }
    }

    @objc(listWalletIdsAtomic:resolve:reject:)
    public func listWalletIdsAtomic(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkMarshal.hexList(entry.manager.listWalletIdsAtomic())
        }
    }

    @objc(platformAddressSyncConfigSnapshot:resolve:reject:)
    public func platformAddressSyncConfigSnapshot(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkPlatformMarshal.platformAddressSyncConfig(entry.manager.platformAddressSyncConfigSnapshot())
        }
    }

    @objc(identitySyncConfigSnapshot:resolve:reject:)
    public func identitySyncConfigSnapshot(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onManager(managerId, resolve, reject) { entry in
            DashSdkPlatformMarshal.identitySyncConfig(entry.manager.identitySyncConfigSnapshot())
        }
    }

    @objc(coreWalletState:walletId:resolve:reject:)
    public func coreWalletState(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            DashSdkPlatformMarshal.coreWalletState(entry.manager.coreWalletState(for: walletId))
        }
    }

    @objc(identityWalletState:walletId:resolve:reject:)
    public func identityWalletState(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            DashSdkPlatformMarshal.identityWalletState(entry.manager.identityWalletState(for: walletId))
        }
    }

    @objc(platformAddressProviderState:walletId:resolve:reject:)
    public func platformAddressProviderState(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            DashSdkPlatformMarshal.platformAddressProviderState(
                entry.manager.platformAddressProviderState(for: walletId))
        }
    }

    @objc(trackedAssetLocksInMemory:walletId:resolve:reject:)
    public func trackedAssetLocksInMemory(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            try entry.manager.trackedAssetLocks(for: walletId).map(DashSdkPlatformMarshal.trackedAssetLock)
        }
    }

    /// `PlatformWalletManager.instantSendLockTxids(for:)`, each wire-order
    /// txid in display order (`DashSdkMarshal.displayHex`).
    @objc(instantSendLockTxids:walletId:resolve:reject:)
    public func instantSendLockTxids(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            entry.manager.instantSendLockTxids(for: walletId).map(DashSdkMarshal.displayHex)
        }
    }

    @objc(identityManagerOutOfWalletIds:walletId:resolve:reject:)
    public func identityManagerOutOfWalletIds(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            DashSdkMarshal.hexList(entry.manager.identityManagerOutOfWalletIds(for: walletId))
        }
    }

    @objc(identityManagerWalletIdentities:walletId:resolve:reject:)
    public func identityManagerWalletIdentities(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        onWalletId(managerId, walletId, resolve, reject) { entry, walletId in
            entry.manager.identityManagerWalletIdentities(for: walletId).map(DashSdkPlatformMarshal.walletIdentityRow)
        }
    }

    // MARK: - Event subscriptions

    /// `SDK.subscribeToEvents(filters:fromBlockHeight:config:)`, on the
    /// manager's SDK. Resolves the first resume height once it is open; its
    /// events then go out through `onEvent` (`DashSdkSubscriptions`).
    @objc(subscribeToEvents:subscriptionId:filters:options:resolve:reject:)
    public func subscribeToEvents(
        _ managerId: Any?, subscriptionId: Any?, filters: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let manager = try DashSdkArguments.string(managerId, "managerId")
            let id = try DashSdkArguments.string(subscriptionId, "subscriptionId")
            let filters = try DashSdkSubscriptionMarshal.filters(filters, "filters")
            let given = try DashSdkSubscriptionMarshal.options(options, "options")
            return (manager: manager, id: id, filters: filters, from: given.fromBlockHeight, config: given.config)
        }) else { return }
        let subscriptions = self.subscriptions
        DashSdkCalls.run(resolve, reject) {
            let height = try await subscriptions.open(
                input.id,
                entry: try DashSdkCalls.entry(input.manager),
                filters: input.filters,
                fromBlockHeight: input.from,
                config: input.config)
            return DashSdkMarshal.decimal(height)
        }
    }

    /// JavaScript took the subscription's last event: its reader may read the
    /// next. A method without a promise, so an id that is not a string, or
    /// names no open subscription, is ignored.
    @objc(acknowledgeSubscriptionEvent:)
    public func acknowledgeSubscriptionEvent(_ subscriptionId: Any?) {
        guard let id = subscriptionId as? String else { return }
        let subscriptions = self.subscriptions
        Task { @MainActor in
            subscriptions.acknowledge(id)
        }
    }

    /// `PlatformEventSubscription.cancel()`: `remove()` in JavaScript. Ignored
    /// for an id that names no open subscription, as above.
    @objc(cancelSubscription:)
    public func cancelSubscription(_ subscriptionId: Any?) {
        guard let id = subscriptionId as? String else { return }
        let subscriptions = self.subscriptions
        Task { @MainActor in
            subscriptions.cancel(id, .removed)
        }
    }
}
