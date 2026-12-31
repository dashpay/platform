import Foundation

/// The Swift half of the React Native module `DashSdkSync` (the sync area),
/// for its Objective-C++ class only (`ios/DashSdkSync.mm`); hosts call the
/// Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkSync.ts` first, then makes one SDK call on the main
/// actor. A call on a manager finds it with `DashSdkCalls.entry`, whichever
/// `DashSdk` instance opened it, and from then on this instance forwards the
/// manager's sync events (`DashSdkSyncObservers`).
@objc(DashSdkSyncImpl)
public final class DashSdkSyncImpl: NSObject, Sendable {
    private let observers: DashSdkSyncObservers

    /// `emit` delivers one `NativeSyncEvent` to this instance's JavaScript.
    @objc public init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        observers = DashSdkSyncObservers(emit: emit)
        super.init()
    }

    /// The module is going away: stop forwarding events. The managers stay
    /// open; the `DashSdk` instance that opened them closes them.
    @objc public func invalidate() {
        let observers = self.observers
        Task { @MainActor in
            observers.invalidate()
        }
    }

    /// The open manager `managerId` names, its events forwarded from now on.
    @MainActor
    private func entry(_ managerId: String) throws -> DashSdkManagerEntry {
        let entry = try DashSdkCalls.entry(managerId)
        observers.observe(entry)
        return entry
    }

    /// Reads the one `managerId` argument of a method that takes nothing else.
    private func managerOnly(_ managerId: Any?, _ reject: DashSdkReject) -> String? {
        DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") })
    }

    // MARK: - Core SPV

    @objc(startSpv:config:resolve:reject:)
    public func startSpv(
        _ managerId: Any?, config: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let fields = try DashSdkSyncArguments.fields(config, "config")
            let given = DashSdkObject(name: "config", fields: fields)
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                dataDir: try DashSdkSyncArguments.cString(try given.string("dataDir"), "config.dataDir"),
                peers: try DashSdkSyncArguments.strings(fields["peers"], "config.peers"),
                restrict: try DashSdkSyncArguments.bool(
                    fields["restrictToConfiguredPeers"], "config.restrictToConfiguredPeers"),
                userAgent: try DashSdkSyncArguments.cString(
                    try given.optionalString("userAgent"), "config.userAgent"),
                startFromHeight: try given.optionalNumber("startFromHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try self.entry(input.manager)
            let peers = try await Self.peers(
                input.peers, restricted: input.restrict, entry: entry)
            // `userAgent` omitted is the initializer's own `nil`; an omitted
            // `startFromHeight` keeps the initializer's value.
            var config = PlatformSpvStartConfig(
                dataDir: input.dataDir,
                network: entry.network,
                userAgent: input.userAgent,
                peers: peers,
                restrictToConfiguredPeers: input.restrict,
                devnetName: entry.devnet?.name)
            if let height = input.startFromHeight {
                config.startFromHeight = height
            }
            try await entry.manager.startSpv(config: config)
            return nil
        }
    }

    /// The peers to start SPV with. A devnet has no seeds of its own, so
    /// when none are given there, they are the active masternodes of its
    /// quorum service (`SDK.discoverActiveMasternodes(quorumBase:)`).
    /// Restricted to no peers, SPV starts offline, as on every network.
    ///
    /// The SDK does not know of the start during the lookup, so a `stopSpv`
    /// then finds nothing to stop. The start is refused after one instead of
    /// bringing SPV up after the stop.
    @MainActor
    private static func peers(
        _ given: [String], restricted: Bool, entry: DashSdkManagerEntry
    ) async throws -> [String] {
        guard let devnet = entry.devnet, given.isEmpty, !restricted else { return given }
        let stopsBefore = entry.spvStops
        // The lookup blocks its thread on HTTP.
        let active = await Task.detached(priority: .userInitiated) {
            SDK.discoverActiveMasternodes(quorumBase: devnet.quorumURL)
        }.value
        guard entry.spvStops == stopsBefore else {
            throw DashSdkBridgeError(
                "SPV was stopped while the devnet's peers were looked up; it was not started")
        }
        guard let active, !active.isEmpty else {
            throw DashSdkBridgeError(
                "the devnet's quorum service lists no active masternode to connect SPV to")
        }
        return active.map(\.spvPeer)
    }

    @objc(stopSpv:resolve:reject:)
    public func stopSpv(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The async overload: the native stop runs off the main thread.
            let entry = try self.entry(manager)
            entry.spvStops += 1
            try await entry.manager.stopSpv()
            return nil
        }
    }

    @objc(isSpvRunning:resolve:reject:)
    public func isSpvRunning(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isSpvRunning()
        }
    }

    @objc(spvSyncProgress:resolve:reject:)
    public func spvSyncProgress(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkSyncMarshal.spvProgress(try self.entry(manager).manager.syncProgress())
        }
    }

    @objc(spvTipUnixSeconds:resolve:reject:)
    public func spvTipUnixSeconds(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkSyncMarshal.unixSeconds(try self.entry(manager).manager.currentSpvTipBlockTime())
        }
    }

    @objc(clearSpvStorage:resolve:reject:)
    public func clearSpvStorage(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.clearSpvStorage()
            return nil
        }
    }

    @objc(rescanSpvFilters:walletId:fromHeight:resolve:reject:)
    public func rescanSpvFilters(
        _ managerId: Any?, walletId: Any?, fromHeight: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet,
                    fromHeight: try DashSdkArguments.number(fromHeight, "fromHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(input.manager).manager.spvRescanFilters(
                walletId: input.wallet, fromHeight: input.fromHeight)
            return nil
        }
    }

    @objc(resyncWallet:walletId:resolve:reject:)
    public func resyncWallet(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try await self.entry(ids.manager).manager.resyncWallet(walletId: ids.wallet)
            return nil
        }
    }

    @objc(addressBanInfo:resolve:reject:)
    public func addressBanInfo(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.addressBanInfo().map(DashSdkSyncMarshal.banInfo)
        }
    }

    // MARK: - Platform address sync

    @objc(startPlatformAddressSync:resolve:reject:)
    public func startPlatformAddressSync(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            // No interval and no config: the SDK's own.
            try self.entry(manager).manager.startPlatformAddressSync()
            return nil
        }
    }

    @objc(stopPlatformAddressSync:resolve:reject:)
    public func stopPlatformAddressSync(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.stopPlatformAddressSync()
            return nil
        }
    }

    @objc(isPlatformAddressSyncRunning:resolve:reject:)
    public func isPlatformAddressSyncRunning(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isPlatformAddressSyncRunning()
        }
    }

    @objc(isPlatformAddressSyncing:resolve:reject:)
    public func isPlatformAddressSyncing(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isPlatformAddressSyncing()
        }
    }

    @objc(syncPlatformAddressNow:resolve:reject:)
    public func syncPlatformAddressNow(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try await self.entry(manager).manager.syncPlatformAddressNow())
        }
    }

    @objc(resetPlatformAddressSyncState:resolve:reject:)
    public func resetPlatformAddressSyncState(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await self.entry(manager).manager.resetPlatformAddressSyncState()
            return nil
        }
    }

    @objc(lastPlatformAddressSyncUnixSeconds:resolve:reject:)
    public func lastPlatformAddressSyncUnixSeconds(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try self.entry(manager).manager.lastPlatformAddressSyncUnixSeconds())
        }
    }

    @objc(lastPlatformAddressSyncEvent:resolve:reject:)
    public func lastPlatformAddressSyncEvent(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            let pass = try self.entry(manager).manager.lastPlatformAddressSyncEvent
            return DashSdkMarshal.orNull(pass.map(DashSdkSyncMarshal.platformAddressSyncEvent))
        }
    }

    // MARK: - State transition watch

    @objc(isStateTransitionWatchRunning:resolve:reject:)
    public func isStateTransitionWatchRunning(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isStateTransitionWatchRunning()
        }
    }

    @objc(isStateTransitionWatchStreaming:resolve:reject:)
    public func isStateTransitionWatchStreaming(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isStateTransitionWatchStreaming()
        }
    }

    @objc(setStreamPlatformAddresses:enabled:resolve:reject:)
    public func setStreamPlatformAddresses(
        _ managerId: Any?, enabled: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                enabled: try DashSdkSyncArguments.bool(enabled, "enabled")
            )
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(input.manager).manager.setStreamPlatformAddresses(input.enabled)
            return nil
        }
    }

    @objc(streamsPlatformAddresses:resolve:reject:)
    public func streamsPlatformAddresses(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.streamsPlatformAddresses()
        }
    }

    // MARK: - DashPay sync status

    @objc(isDashPaySyncRunning:resolve:reject:)
    public func isDashPaySyncRunning(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isDashPaySyncRunning()
        }
    }

    @objc(isDashPaySyncing:resolve:reject:)
    public func isDashPaySyncing(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isDashPaySyncing()
        }
    }

    @objc(dashPayLastSyncUnixSeconds:resolve:reject:)
    public func dashPayLastSyncUnixSeconds(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try self.entry(manager).manager.dashPayLastSyncUnixSeconds())
        }
    }

    // MARK: - Shielded sync status

    @objc(isShieldedSyncRunning:resolve:reject:)
    public func isShieldedSyncRunning(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isShieldedSyncRunning()
        }
    }

    @objc(isShieldedSyncing:resolve:reject:)
    public func isShieldedSyncing(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.isShieldedSyncing()
        }
    }

    @objc(lastShieldedSyncUnixSeconds:resolve:reject:)
    public func lastShieldedSyncUnixSeconds(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try self.entry(manager).manager.lastShieldedSyncUnixSeconds())
        }
    }

    // MARK: - Masternodes

    @objc(masternodes:walletId:resolve:reject:)
    public func masternodes(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(input.manager).manager.masternodes(for: input.wallet).map(DashSdkSyncMarshal.masternode)
        }
    }

    @objc(masternodeWithdrawalKeys:walletId:proTxHash:ownerKeyIndexHint:resolve:reject:)
    public func masternodeWithdrawalKeys(
        _ managerId: Any?, walletId: Any?, proTxHash: Any?, ownerKeyIndexHint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                proTxHash: try DashSdkCalls.id(proTxHash, "proTxHash"),
                hint: try DashSdkArguments.optionalNumber(ownerKeyIndexHint, "ownerKeyIndexHint"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let keys = try self.entry(input.manager).manager.masternodeWithdrawalKeys(
                walletId: input.wallet, proTxHash: input.proTxHash, ownerKeyIndexHint: input.hint)
            return DashSdkSyncMarshal.withdrawalKeys(keys)
        }
    }

    /// The arguments of `masternodeWithdraw` and its `...WithWaitResult` sibling.
    private static func masternodeWithdrawInput(_ managerId: Any?, _ walletId: Any?, _ proTxHash: Any?, _ args: Any?)
        throws -> (
            manager: String, wallet: Data, proTxHash: Data, amount: UInt64,
            signingKey: MasternodeWithdrawalSigningKey, destination: String?, hint: UInt32?
        )
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            proTxHash: try DashSdkCalls.id(proTxHash, "proTxHash"),
            amount: try given.uint64("amount"),
            signingKey: try DashSdkSyncArguments.signingKey(try given.string("signingKey"), "args.signingKey"),
            destination: try DashSdkSyncArguments.cString(
                try given.optionalString("destinationAddress"), "args.destinationAddress"),
            hint: try given.optionalNumber("ownerKeyIndexHint"))
    }

    @objc(masternodeWithdraw:walletId:proTxHash:args:resolve:reject:)
    public func masternodeWithdraw(
        _ managerId: Any?, walletId: Any?, proTxHash: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.masternodeWithdrawInput(managerId, walletId, proTxHash, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The SDK signs through the Keychain-backed resolver it builds
            // itself (`MnemonicResolver`).
            let remaining = try await self.entry(input.manager).manager.masternodeWithdraw(
                walletId: input.wallet,
                proTxHash: input.proTxHash,
                amountCredits: input.amount,
                signingKey: input.signingKey,
                destinationAddress: input.destination,
                ownerKeyIndexHint: input.hint)
            return DashSdkMarshal.decimal(remaining)
        }
    }

    @objc(masternodeWithdrawWithWaitResult:walletId:proTxHash:args:resolve:reject:)
    public func masternodeWithdrawWithWaitResult(
        _ managerId: Any?, walletId: Any?, proTxHash: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.masternodeWithdrawInput(managerId, walletId, proTxHash, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let written = try await self.entry(input.manager).manager.masternodeWithdrawWithWaitResult(
                walletId: input.wallet,
                proTxHash: input.proTxHash,
                amountCredits: input.amount,
                signingKey: input.signingKey,
                destinationAddress: input.destination,
                ownerKeyIndexHint: input.hint)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    @objc(masternodeProTxHashes:votingKeyId:resolve:reject:)
    public func masternodeProTxHashes(
        _ managerId: Any?, votingKeyId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             votingKeyId: try DashSdkArguments.bytes(
                try DashSdkArguments.string(votingKeyId, "votingKeyId"), length: 20, "votingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let hashes = try await self.entry(input.manager).manager.masternodeProTxHashes(
                votingKeyId: input.votingKeyId)
            return DashSdkMarshal.hexList(hashes)
        }
    }

    // MARK: - Tracked masternodes
    //
    // `query` and `key` can be a private key. They are read, passed to the
    // one SDK call and kept nowhere: nothing here logs them, stores them or
    // puts them in an error (a refusal names the argument, never its value).
    // Neither this module nor the Swift SDK zeroes its copy: see `sync.ts`.

    /// Reads the `managerId` and `proTxHash` most tracked masternode methods start with.
    private func managerAndProTxHash(
        _ managerId: Any?, _ proTxHash: Any?
    ) throws -> (manager: String, proTxHash: Data) {
        (manager: try DashSdkArguments.string(managerId, "managerId"),
         proTxHash: try DashSdkCalls.id(proTxHash, "proTxHash"))
    }

    @objc(trackedMasternodesAreDurable:resolve:reject:)
    public func trackedMasternodesAreDurable(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.trackedMasternodesAreDurable
        }
    }

    @objc(locateMasternode:query:searchPlatform:resolve:reject:)
    public func locateMasternode(
        _ managerId: Any?, query: Any?, searchPlatform: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             query: try DashSdkSyncArguments.cString(try DashSdkArguments.string(query, "query"), "query"),
             searchPlatform: try DashSdkSyncArguments.bool(searchPlatform, "searchPlatform"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try await self.entry(input.manager).manager.locateMasternode(
                input.query, searchPlatform: input.searchPlatform)
            return DashSdkSyncMarshal.locateResult(found)
        }
    }

    @objc(trackMasternode:proTxHash:label:resolve:reject:)
    public func trackMasternode(
        _ managerId: Any?, proTxHash: Any?, label: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try self.managerAndProTxHash(managerId, proTxHash)
            return (
                manager: ids.manager, proTxHash: ids.proTxHash,
                label: try DashSdkSyncArguments.cString(
                    try DashSdkArguments.optionalString(label, "label"), "label"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let record = try self.entry(input.manager).manager.trackMasternode(
                proTxHash: input.proTxHash, label: input.label)
            return DashSdkSyncMarshal.masternode(record)
        }
    }

    @objc(untrackMasternode:proTxHash:resolve:reject:)
    public func untrackMasternode(
        _ managerId: Any?, proTxHash: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try self.managerAndProTxHash(managerId, proTxHash) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(input.manager).manager.untrackMasternode(proTxHash: input.proTxHash)
        }
    }

    @objc(setTrackedMasternodeLabel:proTxHash:label:resolve:reject:)
    public func setTrackedMasternodeLabel(
        _ managerId: Any?, proTxHash: Any?, label: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try self.managerAndProTxHash(managerId, proTxHash)
            return (
                manager: ids.manager, proTxHash: ids.proTxHash,
                label: try DashSdkSyncArguments.cString(
                    try DashSdkArguments.optionalString(label, "label"), "label"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(input.manager).manager.setTrackedMasternodeLabel(
                proTxHash: input.proTxHash, label: input.label)
            return nil
        }
    }

    @objc(trackedMasternodes:resolve:reject:)
    public func trackedMasternodes(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = managerOnly(managerId, reject) else { return }
        DashSdkCalls.run(resolve, reject) {
            try self.entry(manager).manager.trackedMasternodes().map(DashSdkSyncMarshal.masternode)
        }
    }

    @objc(refreshTrackedMasternode:proTxHash:resolve:reject:)
    public func refreshTrackedMasternode(
        _ managerId: Any?, proTxHash: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try self.managerAndProTxHash(managerId, proTxHash) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let record = try await self.entry(input.manager).manager.refreshTrackedMasternode(
                proTxHash: input.proTxHash)
            return DashSdkSyncMarshal.masternode(record)
        }
    }

    @objc(verifyMasternodeKey:proTxHash:role:key:resolve:reject:)
    public func verifyMasternodeKey(
        _ managerId: Any?, proTxHash: Any?, role: Any?, key: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try self.managerAndProTxHash(managerId, proTxHash)
            return (
                manager: ids.manager, proTxHash: ids.proTxHash,
                role: try DashSdkSyncArguments.keyRole(try DashSdkArguments.string(role, "role"), "role"),
                key: try DashSdkSyncArguments.cString(try DashSdkArguments.string(key, "key"), "key"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let verdict = try self.entry(input.manager).manager.verifyMasternodeKey(
                proTxHash: input.proTxHash, role: input.role, key: input.key)
            return DashSdkSyncMarshal.keyVerification(verdict)
        }
    }

    /// The arguments of `trackedMasternodeWithdraw` and its `...WithWaitResult`
    /// sibling. `key` is the secret the caller passed for this one call.
    private static func trackedWithdrawInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, proTxHash: Data, amount: UInt64, role: MasternodeKeyRole, key: String, destination: String?
    ) {
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            proTxHash: try given.id("proTxHash"),
            amount: try given.uint64("amountCredits"),
            role: try DashSdkSyncArguments.keyRole(try given.string("role"), "args.role"),
            key: try DashSdkSyncArguments.cString(try given.string("key"), "args.key"),
            destination: try DashSdkSyncArguments.cString(
                try given.optionalString("destinationAddress"), "args.destinationAddress"))
    }

    @objc(trackedMasternodeWithdraw:args:resolve:reject:)
    public func trackedMasternodeWithdraw(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.trackedWithdrawInput(managerId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            // The key signs this one withdrawal; no resolver and no store is involved.
            let remaining = try await self.entry(input.manager).manager.trackedMasternodeWithdraw(
                proTxHash: input.proTxHash,
                amountCredits: input.amount,
                role: input.role,
                key: input.key,
                destinationAddress: input.destination)
            return DashSdkMarshal.decimal(remaining)
        }
    }

    @objc(trackedMasternodeWithdrawWithWaitResult:args:resolve:reject:)
    public func trackedMasternodeWithdrawWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.trackedWithdrawInput(managerId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            // As for the plain form: the key signs this one withdrawal.
            let written = try await self.entry(input.manager).manager.trackedMasternodeWithdrawWithWaitResult(
                proTxHash: input.proTxHash,
                amountCredits: input.amount,
                role: input.role,
                key: input.key,
                destinationAddress: input.destination)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    @objc(masternodeCapabilities:resolve:reject:)
    public func masternodeCapabilities(
        _ roles: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let held = DashSdkCalls.read(reject, { try DashSdkSyncArguments.keyRoles(roles, "roles") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            // Rust decides; no manager is involved.
            DashSdkSyncMarshal.capabilities(MasternodeCapabilities(holding: held))
        }
    }
}
