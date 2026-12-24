import Foundation
import DashSDKFFI

/// SPV sync state mirroring Rust's `dash_spv::sync::SyncState`.
public enum PlatformSpvSyncState: UInt32, Sendable {
    case waitForEvents = 0
    case waitingForConnections = 1
    case syncing = 2
    case synced = 3
    case error = 4
}

/// Progress for one of the SPV sub-managers (headers, filters, masternodes, etc.).
public struct PlatformSpvSubProgress: Sendable, Equatable {
    public let state: PlatformSpvSyncState
    public let currentHeight: UInt32
    public let targetHeight: UInt32
    public let percentage: Double
}

/// Aggregate SPV sync progress snapshot.
public struct PlatformSpvSyncProgress: Sendable, Equatable {
    public let overallState: PlatformSpvSyncState
    public let overallPercentage: Double

    public let headers: PlatformSpvSubProgress?
    public let filterHeaders: PlatformSpvSubProgress?
    public let filters: PlatformSpvSubProgress?
    public let masternodes: PlatformSpvSubProgress?

    public static let empty = PlatformSpvSyncProgress(
        overallState: .waitForEvents,
        overallPercentage: 0.0,
        headers: nil,
        filterHeaders: nil,
        filters: nil,
        masternodes: nil
    )

    init(_ ffi: FFISpvSyncProgress) {
        self.overallState = PlatformSpvSyncState(rawValue: ffi.overall_state) ?? .waitForEvents
        self.overallPercentage = ffi.overall_percentage
        self.headers = ffi.has_headers
            ? PlatformSpvSubProgress(
                state: PlatformSpvSyncState(rawValue: ffi.headers_state) ?? .waitForEvents,
                currentHeight: ffi.headers_current,
                targetHeight: ffi.headers_target,
                percentage: ffi.headers_percentage
            )
            : nil
        self.filterHeaders = ffi.has_filter_headers
            ? PlatformSpvSubProgress(
                state: PlatformSpvSyncState(rawValue: ffi.filter_headers_state) ?? .waitForEvents,
                currentHeight: ffi.filter_headers_current,
                targetHeight: ffi.filter_headers_target,
                percentage: ffi.filter_headers_percentage
            )
            : nil
        self.filters = ffi.has_filters
            ? PlatformSpvSubProgress(
                state: PlatformSpvSyncState(rawValue: ffi.filters_state) ?? .waitForEvents,
                currentHeight: ffi.filters_current,
                targetHeight: ffi.filters_target,
                percentage: ffi.filters_percentage
            )
            : nil
        self.masternodes = ffi.has_masternodes
            ? PlatformSpvSubProgress(
                state: PlatformSpvSyncState(rawValue: ffi.masternodes_state) ?? .waitForEvents,
                currentHeight: ffi.masternodes_current,
                targetHeight: ffi.masternodes_target,
                percentage: ffi.masternodes_percentage
            )
            : nil
    }

    internal init(
        overallState: PlatformSpvSyncState,
        overallPercentage: Double,
        headers: PlatformSpvSubProgress?,
        filterHeaders: PlatformSpvSubProgress?,
        filters: PlatformSpvSubProgress?,
        masternodes: PlatformSpvSubProgress?
    ) {
        self.overallState = overallState
        self.overallPercentage = overallPercentage
        self.headers = headers
        self.filterHeaders = filterHeaders
        self.filters = filters
        self.masternodes = masternodes
    }
}

/// One successful native progress read. The uptime is captured before the read,
/// not when its result is delivered, so hosts can reject reads begun before a lifecycle cutoff.
public struct PlatformSpvProgressObservation: Sendable, Equatable {
    public let progress: PlatformSpvSyncProgress
    /// `ProcessInfo.processInfo.systemUptime` immediately before the native read.
    /// Use for on-device elapsed-time comparisons; never send the raw uptime off-device.
    public let readStartedAtSystemUptime: TimeInterval
}

/// Node type of a connected SPV peer, classified against the masternode
/// list. Mirrors Rust's `SpvPeerNodeType` / the `SPV_PEER_NODE_TYPE_*`
/// FFI constants.
public enum PlatformSpvPeerNodeType: UInt32, Sendable {
    /// The masternode list hasn't synced yet, so the peer can't be
    /// classified.
    case unknown = 0
    /// Not present in the masternode list.
    case normal = 1
    /// A regular masternode.
    case masternode = 2
    /// A high-performance (evo) masternode.
    case evonode = 3
}

/// One connected SPV peer.
public struct PlatformSpvPeerInfo: Sendable, Equatable, Identifiable {
    /// `ip:port` the client dialed.
    public let address: String
    public let nodeType: PlatformSpvPeerNodeType

    public var id: String { address }
}

/// Config for starting the SPV sync.
///
/// Masternode sync (and the IS/CL P2P subscriptions that come with it)
/// is always enabled — `AssetLockManager::wait_for_proof` requires it
/// to receive InstantSend and ChainLock signatures from peers, so
/// exposing a toggle here would silently break asset-lock-funded
/// identity registration in trusted-SDK setups.
public struct PlatformSpvStartConfig: Sendable {
    public var dataDir: String
    public var network: Network
    public var userAgent: String?
    public var peers: [String]
    public var restrictToConfiguredPeers: Bool
    public var startFromHeight: UInt32
    /// Devnet name (e.g. `"333"` for `devnet-333`). Required when
    /// `network == .devnet`, must be `nil` on every other network.
    /// The FFI rebuilds the user agent to embed
    /// `devnet.devnet-<name>` so Dash Core devnet peers accept the
    /// handshake.
    public var devnetName: String?
    /// LLMQ_DEVNET quorum size override (matches Dash Core's
    /// `-llmqdevnetparams=<size>:<threshold>`). `0` means "no
    /// override". Must be paired with `llmqDevnetThreshold` and only
    /// valid on devnet.
    public var llmqDevnetSize: UInt32
    /// LLMQ_DEVNET signing threshold override. See
    /// `llmqDevnetSize`.
    public var llmqDevnetThreshold: UInt32

    public init(
        dataDir: String,
        network: Network,
        userAgent: String? = nil,
        peers: [String] = [],
        restrictToConfiguredPeers: Bool = false,
        startFromHeight: UInt32 = 0,
        devnetName: String? = nil,
        llmqDevnetSize: UInt32 = 0,
        llmqDevnetThreshold: UInt32 = 0
    ) {
        self.dataDir = dataDir
        self.network = network
        self.userAgent = userAgent
        self.peers = peers
        self.restrictToConfiguredPeers = restrictToConfiguredPeers
        self.startFromHeight = startFromHeight
        self.devnetName = devnetName
        self.llmqDevnetSize = llmqDevnetSize
        self.llmqDevnetThreshold = llmqDevnetThreshold
    }
}

// MARK: - PlatformWalletManager SPV extensions

extension PlatformWalletManager {
    /// Poll the current SPV sync progress.
    ///
    /// Returns a snapshot with all sub-progresses set to `nil` if the
    /// SPV client is not yet running.
    public func syncProgress() throws -> PlatformSpvSyncProgress {
        try ensureConfigured()
        return try Self.readSyncProgress(handle)
    }

    /// The blocking native read behind [`syncProgress()`]; also what the
    /// progress poller runs on its own queue. Parks the caller (the Rust
    /// side `block_on`s the SPV client lock).
    nonisolated static func readSyncProgress(_ handle: Handle) throws -> PlatformSpvSyncProgress {
        var ffi = FFISpvSyncProgress(
            overall_state: 0, overall_percentage: 0,
            has_headers: false, headers_state: 0, headers_current: 0,
            headers_target: 0, headers_percentage: 0,
            has_filter_headers: false, filter_headers_state: 0,
            filter_headers_current: 0, filter_headers_target: 0,
            filter_headers_percentage: 0,
            has_filters: false, filters_state: 0, filters_current: 0,
            filters_target: 0, filters_percentage: 0,
            has_masternodes: false, masternodes_state: 0,
            masternodes_current: 0, masternodes_target: 0,
            masternodes_percentage: 0
        )
        try platform_wallet_manager_sync_progress(handle, &ffi).check()
        return PlatformSpvSyncProgress(ffi)
    }

    /// Poll the peers the SPV client is currently connected to, each
    /// classified against the masternode list. Returns an empty array
    /// when the client isn't running or no peers are connected.
    ///
    /// Distinct from the `@Published var spvPeers` mirror on the
    /// manager: this is a one-shot FFI query, the published property
    /// is the cached value the 1 Hz progress poll feeds.
    public func connectedSpvPeers() throws -> [PlatformSpvPeerInfo] {
        try ensureConfigured()
        return try Self.readConnectedSpvPeers(handle)
    }

    /// The blocking native read behind [`connectedSpvPeers()`].
    nonisolated static func readConnectedSpvPeers(_ handle: Handle) throws -> [PlatformSpvPeerInfo] {
        var entries: UnsafePointer<FFISpvPeerInfo>? = nil
        var count: UInt = 0
        try platform_wallet_manager_spv_connected_peers(handle, &entries, &count).check()
        guard let entries, count > 0 else { return [] }
        defer {
            platform_wallet_manager_spv_connected_peers_free(
                UnsafeMutablePointer(mutating: entries), count)
        }
        return UnsafeBufferPointer(start: entries, count: Int(count)).map { entry in
            PlatformSpvPeerInfo(
                address: entry.address.map { String(cString: $0) } ?? "",
                nodeType: PlatformSpvPeerNodeType(rawValue: entry.node_type) ?? .unknown
            )
        }
    }

    /// Whether SPV sync is running or starting. `false` once background
    /// sync has failed, until SPV is stopped and started again.
    public func isSpvRunning() throws -> Bool {
        try ensureConfigured()
        return try Self.readIsSpvRunning(handle)
    }

    /// The native read behind [`isSpvRunning()`] (a `try_read`, never parks).
    nonisolated static func readIsSpvRunning(_ handle: Handle) throws -> Bool {
        var running: Bool = false
        try platform_wallet_manager_spv_is_running(handle, &running).check()
        return running
    }

    /// Read the unix-seconds block time of the SPV header storage's
    /// current tip. Returns `nil` when no tip is available — i.e.
    /// the SPV client isn't running, no headers have been stored
    /// yet, or the tip header isn't readable.
    ///
    /// Distinct from the `@Published var spvTipBlockTime` mirror on
    /// the manager: this is a one-shot FFI query, the published
    /// property is the cached value the 1 Hz progress poll feeds.
    ///
    /// Useful as a "is core producing blocks?" indicator: a stale
    /// stamp across multiple polls means the chain has stalled
    /// even though the local SPV client is healthy.
    public func currentSpvTipBlockTime() throws -> Date? {
        try ensureConfigured()
        return try Self.readSpvTipBlockTime(handle)
    }

    /// The blocking native read behind [`currentSpvTipBlockTime()`].
    nonisolated static func readSpvTipBlockTime(_ handle: Handle) throws -> Date? {
        var unixSeconds: UInt64 = 0
        try platform_wallet_manager_spv_tip_unix_seconds(handle, &unixSeconds).check()
        guard unixSeconds > 0 else { return nil }
        return Date(timeIntervalSince1970: TimeInterval(unixSeconds))
    }

    /// Start the SPV client, off the calling thread.
    ///
    /// The native start (`platform_wallet_manager_spv_start`) blocks until
    /// the Rust client is constructed: it opens the SPV disk store, which can
    /// run a one-time storage migration taking many seconds, and only then
    /// spawns the sync loop. So the call runs on [`spvLifecycleQueue`] and
    /// the caller suspends; the main actor stays free. The elapsed time is
    /// logged as `spv_start_completed` with `duration_ms`, so a slow store
    /// open is visible in the SDK log.
    ///
    /// Admitted like the other async native entry points: [`shutdown()`]
    /// waits for an in-flight start before destroying the handle, and a start
    /// requested once a shutdown has begun throws `invalidHandle` before any
    /// native work.
    ///
    /// Throws `walletOperation` while an async [`stopSpv()`] is still tearing
    /// the previous client down, or while another `startSpv(config:)` is in
    /// flight: the main actor is free during both, so a start issued meanwhile
    /// would otherwise race the teardown or park behind the other start.
    /// Use [`stopSpv()`] to stop the client; an async stop issued during this
    /// start runs after it on the same queue.
    public func startSpv(config: PlatformSpvStartConfig) async throws {
        try ensureConfigured()
        try ensureNoSpvStopInFlight(before: "starting SPV")
        try ensureNoSpvStartInFlight(before: "a second startSpv()")
        // Admission and the in-flight count change on the main actor with no
        // suspension in between, so neither `shutdown()`'s drain nor the
        // in-flight guards of the other SPV calls can miss this start.
        try admitNativeOp("startSpv")
        defer { finishNativeOp() }
        spvStartsInFlight += 1
        defer { spvStartsInFlight -= 1 }

        let h = handle
        let start = nativeTeardownCalls.spvStart
        // Map the result on the queue: the raw result's Rust-owned message
        // never crosses the continuation.
        let (failure, milliseconds): (PlatformWalletError?, Int) = await withCheckedContinuation { continuation in
            spvLifecycleQueue.async {
                let started = CFAbsoluteTimeGetCurrent()
                let result = PlatformWalletResult(start(h, config))
                let milliseconds = Int((CFAbsoluteTimeGetCurrent() - started) * 1000)
                continuation.resume(returning: (
                    result.isSuccess ? nil : PlatformWalletError(result: result),
                    milliseconds
                ))
            }
        }
        SDKLogger.event(
            "spv_start_completed",
            category: .lifecycle,
            severity: failure == nil ? .info : .warning,
            fields: ["duration_ms": .integer(Int64(milliseconds))],
            error: failure
        )
        if let failure {
            throw failure
        }
    }

    /// The blocking native start behind [`startSpv(config:)`]: marshals the
    /// config to C strings for the duration of the call and returns the raw
    /// result for the caller to map. Runs on whatever thread calls it, so it
    /// is only ever dispatched from [`spvLifecycleQueue`] (or injected by a
    /// test).
    nonisolated static func startSpvNative(
        _ handle: Handle,
        config: PlatformSpvStartConfig
    ) -> PlatformWalletFFIResult {
        // Peer array: allocate contiguous C strings.
        let peerCStrings: [UnsafeMutablePointer<CChar>?] = config.peers.map { strdup($0) }
        defer { peerCStrings.forEach { if let p = $0 { free(p) } } }

        return config.dataDir.withCString { dataDirPtr in
            let userAgentPtr = config.userAgent.flatMap { strdup($0) }
            defer { if let p = userAgentPtr { free(p) } }

            let devnetNamePtr = config.devnetName.flatMap { strdup($0) }
            defer { if let p = devnetNamePtr { free(p) } }

            return peerCStrings.withUnsafeBufferPointer { peersBuf in
                let peersPtr: UnsafePointer<UnsafePointer<CChar>?>? = peersBuf.baseAddress.map {
                    UnsafeRawPointer($0).assumingMemoryBound(to: UnsafePointer<CChar>?.self)
                }
                return platform_wallet_manager_spv_start(
                    handle,
                    dataDirPtr,
                    config.network.ffiValue,
                    userAgentPtr,
                    peersPtr,
                    UInt(peerCStrings.count),
                    config.restrictToConfiguredPeers,
                    config.startFromHeight,
                    devnetNamePtr,
                    config.llmqDevnetSize,
                    config.llmqDevnetThreshold
                )
            }
        }
    }

    /// Stop the SPV client (idempotent).
    ///
    /// Throws `walletOperation` while an async [`stopSpv()`] is in flight:
    /// that stop is already tearing the client down, and this blocking one
    /// would wait on the same teardown on the calling thread. Throws the same
    /// while an async [`startSpv(config:)`] is in flight: a stop that ran
    /// before the client exists would leave the started client running.
    /// A `try?` at the call site turns that refusal into a silent no-op, and
    /// the start then publishes the client this stop meant to prevent: a
    /// stop that must land during a start goes through the async
    /// [`stopSpv()`], which queues behind it.
    ///
    /// Throws `shutdownIncomplete` when teardown is still running (stop
    /// again) and `spvProcessRestartRequired` when the app must restart.
    public func stopSpv() throws {
        try ensureNoSpvStopInFlight(before: "a blocking stopSpv()")
        try ensureNoSpvStartInFlight(before: "a blocking stopSpv()")
        try platform_wallet_manager_spv_stop(handle).check()
    }

    /// Off-main variant of [`stopSpv()`]: the same native stop, run on
    /// [`spvLifecycleQueue`] instead of the calling thread. In an `async`
    /// context overload resolution prefers this variant; sync contexts keep
    /// the sync one.
    ///
    /// The native stop waits for the SPV run loop to finish its current sync
    /// tick and drain its tasks — up to 15 s for the client stop and 15 s for
    /// the run-loop join plus a 2 s abort grace, about 32 s in all — so on the
    /// main actor the blocking variant freezes the UI for that long. It first
    /// waits for an SPV broadcast still waiting for acceptance, which can add
    /// that broadcast's timeout.
    ///
    /// Admitted like the other async native entry points: [`shutdown()`]
    /// waits for an in-flight stop before destroying the handle, and a stop
    /// requested once a shutdown has begun throws `invalidHandle` before any
    /// native work. [`startSpv(config:)`] throws while a stop is in flight.
    ///
    /// Not refused while an async [`startSpv(config:)`] is in flight: it
    /// queues behind that start on the shared serial queue, so the client
    /// the start brings up is the one this stop tears down.
    public func stopSpv() async throws {
        try ensureConfigured()
        // Admission and the in-flight count change on the main actor with no
        // suspension in between, so neither `shutdown()`'s drain nor the
        // in-flight guard of the other SPV calls can miss this stop.
        try admitNativeOp("stopSpv")
        defer { finishNativeOp() }
        spvStopsInFlight += 1
        defer { spvStopsInFlight -= 1 }

        let h = handle
        let stop = nativeTeardownCalls.spvStop
        // Map the result on the queue: the raw result's Rust-owned message
        // never crosses the continuation.
        let failure: PlatformWalletError? = await withCheckedContinuation { continuation in
            spvLifecycleQueue.async {
                let result = PlatformWalletResult(stop(h))
                continuation.resume(
                    returning: result.isSuccess ? nil : PlatformWalletError(result: result))
            }
        }
        if let failure {
            throw failure
        }
    }

    /// Clear all persisted SPV storage (headers, filters, state).
    ///
    /// Throws `walletOperation` while an async [`stopSpv()`] is in flight:
    /// the stopping client can still hold and write the same data directory.
    /// Throws the same while an async [`startSpv(config:)`] is in flight: the
    /// starting client is opening that directory. A `try?` at the call site
    /// turns either refusal into a silent no-op with the storage intact;
    /// await the start or the async [`stopSpv()`] first.
    public func clearSpvStorage() throws {
        try ensureNoSpvStopInFlight(before: "clearing SPV storage")
        try ensureNoSpvStartInFlight(before: "clearing SPV storage")
        try platform_wallet_manager_spv_clear_storage(handle).check()
    }

    /// Throws `walletOperation` while an async [`stopSpv()`] is in flight.
    /// The main actor is free during that stop, so SPV calls issued meanwhile
    /// would otherwise race the client's teardown.
    func ensureNoSpvStopInFlight(before operation: String) throws {
        guard spvStopsInFlight == 0 else {
            throw PlatformWalletError.walletOperation(
                "SPV stop in progress; await stopSpv() before \(operation)")
        }
    }

    /// Throws `walletOperation` while an async [`startSpv(config:)`] is in
    /// flight. The main actor is free during that start, so a second start
    /// or a blocking SPV call issued meanwhile would otherwise overlap the
    /// native lifecycle operation still constructing the client: a blocking
    /// stop would find no client yet and leave the one the start brings up
    /// running, and a second start would only fail as "already running".
    func ensureNoSpvStartInFlight(before operation: String) throws {
        guard spvStartsInFlight == 0 else {
            throw PlatformWalletError.walletOperation(
                "SPV start in progress; await startSpv() before \(operation)")
        }
    }

    /// Restart sync for a wallet: its Core filters from the wallet's birth
    /// height, its Platform address balances with a full scan, and the
    /// shielded pools from their first note.
    ///
    /// The recovery for a wallet whose synced data is wrong or stuck. Deletes
    /// nothing, in Rust or in SwiftData, and the host deletes nothing either:
    /// history, keys, contacts and unresolved payments stay, and the scans
    /// correct the data held as they read it again. The shielded pools are
    /// scanned once per network, so that scan restarts for the network's
    /// other wallets too; a shielded note can be spent again once the scan
    /// reaches it.
    ///
    /// Starts no sync loop: a running one starts over on its next pass. Safe
    /// to call again after an error.
    public func resyncWallet(walletId: Data) async throws {
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        try admitNativeOp("resyncWallet")
        defer { finishNativeOp() }

        let handle = self.handle
        try await Task.detached(priority: .userInitiated) {
            try walletId.withUnsafeBytes { bytes in
                try platform_wallet_manager_resync_wallet(
                    handle, bytes.bindMemory(to: UInt8.self).baseAddress
                ).check()
            }
        }.value
    }

    /// Arm an organic compact-filter rescan for one wallet by rewinding
    /// its SPV filter-scan checkpoint (`synced_height`) to `fromHeight`.
    ///
    /// This does not scan directly. It lowers the wallet's synced height
    /// on the shared wallet state the running filter sync reads; on that
    /// sync's next tick the filter manager detects the wallet is behind,
    /// resets its committed height to the rewound value, and re-downloads
    /// and re-matches compact filters from there — picking up scripts
    /// (e.g. addresses added after those blocks were first scanned) that
    /// were not in the watch set the first time.
    ///
    /// Requires SPV running for an immediate effect; otherwise the
    /// rewound checkpoint takes effect when SPV next starts and its
    /// filter loop first ticks. A `fromHeight` at or above the wallet's
    /// current checkpoint is stored but arms no rescan (the sync only
    /// rescans wallets that are strictly behind). Throws `.notFound`
    /// (via `.check()`) when no loaded wallet matches `walletId`.
    ///
    /// - Parameters:
    ///   - walletId: the 32-byte wallet identifier.
    ///   - fromHeight: the core block height to rewind the filter scan to.
    public func spvRescanFilters(walletId: Data, fromHeight: UInt32) throws {
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
        try walletId.withUnsafeBytes { widRaw in
            guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            else {
                throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
            }
            try platform_wallet_manager_spv_rescan_filters(handle, widPtr, fromHeight).check()
        }
    }
}
