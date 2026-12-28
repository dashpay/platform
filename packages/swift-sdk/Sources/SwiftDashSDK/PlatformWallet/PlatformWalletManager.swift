import Foundation
import SwiftData
import Combine
import DashSDKFFI
import Synchronization
import os.log

/// Lock-guarded monotonic generation counter, safe to read and bump from
/// any thread. Used to drop sync completion events that belong to a
/// generation already superseded by a `stop`/`clear`/`reset`, even when a
/// restart happens in the same `@MainActor` turn (a plain boolean gate
/// can't, because the restart re-opens the gate before the stale,
/// previously-enqueued completion task runs). Shared by the shielded,
/// platform-address, and DPNS sync paths.
final class SyncGenerationCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0
    func current() -> UInt64 { lock.withLock { value } }
    @discardableResult func bump() -> UInt64 { lock.withLock { value &+= 1; return value } }
}

/// One-shot claim so a continuation fed by two racing closures (a queue
/// drain and its timeout) is resumed exactly once. A local function cannot
/// do this under Swift 6: it would have to be captured by both `@Sendable`
/// closures along with the mutable state it guards.
final class ResumeOnce: @unchecked Sendable {
    private let lock = NSLock()
    private var claimed = false

    /// `true` for the first caller only.
    func claim() -> Bool {
        lock.withLock {
            if claimed { return false }
            claimed = true
            return true
        }
    }
}

/// Per-wallet DashPay "needs unlock / verify failed" status, surfaced for the
/// UI. One coherent snapshot per wallet (not parallel dictionaries) so a banner
/// is a pure function of one `Equatable` value.
public struct DashPayUnlockStatus: Equatable {
    /// Count of deferred account-build contact-crypto ops waiting for a signer
    /// unlock to finish payment-account setup. A wallet-scoped upper bound
    /// (aggregates the wallet's identities; may include ops that resolve to
    /// channel-broken on the next drain) — phrase it as "waiting," not "will
    /// succeed." Polled from `platform_wallet_pending_contact_crypto_count`.
    public var pendingAccountBuilds: UInt32 = 0
    /// The Keychain-resolved seed does not bind to this wallet (Rust
    /// `SeedMismatch`): DashPay signing is disabled until the mapping is fixed.
    /// Set from the verify FFI result at unlock.
    public var seedMismatch: Bool = false
    /// A deferred-crypto drain is in flight. Drives a "finishing…" state and
    /// disables a second Unlock tap so the banner can't kick a concurrent drain.
    public var draining: Bool = false

    public init(pendingAccountBuilds: UInt32 = 0, seedMismatch: Bool = false, draining: Bool = false) {
        self.pendingAccountBuilds = pendingAccountBuilds
        self.seedMismatch = seedMismatch
        self.draining = draining
    }

    /// Whether anything is worth showing the user (a banner host can early-out).
    public var hasSignal: Bool { seedMismatch || draining || pendingAccountBuilds > 0 }
}

/// Effective persistence contract reported by the native manager after it
/// intersects the host declaration with the callbacks actually installed.
public struct PlatformWalletPersistenceCapabilities: Equatable, Sendable {
    public static let version1: UInt32 = 1
    public static let atomicChangesets: UInt64 = 1 << 0
    public static let invitations: UInt64 = 1 << 1
    public static let assetLockFundingIndices: UInt64 = 1 << 2
    public static let shieldedViewingKeys: UInt64 = 1 << 3
    public static let providerTransactions: UInt64 = 1 << 4
    public static let unsignedTokenStorage: UInt64 = 1 << 5
    public static let pendingContactCrypto: UInt64 = 1 << 6
    public static let walletRestore: UInt64 = 1 << 7
    /// DPNS username-marketplace name-state rows (price / sale status /
    /// counterparty) are mirrored durably. Mirrors
    /// `PersistenceCapabilities::DPNS_NAME_STATES`.
    public static let dpnsNameStates: UInt64 = 1 << 8
    /// Tracked asset-lock rows, including status and proof updates, can be
    /// persisted. Restart hydration is separately attested by `walletRestore`.
    public static let trackedAssetLocks: UInt64 = 1 << 9
    /// Tracked (wallet-independent) masternodes are persisted and restored
    /// across restarts. Mirrors
    /// `PersistenceCapabilities::TRACKED_MASTERNODES`.
    public static let trackedMasternodes: UInt64 = 1 << 10
    /// A round's sweep batches — delivered through the persistence
    /// extension's size-negotiated sweep callback — are durably applied
    /// batch by batch and in order: swept transactions and their outputs
    /// are excluded from every restore and enumeration path (physical
    /// deletion or a durable marker alike), released outpoints are freed
    /// unless a surviving claim supersedes, and non-released spend claims
    /// are retained durably. Mirrors
    /// `PersistenceCapabilities::CORE_SWEEP_REMOVAL`; Rust only honours
    /// the declaration when the extension actually carries the callback.
    public static let coreSweepRemoval: UInt64 = 1 << 11
    /// DashPay payment rows delivered on a store round
    /// (`dashpay_payments_overlay`) are durably applied. This is what the
    /// wallet-event adapter keys on before coupling a sweep's
    /// `Pending → Failed` payment flip to the sweep's own atomic round —
    /// a non-attesting host (Android keeps payment recording
    /// in-memory-only) gets the in-memory flip with nothing
    /// round-coupled. Mirrors `PersistenceCapabilities::DASHPAY_PAYMENTS`;
    /// Rust only honours the declaration when the payments callback is
    /// actually wired.
    public static let dashpayPayments: UInt64 = 1 << 12
    /// Durable operation UUIDs, including consumed asset-lock tombstones.
    public static let assetLockOperationIds: UInt64 = 1 << 13
    /// The Orchard recipient of a shielded asset-lock funding survives store
    /// and load with its row, so a resume after restart pays the confirmed
    /// recipient. Mirrors `PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS`;
    /// Rust only honours the declaration when both recipient slots are wired.
    public static let assetLockShieldedRecipients: UInt64 = 1 << 14
    /// The private contact request sync's scan state (each identity's read
    /// position in DashPay's private contact request store, and its private
    /// contacts' shielded addresses) is stored on its round and restored at
    /// load, so a relaunch resumes the sync where it stopped. A store
    /// declaring it keeps a position record marked unresolved through its
    /// wallet's removal, until a record stored cleared for the same wallet
    /// and identity replaces it, and lists that wallet so Rust holds the
    /// identity again if the wallet comes back. Mirrors
    /// `PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE`; Rust
    /// only honours the declaration when the extension carries the five
    /// scan-state callbacks.
    public static let privateContactRequestScanState: UInt64 = 1 << 15
    /// Locked outpoints (masternode collateral, and outpoints locked by
    /// hand) are persisted and restored across restarts, through the
    /// persistence extension's outpoint-lock persist / load / free slots.
    /// Mirrors `PersistenceCapabilities::OUTPOINT_LOCKS`; Rust only honours
    /// the declaration when all three slots are wired.
    public static let outpointLocks: UInt64 = 1 << 16
    /// The wallet's own post-quantum (`P2pqkh`) Platform addresses are
    /// persisted and restored across restarts. Declaring it is what makes a
    /// wallet hold such addresses at all, so it is declared only by a manager
    /// configured with `storesP2pqkhAddresses: true`. Mirrors
    /// `PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`; Rust only honours
    /// the declaration when the extension carries the three address slots.
    public static let platformP2pqkhAddresses: UInt64 = 1 << 17
    /// The identity an unbound identity top-up was built or assigned to pay
    /// survives store and load with its row, never changes once recorded, and
    /// a row that cannot be read fails the load. Required before Rust builds
    /// a top-up lock for an identity this wallet does not manage
    /// (`ManagedPlatformWallet.topUpExternalIdentityWithFunding`) or assigns
    /// a lock a recipient (`assignTopUpRecipient`), together with atomic
    /// changesets and asset-lock funding indices. An assignment arrives in a
    /// round of its own, with no upsert of the row: it is refused for a
    /// missing row, and for a consumed row unless it repeats the identity the
    /// row records (as the SQLite store answers `AlreadyRecorded`). Mirrors
    /// `PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS`; Rust only
    /// honours the declaration when both recipient slots, the asset-lock
    /// persist callback and the wallet-list restore pair are wired.
    public static let assetLockIdentityRecipients: UInt64 = 1 << 18
    /// The Platform addresses an external Platform-address funding
    /// (`ManagedPlatformAddressWallet.fundFromAssetLockExternal`) was built to
    /// pay survive store and load with its row, never change once recorded,
    /// and a row that cannot be read fails the load. Required before Rust
    /// builds such a funding, together with atomic changesets, asset-lock
    /// funding indices, the wallet restore and the tracked asset locks, so an
    /// interrupted payment always resumes to its payees and never into the
    /// wallet. Mirrors
    /// `PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`;
    /// Rust only honours the declaration when both recipient slots, the
    /// asset-lock persist callback, the wallet-list restore pair and the
    /// changeset begin/end pair are wired and `atomicChangesets` is declared.
    public static let assetLockPlatformAddressRecipients: UInt64 = 1 << 19

    public let version: UInt32
    public let bits: UInt64

    public init(version: UInt32 = 0, bits: UInt64 = 0) {
        self.version = version
        self.bits = bits
    }

    public func contains(_ capability: UInt64) -> Bool {
        bits & capability == capability
    }
}

/// Timing + FFI-result record of one native manager teardown, returned by
/// [`PlatformWalletManager/shutdown()`] so the host can log it (the SDK has
/// no dependency on any app-side logger).
///
/// Reports each native stop result, including an incomplete drain. This is
/// not a worker-level shutdown report: native destroy can still succeed
/// while logging a worker that missed its join budget. These metrics record
/// the result code and wall time Swift observes for each FFI call.
public struct PlatformWalletShutdownMetrics: Sendable {
    public struct Step: Sendable {
        /// FFI entry point, e.g. "spv_stop", "destroy".
        public let name: String
        /// Raw `PlatformWalletResultCode` of the call (0 = success).
        public let ffiCode: Int32
        public let milliseconds: Int

        public init(name: String, ffiCode: Int32, milliseconds: Int) {
            self.name = name
            self.ffiCode = ffiCode
            self.milliseconds = milliseconds
        }
    }

    /// The six teardown calls in execution order (5× sync stop + destroy).
    public let steps: [Step]
    /// Time spent in native teardown, excluding the admitted-operation and
    /// poll-queue drains between the initial shielded stop and final teardown.
    public let totalMilliseconds: Int
    /// Whether the blocking native teardown ran off the main thread. The
    /// whole point of `shutdown()` is that this is `true`.
    public let ranOffMainThread: Bool

    public init(steps: [Step], totalMilliseconds: Int, ranOffMainThread: Bool) {
        self.steps = steps
        self.totalMilliseconds = totalMilliseconds
        self.ranOffMainThread = ranOffMainThread
    }
}

/// The native removal of one wallet from the manager
/// (`platform_wallet_manager_remove_wallet`), run by
/// `PlatformWalletManager.deleteWallet` on the calling thread.
typealias RemoveWalletCall = (Handle, UnsafePointer<FFIByteTuple32>?) -> PlatformWalletFFIResult

/// Rust's uncached check that a resolver's seed is the wallet's
/// (`platform_wallet_verify_seed_binds_to_wallet`), run by
/// `PlatformWalletManager.unlockWallet(_:mnemonic:)` on a phrase before it is
/// held.
typealias SeedBindingCheckCall = (Handle, UnsafeMutablePointer<MnemonicResolverHandle>?) -> PlatformWalletFFIResult

/// Native entry points used by the production teardown orchestration, plus
/// the SPV start that shares the SPV lifecycle queue with the SPV stop.
///
/// Keeping the functions injectable as a group lets tests exercise the real
/// ordering, timing, result mapping, and logging in
/// [`PlatformWalletManager.performNativeTeardown`] and the async SPV
/// lifecycle overloads without calling Rust. The unchecked conformance is
/// intentional: these closures are immutable C-entry wrappers, and the whole
/// value is copied onto the dedicated destroy queue.
struct PlatformWalletNativeTeardownCalls: @unchecked Sendable {
    typealias Call = @Sendable (Handle) -> PlatformWalletFFIResult
    typealias StartCall = @Sendable (Handle, PlatformSpvStartConfig) -> PlatformWalletFFIResult

    let spvStop: Call
    let platformAddressSyncStop: Call
    let shieldedSyncStop: Call
    let dashPaySyncStop: Call
    let dpnsSyncStop: Call
    let destroy: Call
    /// The blocking native SPV start behind the async
    /// [`PlatformWalletManager.startSpv(config:)`]. Defaults to the real
    /// marshalling wrapper so the teardown-only test tables need no change.
    let spvStart: StartCall

    init(
        spvStop: @escaping Call,
        platformAddressSyncStop: @escaping Call,
        shieldedSyncStop: @escaping Call,
        dashPaySyncStop: @escaping Call,
        dpnsSyncStop: @escaping Call,
        destroy: @escaping Call,
        spvStart: @escaping StartCall = PlatformWalletManager.startSpvNative
    ) {
        self.spvStop = spvStop
        self.platformAddressSyncStop = platformAddressSyncStop
        self.shieldedSyncStop = shieldedSyncStop
        self.dashPaySyncStop = dashPaySyncStop
        self.dpnsSyncStop = dpnsSyncStop
        self.destroy = destroy
        self.spvStart = spvStart
    }

    static let live = PlatformWalletNativeTeardownCalls(
        spvStop: platform_wallet_manager_spv_stop,
        platformAddressSyncStop: platform_wallet_manager_platform_address_sync_stop,
        shieldedSyncStop: platform_wallet_manager_shielded_sync_stop,
        dashPaySyncStop: platform_wallet_manager_dashpay_sync_stop,
        dpnsSyncStop: platform_wallet_manager_dpns_sync_stop,
        destroy: platform_wallet_manager_destroy,
        spvStart: PlatformWalletManager.startSpvNative
    )
}

/// Arguments of one native create-wallet call, captured on the main actor
/// before hopping to the destroy queue. Every field is a plain value type.
struct PlatformWalletCreateParams: Sendable {
    let mnemonic: String
    let network: Network
    let accountOptions: UInt32
    let birthHeight: UInt32?
    /// The wallet's BIP-39 passphrase, `nil` for a wallet without one.
    let passphrase: String?

    init(
        mnemonic: String,
        network: Network,
        accountOptions: UInt32,
        birthHeight: UInt32?,
        passphrase: String? = nil
    ) {
        self.mnemonic = mnemonic
        self.network = network
        self.accountOptions = accountOptions
        self.birthHeight = birthHeight
        self.passphrase = passphrase
    }

    /// What a log line about this create must not show.
    var secrets: [String] {
        [mnemonic] + (passphrase.map { [$0] } ?? [])
    }
}

/// Native entry point used by the off-main create orchestration in
/// [`PlatformWalletManager.performCreateWallet`]. Same design as
/// [`PlatformWalletNativeTeardownCalls`]: injecting the function (rather
/// than the outcome) keeps the production timing, result mapping, and
/// logging under test without calling Rust. The unchecked conformance is
/// intentional: the closure is an immutable C-entry wrapper, and the whole
/// value is copied onto the dedicated queue.
///
/// Tests with a fake manager handle must inject this table: handles come from
/// a process-global registry, so an arbitrary non-zero test value is not
/// guaranteed to miss a live Rust entry owned by another test.
struct PlatformWalletNativeCreateCalls: @unchecked Sendable {
    /// Mirrors `platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase`,
    /// folding the two out-params into the return value (the 32-byte wallet
    /// id already copied into a `Data`).
    typealias Call = @Sendable (Handle, PlatformWalletCreateParams)
        -> (result: PlatformWalletFFIResult, walletHandle: Handle, walletId: Data)

    let createFromMnemonic: Call

    static let live = PlatformWalletNativeCreateCalls(
        createFromMnemonic: { managerHandle, params in
            var walletHandle: Handle = NULL_HANDLE
            var walletId: FFIByteTuple32 =
                (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
            let result = params.mnemonic.withCString { mnemonicPtr in
                KeyDerivation.withOptionalCString(params.passphrase) { passphrasePtr in
                    platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase(
                        managerHandle,
                        mnemonicPtr,
                        passphrasePtr,
                        params.network.ffiValue,
                        params.accountOptions,
                        params.birthHeight != nil,
                        params.birthHeight ?? 0,
                        &walletHandle,
                        &walletId
                    )
                }
            }
            let idData = withUnsafeBytes(of: &walletId) { Data($0) }
            return (result, walletHandle, idData)
        }
    )
}

/// Test seam for the native calls of the async `loadFromPersistor()`
/// overload; same contract as [`PlatformWalletNativeCreateCalls`].
struct PlatformWalletNativeLoadCalls: @unchecked Sendable {
    /// Mirrors `platform_wallet_manager_load_from_persistor`.
    typealias BulkLoad = @Sendable (Handle) -> PlatformWalletFFIResult
    /// The SwiftData id fetch between the bulk load and the per-wallet
    /// lookups. Part of the seam (not pure FFI) so unit tests can drive
    /// the lookup loop without constructing a ModelContainer.
    typealias ListRestorableIds = @Sendable (PlatformWalletPersistenceHandler?) -> [Data]
    /// Mirrors `platform_wallet_manager_get_wallet` for one 32-byte id,
    /// folding the out-param into the return value.
    typealias GetWallet = @Sendable (Handle, Data)
        -> (result: PlatformWalletFFIResult, walletHandle: Handle)

    let loadFromPersistor: BulkLoad
    let restorableWalletIds: ListRestorableIds
    let getWallet: GetWallet

    static let live = PlatformWalletNativeLoadCalls(
        loadFromPersistor: { managerHandle in
            platform_wallet_manager_load_from_persistor(managerHandle)
        },
        restorableWalletIds: { handler in
            handler?.restorableWalletIds() ?? []
        },
        getWallet: { managerHandle, walletId in
            var walletHandle: Handle = NULL_HANDLE
            let result: PlatformWalletFFIResult = walletId.withUnsafeBytes { idPtr in
                // C signature is `const uint8_t (*wallet_id)[32]`, imported
                // as `UnsafePointer<FFIByteTuple32>?` — rebind the raw
                // 32-byte buffer to that tuple shape (same dance as the
                // sync overload).
                guard let base = idPtr.baseAddress?.assumingMemoryBound(to: FFIByteTuple32.self) else {
                    return PlatformWalletFFIResult(
                        code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NULL_POINTER,
                        message: nil)
                }
                return platform_wallet_manager_get_wallet(
                    managerHandle,
                    base,
                    &walletHandle)
            }
            return (result, walletHandle)
        }
    )
}

/// One progress-poll tick's native reads, captured on the poll queue and
/// applied on the main actor. Every manager-level field is optional because
/// each read fails independently and a failure keeps the previously
/// published value (what the inline `try?` did before the reads moved off
/// the main thread). `spvTipBlockTime` is doubly optional for the same
/// reason: the outer `nil` is a failed read (keep the published tip), the
/// inner one the FFI's in-band "no tip" (`0` seconds), which does publish.
struct PlatformWalletPollSnapshot: Sendable {
    var spvProgress: PlatformSpvSyncProgress?
    var spvProgressReadStartedAt: TimeInterval?
    var spvIsRunning: Bool?
    var spvPeers: [PlatformSpvPeerInfo]?
    var platformAddressSyncIsSyncing: Bool?
    var shieldedSyncIsSyncing: Bool?
    var dashPaySyncIsSyncing: Bool?
    var spvTipBlockTime: Date??
    /// The wallets the TXO-store reconcile schedule reports due this tick.
    var txoReconcileDueWallets: [Data]?
}

/// One wallet's needs-unlock count, tagged with the handle it was read
/// through. The id alone is not enough: it is a deterministic function of
/// the mnemonic, so a wallet deleted and re-created while the (parking)
/// read was in flight has the same id and a different handle, and the old
/// wallet's count must not land on the new one.
struct PlatformWalletPendingBuildCount: Sendable {
    let handle: Handle
    let count: UInt32
}

/// The published values a poll tick starts from, captured on the main actor
/// before the tick hops off it. [`PlatformWalletManager.applyPollSnapshot`]
/// publishes a field only if its published value still equals this baseline:
/// a value someone deliberately changed while the tick was parked (a
/// `stopSpv`, a `resetPlatformAddressPublishedMirror`) is left alone and
/// re-read by the next tick, instead of being repainted with a stale read.
struct PlatformWalletPollBaseline: Sendable {
    var spvProgress: PlatformSpvSyncProgress
    var spvIsRunning: Bool
    var spvPeers: [PlatformSpvPeerInfo]
    var platformAddressSyncIsSyncing: Bool
    var shieldedSyncIsSyncing: Bool
    var dashPaySyncIsSyncing: Bool
    var spvTipBlockTime: Date?
    /// Published `pendingAccountBuilds` per polled wallet; absent when the
    /// wallet had no status entry yet.
    var pendingAccountBuilds: [Data: UInt32]
}

/// One completed manager-level poll stage.
struct PlatformWalletManagerPollResult: Sendable {
    let baseline: PlatformWalletPollBaseline
    let snapshot: PlatformWalletPollSnapshot
}

/// One completed per-wallet poll stage.
struct PlatformWalletWalletPollResult: Sendable {
    let baseline: PlatformWalletPollBaseline
    let counts: [Data: PlatformWalletPendingBuildCount]
}

/// Native reads behind the 1 Hz progress poller; same seam shape as
/// [`PlatformWalletNativeCreateCalls`]. The closures throw instead of
/// returning a raw `PlatformWalletFFIResult`: the poller only needs
/// "succeeded, and the value", and `.check()` frees the Rust-owned message
/// of a failed read on the poll queue, so it never crosses the
/// continuation back to the main actor.
///
/// Tests with a fake manager handle must inject this table: handles come
/// from a process-global registry, so an arbitrary non-zero test value is
/// not guaranteed to miss a live Rust entry owned by another test.
struct PlatformWalletNativePollCalls: @unchecked Sendable {
    typealias Read<T> = @Sendable (Handle) throws -> T

    let syncProgress: Read<PlatformSpvSyncProgress>
    let isSpvRunning: Read<Bool>
    let connectedSpvPeers: Read<[PlatformSpvPeerInfo]>
    let spvTipBlockTime: Read<Date?>
    let isPlatformAddressSyncing: Read<Bool>
    let isShieldedSyncing: Read<Bool>
    let isDashPaySyncing: Read<Bool>
    /// Takes the WALLET handle (`ManagedPlatformWallet.handle`), not the
    /// manager's.
    let pendingAccountBuildCount: Read<UInt32>
    /// The TXO-store reconcile schedule's clock: read every tick, SPV
    /// running or not.
    let txoReconcileDueWallets: Read<[Data]>

    static let live = PlatformWalletNativePollCalls(
        syncProgress: PlatformWalletManager.readSyncProgress,
        isSpvRunning: PlatformWalletManager.readIsSpvRunning,
        connectedSpvPeers: PlatformWalletManager.readConnectedSpvPeers,
        spvTipBlockTime: PlatformWalletManager.readSpvTipBlockTime,
        isPlatformAddressSyncing: PlatformWalletManager.readIsPlatformAddressSyncing,
        isShieldedSyncing: PlatformWalletManager.readIsShieldedSyncing,
        isDashPaySyncing: PlatformWalletManager.readIsDashPaySyncing,
        pendingAccountBuildCount: PlatformWalletManager.readPendingAccountBuildCount,
        txoReconcileDueWallets: CoreTxoReconcileFFI.dueWallets
    )
}

/// The one thing SwiftUI needs for all wallet operations.
///
/// Owns the Rust-side `PlatformWalletManager` handle which drives:
/// - Wallet creation from mnemonic/seed
/// - SPV sync (core chain: headers, filters, masternodes)
/// - BLAST address balance sync
/// - Identity, DashPay, asset lock, token-balance tracking
/// - Persistence via SwiftData callbacks
///
/// Use as a root `@StateObject` and pass via `.environmentObject(_:)`.
/// Views observe `@Published` properties directly — no coordinator
/// class in the middle.
@MainActor
public class PlatformWalletManager: ObservableObject {
    fileprivate nonisolated static let log = Logger(
        subsystem: "dashpay.SwiftDashSDK",
        category: "PlatformWallet"
    )

    // MARK: - Published observables

    /// Whether [`configure`] has been called successfully.
    @Published public private(set) var isConfigured: Bool = false

    /// Initialization diagnostic for the effective persistence backend.
    @Published public private(set) var persistenceCapabilities =
        PlatformWalletPersistenceCapabilities()

    /// The current SPV sync progress. Updated by the polling task
    /// started in [`configure`].
    @Published public private(set) var spvProgress: PlatformSpvSyncProgress = .empty

    private let spvProgressObservationSubject = PassthroughSubject<PlatformSpvProgressObservation, Never>()

    /// Emits every accepted native progress read on the main actor, including unchanged values.
    /// No previous observation is replayed, and emissions do not trigger `objectWillChange`.
    public var spvProgressObservations: AnyPublisher<PlatformSpvProgressObservation, Never> {
        spvProgressObservationSubject.eraseToAnyPublisher()
    }

    @Published public private(set) var spvIsRunning: Bool = false

    /// The peers the SPV client is currently connected to, each
    /// classified against the masternode list. Empty while SPV isn't
    /// running. Updated by the polling task started in [`configure`].
    @Published public private(set) var spvPeers: [PlatformSpvPeerInfo] = []

    /// Block time of the SPV header storage's current tip (if any).
    /// `nil` while SPV isn't running or hasn't stored a header yet.
    /// Useful as a "is core producing blocks?" indicator — when this
    /// stamp stops advancing, the chain is stalled even though the
    /// local SPV client is healthy.
    @Published public private(set) var spvTipBlockTime: Date?

    /// Whether the Rust-owned platform-address sync manager is currently in flight.
    @Published public private(set) var platformAddressSyncIsSyncing: Bool = false

    /// Last completed platform-address sync event emitted by Rust.
    @Published public internal(set) var lastPlatformAddressSyncEvent: PlatformAddressSyncEvent?

    /// Whether the Rust-owned shielded sync coordinator currently has
    /// a pass in flight.
    @Published public private(set) var shieldedSyncIsSyncing: Bool = false

    /// Whether the Rust-owned DashPay sync coordinator currently has
    /// a pass in flight. The single sync-in-progress signal: all
    /// three DashPay sync callers (`.task`, pull-to-refresh, the
    /// background loop) observe this one flag, and a pull-to-refresh
    /// during an in-flight sync attaches to it instead of
    /// double-firing. Updated by the polling task started in
    /// [`configure`]. Named after the `shieldedSyncIsSyncing` /
    /// `platformAddressSyncIsSyncing` mirrors (the natural
    /// `isDashPaySyncing` would collide with the wrapper method of
    /// that name).
    @Published public private(set) var dashPaySyncIsSyncing: Bool = false

    /// Last completed shielded sync event emitted by Rust.
    @Published public internal(set) var lastShieldedSyncEvent: ShieldedSyncEvent?

    /// Last completed cross-wallet DPNS marketplace sync event emitted by
    /// Rust. Every native pointer has been copied before publication.
    @Published public internal(set) var lastDpnsSyncEvent: DpnsSyncEvent?

    /// The latest shielded balance update this manager accepted for each
    /// wallet, keyed by the 32-byte wallet id. Rust emits an update when
    /// the state it read changes and does not resend an unchanged one. This is the balance hosts show:
    /// read `ordinaryBalance` for what the wallet holds and
    /// `accountBalance(_:)` for what one account can spend. A wallet with
    /// no entry has had no update yet. An update replaces the held one
    /// only when its revision is higher. Stopping shielded sync leaves the
    /// entries to Rust; shutdown empties the dictionary, because no update can arrive for
    /// the native manager it released.
    @Published public internal(set) var shieldedBalances: [Data: ShieldedBalanceUpdate] = [:]

    /// The pending operation Rust closed last (`on_pending_operation_resolved_fn`):
    /// its outcome became known and is in the wallet's state, or the user
    /// gave up on it. A signal to read `pendingOperations(walletId:)` again,
    /// not a list: an operation closed while no manager ran is found only by
    /// listing.
    @Published public internal(set) var lastResolvedPendingOperation: PendingOperation?

    /// Cumulative number of encrypted notes scanned in the **current**
    /// in-flight shielded sync pass, published once per chunk (~every
    /// 2048 notes) via the Rust-side progress callback. Nil between
    /// passes. Lets UI render a live counter / `ProgressView` during
    /// the cold sync of a large pool (1M notes can take 20+ min in a
    /// single SDK call; without this there's no signal between start
    /// and end).
    ///
    /// Paired with `currentShieldedSyncBlockHeight` — emitted in the
    /// same callback. They update together; the chain-tip number lets
    /// the UI estimate "still N blocks behind".
    @Published public internal(set) var currentShieldedSyncScanned: UInt64?
    @Published public internal(set) var currentShieldedSyncBlockHeight: UInt64?

    /// Cumulative count of note commitments appended to the local
    /// Orchard commitment tree in the **current** in-flight shielded
    /// sync pass — the "checked / committed-to-tree" signal, distinct
    /// from `currentShieldedSyncScanned` (which counts *downloaded*
    /// notes). Published once per committed batch via the Rust-side
    /// tree-progress callback. Nil between passes.
    ///
    /// Paired with `currentShieldedTreeTotal` — emitted in the same
    /// callback. `currentShieldedTreeTotal == 0` (or nil) means the
    /// total is indeterminate; the UI should render a spinner rather
    /// than a determinate bar.
    @Published public internal(set) var currentShieldedTreeCommitted: UInt64?
    @Published public internal(set) var currentShieldedTreeTotal: UInt64?

    /// Monotonic generation for shielded sync passes. Each stop
    /// bumps it; the FFI completion callback snapshots the generation at
    /// enqueue time and `handleShieldedSyncCompleted` drops any event whose
    /// snapshot no longer matches the current generation.
    ///
    /// The Rust quiesce barrier guarantees no persistence after a stop,
    /// but the completion callback is re-dispatched onto this `@MainActor`,
    /// so a final, already-dispatched event can land just after the stop
    /// returns. A plain boolean gate is bypassable: a caller can stop (set
    /// the flag) and restart (clear the flag) in the same actor turn, which
    /// re-opens the gate before the stale, previously-enqueued completion
    /// task runs — so the old event leaks into the new run. Tying
    /// suppression to a generation closes that race: the stale task carries
    /// the pre-stop generation, the restart does not reset the counter, so
    /// the snapshot mismatches and the event is dropped even on a same-turn
    /// restart.
    ///
    /// `nonisolated` + lock-guarded so the FFI callback thread can snapshot
    /// it without hopping onto the main actor first.
    nonisolated let shieldedSyncGeneration = SyncGenerationCounter()

    /// Failed binds invalidate pending local reads without
    /// changing the existing sync callback generation semantics.
    nonisolated let shieldedLocalBalanceGeneration = SyncGenerationCounter()

    /// A successful bind may be idempotent. Overlapping reads report
    /// `bindingChanged` so the host can request a fresh snapshot; the SDK
    /// neither guesses native idempotence nor retries the read itself.
    nonisolated let shieldedLocalBalanceBindGeneration = SyncGenerationCounter()

    /// Generation guard for platform-address (BLAST/DIP-17) sync
    /// completion events, mirroring [`shieldedSyncGeneration`]. The FFI
    /// completion callback snapshots this on its own thread before the
    /// main-actor hop; `stopPlatformAddressSync` / `resetPlatformAddressSyncState`
    /// bump it so a trailing completion the main actor delivers *after*
    /// the stop/reset is dropped instead of repainting the just-cleared
    /// sync-status UI.
    nonisolated let platformAddressSyncGeneration = SyncGenerationCounter()

    /// Generation guard for DPNS marketplace completion events. A native
    /// completion can already be queued for the main actor when shutdown
    /// begins; bumping this generation when the handle is consumed prevents
    /// that trailing callback from publishing after the manager is stopped.
    nonisolated let dpnsSyncGeneration = SyncGenerationCounter()

    /// All wallets currently held by the Rust-side
    /// `PlatformWalletManager`, keyed by the 32-byte wallet id.
    ///
    /// The Rust manager holds N wallets concurrently — BLAST sync
    /// iterates every wallet in this map. Views should look up the
    /// wallet they care about via [`wallet(for:)`] rather than
    /// assuming a single "active" wallet.
    @Published public private(set) var wallets: [Data: ManagedPlatformWallet] = [:]

    /// Per-wallet DashPay needs-unlock / verify-failed status, keyed by the
    /// 32-byte wallet id. `pendingAccountBuilds` is refreshed by the progress
    /// poller; `seedMismatch` and `draining` are set at the unlock / drain call
    /// sites. Keys are pruned when a wallet leaves [`wallets`] (and explicitly
    /// on [`deleteWallet`]) so a re-created wallet with the same deterministic
    /// id can't inherit a stale banner.
    @Published public private(set) var dashPayUnlockStatus: [Data: DashPayUnlockStatus] = [:]

    /// Last error from a wallet operation, if any. Cleared on successful op.
    @Published public private(set) var lastError: Error?

    /// Internal seam so manager extensions in other files can record a
    /// failure (`lastError`'s setter is file-private).
    func recordLastError(_ error: Error) {
        lastError = error
    }

    // MARK: - Internals

    /// FFI handle; `NULL_HANDLE` until [`configure`] is called.
    internal private(set) var handle: Handle = NULL_HANDLE

    /// Convenience access for Swift-side callers (e.g. `persistence`).
    /// Lifetime for the FFI callback context is NOT this reference's job:
    /// Rust holds its own retained reference (transferred at `configure`)
    /// and releases it when its last worker drops.
    private var persistenceHandler: PlatformWalletPersistenceHandler?

    /// SwiftData container + network captured at `configure`, used to build a
    /// `KeychainSigner` (the identity document signer) for the unlock-time
    /// auto-accept drain. Nil when configured without persistence (no Keychain
    /// signing possible → the drain runs provider-only).
    /// `internal`, not `private`: the ordered bring-up in
    /// `PlatformWalletManagerStartup` builds the same signer for the same
    /// drain, and reusing these beats duplicating the construction there.
    var modelContainer: ModelContainer?
    var signerNetwork: Network?

    /// The identity document signer for the auto-accept drain of `wallet`,
    /// over `storage` (the mnemonic source the drain verified). Built for
    /// the network the wallet's Rust side runs on, which is the network the
    /// drain derives its DashPay keys and new identities their key paths
    /// on, so the drain and its signer agree. A wallet whose network cannot
    /// be read is logged and signs on the configured network.
    func autoAcceptIdentitySigner(
        for wallet: ManagedPlatformWallet,
        storage: WalletStorage = WalletStorage()
    ) -> KeychainSigner? {
        let walletNetwork: Network?
        do {
            walletNetwork = try wallet.coreWallet().network()
        } catch {
            SDKLogger.event(
                "auto_accept_wallet_network_unreadable",
                category: .lifecycle,
                severity: .warning,
                fields: ["wallet_reference": .reference(wallet.walletId)],
                error: error
            )
            walletNetwork = nil
        }
        return autoAcceptIdentitySigner(walletNetwork: walletNetwork, storage: storage)
    }

    /// The identity document signer for a drain of a wallet on
    /// `walletNetwork`, or on the network captured at `configure` when the
    /// wallet's own network cannot be read. Nil without persistence, and nil
    /// when neither network is known: a signer of a guessed network would
    /// refuse every identity key whose breadcrumb is another network's path.
    /// Without a signer the drain skips auto-accept.
    func autoAcceptIdentitySigner(
        walletNetwork: Network?,
        storage: WalletStorage = WalletStorage()
    ) -> KeychainSigner? {
        guard let modelContainer else { return nil }
        guard let network = walletNetwork ?? signerNetwork else {
            SDKLogger.event(
                "auto_accept_signer_unavailable",
                category: .lifecycle,
                severity: .warning,
                fields: ["reason": .publicText("no_network")]
            )
            return nil
        }
        return KeychainSigner(modelContainer: modelContainer, network: network, storage: storage)
    }

    /// Convenience reference; the FFI callback context's lifetime is
    /// owned by Rust (retained reference transferred at `configure`,
    /// released when its last worker drops), not by this property.
    private var eventHandler: PlatformWalletEventHandler?

    /// Background task that polls the manager-level SPV/sync fields.
    private var progressPollTask: Task<Void, Never>?

    /// Background task that polls the per-wallet needs-unlock counts. Its
    /// own task and queue, not a second half of the progress tick: that
    /// read parks behind a wallet-manager writer for as long as a slow host
    /// persistence round runs, and awaiting it in the same loop would stall
    /// every manager-level update for that whole park — the freeze this
    /// change exists to remove.
    private var walletPollTask: Task<Void, Never>?

    /// The single in-flight (or completed) [`shutdown()`] operation. Set
    /// exactly once by the first caller that closes admission; later
    /// callers await the same task and receive the same metrics. MainActor
    /// isolation serializes the check-and-set (no suspension point between
    /// them), so no lock is needed. A shutdown before configuration remains
    /// an uncached no-op because the manager can still be configured later.
    private var shutdownTask: Task<PlatformWalletShutdownMetrics, Never>?
    /// The store Rust keeps this manager's pending operations in, when it
    /// was configured with a model container. Retired once the native
    /// teardown has ended.
    private var pendingOperationRowStore: PendingOperationRowStore?

    /// Set before shutdown suspends. Together with immediate public handle
    /// revocation, closes admission while already-admitted operations drain.
    private(set) var shutdownRequested = false

    /// Shutdown's captured native handle, available only to admitted operation
    /// epilogues. Public entry points continue to see `NULL_HANDLE` throughout
    /// teardown. Cleared as soon as the last admitted operation finishes.
    private var drainingNativeHandle: Handle = NULL_HANDLE

    /// Async native entrypoints (create, load, local balance snapshots,
    /// shielded spends and shields, the resumed pool funding, wallet drains,
    /// private documents and contact requests, and the async calls of the
    /// loaded wallets' `ManagedPlatformAddressWallet`s) between admission and
    /// the end of their MainActor epilogue. The fresh asset-lock fundings
    /// (pool and platform address) and the pool seeding are deliberately not
    /// counted (#6003).
    /// [`shutdown()`] waits for this to reach zero before destroying the
    /// captured handle: an admitted op must complete its FULL transaction (FFI +
    /// publish) or fail on its own terms — never be failed retroactively
    /// by a concurrent teardown after the native side already persisted
    /// data (for create, the caller would roll back its mnemonic and
    /// orphan the persisted rows).
    private var activeNativeOpCount = 0
    private var nativeOpDrainContinuations: [CheckedContinuation<Void, Never>] = []

    /// Admission + bookkeeping shared by the async native entrypoints:
    /// rejects while a shutdown drain runs, otherwise counts the op in.
    /// MainActor-atomic (no suspension between check and increment), so the
    /// drain can never miss an admitted op. Balance with
    /// [`finishNativeOp()`] on every exit path. Internal so native wrappers
    /// in sibling extensions participate in the same shutdown drain.
    func admitNativeOp(_ name: String) throws {
        guard !shutdownRequested else {
            throw PlatformWalletError.invalidHandle(
                "manager shutdown is in progress; \(name) rejected")
        }
        activeNativeOpCount += 1
        nativeOpAdmissionObserver?(name)
    }

    func finishNativeOp() {
        activeNativeOpCount -= 1
        if activeNativeOpCount == 0, !nativeOpDrainContinuations.isEmpty {
            let waiters = nativeOpDrainContinuations
            nativeOpDrainContinuations.removeAll()
            waiters.forEach { $0.resume() }
        }
    }

    /// Run `body` on a detached task with the captured handle, holding
    /// admission through the native call and its result conversion, so
    /// `shutdown()` waits for it and `deleteWallet` refuses meanwhile.
    /// Cancellation of the awaiting task does not release the admission early.
    func withAdmittedNativeOperation<T: Sendable>(
        _ name: String, body: @escaping @Sendable (Handle) throws -> T
    ) async throws -> T {
        try admitNativeOp(name)
        defer { finishNativeOp() }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) {
            try body(handle)
        }.value
    }

    /// Validate a handle captured inside a balanced admit/finish scope.
    /// Public revocation does not invalidate an operation already in that
    /// scope; native teardown cannot destroy its handle until it finishes.
    func isAdmittedNativeHandleValid(_ captured: Handle) -> Bool {
        activeNativeOpCount > 0 && captured != NULL_HANDLE
            && (handle == captured || drainingNativeHandle == captured)
    }

    /// Test seam for the individual native calls. Production keeps `.live`;
    /// tests replace the function table while still running the production
    /// teardown orchestration end-to-end.
    internal var nativeTeardownCalls = PlatformWalletNativeTeardownCalls.live

    /// Test seam for the native create call used by the async
    /// `createWallet(mnemonic:)` overload; same contract as
    /// [`nativeTeardownCalls`].
    internal var nativeCreateCalls = PlatformWalletNativeCreateCalls.live

    /// Test seam for the native calls of the async `loadFromPersistor()`
    /// overload; same contract as [`nativeTeardownCalls`].
    internal var nativeLoadCalls = PlatformWalletNativeLoadCalls.live

    /// Test seam for the native calls of the admitted shielded spend
    /// wrappers (pool spends with and without a plan, the spend plan,
    /// shields, identity-debit abandonment); same contract as
    /// [`nativeTeardownCalls`].
    internal var nativeShieldedSpendCalls = PlatformWalletNativeShieldedSpendCalls.live

    /// Test seam for the native calls of `sendShieldedTip`, with and without
    /// a plan; same contract as [`nativeTeardownCalls`].
    internal var nativeShieldedTipCalls = PlatformWalletNativeShieldedTipCalls.live

    /// Native snapshot reads and their paired allocation release. Kept
    /// injectable so ownership and shutdown admission are tested together.
    internal var nativeShieldedLocalBalanceCalls = PlatformWalletNativeShieldedLocalBalanceCalls.live

    /// Test seam for the native call behind
    /// `shieldedShieldFromIdentityToRecipient`, so its shutdown admission is
    /// tested without a signer or network; same contract as
    /// [`nativeTeardownCalls`].
    internal var nativeShieldFromIdentityToRecipientCall: ShieldFromIdentityToRecipientCall =
        platform_wallet_manager_shielded_shield_from_identity_to_recipient

    /// Test-only: told the operation name each time [`admitNativeOp`] admits
    /// an operation, so a test can prove an entry point is admitted without a
    /// seam for its native call. Always `nil` in production.
    internal var nativeOpAdmissionObserver: ((String) -> Void)?

    /// Test seam for the native wallet removal behind [`deleteWallet`]; same
    /// contract as [`nativeTeardownCalls`].
    internal var nativeRemoveWalletCall: RemoveWalletCall = platform_wallet_manager_remove_wallet

    /// Test seam for the native call [`lockWallet`] drops the key exchange
    /// wrapping key with; same contract as [`nativeTeardownCalls`].
    internal var nativeForgetKeyExchangeWrappingKeyCall: (Handle) -> PlatformWalletFFIResult =
        platform_wallet_forget_key_exchange_wrapping_key

    /// The Keychain [`deleteWallet`] sweeps the wallet's identity keys from.
    /// Production keeps `KeychainManager.shared`, which the key persister and
    /// `KeychainSigner` use; tests give it a Keychain of their own.
    internal var walletDeletionKeychain: KeychainManager = .shared

    /// The storage [`deleteWallet`] deletes the wallet's mnemonic, passphrase
    /// and metadata from. Production keeps the app's (`WalletStorage()`);
    /// tests give it a Keychain service of their own.
    internal var walletDeletionStorage = WalletStorage()

    /// The storage [`deleteWallet`] deletes the wallet's key exchange
    /// wrapping key from. Production keeps the Keychain one a
    /// `KeyExchangeSecretStore` uses by default; tests give it a Keychain
    /// service of their own.
    internal var walletDeletionWrappingKeyStorage = KeychainKeyExchangeWrappingKeyStorage()

    /// Test seam for the native check behind [`unlockWallet(_:mnemonic:)`];
    /// same contract as [`nativeTeardownCalls`].
    internal var nativeSeedBindingCheckCall: SeedBindingCheckCall =
        platform_wallet_verify_seed_binds_to_wallet

    /// Where [`unlockWallet(_:mnemonic:)`] holds a phrase and
    /// [`lockWallet(walletId:)`] and [`shutdown()`] forget one. Production
    /// keeps the app's (`WalletStorage()`), which every resolver of the SDK
    /// reads; tests give it a Keychain service of their own.
    internal var heldMnemonicStorage = WalletStorage()

    /// The latest hold this manager made per wallet. The lock lets deinit
    /// read the tokens from any thread without accessing the loaded wallets.
    private let heldMnemonicTokens = Mutex<[Data: WalletStorage.HeldMnemonicToken]>([:])

    /// Async wallet creates in flight on every manager of the process, from
    /// admission to the end of their main-actor epilogue. Their native create
    /// writes the new wallet's rows off the main actor, so [`deleteWallet`]
    /// on any manager refuses while one runs: it could otherwise find no row
    /// for an id and then delete the rows that id's own network's manager is
    /// writing. Synchronous creates run on the main actor, as `deleteWallet`
    /// does, so they cannot interleave with it. Main-actor isolated like the
    /// managers themselves, so it needs no lock.
    private static var walletCreatesInFlight = 0

    /// Test seam for the native reads behind the progress poller; same
    /// contract as [`nativeTeardownCalls`].
    internal var nativePollCalls = PlatformWalletNativePollCalls.live

    /// Poll period, captured once by [`startProgressPolling`]. Internal so
    /// the poll test can run ticks quickly.
    internal var progressPollInterval: Duration = .seconds(1)

    /// Bumped by [`shutdown()`] before the native teardown is dispatched.
    /// [`performPoll`] re-checks it between reads, so at most the one read
    /// already in flight can overlap `destroy`, and no new FFI call starts
    /// against a manager being torn down. `nonisolated` so the poll queue
    /// can read it without hopping to the main actor.
    nonisolated let pollEpoch = SyncGenerationCounter()

    /// How long [`shutdown()`] waits for an in-flight poll tick before
    /// dispatching the native teardown. A tick that finished (the common
    /// case: the reads take milliseconds) drains well inside this, so
    /// teardown is serialized after it; a tick parked behind a slow wallet
    /// writer is left to finish on its own rather than holding termination
    /// hostage for minutes — the reads are non-mutating and the registry
    /// answers `NotFound` once `destroy` ran.
    internal var pollDrainTimeout: Duration = .milliseconds(250)

    // MARK: Core TXO store reconcile state (see PlatformWalletManagerTxoReconcile.swift)

    /// Wallets whose automatically launched reconcile has not returned yet,
    /// so the poll does not queue a second launch behind it. Bookkeeping of
    /// this manager's own tasks only: whether and when a run may start is
    /// the engine's schedule and start gate.
    var coreTxoReconcileLaunched: Set<Data> = []
    /// Wallets with a `reconcileCoreTxoStore(for:)` call between its checks
    /// and its return, whoever called it. Runs execute one at a time on the
    /// serial `coreTxoReconcileQueue`, so a second request for the same
    /// wallet would queue behind the first and run in full after it — the
    /// engine's own one-run-per-wallet check never sees the two overlap.
    /// This set answers that request `alreadyRunning` instead.
    var coreTxoReconcileInFlight: Set<Data> = []
    /// Test seam for the native calls that bracket a reconcile run; same
    /// contract as [`nativeTeardownCalls`].
    internal var nativeTxoReconcileCalls = PlatformWalletNativeTxoReconcileCalls.live
    /// Bumped by [`shutdown()`] and [`deleteWallet`]; an in-flight run
    /// re-checks it between pages and stops.
    nonisolated let coreTxoReconcileEpoch = SyncGenerationCounter()
    /// Dedicated serial queue for the reconcile's engine reads — they park
    /// on the wallet lock like the poll reads, so never the main thread or
    /// a cooperative-pool thread, and not [`pollQueue`], whose ticks feed
    /// the sync indicator and must not wait behind a page walk.
    nonisolated let coreTxoReconcileQueue = DispatchQueue(
        label: "org.dash.platform-wallet.txo-reconcile",
        qos: .utility
    )

    /// Dedicated serial queue for the poller's native reads. They park the
    /// calling thread the way teardown and create do — `sync_progress`,
    /// `spv_connected_peers`, `spv_tip_unix_seconds` and the per-wallet
    /// `pending_contact_crypto_count` all `block_on` in Rust, and the last
    /// one waits on `wallet_manager.read()`, which sits behind any writer
    /// (measured at 89–126 s on the main thread while a writer waited on a
    /// slow persister commit) — so never the main thread and never a Swift
    /// Concurrency cooperative-pool thread. Deliberately NOT
    /// [`destroyQueue`]: a tick parked for minutes must not sit ahead of an
    /// admitted create or the teardown in that queue's FIFO. Per instance,
    /// not static: hosts run two managers during a wallet switch, and one
    /// manager's parked tick must not delay the other's status.
    /// `.userInitiated`, like [`destroyQueue`]: these reads feed the
    /// foreground sync indicator, and `.utility` is the tier iOS throttles
    /// first under Low Power Mode and thermal pressure.
    nonisolated let pollQueue = DispatchQueue(
        label: "org.dash.platform-wallet.poll",
        qos: .userInitiated
    )

    /// Queue for the per-wallet needs-unlock reads. Separate from
    /// [`pollQueue`] because it is the one that parks: sharing a serial
    /// queue would put the manager-level reads behind that park again.
    nonisolated let walletPollQueue = DispatchQueue(
        label: "org.dash.platform-wallet.poll.wallets",
        qos: .userInitiated
    )

    /// Dedicated serial queue for the blocking native teardown AND the
    /// blocking native create (async `createWallet(mnemonic:)` overload).
    /// Both park the calling thread — the Rust `destroy` runs
    /// `block_on(shutdown())` and can legitimately take tens of seconds when
    /// an in-flight sync pass ignores cancellation; create derives hundreds
    /// of keys and flushes persistence synchronously — so they must park a
    /// plain GCD thread: never the main thread, and never a Swift
    /// Concurrency cooperative-pool thread (which is why this is a
    /// DispatchQueue and not `Task.detached`).
    ///
    /// Sharing ONE queue is deliberate: memory safety already comes from the
    /// Rust-side registry (the create call holds a read guard for its whole
    /// duration; destroy's map removal takes the write lock), so the queue's
    /// job is deterministic FIFO — a teardown enqueued after an admitted
    /// create runs after it, never concurrently with it. Accepted trade-off:
    /// the queue is process-wide, so a create on one manager can queue
    /// behind another manager's slow destroy (rare — hosts await `shutdown()`
    /// between lifecycle operations).
    nonisolated static let destroyQueue = DispatchQueue(
        label: "org.dash.platform-wallet.destroy",
        qos: .userInitiated
    )

    /// Read-only snapshots use native lifecycle/store guards and remain admitted
    /// until delivery, independently of the mutation/teardown FIFO. Per-manager
    /// so another manager's blocked read or destroy cannot delay local hydration.
    nonisolated let shieldedLocalBalanceQueue = DispatchQueue(
        label: "org.dash.platform-wallet.shielded-local-balance",
        qos: .userInitiated
    )

    /// A snapshot can be waiting for the shielded scan's
    /// store lock. Stop must run on an independent thread to release that
    /// scan before shutdown drains admitted snapshots. Per-manager so a
    /// slow stop cannot prevent another manager from stopping its scan.
    /// Serial and shared by shutdown's early stop and the async
    /// [`stopShieldedSync()`], so the two never quiesce the loop at once.
    /// Internal so the shielded-sync extension can dispatch to it.
    let shieldedStopQueue = DispatchQueue(
        label: "org.dash.platform-wallet.shielded-stop",
        qos: .userInitiated
    )

    /// Runs the blocking native SPV start and stop behind the async
    /// [`startSpv(config:)`] and [`stopSpv()`]. Both park for a long time:
    /// the Rust start opens the SPV disk store, which can run a one-time
    /// storage migration taking many seconds; the Rust stop waits for the SPV
    /// run loop to finish its current sync tick and drain its tasks — up to
    /// 15 s for the client stop and 15 s for the run-loop join plus a 2 s
    /// abort grace, about 32 s in all, after any SPV broadcast still waiting
    /// for acceptance. So both must park a plain GCD thread: never the main
    /// thread, and never a Swift Concurrency cooperative-pool thread. One
    /// serial queue for both so this manager's async start and stop never
    /// overlap: an async stop issued during a slow start simply runs after
    /// it, and stops the client that start brought up.
    /// Per-manager, not [`destroyQueue`]: a slow SPV start or stop must not
    /// hold up other managers' creates, loads and teardowns on that
    /// process-wide queue. Internal so the SPV extension can dispatch to it.
    let spvLifecycleQueue = DispatchQueue(
        label: "org.dash.platform-wallet.spv-lifecycle",
        qos: .userInitiated
    )

    /// Async SPV stops between admission and completion.
    /// [`startSpv(config:)`] refuses to start while one is in flight.
    /// Internal so the SPV extension can maintain it.
    var spvStopsInFlight = 0

    /// Async SPV starts between admission and completion. A second
    /// [`startSpv(config:)`], the blocking [`stopSpv()`] and
    /// [`clearSpvStorage()`] are refused while one is in flight; the async
    /// [`stopSpv()`] queues behind it on [`spvLifecycleQueue`]. Internal so
    /// the SPV extension can maintain it.
    var spvStartsInFlight = 0

    /// Async shielded-sync stops between admission and completion. While one
    /// is in flight the shielded progress events are dropped, a completion is
    /// held in [`shieldedCompletionHeldByStop`], and the shielded calls that
    /// would race the drain throw. Internal so the shielded-sync extension
    /// can maintain it.
    var shieldedStopsInFlight = 0

    /// The latest shielded sync completion that reached the main actor while
    /// an async stop was in flight, with its generation. The last stop to
    /// return settles it: a stop that drained the pass has bumped the
    /// generation, so the completion is stale and dropped; after a timed-out
    /// stop the pass keeps running, so its completion is published. Internal
    /// so the shielded-sync extension can maintain it.
    var shieldedCompletionHeldByStop: (event: ShieldedSyncEvent, generation: UInt64)?

    // MARK: - Init

    /// Empty init for `@StateObject` usage. Call [`configure`] before
    /// any wallet operations.
    public init() {}

    /// Convenience: create and configure in one call.
    public convenience init(sdk: SDK, modelContainer: ModelContainer? = nil) throws {
        self.init()
        try self.configure(sdk: sdk, modelContainer: modelContainer)
    }

    deinit {
        progressPollTask?.cancel()
        walletPollTask?.cancel()
        // Same staleness stop `shutdown()` makes: cancelling the tasks does
        // not reach work already dispatched on the poll queues, and the
        // teardown below runs concurrently with it now that the reads no
        // longer hold the registry guard. Without this bump a tick in
        // flight would issue its whole remaining set of reads against the
        // handle being destroyed, safe only by virtue of handles never
        // being reused — an allocator property, not a guarantee this code
        // makes.
        pollEpoch.bump()
        // Emergency fallback ONLY. The supported teardown path is an explicit
        // `await shutdown()` before dropping the last reference — it takes the
        // handle exactly once and runs the blocking native teardown off-main
        // deterministically. Reaching this branch means a code path dropped a
        // configured manager without shutting it down; schedule the same
        // teardown fire-and-forget on the dedicated queue rather than
        // blocking whatever thread ARC happens to release on (the destroy's
        // Rust-side `block_on(shutdown())` can take tens of seconds when a
        // sync pass is wedged — running it inline here is the historical
        // network-switch UI freeze).
        //
        // Safe without `self`: `Handle` is a registry key from a monotonic
        // counter (never reused), destroying an already-removed handle is an
        // Ok no-op, and Rust owns the persistence/event callback contexts
        // (handed over retained at `configure`, with a `release_fn`) — a
        // straggling worker keeps its handler alive through that retain and
        // Rust releases it when the worker exits.
        if handle != NULL_HANDLE {
            let tokens = heldMnemonicTokens.withLock { Array($0.values) }
            for token in tokens {
                token.forgetIfCurrent()
            }
            let h = handle
            let calls = nativeTeardownCalls
            SDKLogger.event(
                "manager_deinit_without_shutdown",
                category: .lifecycle,
                severity: .warning,
                fields: ["fallback_teardown_scheduled": .boolean(true)]
            )
            let rowStore = pendingOperationRowStore
            Self.destroyQueue.async {
                _ = Self.performNativeTeardown(h, calls: calls)
                rowStore?.retire()
            }
        }
    }

    // MARK: - Shutdown

    /// Tear down the native manager without blocking the main thread.
    ///
    /// Revokes public access, then stops shielded sync on its own queue before
    /// draining admitted native operations: a local balance snapshot may
    /// be waiting for the scan's store lock. Its captured handle stays valid
    /// until those operations finish native work and MainActor publication.
    /// Shutdown then runs the remaining four sync stops and native destroy
    /// on [`destroyQueue`].
    ///
    /// Native calls run off-main. A stop that reports an incomplete drain
    /// is recorded in the metrics; shutdown still waits for admitted work
    /// to finish before destroying its handle, so completion is not bounded
    /// if that work never returns. One such case: an admitted shield-class
    /// payment queued behind an asset-lock funding that gets no ChainLock
    /// because SPV was stopped first keeps shutdown waiting (#6003).
    ///
    /// Idempotent: the first caller starts the teardown, every later caller
    /// awaits the same task and receives the same metrics. Cancellation of
    /// a calling task does not interrupt the teardown (`Task<_, Never>.value`
    /// is a non-throwing await), so the native teardown always runs to
    /// completion once started.
    ///
    /// Never throws by design: `platform_wallet_manager_destroy` returns
    /// `Success` for a live handle even when a worker misses its join budget
    /// (a Rust-side WARN, not an error), so a thrown error would carry no
    /// actionable signal. Per-step FFI codes travel in the returned metrics
    /// for the host to log.
    ///
    /// Forgets the mnemonic held in memory for each wallet this manager has
    /// loaded (`createWallet(holdMnemonic: true)`, `unlockWallet`). Held
    /// phrases are per process and wallet id, shared by every manager that
    /// loads the wallet, so another manager with the same wallet loaded
    /// loses it too and needs `unlockWallet` again.
    @discardableResult
    public func shutdown() async -> PlatformWalletShutdownMetrics {
        if let task = shutdownTask {
            return await task.value
        }
        guard handle != NULL_HANDLE else {
            // Do not cache a no-op: this manager can still be configured.
            return PlatformWalletShutdownMetrics(
                steps: [], totalMilliseconds: 0, ranOffMainThread: false)
        }

        shutdownRequested = true
        let h = handle
        drainingNativeHandle = h
        handle = NULL_HANDLE
        isConfigured = false
        // Balance updates are dropped from here on; the held ones describe
        // a native manager that is going away.
        shieldedBalances = [:]
        lastResolvedPendingOperation = nil
        // Poll/reconcile cancellation is independent of admitted local-read
        // generations. Stop remaining reads and reconcile persistence steps
        // before the blocking shielded stop.
        pollEpoch.bump()
        coreTxoReconcileEpoch.bump()
        progressPollTask?.cancel()
        walletPollTask?.cancel()
        SDKLogger.event(
            "manager_shutdown_started",
            category: .lifecycle,
            fields: ["wallet_count": .integer(Int64(wallets.count))]
        )
        let calls = nativeTeardownCalls
        let stopQueue = shieldedStopQueue
        let queue = pollQueue
        let walletQueue = walletPollQueue
        let reconcileQueue = coreTxoReconcileQueue
        let drainTimeout = pollDrainTimeout
        let rowStore = pendingOperationRowStore
        pendingOperationRowStore = nil
        let task = Task {
            let shieldedStop = await withCheckedContinuation { continuation in
                stopQueue.async {
                    continuation.resume(returning: Self.performNativeTeardownStep(
                        "shielded_sync_stop", handle: h, call: calls.shieldedSyncStop))
                }
            }

            // The early stop can unblock a read parked behind an active
            // scan. Keep its captured handle and snapshot generations valid
            // until every admitted operation finishes its full actor epilogue.
            while activeNativeOpCount != 0 {
                await withCheckedContinuation { continuation in
                    nativeOpDrainContinuations.append(continuation)
                }
            }
            // A mnemonic a host handed over is held for its wallet's session
            // with this manager, which ends here: no phrase is left in memory
            // once the manager is shut down. Not earlier: an admitted
            // operation reads the phrase only when Rust asks its resolver,
            // and shutdown waits for it, so it must still find it. Not later
            // either: this runs in the turn the drain ended in, so no
            // admitted operation is left to hold or publish a wallet after
            // it, and `unlockWallet` and every new create have been refused
            // since `shutdownRequested` was set. Stored mnemonics stay.
            forgetHeldMnemonicsOfLoadedWallets()
            drainingNativeHandle = NULL_HANDLE
            shieldedSyncGeneration.bump()
            platformAddressSyncGeneration.bump()
            dpnsSyncGeneration.bump()

            // Let poll work that is merely mid-flight finish before the
            // native teardown starts; see `pollDrainTimeout` for why these
            // waits are bounded rather than unconditional.
            await Self.drainQueue(queue, within: drainTimeout)
            await Self.drainQueue(walletQueue, within: drainTimeout)
            // A TXO-store reconcile staled by the epoch above stops at its
            // next page boundary and releases its native claim; the same
            // bounded window usually lets that release land before destroy,
            // which would otherwise drop the claim with the manager.
            await Self.drainQueue(reconcileQueue, within: drainTimeout)
            return await withCheckedContinuation { (continuation: CheckedContinuation<PlatformWalletShutdownMetrics, Never>) in
                Self.destroyQueue.async {
                    let metrics = Self.performNativeTeardown(
                        h, calls: calls, completedShieldedStop: shieldedStop)
                    // A worker that missed its join budget still holds the
                    // store. From here it is refused, so the manager
                    // configured next has the rows to itself.
                    rowStore?.retire()
                    continuation.resume(returning: metrics)
                }
            }
        }
        // Cache before the first suspension, including the early stop and
        // admission drain, so concurrent callers cannot issue another stop.
        shutdownTask = task
        let metrics = await task.value
        SDKLogger.event(
            "manager_shutdown_completed",
            category: .lifecycle,
            fields: [
                "duration_ms": .integer(Int64(metrics.totalMilliseconds)),
                "off_main_thread": .boolean(metrics.ranOffMainThread),
                "step_count": .integer(Int64(metrics.steps.count)),
            ]
        )
        return metrics
    }

    /// Record one blocking native call, whether the early shielded stop or
    /// a step on the final teardown queue. Consumes the FFI result here.
    nonisolated private static func performNativeTeardownStep(
        _ name: String,
        handle: Handle,
        call: (Handle) -> PlatformWalletFFIResult
    ) -> PlatformWalletShutdownMetrics.Step {
        let start = CFAbsoluteTimeGetCurrent()
        let result = PlatformWalletResult(call(handle))
        let ms = Int((CFAbsoluteTimeGetCurrent() - start) * 1000)
        if !result.isSuccess {
            SDKLogger.event(
                "manager_shutdown_step_failed",
                category: .lifecycle,
                severity: .error,
                fields: [
                    "duration_ms": .integer(Int64(ms)),
                    "ffi_code": .integer(Int64(result.code.rawValue)),
                    "step": .publicText(name),
                ],
                error: PlatformWalletError(result: result)
            )
        }
        return .init(name: name, ffiCode: result.code.rawValue, milliseconds: ms)
    }

    /// Finish teardown off-main, preserving the historical fallback order.
    /// Explicit shutdown supplies its completed shielded stop so that call
    /// appears first in the metrics and is never issued a second time.
    nonisolated static func performNativeTeardown(
        _ handle: Handle,
        calls: PlatformWalletNativeTeardownCalls = .live,
        completedShieldedStop: PlatformWalletShutdownMetrics.Step? = nil
    ) -> PlatformWalletShutdownMetrics {
        let offMain = !Thread.isMainThread
        let totalStart = CFAbsoluteTimeGetCurrent()
        var steps: [PlatformWalletShutdownMetrics.Step] = []
        steps.reserveCapacity(6)
        if let completedShieldedStop {
            steps.append(completedShieldedStop)
        }

        func run(_ name: String, _ call: (Handle) -> PlatformWalletFFIResult) {
            steps.append(performNativeTeardownStep(name, handle: handle, call: call))
        }

        // Explicit shutdown already stopped shielded sync before draining
        // admitted reads. Stop SPV first among the remaining services; the
        // deinit fallback also stops shielded here. Rust destroy provides the
        // authoritative final join barrier.
        run("spv_stop", calls.spvStop)
        run("platform_address_sync_stop", calls.platformAddressSyncStop)
        if completedShieldedStop == nil {
            run("shielded_sync_stop", calls.shieldedSyncStop)
        }
        run("dashpay_sync_stop", calls.dashPaySyncStop)
        run("dpns_sync_stop", calls.dpnsSyncStop)
        // Rust OWNS the persistence/event callback handlers (handed over
        // retained at `configure`, with a `release_fn`): any worker that
        // outlives destroy keeps its handler alive through that retain and
        // Rust releases it when the worker exits. Nothing to leak, retain,
        // or gate on here.
        run("destroy", calls.destroy)

        let metrics = PlatformWalletShutdownMetrics(
            steps: steps,
            totalMilliseconds: (completedShieldedStop?.milliseconds ?? 0)
                + Int((CFAbsoluteTimeGetCurrent() - totalStart) * 1000),
            ranOffMainThread: offMain
        )
        SDKLogger.event(
            "manager_native_teardown_completed",
            category: .lifecycle,
            fields: [
                "duration_ms": .integer(Int64(metrics.totalMilliseconds)),
                "failed_steps": .integer(Int64(steps.filter { $0.ffiCode != 0 }.count)),
                "off_main_thread": .boolean(offMain),
                "step_count": .integer(Int64(steps.count)),
            ]
        )
        return metrics
    }

    /// Test-only factory: a manager carrying a fake non-null handle and an
    /// injected native-call table, so shutdown tests exercise the real
    /// take-once / exactly-once / idempotency and teardown-orchestration paths
    /// without calling FFI.
    /// Internal on purpose — never call from production code (`configure`
    /// is the only production path that assigns a handle).
    static func makeForTesting(
        handle: Handle,
        calls: PlatformWalletNativeTeardownCalls,
        persistenceHandler: PlatformWalletPersistenceHandler? = nil
    ) -> PlatformWalletManager {
        let manager = PlatformWalletManager()
        try! manager.configureForTesting(handle: handle, calls: calls, persistenceHandler: persistenceHandler)
        return manager
    }

    /// Test-only: show `wallet` as loaded without a native load.
    func setWalletForTesting(_ wallet: ManagedPlatformWallet) {
        wallets[wallet.walletId] = wallet
    }

    /// Test-only: drop every loaded wallet without going through
    /// `deleteWallet`'s native path, so a test can reach the
    /// "no wallets loaded" state the per-wallet poll stage skips.
    func removeAllWalletsForTesting() {
        wallets.removeAll()
    }

    /// Test-only equivalent of a successful native configuration. Keeping it
    /// separate from the factory lets tests cover shutdown-before-configure.
    func configureForTesting(
        handle: Handle,
        calls: PlatformWalletNativeTeardownCalls,
        persistenceHandler: PlatformWalletPersistenceHandler? = nil
    ) throws {
        try ensureConfigurationAllowed()
        precondition(handle != NULL_HANDLE)
        self.handle = handle
        isConfigured = true
        nativeTeardownCalls = calls
        // Not registered with Rust: only the paths that read the handler
        // directly (the TXO-store reconcile) see it.
        self.persistenceHandler = persistenceHandler
    }

    // MARK: - Configuration

    /// Configure the manager with an SDK and an optional SwiftData
    /// container. Must be called before any wallet operations.
    ///
    /// Spawns a background task that polls SPV sync progress every
    /// second and publishes it to [`spvProgress`].
    ///
    /// With a `modelContainer`, the operations Rust sent with an unknown
    /// outcome are kept in it (`PersistentPendingOperation`, per network),
    /// so that a restart still knows them; `PendingOperationRowStore` says
    /// what a saved row survives. One configured manager per network uses
    /// them at a time: shut the previous manager down before configuring
    /// another on the same container and network. Without a container they
    /// are kept in memory, which a restart forgets.
    /// `pendingOperationStoreStatus()` reports which. Independent of
    /// `configureShielded`.
    public func configure(sdk: SDK, modelContainer: ModelContainer? = nil) throws {
        try configure(sdk: sdk, modelContainer: modelContainer, p2pqkhAddressStorage: false)
    }

    /// Configure the manager as `configure(sdk:modelContainer:)` does, and
    /// say whether it stores the wallets' own post-quantum (`P2pqkh`)
    /// Platform addresses.
    ///
    /// With `storesP2pqkhAddresses: true` a wallet that `createWallet` makes
    /// from its mnemonic with a Platform payment account derives such
    /// addresses and stores them as `PersistentPlatformP2pqkhAddress` rows.
    /// Each Platform address sync looks for what they hold, and
    /// `ManagedPlatformAddressWallet.totalCredits()` counts it;
    /// `addressesWithBalances()` still lists only P2PKH addresses. With
    /// `false`, as with `configure(sdk:modelContainer:)`, a wallet holds none
    /// and behaves as it did before these addresses existed.
    ///
    /// Turning it on derives nothing for a wallet that is already stored:
    /// `loadFromPersistor` restores the rows there are, without a seed. Once
    /// the mnemonic can be read, such as after the user unlocked the app,
    /// ask each wallet's
    /// `ManagedPlatformAddressWallet.p2pqkhAddressesToDerive(keyType:)` and,
    /// above zero, call `deriveP2pqkhAddresses(keyType:storage:)`. Do the
    /// same later on, as used addresses call for further ones.
    ///
    /// `resetPlatformAddressSyncState()` does not reach these rows: see there
    /// what the host has to clear.
    ///
    /// Turning it off again keeps the stored rows but stops reading them, so
    /// credits held by those addresses leave the wallet's total until it is
    /// turned back on.
    public func configure(
        sdk: SDK,
        modelContainer: ModelContainer,
        storesP2pqkhAddresses: Bool
    ) throws {
        try configure(
            sdk: sdk, modelContainer: modelContainer, p2pqkhAddressStorage: storesP2pqkhAddresses)
    }

    private func configure(
        sdk: SDK,
        modelContainer: ModelContainer?,
        p2pqkhAddressStorage: Bool
    ) throws {
        try ensureConfigurationAllowed()
        guard let sdkHandle = sdk.handle else {
            throw PlatformWalletError.invalidParameter("SDK has no handle")
        }
        guard let innerSdkPtr = dash_sdk_get_inner_sdk_ptr(sdkHandle) else {
            throw PlatformWalletError.invalidParameter(
                "dash_sdk_get_inner_sdk_ptr returned NULL for the supplied SDK"
            )
        }
        // The Rust manager is network-locked at construction
        // (`WalletManager::new(sdk.network)`); thread that same
        // network through to the persistence handler so its
        // `loadWalletList` only restores wallets bound to this
        // network, matching the per-network manager design.
        try configure(
            sdkPointer: UnsafeRawPointer(innerSdkPtr),
            sdkHandle: sdkHandle,
            modelContainer: modelContainer,
            network: sdk.network,
            p2pqkhAddressStorage: p2pqkhAddressStorage
        )
    }

    /// Configure with a raw Sdk pointer (advanced usage). Pass `network`
    /// together with `modelContainer`: without it the DashPay drain of a
    /// wallet that is not loaded yet has no identity signer and skips
    /// auto-accept.
    ///
    /// A manager configured this way keeps its pending operations in
    /// memory, whatever container it is given: only `configure(sdk:...)`
    /// keeps them in the container. `pendingOperationStoreStatus()` reports
    /// which.
    public func configure(
        sdkPointer: UnsafeRawPointer,
        modelContainer: ModelContainer? = nil,
        network: Network? = nil
    ) throws {
        try configure(
            sdkPointer: sdkPointer,
            sdkHandle: nil,
            modelContainer: modelContainer,
            network: network,
            p2pqkhAddressStorage: false
        )
    }

    private func configure(
        sdkPointer: UnsafeRawPointer,
        sdkHandle: OpaquePointer?,
        modelContainer: ModelContainer?,
        network: Network?,
        p2pqkhAddressStorage: Bool
    ) throws {
        try ensureConfigurationAllowed()
        SDKLogger.event(
            "manager_configuration_started",
            category: .lifecycle,
            fields: [
                "network": .publicText(network.map { String(describing: $0) } ?? "unknown"),
                "persistence_enabled": .boolean(modelContainer != nil),
            ]
        )
        var handle: Handle = NULL_HANDLE

        let handler: PlatformWalletPersistenceHandler?
        var persistence: PersistenceCallbacks
        var declaredCapabilities: PersistenceCapabilitiesFFI
        var persistenceExtension: PersistenceCallbacksExtension
        if let container = modelContainer {
            let h = PlatformWalletPersistenceHandler(
                modelContainer: container,
                network: network,
                storesP2pqkhAddresses: p2pqkhAddressStorage
            )
            persistence = h.makeCallbacks()
            declaredCapabilities = h.makePersistenceCapabilities()
            persistenceExtension = h.makePersistenceCallbacksExtension()
            handler = h
        } else {
            persistence = PersistenceCallbacks()
            declaredCapabilities = PersistenceCapabilitiesFFI(
                version: 0,
                reserved: 0,
                bits: 0
            )
            persistenceExtension = PersistenceCallbacksExtension()
            persistenceExtension.struct_size = UInt(MemoryLayout<PersistenceCallbacksExtension>.size)
            persistenceExtension.version = UInt32(PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION)
            persistenceExtension.reserved = 0
            handler = nil
        }

        let eventHandler = PlatformWalletEventHandler(manager: self)
        var eventHandlerCallbacks = eventHandler.makeCallbacks()
        var eventHandlerExtension = eventHandler.makeCallbacksExtension()

        do {
            if let sdkHandle {
                var options = PlatformWalletManagerOptionsFFI()
                options.struct_size = UInt(MemoryLayout<PlatformWalletManagerOptionsFFI>.size)
                options.version = UInt32(PLATFORM_WALLET_MANAGER_OPTIONS_VERSION)
                options.reserved = 0
                let create: (UnsafePointer<PendingOperationStoreCallbacksFFI>?) -> PlatformWalletFFIResult = { store in
                    options.pending_operation_store = store
                    return platform_wallet_manager_create_with_sdk_and_options(
                        sdkHandle,
                        &persistence,
                        &eventHandlerCallbacks,
                        &declaredCapabilities,
                        &persistenceExtension,
                        &eventHandlerExtension,
                        &options,
                        &handle
                    )
                }
                if let modelContainer, let network {
                    // Rust copies the table during the call and owns the
                    // store's reference from then on, whether or not the
                    // manager is created (`release_fn`).
                    let rowStore = PendingOperationRowStore(
                        modelContainer: modelContainer, network: network)
                    var store = rowStore.makeCallbacks()
                    try create(&store).check()
                    pendingOperationRowStore = rowStore
                } else {
                    try create(nil).check()
                }
            } else {
                try platform_wallet_manager_create_with_extensions(
                    sdkPointer,
                    &persistence,
                    &eventHandlerCallbacks,
                    &declaredCapabilities,
                    &persistenceExtension,
                    &eventHandlerExtension,
                    &handle
                ).check()
            }
        } catch {
            // A failed create never took ownership of the retained callback
            // contexts (`makeCallbacks` pre-retains for the transfer), so
            // balance the retains here or the handlers leak.
            if let context = persistence.context {
                Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).release()
            }
            if let context = eventHandlerCallbacks.context {
                Unmanaged<PlatformWalletEventHandler>.fromOpaque(context).release()
            }
            SDKLogger.event(
                "manager_configuration_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["phase": .publicText("native_create")],
                error: error
            )
            throw error
        }

        var effectiveCapabilities = PersistenceCapabilitiesFFI(
            version: 0,
            reserved: 0,
            bits: 0
        )
        do {
            try platform_wallet_manager_persistence_capabilities(
                handle,
                &effectiveCapabilities
            ).check()
        } catch {
            _ = platform_wallet_manager_destroy(handle)
            SDKLogger.event(
                "manager_configuration_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["phase": .publicText("persistence_capabilities")],
                error: error
            )
            throw error
        }

        self.handle = handle
        self.persistenceHandler = handler
        self.eventHandler = eventHandler
        self.modelContainer = modelContainer
        self.persistenceCapabilities = PlatformWalletPersistenceCapabilities(
            version: effectiveCapabilities.version,
            bits: effectiveCapabilities.bits
        )
        self.signerNetwork = network
        self.isConfigured = true

        startProgressPolling()
        SDKLogger.event(
            "manager_configuration_completed",
            category: .lifecycle,
            fields: [
                "capabilities_version": .unsignedInteger(UInt64(effectiveCapabilities.version)),
                "persistence_enabled": .boolean(handler != nil),
            ]
        )
    }

    /// A manager owns at most one configured native lifetime. A no-op shutdown
    /// before first configuration is allowed, but once a live handle has been
    /// consumed its cached shutdown result makes the instance terminal; a new
    /// native handle must be owned by a new manager.
    private func ensureConfigurationAllowed() throws {
        guard !shutdownRequested, shutdownTask == nil else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager cannot be configured after shutdown"
            )
        }
        precondition(!isConfigured, "PlatformWalletManager already configured")
    }

    /// Access the persistence handler for loading cached data.
    public var persistence: PlatformWalletPersistenceHandler? {
        persistenceHandler
    }

    // MARK: - Wallet creation

    /// Whether an async native operation is admitted and has not finished.
    var hasAdmittedNativeOp: Bool { activeNativeOpCount > 0 }

    /// Admission gate for the SYNCHRONOUS native entrypoints (`createWallet`,
    /// `createWalletFromSeed`, `loadFromPersistor`, `deleteWallet`).
    /// Rejects:
    ///
    /// - once shutdown has closed admission — including the drain window,
    ///   where the captured native handle remains live for an
    ///   already-admitted async op while the MainActor is reentrant at the
    ///   drain's `await`;
    /// - while an async native op is in flight: the synchronous overloads
    ///   run their FFI on the calling thread, so admitting one would run a
    ///   second native op CONCURRENTLY with the admitted op on the destroy
    ///   queue. For load that is a real race — Rust's loader inserts into
    ///   `wallet_manager` and `self.wallets` in two steps, and a parallel
    ///   loader that sees the first insert skips the wallet before the
    ///   second lands (load.rs treats "already present" as "fully
    ///   hydrated", which only holds for sequential loaders).
    ///
    /// Async entrypoints use [`admitNativeOp`] instead. Mutations serialize
    /// on the destroy queue; read-only snapshots use a separate queue to avoid
    /// blocking behind another manager's teardown. Queue independence does not
    /// permit mutation before a completed read's MainActor delivery: deletion
    /// could otherwise remove the wallet while its old snapshot is still queued.
    /// Both operations remain counted through delivery to close that window.
    func ensureSyncNativeOpAllowed(_ name: String) throws {
        try ensureConfigured()
        guard !shutdownRequested else {
            throw PlatformWalletError.invalidHandle(
                "manager shutdown is in progress; \(name) rejected")
        }
        guard activeNativeOpCount == 0 else {
            throw PlatformWalletError.invalidHandle(
                "an async native operation is in flight; synchronous \(name) rejected")
        }
    }

    /// Create a wallet from a BIP39 mnemonic phrase (English).
    ///
    /// Stores the returned wallet as the active [`wallet`] published
    /// property. If `name` is provided, writes it onto the persisted
    /// [`PersistentWallet`] row so the wallet detail view has a
    /// user-facing label.
    ///
    /// `birthHeight` controls the SPV historical-scan window. Pass `nil` for a
    /// freshly **generated** mnemonic — the scan starts at the current chain tip
    /// (nothing was funded before now). Pass `0` when **importing/restoring an
    /// existing** mnemonic, so the wallet scans from genesis and sees funds
    /// (including DashPay payments) received before this device knew the wallet;
    /// without it, history — and the coreHeight rescan backfill — is clamped to
    /// the tip. `Some(h)` pins a known funding height.
    ///
    /// `passphrase` is the wallet's optional BIP-39 passphrase (the "25th
    /// word"), taken as typed. `nil` and `""` create the wallet the phrase
    /// has without one; any other value creates a different wallet with a
    /// different id (`Mnemonic.walletId(for:passphrase:network:)`). Rust does
    /// not keep the passphrase: store it with
    /// `WalletStorage.storeMnemonic(_:passphrase:for:)` under that id, or the
    /// wallet cannot sign. Rust refuses a passphrase of 1024 UTF-8 bytes or
    /// more; one with a NUL is refused here, because the C string would end
    /// there.
    ///
    /// `holdMnemonic: true` is for a host wallet that keeps the mnemonic in
    /// its own encrypted store: the phrase (and passphrase) is then held in
    /// this process's memory for the new wallet (see "Host-held mnemonics" on
    /// `WalletStorage`), as part of this call, until
    /// [`lockWallet(walletId:)`], [`deleteWallet(walletId:)`] or this
    /// manager's [`shutdown()`]; nothing is written to the Keychain, and after
    /// a restart the host hands it over with [`unlockWallet(_:mnemonic:)`].
    /// Such a wallet needs its BIP44 account 0, which that check compares the
    /// phrase with, so `createDefaultAccounts: false` is refused with it
    /// (`PlatformWalletError.invalidParameter`) before anything is created.
    @discardableResult
    public func createWallet(
        mnemonic: String,
        passphrase: String? = nil,
        network: Network,
        name: String? = nil,
        createDefaultAccounts: Bool = true,
        birthHeight: UInt32? = nil,
        holdMnemonic: Bool = false
    ) throws -> ManagedPlatformWallet {
        try ensureSyncNativeOpAllowed("createWallet")
        if let passphrase {
            try KeyDerivation.requireNoNUL(passphrase, "Passphrase")
        }
        try Self.requireUnlockableIfHeld(holdMnemonic, createDefaultAccounts: createDefaultAccounts)
        SDKLogger.event(
            "wallet_create_started",
            category: .lifecycle,
            fields: [
                "birth_height_provided": .boolean(birthHeight != nil),
                "network": .publicText(String(describing: network)),
                "source": .publicText("mnemonic"),
            ]
        )
        var walletHandle: Handle = NULL_HANDLE
        var walletId: FFIByteTuple32 =
            (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)

        let accountOptions: UInt32 = createDefaultAccounts ? 1 : 0

        do {
            try mnemonic.withCString { mnemonicPtr in
                try KeyDerivation.withOptionalCString(passphrase) { passphrasePtr in
                    try platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase(
                        handle,
                        mnemonicPtr,
                        passphrasePtr,
                        network.ffiValue,
                        accountOptions,
                        birthHeight != nil,
                        birthHeight ?? 0,
                        &walletHandle,
                        &walletId
                    ).check()
                }
            }
        } catch {
            SDKLogger.event(
                "wallet_create_failed",
                category: .lifecycle,
                severity: .error,
                fields: [
                    "network": .publicText(String(describing: network)),
                    "source": .publicText("mnemonic"),
                ],
                error: error,
                redacting: [mnemonic] + (passphrase.map { [$0] } ?? [])
            )
            throw error
        }

        let idData = withUnsafeBytes(of: &walletId) { Data($0) }
        if let name = name, !name.isEmpty {
            persistenceHandler?.setWalletName(walletId: idData, name: name)
        }
        let w = ManagedPlatformWallet(handle: walletHandle, walletId: idData, manager: self)
        self.wallets[idData] = w
        // Same main-actor turn as the admission check above, and the wallet
        // is loaded: a later shutdown's sweep forgets it.
        if holdMnemonic {
            holdWalletMnemonic(mnemonic, passphrase: passphrase, for: idData)
        }
        SDKLogger.event(
            "wallet_create_completed",
            category: .lifecycle,
            fields: [
                "source": .publicText("mnemonic"),
                "wallet_reference": .reference(idData),
            ]
        )
        return w
    }

    /// A host-held wallet is unlocked after each start by the seed-binding
    /// check, which compares the phrase with the wallet's BIP44 account 0; a
    /// wallet created without default accounts has none and could never be
    /// unlocked again.
    private static func requireUnlockableIfHeld(_ holdMnemonic: Bool, createDefaultAccounts: Bool) throws {
        guard holdMnemonic, !createDefaultAccounts else { return }
        throw PlatformWalletError.invalidParameter(
            "holdMnemonic needs createDefaultAccounts: a held mnemonic is handed over again with "
                + "unlockWallet, whose check needs the wallet's BIP44 account 0")
    }

    /// Off-main variant of [`createWallet(mnemonic:...)`]: identical
    /// semantics (same FFI call, `birthHeight` contract, name persistence,
    /// and published-state update), but the blocking native create — key
    /// derivation for every account plus a synchronous persistence flush,
    /// seconds of work — runs on [`destroyQueue`] instead of the main
    /// thread. In an `async` context overload resolution prefers this
    /// variant; sync contexts keep the sync one.
    ///
    /// Throws `PlatformWalletError.invalidHandle` when the manager is shut
    /// down or a shutdown is already in progress — always BEFORE any native
    /// work: an admitted create is guaranteed to run its full transaction
    /// (native create + publish); [`shutdown()`] drains admitted creates
    /// before destroying the captured handle, so a create whose FFI persisted
    /// wallet data cannot fail retroactively because of concurrent teardown.
    ///
    /// `holdMnemonic: true` holds the phrase for the new wallet as the
    /// synchronous overload describes, in the main-actor epilogue that
    /// publishes the wallet, inside the admission `shutdown()` drains. When a
    /// shutdown has begun by then, the wallet is still created, persisted and
    /// returned, but nothing is held: the manager's session, which a held
    /// phrase belongs to, is ending, and the host hands the phrase over again
    /// with [`unlockWallet(_:mnemonic:)`] after it opens a manager again.
    @discardableResult
    public func createWallet(
        mnemonic: String,
        passphrase: String? = nil,
        network: Network,
        name: String? = nil,
        createDefaultAccounts: Bool = true,
        birthHeight: UInt32? = nil,
        holdMnemonic: Bool = false
    ) async throws -> ManagedPlatformWallet {
        // Admission is checked on the MainActor with no suspension before
        // the count increment, so `shutdown()`'s drain can never miss an
        // admitted create.
        try ensureConfigured()
        if let passphrase {
            try KeyDerivation.requireNoNUL(passphrase, "Passphrase")
        }
        try Self.requireUnlockableIfHeld(holdMnemonic, createDefaultAccounts: createDefaultAccounts)
        try admitNativeOp("createWallet")
        defer { finishNativeOp() }
        Self.walletCreatesInFlight += 1
        defer { Self.walletCreatesInFlight -= 1 }

        let h = handle
        let params = PlatformWalletCreateParams(
            mnemonic: mnemonic,
            network: network,
            accountOptions: createDefaultAccounts ? 1 : 0,
            birthHeight: birthHeight,
            passphrase: passphrase)
        let calls = nativeCreateCalls

        // Deliberately a direct continuation, NOT the `Task {}` wrapper
        // `shutdown()` uses (that wrapper exists only to share
        // `shutdownTask`): the dispatch below happens synchronously at this
        // suspension point, so an admitted create is enqueued on the shared
        // FIFO queue before any later `shutdown()`'s teardown block —
        // teardown can never overtake an already-admitted create. A
        // `shutdown()` that completed BEFORE this point already failed the
        // `ensureConfigured()` above, so nothing was enqueued.
        let created: Result<ManagedPlatformWallet, PlatformWalletError> =
            await withCheckedContinuation { continuation in
                Self.destroyQueue.async {
                    continuation.resume(
                        returning: Self.performCreateWallet(
                            h, params: params, calls: calls, manager: self))
                }
            }
        let w = try created.get()

        // Defense in depth only: `shutdown()` drains admitted creates
        // before destroying the captured handle, so this cannot fire from
        // production shutdown. It guards the invariant that the manager never
        // publishes a wallet after its handle was torn down (dropping `w`
        // lets its deinit release the wrapper handle — a registry no-op
        // after manager teardown).
        guard isAdmittedNativeHandleValid(h) else {
            assertionFailure("shutdown invalidated an admitted create despite the drain")
            throw PlatformWalletError.invalidHandle(
                "manager was shut down while createWallet ran off-main")
        }
        if let name, !name.isEmpty {
            persistenceHandler?.setWalletName(walletId: w.walletId, name: name)
        }
        self.wallets[w.walletId] = w
        // Checked and held in this one turn, before `finishNativeOp` (the
        // `defer` above) lets shutdown's drain end: a shutdown that began
        // earlier is seen here and nothing is held; one that begins later
        // sweeps after this create has finished, and the wallet is loaded,
        // so its sweep forgets the phrase.
        if holdMnemonic, !shutdownRequested {
            holdWalletMnemonic(mnemonic, passphrase: passphrase, for: w.walletId)
        }
        return w
    }

    /// The blocking native create body of the async
    /// [`createWallet(mnemonic:...)`] overload: runs the injected create
    /// call, maps the FFI result to Swift types on the queue (the raw
    /// result's Rust-owned message string never crosses the continuation),
    /// and logs duration + which thread it ran on — the whole point is
    /// `offMain=true`. `manager` becomes the new wallet's manager.
    nonisolated static func performCreateWallet(
        _ handle: Handle,
        params: PlatformWalletCreateParams,
        calls: PlatformWalletNativeCreateCalls = .live,
        manager: PlatformWalletManager? = nil
    ) -> Result<ManagedPlatformWallet, PlatformWalletError> {
        let offMain = !Thread.isMainThread
        let start = CFAbsoluteTimeGetCurrent()
        SDKLogger.event(
            "wallet_create_started",
            category: .lifecycle,
            fields: [
                "birth_height_provided": .boolean(params.birthHeight != nil),
                "network": .publicText(String(describing: params.network)),
                "off_main_thread": .boolean(offMain),
                "source": .publicText("mnemonic"),
            ]
        )
        let outcome = calls.createFromMnemonic(handle, params)
        let result = PlatformWalletResult(outcome.result)
        let ms = Int((CFAbsoluteTimeGetCurrent() - start) * 1000)
        guard result.isSuccess else {
            SDKLogger.event(
                "wallet_create_failed",
                category: .lifecycle,
                severity: .error,
                fields: [
                    "duration_ms": .integer(Int64(ms)),
                    "network": .publicText(String(describing: params.network)),
                    "off_main_thread": .boolean(offMain),
                    "source": .publicText("mnemonic"),
                ],
                error: PlatformWalletError(result: result),
                redacting: params.secrets
            )
            return .failure(PlatformWalletError(result: result))
        }
        SDKLogger.event(
            "wallet_create_completed",
            category: .lifecycle,
            fields: [
                "duration_ms": .integer(Int64(ms)),
                "off_main_thread": .boolean(offMain),
                "source": .publicText("mnemonic"),
                "wallet_reference": .reference(outcome.walletId),
            ]
        )
        return .success(
            ManagedPlatformWallet(
                handle: outcome.walletHandle, walletId: outcome.walletId, manager: manager))
    }

    /// Create a wallet from raw 64-byte seed bytes.
    ///
    /// See `createWallet(mnemonic:...)` for the `birthHeight` semantics: `nil`
    /// scans from the current tip (fresh wallet), `0` scans from genesis
    /// (imported/restored wallet that may have prior on-chain history).
    @discardableResult
    public func createWallet(
        seed: Data,
        network: Network,
        name: String? = nil,
        createDefaultAccounts: Bool = true,
        birthHeight: UInt32? = nil
    ) throws -> ManagedPlatformWallet {
        try ensureSyncNativeOpAllowed("createWalletFromSeed")
        guard seed.count == 64 else {
            throw PlatformWalletError.invalidParameter(
                "seed must be 64 bytes, got \(seed.count)"
            )
        }
        SDKLogger.event(
            "wallet_create_started",
            category: .lifecycle,
            fields: [
                "birth_height_provided": .boolean(birthHeight != nil),
                "network": .publicText(String(describing: network)),
                "source": .publicText("seed"),
            ]
        )

        var walletHandle: Handle = NULL_HANDLE
        var walletId: FFIByteTuple32 =
            (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)

        let accountOptions: UInt32 = createDefaultAccounts ? 1 : 0

        do {
            try seed.withUnsafeBytes { seedPtr in
                try platform_wallet_manager_create_wallet_from_seed_with_birth_height(
                    handle,
                    network.ffiValue,
                    seedPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                    UInt(seed.count),
                    accountOptions,
                    birthHeight != nil,
                    birthHeight ?? 0,
                    &walletHandle,
                    &walletId
                ).check()
            }
        } catch {
            SDKLogger.event(
                "wallet_create_failed",
                category: .lifecycle,
                severity: .error,
                fields: [
                    "network": .publicText(String(describing: network)),
                    "source": .publicText("seed"),
                ],
                error: error
            )
            throw error
        }

        let idData = withUnsafeBytes(of: &walletId) { Data($0) }
        if let name = name, !name.isEmpty {
            persistenceHandler?.setWalletName(walletId: idData, name: name)
        }
        let w = ManagedPlatformWallet(handle: walletHandle, walletId: idData, manager: self)
        self.wallets[idData] = w
        SDKLogger.event(
            "wallet_create_completed",
            category: .lifecycle,
            fields: [
                "source": .publicText("seed"),
                "wallet_reference": .reference(idData),
            ]
        )
        return w
    }

    // MARK: - Watch-only restore from persister

    /// Rehydrate wallets from SwiftData on app launch.
    ///
    /// Calls `platform_wallet_manager_load_from_persistor` which fires
    /// the Swift-side `on_load_wallet_list_fn` callback. For each
    /// persisted wallet, Rust reconstructs an **external-signable**
    /// (watch-only, no key material) `Wallet` plus the wallet's
    /// persisted platform-address sync snapshot. After the FFI returns,
    /// we call `platform_wallet_manager_get_wallet` for each restored id
    /// so Swift gets a `ManagedPlatformWallet` handle.
    ///
    /// Each restored wallet then runs the seedless unlock via
    /// [`unlockWalletFromKeychain`](Self/unlockWalletFromKeychain(_:)): it
    /// verifies the Keychain-resolved seed binds to the wallet (refusing a
    /// mis-mapped slot) and drains any contact-crypto deferred while the
    /// wallet was seedless — the seed never becomes resident; signing runs
    /// through the resolver. Wallets with no stored mnemonic (genuine
    /// watch-only) stay watch-only — the unlock is best-effort per
    /// wallet and never fails the restore.
    ///
    /// Idempotent: if there's no persisted state, does nothing and
    /// leaves `self.wallets` untouched. Safe to call before any
    /// `createWallet` flow.
    @discardableResult
    public func loadFromPersistor() throws -> [ManagedPlatformWallet] {
        // Same synchronous-admission gate as the sync creates: rejected
        // during the shutdown drain AND while an async native op is in
        // flight — a second Rust loader running concurrently with the one
        // on the destroy queue races load.rs's two-step hydration.
        try ensureSyncNativeOpAllowed("loadFromPersistor")
        SDKLogger.event(
            "wallet_restore_started",
            category: .lifecycle,
            fields: ["off_main_thread": .boolean(!Thread.isMainThread)]
        )

        do {
            try platform_wallet_manager_load_from_persistor(handle).check()
        } catch {
            SDKLogger.event(
                "wallet_restore_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["phase": .publicText("bulk_load")],
                error: error
            )
            throw error
        }

        // Ask SwiftData for the list of wallet ids we just told Rust
        // to load. We reuse the same container rather than shipping a
        // separate FFI "list ids" entry, because SwiftData already is
        // the source of truth.
        guard let persistenceHandler = persistenceHandler else {
            SDKLogger.event(
                "wallet_restore_completed",
                category: .lifecycle,
                fields: ["wallet_count": .integer(0)]
            )
            return []
        }
        let walletIds = persistenceHandler.restorableWalletIds()
        var restored: [ManagedPlatformWallet] = []
        restored.reserveCapacity(walletIds.count)

        for walletId in walletIds {
            guard walletId.count == 32 else { continue }
            // A wallet SwiftData lists but Rust does not hold gets NotFound
            // from `get_wallet`, which the do/catch below logs to
            // `lastError` and skips. That covers this loop only: a wallet
            // row Rust cannot rebuild fails the bulk load above for all.
            var walletHandle: Handle = NULL_HANDLE
            do {
                try walletId.withUnsafeBytes { idPtr in
                    // C signature is `const uint8_t (*wallet_id)[32]`, which Swift
                    // imports as `UnsafePointer<FFIByteTuple32>?`. Rebind the raw
                    // 32-byte buffer to that 32-tuple shape so the call type-checks.
                    guard let base = idPtr.baseAddress?.assumingMemoryBound(to: FFIByteTuple32.self) else {
                        throw PlatformWalletError.nullPointer(
                            "wallet_id buffer base address was nil"
                        )
                    }
                    try platform_wallet_manager_get_wallet(
                        handle,
                        base,
                        &walletHandle
                    ).check()
                }
                let managedWallet = ManagedPlatformWallet(
                    handle: walletHandle, walletId: walletId, manager: self)
                restored.append(managedWallet)
                self.wallets[walletId] = managedWallet

                // Seedless unlock of the just-restored external-signable
                // (watch-only) wallet — shared with the async overload's
                // epilogue; see `unlockRestoredWalletLoggingOutcome`.
                unlockRestoredWalletLoggingOutcome(managedWallet)
            } catch {
                // Log and skip — one wallet failing doesn't fail the
                // whole restore. Usually means wallet_id / xpub
                // disagreement (SwiftData drift vs. Rust recompute).
                self.lastError = error
                SDKLogger.event(
                    "wallet_restore_item_failed",
                    category: .lifecycle,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)],
                    error: error
                )
            }
        }

        // Kick off a background catch-up pass for every persisted
        // asset lock at `statusRaw < 2`. Closes the SPV-restart gap:
        // the wallet's in-memory transactions map was just
        // selectively repopulated by the load path (Rust-side
        // `restore_unresolved_asset_lock_tx_records`), so the next
        // chain-lock event picked up by SPV will cascade through
        // `apply_chain_lock` and promote each funding tx; the
        // catch-up `Task` parks on `wait_for_proof` until that
        // happens and on success the Rust changeset writes
        // `statusRaw = 3 + proofBytes` back to SwiftData. UI updates
        // reactively via `@Query`.
        catchUpStuckAssetLocks(wallets: restored)

        SDKLogger.event(
            "wallet_restore_completed",
            category: .lifecycle,
            fields: ["wallet_count": .integer(Int64(restored.count))]
        )

        return restored
    }

    /// What the off-main half of the async [`loadFromPersistor()`] hands
    /// back to the MainActor epilogue: one entry per restorable wallet id,
    /// in the persistence handler's id order — either the raw wallet handle
    /// (the owning `ManagedPlatformWallet` wrapper is built on the
    /// MainActor) or the copied lookup error. Keeping the ORDERED sequence
    /// lets the epilogue replay publication, unlock and `lastError`
    /// assignment in exactly the sync overload's per-wallet interleaving.
    private struct OffMainLoadOutcome: @unchecked Sendable {
        enum Lookup {
            case restored(walletId: Data, walletHandle: Handle)
            case skipped(PlatformWalletError)
        }

        let bulkResult: Result<Void, PlatformWalletError>
        let lookups: [Lookup]
    }

    /// The blocking body of the async [`loadFromPersistor()`] overload:
    /// bulk restore FFI (fires the persistence callbacks synchronously on
    /// this queue — the handler is thread-safe by design, the same
    /// callbacks fire from Rust sync threads in steady state), the
    /// SwiftData id fetch (the handler serializes on its own queue and
    /// background context), and the per-wallet handle lookups. Maps FFI
    /// results on the queue so no Rust-owned message string crosses the
    /// continuation. Mirrors `performCreateWallet`'s timing log.
    private nonisolated static func performLoadFromPersistor(
        _ handle: Handle,
        handler: PlatformWalletPersistenceHandler?,
        calls: PlatformWalletNativeLoadCalls
    ) -> OffMainLoadOutcome {
        let started = CFAbsoluteTimeGetCurrent()
        let offMain = !Thread.isMainThread
        SDKLogger.event(
            "wallet_restore_started",
            category: .lifecycle,
            fields: ["off_main_thread": .boolean(offMain)]
        )

        let bulk = PlatformWalletResult(calls.loadFromPersistor(handle))
        guard bulk.isSuccess else {
            let ms = Int((CFAbsoluteTimeGetCurrent() - started) * 1000)
            SDKLogger.event(
                "wallet_restore_failed",
                category: .lifecycle,
                severity: .error,
                fields: [
                    "duration_ms": .integer(Int64(ms)),
                    "off_main_thread": .boolean(offMain),
                    "phase": .publicText("bulk_load"),
                ],
                error: PlatformWalletError(result: bulk)
            )
            return OffMainLoadOutcome(
                bulkResult: .failure(PlatformWalletError(result: bulk)),
                lookups: [])
        }

        var lookups: [OffMainLoadOutcome.Lookup] = []
        let walletIds = calls.restorableWalletIds(handler)
        lookups.reserveCapacity(walletIds.count)
        for walletId in walletIds where walletId.count == 32 {
            let lookup = calls.getWallet(handle, walletId)
            let lookupResult = PlatformWalletResult(lookup.result)
            guard lookupResult.isSuccess else {
                // Log-and-skip parity with the sync overload: one wallet
                // failing (usually SwiftData drift vs. Rust recompute)
                // doesn't fail the whole restore. Recorded IN SEQUENCE so
                // the epilogue's `lastError` replay matches the sync
                // overload's per-wallet ordering.
                let error = PlatformWalletError(
                    code: lookupResult.code,
                    message: lookupResult.message)
                SDKLogger.event(
                    "wallet_restore_item_failed",
                    category: .lifecycle,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)],
                    error: error
                )
                lookups.append(.skipped(error))
                continue
            }
            lookups.append(.restored(walletId: walletId, walletHandle: lookup.walletHandle))
        }

        let restoredCount = lookups.reduce(into: 0) { count, entry in
            if case .restored = entry { count += 1 }
        }
        let ms = Int((CFAbsoluteTimeGetCurrent() - started) * 1000)
        SDKLogger.event(
            "wallet_restore_native_completed",
            category: .lifecycle,
            fields: [
                "duration_ms": .integer(Int64(ms)),
                "off_main_thread": .boolean(offMain),
                "wallet_count": .integer(Int64(restoredCount)),
            ]
        )
        return OffMainLoadOutcome(bulkResult: .success(()), lookups: lookups)
    }

    /// Off-main variant of [`loadFromPersistor()`]: identical semantics
    /// (bulk restore, per-wallet handle lookup, publish, best-effort
    /// keychain unlock, asset-lock catch-up), but the blocking native work
    /// — the bulk restore's persister reads and Rust wallet
    /// reconstruction plus the per-wallet lookups, measured at roughly
    /// 400ms per persisted wallet — runs on [`destroyQueue`] instead of
    /// the main thread. In an `async` context overload resolution prefers
    /// this variant; sync contexts keep the sync one.
    ///
    /// The per-wallet keychain unlock stays in the MainActor epilogue
    /// (it is actor-isolated and marker-cached) and is timed separately —
    /// its measured share decides whether it ever moves too.
    ///
    /// Participates in [`shutdown()`]'s admission/drain exactly like the
    /// async `createWallet`: rejected up front while a shutdown drains,
    /// and once admitted the teardown waits for the full transaction.
    @discardableResult
    public func loadFromPersistor() async throws -> [ManagedPlatformWallet] {
        try ensureConfigured()
        try admitNativeOp("loadFromPersistor")
        defer { finishNativeOp() }

        let h = handle
        let handler = persistenceHandler
        let calls = nativeLoadCalls

        // Direct continuation for the same FIFO reason as the async
        // create: an admitted load is enqueued on the shared queue before
        // any later shutdown's teardown block.
        let outcome: OffMainLoadOutcome = await withCheckedContinuation { continuation in
            Self.destroyQueue.async {
                continuation.resume(
                    returning: Self.performLoadFromPersistor(h, handler: handler, calls: calls))
            }
        }
        try outcome.bulkResult.get()

        // Own every returned wallet handle IMMEDIATELY, before anything can
        // throw: if the defensive guard below fires, dropping the wrappers
        // releases the Rust-side aliases through their deinit instead of
        // leaking raw handles in the global registry. Nothing is published
        // until the guard has passed. The sequence order is preserved.
        enum OwnedLookup {
            case wallet(ManagedPlatformWallet)
            case skipped(PlatformWalletError)
        }
        let owned: [OwnedLookup] = outcome.lookups.map { entry in
            switch entry {
            case .restored(let walletId, let walletHandle):
                return .wallet(ManagedPlatformWallet(
                    handle: walletHandle, walletId: walletId, manager: self))
            case .skipped(let error):
                return .skipped(error)
            }
        }

        // Defense in depth only — the shutdown drain waits for this op, so
        // the handle cannot have been torn down (see the async create's
        // matching guard).
        guard isAdmittedNativeHandleValid(h) else {
            assertionFailure("shutdown invalidated an admitted load despite the drain")
            throw PlatformWalletError.invalidHandle(
                "manager was shut down while loadFromPersistor ran off-main")
        }

        // Replay in sequence, exactly like the sync overload's per-wallet
        // loop: a skipped lookup assigns its error to `lastError` in place,
        // a restored wallet is published and then unlocked before the next
        // entry — so `lastError` ends up reflecting the SAME (latest-in-
        // order) failure either overload would leave behind. The unlock
        // share is accumulated separately: it is the remaining MainActor
        // cost of the load and the data for deciding whether it ever moves
        // off-main.
        var restored: [ManagedPlatformWallet] = []
        var unlockSeconds: TimeInterval = 0
        for entry in owned {
            switch entry {
            case .skipped(let error):
                self.lastError = error
            case .wallet(let managedWallet):
                restored.append(managedWallet)
                self.wallets[managedWallet.walletId] = managedWallet
                let unlockStarted = CFAbsoluteTimeGetCurrent()
                unlockRestoredWalletLoggingOutcome(managedWallet)
                unlockSeconds += CFAbsoluteTimeGetCurrent() - unlockStarted
            }
        }
        let unlockMs = Int(unlockSeconds * 1000)
        SDKLogger.event(
            "wallet_restore_completed",
            category: .lifecycle,
            fields: [
                "unlock_duration_ms": .integer(Int64(unlockMs)),
                "wallet_count": .integer(Int64(restored.count)),
            ]
        )

        catchUpStuckAssetLocks(wallets: restored)
        return restored
    }

    /// The per-wallet unlock body shared by both `loadFromPersistor`
    /// overloads: verify the Keychain-resolved seed binds to the restored
    /// wallet and drain any deferred contact-crypto. Best-effort, per
    /// wallet — a wallet with no stored mnemonic (genuine watch-only)
    /// stays watch-only, and any unlock error is logged-and-continued
    /// (feeding `lastError`) so one wallet can't fail the whole restore.
    private func unlockRestoredWalletLoggingOutcome(_ managedWallet: ManagedPlatformWallet) {
        let walletId = managedWallet.walletId
        do {
            // The load caller already validated its configured/admitted
            // handle. Preserve its full epilogue after public revocation.
            let unlocked = try unlockWalletFromKeychainAfterManagerCheck(managedWallet)
            SDKLogger.event(
                "wallet_unlock_completed",
                category: .lifecycle,
                fields: [
                    "result": .publicText(unlocked ? "seed_verified" : "watch_only"),
                    "wallet_reference": .reference(walletId),
                ]
            )
        } catch let error as PlatformWalletError {
            // Distinguish a wrong-seed binding (Rust `SeedMismatch` →
            // `ErrorInvalidParameter` → `.invalidParameter`) from a
            // transient failure. The verify FFI is the only `.check()` on
            // this path and `walletId` is already 32 bytes here, so
            // `.invalidParameter` ≡ the seed-binding rejection — a
            // security-relevant Keychain slot mis-mapping, not a hiccup.
            // Either way the wallet stays external-signable (cannot sign),
            // so no wrong-seed signing can occur.
            if case .invalidParameter = error {
                SDKLogger.event(
                    "wallet_unlock_rejected",
                    category: .lifecycle,
                    severity: .error,
                    fields: [
                        "reason": .publicText("seed_binding_mismatch"),
                        "wallet_reference": .reference(walletId),
                    ],
                    error: error
                )
            } else {
                // Transient (resolver/Keychain unavailable, …) — not
                // retried this pass; a later signer-present action re-tries.
                SDKLogger.event(
                    "wallet_unlock_failed",
                    category: .lifecycle,
                    severity: .warning,
                    fields: [
                        "transient": .boolean(true),
                        "wallet_reference": .reference(walletId),
                    ],
                    error: error
                )
            }
            self.lastError = error
        } catch {
            SDKLogger.event(
                "wallet_unlock_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["wallet_reference": .reference(walletId)],
                error: error
            )
            self.lastError = error
        }
    }

    // MARK: - Keychain seed unlock

    /// Seedless unlock of a restored external-signable wallet.
    ///
    /// The persisted-restore path (`loadFromPersistor`) rehydrates every
    /// wallet **external-signable** — per-account xpubs only, no key
    /// material. Rather than grafting a resident seed back on, signing runs
    /// through the Keychain-backed resolver per-operation. This unlock does
    /// two things, both through a resolver (the seed never becomes resident):
    ///
    /// 1. **Verify** the resolved seed binds to this wallet — delegated in
    ///    full to [`verifySeedBinding`](Self/verifySeedBinding(_:)), which is
    ///    also the entry point for callers that need the gate WITHOUT the
    ///    drain below.
    /// 2. **Drain** (in the background) any contact-crypto deferred while
    ///    the wallet was seedless — `platform_wallet_drain_pending_contact_crypto`.
    ///    The drain re-fetches + decrypts over the network, so it runs in a
    ///    detached task off the caller's thread. Scheduled only when the
    ///    signerless `platform_wallet_pending_contact_crypto_count` probe
    ///    reports queued work.
    ///
    /// Per the Swift-SDK FFI boundary rules, the mnemonic → seed conversion
    /// happens entirely inside the resolver vtable in Rust; Swift only
    /// checks the Keychain entry's existence (`hasMnemonic`) and never pulls
    /// the plaintext across.
    ///
    /// - Parameter wallet: the restored `ManagedPlatformWallet`.
    /// - Returns: `true` if the wallet's seed verified (drain scheduled when
    ///   the pending-ops probe reports queued work); `false` if no mnemonic
    ///   is stored for this wallet (a genuine watch-only wallet), without
    ///   throwing.
    /// - Throws: `PlatformWalletError` if the verify FFI fails (e.g. the
    ///   resolved seed does not bind — a mis-mapped Keychain slot).
    /// Whether a wallet has a Keychain seed at all, once the binding holds.
    public enum SeedBindingCheck: Sendable, Equatable {
        /// A mnemonic is stored for this wallet and it derives the wallet's
        /// persisted BIP44 account-0 xpub. Signing for this wallet is sound.
        case verified
        /// No mnemonic is stored — a genuine watch-only wallet, imported by
        /// xpub. Nothing to contradict and nothing that can sign.
        case watchOnly
    }

    /// Verify that the Keychain seed for `wallet` actually owns it — and do
    /// nothing else.
    ///
    /// This is step 1 of [`unlockWalletFromKeychain`](Self/unlockWalletFromKeychain(_:))
    /// on its own. It exists because that method is not a verification
    /// primitive: it also schedules a background drain of the deferred
    /// contact crypto. A caller that needs the gate and not the drain — one
    /// about to run its own mnemonic-derived work, such as
    /// [`startWalletSubsystems`](Self/startWalletSubsystems(wallet:budget:gapLimit:storage:))
    /// — would otherwise have to launch a competing drain to ask the
    /// question. Two drains over two snapshots duplicate the network and
    /// ECDH work and race each other's channel-broken and auto-accept
    /// writes, which is why the unlock path already refuses to stack them.
    ///
    /// Marker-cached exactly as the unlock is: the outcome is a pure function
    /// of (mnemonic, network) against a fixed persisted xpub, so a match
    /// costs a string comparison and never touches the Keychain. A rewritten
    /// mnemonic item changes its stamp and forces the full check again.
    ///
    /// Publishes `dashPayUnlockStatus[walletId].seedMismatch` from the
    /// result, so a caller may read it afterwards — but callers that must not
    /// race the publisher should use the return value, which is ordered with
    /// respect to the work it guards.
    ///
    /// - Returns: `.verified` when the stored seed binds, `.watchOnly` when
    ///   there is no stored mnemonic to bind.
    /// - Throws: `PlatformWalletError` when the seed does not bind (a
    ///   mis-mapped Keychain slot) or the verify FFI otherwise fails.
    @discardableResult
    public func verifySeedBinding(_ wallet: ManagedPlatformWallet) throws -> SeedBindingCheck {
        try verifySeedBinding(wallet, storage: WalletStorage())
    }

    /// [`verifySeedBinding`](Self/verifySeedBinding(_:)) against a specific
    /// `WalletStorage`.
    ///
    /// A caller that resolves the mnemonic from one store must be verified
    /// against that same store, or the check answers a question about a
    /// different Keychain than the one the work will read — approving one
    /// mnemonic while the derivation uses another. `startWalletSubsystems`
    /// takes a `storage` parameter for exactly this reason and passes it here.
    @discardableResult
    func verifySeedBinding(
        _ wallet: ManagedPlatformWallet,
        storage walletStorage: WalletStorage
    ) throws -> SeedBindingCheck {
        try ensureConfigured()
        return try verifySeedBindingAfterManagerCheck(wallet, storage: walletStorage)
    }

    private func verifySeedBindingAfterManagerCheck(
        _ wallet: ManagedPlatformWallet,
        storage walletStorage: WalletStorage
    ) throws -> SeedBindingCheck {
        let walletId = wallet.walletId
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(walletId.count)"
            )
        }

        // A genuine watch-only wallet (imported by xpub, never holding a
        // seed) has no Keychain mnemonic — stays watch-only. Existence-only
        // check; the plaintext is never materialized in Swift.
        guard walletStorage.hasMnemonic(for: walletId) else {
            // No mnemonic is no longer a mismatch: a wallet whose seed failed
            // to bind and whose Keychain item was then removed must not keep
            // publishing the banner for a seed that is no longer there.
            setDashPaySeedMismatch(walletId, false)
            return .watchOnly
        }

        let walletHandle = wallet.handle
        // Resolver-backed signer, over the SAME store the check above read and
        // the caller's work will read: the mnemonic is fetched from the
        // Keychain inside the resolver vtable Rust-side; no resident seed.
        let coreSigner = MnemonicResolver(storage: walletStorage)

        // Wrong-seed / wrong-wallet gate, marker-cached: the check is a pure
        // function of (mnemonic, network) against the wallet's persisted
        // account-0 xpub, so after one successful verify Rust hands back a
        // marker — the verified xpub bound to the mnemonic Keychain item's
        // identity stamp — that Swift persists on the wallet row. Later
        // launches pass both back and Rust skips the resolver entirely while
        // the marker still matches; any rewrite of the Keychain item changes
        // the stamp and forces the full check again, so a replaced mnemonic
        // can never coast on an old verification. Swift only loads/stores
        // the marker and reads the stamp; match-vs-verify is decided in
        // Rust. `withExtendedLifetime` keeps the resolver alive across the
        // synchronous FFI call (its vtable callback fires during it, when a
        // full verify runs). Throws if the resolved seed derives a different
        // BIP44 account-0 xpub than the wallet's persisted one.
        //
        // Publish the per-wallet `seedMismatch` from the verify result itself,
        // scoped to JUST this call: the verify FFI maps Rust `SeedMismatch` →
        // `.invalidParameter`, and scoping the catch here keeps the earlier
        // 32-byte `walletId` precondition (also `.invalidParameter`) from being
        // mistaken for a seed mismatch. Rethrow so the existing caller handling
        // (loadFromPersistor's log-and-continue) is unchanged.
        do {
            let storedMarker = persistenceHandler?.seedBindingMarker(walletId: walletId)
            // Attribute-only stamp of the Keychain items the seed is made of:
            // the mnemonic and, for a wallet that has one, the BIP-39
            // passphrase (secrets never materialized). Rust binds the marker
            // to it, so any rewrite of either item invalidates the cached
            // verification. `nil` (attributes unreadable) disables the cache
            // for this launch — Rust then always runs the full check and
            // hands back no marker.
            let keychainStamp = walletStorage.seedKeychainStamp(for: walletId)
            // Set only when a full verification ran and bound — the signal to
            // persist the fresh marker. Freed unconditionally below.
            var newMarkerPtr: UnsafeMutablePointer<CChar>? = nil
            defer {
                if let ptr = newMarkerPtr { platform_wallet_string_free(ptr) }
            }
            try withExtendedLifetime(coreSigner) {
                // Nested withCString over the two optional inputs; nil maps to
                // a null pointer (the FFI treats both as "absent").
                func callVerify(
                    _ markerPtr: UnsafePointer<CChar>?,
                    _ stampPtr: UnsafePointer<CChar>?
                ) -> PlatformWalletFFIResult {
                    platform_wallet_verify_seed_binds_to_wallet_cached(
                        walletHandle,
                        coreSigner.handle,
                        markerPtr,
                        stampPtr,
                        &newMarkerPtr
                    )
                }
                let result: PlatformWalletFFIResult
                switch (storedMarker, keychainStamp) {
                case let (marker?, stamp?):
                    result = marker.withCString { m in
                        stamp.withCString { s in callVerify(m, s) }
                    }
                case let (marker?, nil):
                    result = marker.withCString { m in callVerify(m, nil) }
                case let (nil, stamp?):
                    result = stamp.withCString { s in callVerify(nil, s) }
                case (nil, nil):
                    result = callVerify(nil, nil)
                }
                try result.check()
            }
            if let ptr = newMarkerPtr {
                persistenceHandler?.setSeedBindingMarker(
                    walletId: walletId,
                    marker: String(cString: ptr)
                )
                SDKLogger.event(
                    "seed_binding_verified",
                    category: .lifecycle,
                    fields: [
                        "marker_persisted": .boolean(true),
                        "wallet_reference": .reference(walletId),
                    ]
                )
            }
            setDashPaySeedMismatch(walletId, false)
        } catch let error as PlatformWalletError {
            if case .invalidParameter = error {
                setDashPaySeedMismatch(walletId, true)
            }
            throw error
        }

        return .verified
    }

    @discardableResult
    public func unlockWalletFromKeychain(_ wallet: ManagedPlatformWallet) throws -> Bool {
        try ensureConfigured()
        return try unlockWalletFromKeychainAfterManagerCheck(wallet)
    }

    /// Hand over the mnemonic of a loaded wallet for this process: the way a
    /// wallet whose mnemonic a host wallet keeps in its own store (nothing in
    /// the Keychain) gets it back after an app start. The phrase is held in
    /// memory (see "Host-held mnemonics" on `WalletStorage`) until
    /// [`lockWallet(walletId:)`], [`deleteWallet(walletId:)`] or this
    /// manager's [`shutdown()`], and the wallet is then unlocked as
    /// [`unlockWalletFromKeychain(_:)`] unlocks a stored one (the deferred
    /// contact-crypto drain runs in the background).
    ///
    /// The phrase is held only once Rust's seed-binding check has passed for
    /// it, run against a resolver that answers with this phrase alone, so no
    /// other call can read a phrase that has not passed. The phrase must
    /// reproduce the wallet's key material: the check derives the wallet's
    /// BIP44 account 0 from it, on the wallet's network, and compares. A
    /// phrase that does not throws `PlatformWalletError.invalidParameter`
    /// (Rust's `SeedMismatch`); text Rust cannot derive from throws Rust's
    /// error for that. Either way the refused phrase is not held; a mnemonic
    /// already held for the wallet stays ([`lockWallet(walletId:)`] drops
    /// it). A wallet without BIP44 account 0 (created with
    /// `createDefaultAccounts: false`) has nothing to check the phrase
    /// against and is always refused, so a host-held wallet needs it.
    ///
    /// Calling it for a wallet with a stored mnemonic is allowed: the held
    /// phrase is then the one read, from memory, until `lockWallet`; the
    /// Keychain item is untouched.
    ///
    /// Synchronous on the main actor: the checks below, Rust's check and the
    /// hold run in one turn, so neither a shutdown nor a `deleteWallet` can
    /// run between them.
    ///
    /// - Throws: `PlatformWalletError.invalidHandle` when the manager is not
    ///   configured or its shutdown has begun; `.invalidParameter` when
    ///   `wallet` is not a wallet this manager has loaded (one `deleteWallet`
    ///   removed, or another manager's) or the phrase is refused; and the
    ///   unlock's error when the unlock after the hold fails (the verified
    ///   phrase then stays held). `WalletStorageError.mnemonicNotFound` if
    ///   the held phrase is gone by the time the wallet is unlocked, which
    ///   only another thread forgetting it in between can cause.
    public func unlockWallet(_ wallet: ManagedPlatformWallet, mnemonic: String) throws {
        try unlockWallet(wallet, mnemonic: mnemonic, passphrase: nil)
    }

    /// [`unlockWallet(_:mnemonic:)`] for a wallet created with a BIP-39
    /// passphrase: the two are checked and held together. `nil` and `""` are
    /// no passphrase.
    public func unlockWallet(
        _ wallet: ManagedPlatformWallet,
        mnemonic: String,
        passphrase: String?
    ) throws {
        try ensureConfigured()
        // A held phrase belongs to this manager's session: none is held once
        // its shutdown has begun, so its sweep is the last word.
        guard !shutdownRequested else {
            throw PlatformWalletError.invalidHandle(
                "manager shutdown is in progress; unlockWallet rejected")
        }
        let walletId = wallet.walletId
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(walletId.count)"
            )
        }
        // Only a wallet this manager holds loaded: shutdown's sweep goes over
        // the loaded wallets, and `deleteWallet` unloads a wallet before it
        // forgets its phrase, so a phrase held for any other would outlive
        // both and be read by the next manager that loads the wallet.
        guard wallets[walletId] === wallet else {
            throw PlatformWalletError.invalidParameter(
                "wallet is not loaded by this manager; unlockWallet rejected")
        }
        let storage = heldMnemonicStorage
        let check = nativeSeedBindingCheckCall
        let walletHandle = wallet.handle
        let token = try storage.holdMnemonicOnceVerified(mnemonic, passphrase: passphrase, for: walletId) { candidate in
            // Uncached on purpose: the marker on the wallet row describes the
            // phrase read so far, not this one.
            let resolver = MnemonicResolver(storage: candidate)
            try withExtendedLifetime(resolver) {
                try check(walletHandle, resolver.handle).check()
            }
        }
        heldMnemonicTokens.withLock { $0[walletId] = token }
        // The phrase was held just above, in this same main-actor turn: this
        // method is synchronous and nothing between the hold and the unlock's
        // presence check suspends or calls back into a manager, so no
        // `lockWallet`, `deleteWallet` or shutdown sweep can run in between.
        // The unlock therefore finds it and reports `true`. `false` (watch-only)
        // would mean another thread forgot the phrase through the public
        // `WalletStorage.forgetHeldMnemonic(for:)` or `deleteMnemonic(for:)`;
        // say so instead of returning as if the wallet were unlocked.
        guard try unlockWalletFromKeychainAfterManagerCheck(wallet, storage: storage) else {
            throw WalletStorageError.mnemonicNotFound
        }
    }

    /// Wipe and drop the mnemonic held for `walletId` (from
    /// [`unlockWallet(_:mnemonic:)`] or `createWallet(holdMnemonic: true)`).
    /// The wallet stays loaded; calls that need its mnemonic then fail as for
    /// a wallet that has none, until the next `unlockWallet`. A stored
    /// mnemonic is untouched, so a wallet whose mnemonic is in the Keychain
    /// keeps signing. A call already reading the phrase finishes with its
    /// copy. The held phrase is per process and wallet id, so this locks the
    /// wallet for every manager that has loaded it.
    ///
    /// The key exchange wrapping key Rust holds for a wallet this manager has
    /// loaded is dropped too, so the next key exchange sync or send asks the
    /// secure store for it again. A wallet this manager has not loaded holds
    /// none here.
    ///
    /// - Returns: whether a mnemonic was held.
    @discardableResult
    public func lockWallet(walletId: Data) -> Bool {
        if let wallet = wallets[walletId] {
            // Fails only for a handle Rust no longer knows, which holds no key.
            _ = nativeForgetKeyExchangeWrappingKeyCall(wallet.handle)
        }
        return forgetHeldMnemonic(for: walletId)
    }

    private func holdWalletMnemonic(_ mnemonic: String, passphrase: String?, for walletId: Data) {
        let token = heldMnemonicStorage.holdMnemonic(mnemonic, passphrase: passphrase ?? "", for: walletId)
        heldMnemonicTokens.withLock { $0[walletId] = token }
    }

    @discardableResult
    private func forgetHeldMnemonic(for walletId: Data) -> Bool {
        heldMnemonicTokens.withLock { _ = $0.removeValue(forKey: walletId) }
        return heldMnemonicStorage.forgetHeldMnemonic(for: walletId)
    }

    /// Forgets the held mnemonic of every wallet this manager has loaded, as
    /// `shutdown()` does. Stored mnemonics, and phrases held for wallets this
    /// manager has not loaded, stay.
    ///
    /// Held phrases are per process and wallet id, shared by every manager
    /// that loads the wallet, so this forgets them for those managers too;
    /// they need `unlockWallet` again. No reference count: a wallet id is
    /// tied to its network and a host runs one manager per network.
    func forgetHeldMnemonicsOfLoadedWallets() {
        for walletId in wallets.keys {
            forgetHeldMnemonic(for: walletId)
        }
    }

    private func unlockWalletFromKeychainAfterManagerCheck(
        _ wallet: ManagedPlatformWallet,
        storage: WalletStorage = WalletStorage()
    ) throws -> Bool {
        // Step 1 in full, side-effect-free. A watch-only wallet has nothing
        // to unlock and nothing to drain for.
        guard try verifySeedBindingAfterManagerCheck(wallet, storage: storage) == .verified else {
            return false
        }

        let walletId = wallet.walletId
        let walletHandle = wallet.handle
        // Resolver-backed signer for the drain: the mnemonic is fetched from
        // the Keychain (or held memory) inside the resolver vtable Rust-side,
        // from the store the check above read; no resident seed.
        let coreSigner = MnemonicResolver(storage: storage)

        // Heal pre-breadcrumb identity keys so they sign via the resolver
        // (derive-sign-destroy) rather than the stored scalar. Idempotent and
        // Keychain-sourced; runs once the seed is confirmed present for this
        // wallet, which is exactly when its identity keys become signable.
        // Fire-and-forget off the main actor — signing falls back to the stored
        // scalar until this heals, so it never needs to block unlock.
        persistenceHandler?.scheduleBackfillIdentityKeyBreadcrumbs(walletId: walletId)

        // Only schedule the background drain when the signerless probe
        // reports queued work. This is the TOTAL drainable count — every op
        // kind, including the ContactInfoDecrypt refreshes that the
        // user-facing banner count excludes — because the unlock drain is
        // the launch-time application point for cross-device contact
        // metadata; gating on the filtered count would strand
        // ContactInfoDecrypt-only queues until some other signer-present
        // action ran a drain. On a probe failure fall through and schedule
        // the drain (old behavior): it is always safe to run.
        var pendingOps: UInt32 = 0
        let countResult = platform_wallet_drainable_contact_crypto_count(
            walletHandle, &pendingOps
        )
        if PlatformWalletResultCode(ffi: countResult.code) == .success && pendingOps == 0 {
            SDKLogger.event(
                "contact_crypto_drain_skipped",
                category: .lifecycle,
                severity: .debug,
                fields: [
                    "reason": .publicText("empty_queue"),
                    "wallet_reference": .reference(walletId),
                ]
            )
            return true
        }
        SDKLogger.event(
            "contact_crypto_drain_scheduled",
            category: .lifecycle,
            fields: [
                "pending_count": .unsignedInteger(UInt64(pendingOps)),
                "wallet_reference": .reference(walletId),
            ]
        )

        // Don't stack a second drain on an in-flight one: a banner Unlock tap
        // (or a second unlock) while a drain runs would duplicate the network
        // re-fetch + ECDH work and race the channel-broken writes. The banner
        // also disables Unlock while `draining`, but guard here too.
        if dashPayUnlockStatus[walletId]?.draining == true {
            return true
        }
        setDashPayDraining(walletId, true)

        // Identity document signer for the DIP-15 auto-accept pass (which sends
        // the reciprocal contact request). Nil when no SwiftData container is
        // configured → the drain runs provider-only (account build / contactInfo)
        // and skips auto-accept. `KeychainSigner` is `@unchecked Sendable`;
        // captured (with the resolver) in the detached task below.
        let identitySigner = self.autoAcceptIdentitySigner(for: wallet)

        // Drain deferred contact-crypto in the background — it re-fetches and
        // decrypts over the network, so it must not block the caller. The
        // detached task retains `coreSigner` (+ the identity signer), keeping
        // them alive for the drain's vtable callbacks. It captures the raw
        // `walletHandle` (a `UInt64`), not the `ManagedPlatformWallet`: if the
        // wallet is destroyed before the drain runs, `with_item` Rust-side simply
        // misses the handle and the drain no-ops (NotFound) — no use-after-free.
        // Fire-and-forget: a failure here is not fatal (the next signer-present
        // DashPay action re-attempts the drain via its own provider), but it is
        // no longer swallowed silently — the failure lands on `lastError` and
        // the `draining` flag is cleared, both on the main actor.
        Task.detached(priority: .utility) { [weak self] in
            var drained: UInt32 = 0
            let result = withExtendedLifetime((coreSigner, identitySigner)) {
                platform_wallet_drain_pending_contact_crypto(
                    walletHandle,
                    identitySigner?.handle,
                    coreSigner.handle,
                    &drained
                )
            }
            let drainError: Error? = {
                do { try result.check(); return nil } catch { return error }
            }()
            // Hop to the main actor via a direct call, not a `MainActor.run`
            // closure: capturing the task-isolated `self` into a main-actor
            // closure is what Swift 6 region isolation rejects. `self` is
            // `@MainActor` (Sendable) and the locally-built `drainError` /
            // `drained` are region-transferable, so the call is race-free.
            await self?.finishContactCryptoDrain(
                walletId: walletId, drained: drained, drainError: drainError)
        }
        return true
    }

    /// Main-actor tail of the deferred contact-crypto drain: clears the
    /// `draining` flag and surfaces any failure on `lastError`. Split out of
    /// the `Task.detached` body so it hops back via a direct `@MainActor`
    /// call instead of capturing `self` into a `MainActor.run` closure.
    @MainActor
    private func finishContactCryptoDrain(
        walletId: Data, drained: UInt32, drainError: Error?
    ) {
        setDashPayDraining(walletId, false)
        if let drainError {
            lastError = drainError
            SDKLogger.event(
                "contact_crypto_drain_failed",
                category: .lifecycle,
                severity: .warning,
                fields: ["wallet_reference": .reference(walletId)],
                error: drainError
            )
        } else if drained > 0 {
            // `drained` counts cleared queue entries — both completed
            // and permanently-failed (channel-broken) ops — so report
            // it neutrally rather than implying all succeeded.
            SDKLogger.event(
                "contact_crypto_drain_completed",
                category: .lifecycle,
                fields: [
                    "processed_count": .unsignedInteger(UInt64(drained)),
                    "wallet_reference": .reference(walletId),
                ]
            )
        }
    }

    /// For every persisted asset lock at `statusRaw < 2` (Built /
    /// Broadcast), kick off a background `Task` that drives
    /// `asset_lock_manager_catch_up_blocking` to completion or
    /// timeout. Fire-and-forget — the proof reaches the UI via the
    /// `AssetLockChangeSet` that the catch-up call queues internally.
    ///
    /// Called from `loadFromPersistor` after every wallet is
    /// inserted. App-foreground / network-reconnect callers can
    /// invoke this directly to retry whatever was still pending.
    ///
    /// Safe to call before SPV is up, and hosts must not add a
    /// readiness gate of their own here. Load runs before
    /// `platform_wallet_manager_start_spv`, so a lock still at
    /// `Built` would otherwise take a never-sent rejection and — with
    /// nothing rescheduling the catch-up — stay stranded for the
    /// session. Rust's `resume_asset_lock` gives the SPV transport a
    /// bounded chance to come up before it broadcasts. Gating here
    /// would delay the locks that need no broadcast at all, and a gate
    /// that waited on the same thread pool the host needs to *reach* the
    /// async `startSpv(config:)` would delay the transport it is waiting
    /// for.
    public func catchUpStuckAssetLocks(wallets: [ManagedPlatformWallet]) {
        guard let persistenceHandler = persistenceHandler else { return }
        for wallet in wallets {
            let walletId = wallet.walletId
            let locks: [PlatformWalletPersistenceHandler.AssetLockEntrySnapshot]
            do {
                locks = try persistenceHandler.loadCachedAssetLocks(walletId: walletId)
            } catch {
                self.lastError = error
                continue
            }
            let pending = locks.filter { $0.statusRaw < 2 }
            if pending.isEmpty { continue }

            // Snapshot the asset-lock manager wrapper ON the main
            // actor (where `wallet` lives), then hand the wrapper
            // itself — not just its bare `Handle` — to the detached
            // tasks. Each task's capture is a retain on the wrapper,
            // so `deinit` (which calls `asset_lock_manager_destroy`
            // and invalidates the FFI handle) can't fire until the
            // last in-flight catch-up task drops its retain. That
            // closes the lifetime race where a follow-up
            // `catchUpStuckAssetLocks` call (e.g. on
            // app-foreground / network-reconnect) used to destroy
            // the previous batch's handles mid-FFI-call.
            //
            // `ManagedAssetLockManager` is `@unchecked Sendable`
            // (immutable `let handle`, no shared mutable state, deinit
            // runs exactly once via ARC), so capturing it across
            // task boundaries is safe.
            let assetLockManager: ManagedAssetLockManager
            do {
                assetLockManager = try wallet.assetLockManager()
            } catch {
                self.lastError = error
                continue
            }

            // Cap concurrency to avoid saturating iOS's cooperative
            // thread pool. Each catch-up `block_on` parks a worker
            // thread for up to 300s; N stuck locks at launch (after a
            // multi-identity registration interrupted by an app kill)
            // would otherwise spawn N parallel parked threads,
            // starving every other `Task` in the app (UI updates,
            // SwiftData writes, network calls).
            //
            // `MAX_CONCURRENT_CATCH_UPS = 4` is conservative for a
            // 4-8 worker pool typical on iPhones. The real bottleneck
            // is per-lock SPV chainlock arrival, not the catch-up
            // throughput — running 4 in parallel vs 50 changes nothing
            // about how fast each individual lock resolves.
            let outpoints: [(txid: Data, vout: UInt32)] = pending.compactMap {
                PlatformWalletManager.decodeOutPointForCatchUp($0.outPointHex)
            }
            guard !outpoints.isEmpty else { continue }
            // A `@MainActor` closure is the only piece of `self` the
            // detached task needs: it hops back to the main actor to
            // publish, and capturing it (rather than `self`) keeps the
            // task's captures Sendable under strict concurrency.
            let publishConflict: @MainActor @Sendable (PlatformWalletError) -> Void = {
                [weak self] verdict in
                self?.lastError = verdict
            }
            Task.detached(priority: .background) {
                await withTaskGroup(of: CatchUpFailure?.self) { group in
                    let maxConcurrent = 4
                    var nextIndex = 0
                    var published = false
                    // The failure to publish once the batch has drained,
                    // if none was published on arrival.
                    var heldBack: CatchUpFailure?
                    // Seed the group with up to `maxConcurrent` tasks.
                    // Each `group.addTask` closure captures
                    // `assetLockManager` — that retain keeps the
                    // wrapper alive for the duration of the FFI call,
                    // independently of the outer detached task and
                    // independently of any future
                    // `catchUpStuckAssetLocks` invocation.
                    while nextIndex < outpoints.count && nextIndex < maxConcurrent {
                        let (txid, vout) = outpoints[nextIndex]
                        group.addTask {
                            Self.runCatchUp(assetLockManager: assetLockManager, txid: txid, vout: vout)
                        }
                        nextIndex += 1
                    }
                    // As each finishes, queue the next pending entry and
                    // report its failure the way the wallet says to
                    // (`AssetLockCatchUpReportFFI`); this loop only
                    // schedules and publishes. `lastError` is the
                    // manager's one public error surface.
                    //
                    // Rust marks a double-spend verdict "at once": a
                    // sibling catch-up can legitimately sit in its proof
                    // wait, and the host must not wait on that drain to
                    // learn a lock is stuck. The verdict arrives at the
                    // END of its own lock's bounded wait, not ahead of it:
                    // Rust deliberately does not refuse a resume on a
                    // conflict sighting, because the sighting can be a
                    // restored block record that no live event will ever
                    // retract, and refusing would strand a lock that is
                    // free to confirm. The wait it runs under is capped
                    // below this call's 300s ceiling for exactly that case.
                    //
                    // Every other failure is held back and one is
                    // published once the batch has drained, only if no
                    // verdict was: the one Rust ranks first (the input-cap
                    // refusal ahead of any other), the earliest on a tie.
                    while let outcome = await group.next() {
                        if let failure = outcome {
                            if failure.report == ASSET_LOCK_CATCH_UP_REPORT_FFI_AT_ONCE.rawValue {
                                if !published {
                                    published = true
                                    await publishConflict(failure.error)
                                }
                            } else if failure.report < heldBack?.report ?? .max {
                                heldBack = failure
                            }
                        }
                        if nextIndex < outpoints.count {
                            let (txid, vout) = outpoints[nextIndex]
                            group.addTask {
                                Self.runCatchUp(assetLockManager: assetLockManager, txid: txid, vout: vout)
                            }
                            nextIndex += 1
                        }
                    }
                    if !published, let heldBack {
                        await publishConflict(heldBack.error)
                    }
                }
            }
        }
    }

    /// A catch-up failure the host reports, with Rust's report class for it:
    /// the raw value of an `AssetLockCatchUpReportFFI` other than "not
    /// reported". Lower values are published first.
    struct CatchUpFailure: @unchecked Sendable {
        let report: UInt32
        let error: PlatformWalletError
    }

    /// Single catch-up invocation body. Extracted from the inline
    /// `Task.detached` so the `withTaskGroup` coordinator can call it
    /// directly. The `assetLockManager` parameter is captured by each
    /// task closure — the task's retain on the wrapper guarantees the
    /// FFI handle (read via `assetLockManager.handle`) stays valid
    /// for the entire `asset_lock_manager_catch_up_blocking` call,
    /// even if a follow-up `catchUpStuckAssetLocks` invocation
    /// replaces the manager-wide reference midway through.
    ///
    /// `nonisolated` because `PlatformWalletManager` is
    /// `@MainActor`-isolated by default and the detached task body
    /// runs off the main actor — the FFI call is synchronous and
    /// reads no `PlatformWalletManager` state.
    /// Returns the failure to report, or `nil` when there is none (see
    /// `catchUpFailure`).
    nonisolated private static func runCatchUp(assetLockManager: ManagedAssetLockManager, txid: Data, vout: UInt32) -> CatchUpFailure? {
        // Build the txid tuple inline so the Task body captures only
        // Sendable values.
        var txidTuple: FFIByteTuple32 =
            (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
             0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
        txid.withUnsafeBytes { buf in
            withUnsafeMutableBytes(of: &txidTuple) { dst in
                dst.copyBytes(from: buf.prefix(32))
            }
        }
        // Five-minute ceiling matches the `wait_for_proof` deadline
        // the production resume path uses. Wrapping the raw struct in
        // `PlatformWalletResult` frees the Rust-owned message when the
        // wrapper deinits — the raw struct must never be dropped bare.
        // Rust fills in how this result is reported; the value set here is
        // never read back unless Rust left it untouched.
        var report = ASSET_LOCK_CATCH_UP_REPORT_FFI_AFTER_PASS_LAST
        let result = PlatformWalletResult(
            asset_lock_manager_catch_up_blocking(
                assetLockManager.handle, &txidTuple, vout, 300, &report
            )
        )
        return catchUpFailure(of: result, report: report, txid: txid, vout: vout)
    }

    /// The failure a finished catch-up reports to the host, or `nil` when
    /// there is nothing to report.
    ///
    /// The wallet decides both whether a result is reported and in which
    /// order, and the catch-up call hands that over as `report`; this
    /// function reads it and builds the error. The wallet reports nothing
    /// for a success and for the ordinary catch-up that ends with the lock
    /// still waiting for its proof (SPV has not reached the funding block,
    /// the chain lock has not fired): that lock stays tracked and the next
    /// catch-up resumes it. It reports the double-spend verdicts, the
    /// input-cap refusal, and a lock that could not be sent again after the
    /// restart.
    ///
    /// `errorInvalidHandle` is additionally logged: each task retains its
    /// own `assetLockManager` wrapper, so an invalid handle is a programmer
    /// error an operator running without `tracing` capture should still see.
    nonisolated static func catchUpFailure(
        of result: PlatformWalletResult,
        report: AssetLockCatchUpReportFFI,
        txid: Data,
        vout: UInt32
    ) -> CatchUpFailure? {
        if report == ASSET_LOCK_CATCH_UP_REPORT_FFI_NOT_REPORTED {
            return nil
        }
        if result.code == .errorInvalidHandle {
            NSLog(
                "[catch-up] asset_lock_manager_catch_up_blocking returned errorInvalidHandle for outpoint %@:%u — handle invalid despite task-owned wrapper retain",
                txid.map { String(format: "%02x", $0) }.joined(),
                vout
            )
        }
        return CatchUpFailure(report: report.rawValue, error: PlatformWalletError(result: result))
    }

    /// Parse `<txid_hex (display order)>:<vout>` into the wire-order
    /// 32-byte `txid` + `vout` pair the FFI expects. Internal to
    /// `catchUpStuckAssetLocks`; mirrors the Swift-side
    /// `decodeOutPointHex` helper without taking a dependency on the
    /// private one in the persistence handler.
    private static func decodeOutPointForCatchUp(
        _ hex: String
    ) -> (txid: Data, vout: UInt32)? {
        let parts = hex.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        let txidHex = String(parts[0])
        guard let vout = UInt32(parts[1]) else { return nil }
        guard txidHex.count == 64 else { return nil }
        var txid = Data(capacity: 32)
        var idx = txidHex.startIndex
        for _ in 0..<32 {
            let end = txidHex.index(idx, offsetBy: 2)
            guard let byte = UInt8(txidHex[idx..<end], radix: 16) else { return nil }
            txid.append(byte)
            idx = end
        }
        // outPointHex is display-order; the FFI expects wire-order
        // (the same orientation `PersistentTransaction.txid` is
        // stored in).
        return (txid: Data(txid.reversed()), vout: vout)
    }

    // MARK: - Wallet deletion

    /// Fully wipe a wallet's Rust, SwiftData, and Keychain footprint.
    ///
    /// The Keychain footprint includes the key exchange wrapping key that
    /// `KeychainKeyExchangeWrappingKeyStorage` keeps. One a host keeps in a
    /// `KeyExchangeWrappingKeyStorage` of its own is the host's to delete.
    ///
    /// Requires the manager to have been `configure`d with a
    /// `ModelContainer` — the per-identity Keychain sweep needs the
    /// wallet's identity ids, which only the persistence handler can
    /// resolve. The no-persistence configuration mode is rejected
    /// here rather than silently leaving identity key material behind.
    ///
    /// The wallet is removed in Rust before the Keychain is swept, so no
    /// new identity key of this wallet lands in the Keychain after the
    /// sweep: the removal waits for a key-storing loop
    /// (`ManagedPlatformWallet.prePersistIdentityKeysForRegistration`,
    /// `provisionNewIdentity`) that already started, and one that starts
    /// after it stores nothing.
    ///
    /// A stored wallet this manager cannot show is its own network's is
    /// refused before anything is deleted: a wallet id belongs to one
    /// network, and the Keychain sweep and the wallet-keyed rows go by the id
    /// alone, so they would delete that network's wallet. The refusal is
    /// `PlatformWalletError.invalidParameter` when the row names another
    /// network or records none (delete it with the manager of its own
    /// network), and `.invalidHandle` when this manager was configured
    /// without a network. It is `.invalidHandle` too while an async
    /// `createWallet` runs on any manager of the process; try again once it
    /// has finished.
    ///
    /// Deleting an already-removed wallet succeeds unless an
    /// operation fails. A wallet with no stored row is not refused, so the
    /// retry of an interrupted deletion still succeeds.
    public func deleteWallet(walletId: Data) throws {
        // Same synchronous-admission gate as the sync creates and load: a
        // deletion interleaved with an in-flight async restore could remove
        // the native registration between the restore's snapshot read and
        // its publication (or wipe SwiftData/Keychain that the loader then
        // re-inserts), violating this method's full-wipe semantics.
        try ensureSyncNativeOpAllowed("deleteWallet")
        // The same for an async create on any other manager: it writes its
        // wallet's rows off the main actor, and the ownership check below
        // must not read the store between those writes and act on it after.
        guard Self.walletCreatesInFlight == 0 else {
            throw PlatformWalletError.invalidHandle(
                "a wallet create is in flight on a manager of this process; deleteWallet rejected")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(walletId.count)"
            )
        }
        guard let persistenceHandler = persistenceHandler else {
            throw PlatformWalletError.invalidHandle(
                "deleteWallet requires a persistence handler — configure the manager with a ModelContainer"
            )
        }

        // Nothing is deleted for a stored wallet this manager cannot show is
        // its own network's. Only a missing row passes without a network: a
        // wallet already gone, or the retry of an interrupted deletion. From
        // here to the end this method does not suspend, and no async create
        // runs (checked above), so no manager stores this id's first row
        // between this read and the deletions below.
        let stored = try persistenceHandler.storedWalletNetwork(walletId: walletId)
        if stored != .noRow {
            guard let managerNetwork = persistenceHandler.network else {
                throw PlatformWalletError.invalidHandle(
                    "deleteWallet cannot tell a stored wallet's network on a manager configured "
                        + "without a network; configure the manager with its network"
                )
            }
            guard case .recorded(let storedNetworkRaw) = stored else {
                throw PlatformWalletError.invalidParameter(
                    "walletId names a stored wallet whose network is not recorded, so this "
                        + "\(managerNetwork.networkName) manager cannot tell it is its own; nothing was deleted"
                )
            }
            guard storedNetworkRaw == managerNetwork.rawValue else {
                let storedName = Network(rawValue: storedNetworkRaw)?.networkName
                    ?? "network \(storedNetworkRaw)"
                throw PlatformWalletError.invalidParameter(
                    "walletId names a wallet of \(storedName), not of this \(managerNetwork.networkName) "
                        + "manager; delete it with that network's manager"
                )
            }
        }

        // Snapshot cleanup must succeed before deleting keys or live rows.
        try persistenceHandler.deleteCompletedMigrationSnapshots()

        let identityIds = try persistenceHandler.identityIdsForWallet(walletId: walletId)

        // Remove the wallet in Rust BEFORE the Keychain sweep. A new
        // identity's keys reach the Keychain through the persister callback
        // only while Rust still holds the wallet, under the wallet's
        // lifecycle gate: the removal waits for a key-storing loop that has
        // already started to finish, and a loop that starts after it stores
        // nothing. So once this returns, no key of the wallet can be written
        // after the sweep below. The removal is idempotent, so a retry after
        // a failed sweep passes it again.
        let removeWallet = nativeRemoveWalletCall
        try walletId.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: FFIByteTuple32.self) else {
                throw PlatformWalletError.nullPointer(
                    "wallet_id buffer base address was nil"
                )
            }
            try removeWallet(handle, base).check()
        }

        wallets.removeValue(forKey: walletId)
        // A held phrase belongs to the loaded wallet, which is gone; the
        // deletion below derives nothing, so even its retry does not need it.
        // Forgotten here, with nothing that can throw between the removal and
        // this line: shutdown's sweep goes over the loaded wallets only, so a
        // phrase left behind by a step below that throws would outlive the
        // manager. A removal that throws leaves the wallet loaded, and the
        // sweep still finds it. A stored mnemonic is deleted at the end, as
        // before.
        forgetHeldMnemonic(for: walletId)
        // Drop the needs-unlock banner state immediately so a re-created wallet
        // with the same deterministic id doesn't inherit a stale banner (the
        // poller would also prune it, but not until the next tick).
        dashPayUnlockStatus.removeValue(forKey: walletId)
        // A store reconcile in flight for any wallet stops between pages:
        // its next step would read rows `deleteWalletData` is about to
        // remove. Coarse on purpose — the cadence re-runs the others. The
        // engine forgot this wallet's cadence when it removed the wallet.
        coreTxoReconcileEpoch.bump()

        // Wipe Keychain BEFORE the SwiftData identity deletion runs.
        // Order matters for retry-safety: if `deleteWalletData`
        // commits identity rows and then throws partway, a retry
        // would see `identityIdsForWallet == []` and the
        // `deleteAllKeychainItems(forIdentityId:)` sweep below
        // could no longer find the keys to purge. Doing the
        // keychain side first leaves at worst stale SwiftData
        // rows on a retry; repeating the wipe is harmless, and
        // every keychain call here is idempotent (no-op on "not
        // found"). Mnemonic / metadata stay in `WalletStorage`
        // for now so a retry can still derive any missed key.
        let keychain = walletDeletionKeychain
        try WalletDeletionIncomplete.wrap(.keys) {
            for identityId in identityIds {
                try keychain.deleteAllKeychainItems(forIdentityId: identityId)
            }
            try keychain.deleteAllIdentityPrivateKeys(forWalletId: walletId)
            // The key exchange wrapping key the default `KeyExchangeSecretStore`
            // keeps for this wallet. A host that gave the store a storage of its
            // own deletes the key there itself.
            try walletDeletionWrappingKeyStorage.deleteWrappingKey(walletId: walletId)
        }

        try WalletDeletionIncomplete.wrap(.storedData) {
            try persistenceHandler.deleteWalletData(walletId: walletId)
        }

        // The mnemonic + metadata blobs in the Keychain are keyed by
        // `walletId`. With network-scoped wallet ids the same mnemonic
        // maps to a DIFFERENT id per network, so a given id is owned by
        // exactly one network's wallet and carries its own mnemonic
        // copy — purging it can't orphan a sibling network (those live
        // under their own distinct ids). The `walletRowCountAcrossNetworks
        // == 0` check is therefore expected to be true right after
        // `deleteWalletData` removes this id's lone row; it is retained
        // as a defensive guard (and to stay correct should the id model
        // ever change) so we never delete the phrase while any row for
        // this exact id still exists.
        try WalletDeletionIncomplete.wrap(.recoveryPhrase) {
            let remaining = try persistenceHandler.walletRowCountAcrossNetworks(walletId: walletId)
            if remaining == 0 {
                let storage = walletDeletionStorage
                // Delete metadata first so the mnemonic remains available for
                // retry. The BIP-39 passphrase goes before the mnemonic: if the
                // mnemonic's delete then fails, what is left is a flagged
                // mnemonic without its passphrase, which resolves to an error
                // rather than to the keys of the wallet without one.
                try storage.deleteMetadata(for: walletId)
                try storage.deletePassphrase(for: walletId)
                try storage.deleteMnemonic(for: walletId)
            }
        }
    }

    // MARK: - Per-wallet lookup

    /// Return the managed wallet with the given 32-byte id, or `nil`
    /// if it is not loaded.
    ///
    /// The Rust manager can hold multiple wallets at once (BLAST
    /// sync operates on all of them); UI surfaces that act against a
    /// specific wallet should route through this lookup rather than
    /// assuming a single active wallet exists.
    public func wallet(for walletId: Data) -> ManagedPlatformWallet? {
        wallets[walletId]
    }

    /// Convenience for bootstrap / single-wallet UI surfaces: an
    /// arbitrary-but-deterministic wallet from the managed set
    /// (sorted by walletId). Returns `nil` when no wallets are
    /// loaded.
    public var firstWallet: ManagedPlatformWallet? {
        guard !wallets.isEmpty else { return nil }
        let key = wallets.keys.min(by: { $0.lexicographicallyPrecedes($1) })
        return key.flatMap { wallets[$0] }
    }

    // MARK: - DashPay needs-unlock signal

    /// Count of deferred **account-build** contact-crypto ops queued for the
    /// wallet (the contacts waiting for a signer unlock to finish payment-account
    /// setup). Thin bridge over `platform_wallet_pending_contact_crypto_count`;
    /// the Rust side decides what counts (account-build ops only). Signerless,
    /// but NOT free: the read parks the caller behind the wallet-manager lock,
    /// which is why the progress poller runs it on [`pollQueue`].
    public func pendingAccountBuildCount(for walletId: Data) throws -> UInt32 {
        guard let wallet = wallets[walletId] else {
            throw PlatformWalletError.invalidParameter("unknown wallet")
        }
        return try Self.readPendingAccountBuildCount(wallet.handle)
    }

    /// The blocking native read behind [`pendingAccountBuildCount(for:)`],
    /// on the WALLET handle. Parks the calling thread: the Rust side
    /// `block_on`s a `wallet_manager.read()` that waits behind any writer.
    nonisolated static func readPendingAccountBuildCount(_ walletHandle: Handle) throws -> UInt32 {
        var count: UInt32 = 0
        try platform_wallet_pending_contact_crypto_count(walletHandle, &count).check()
        return count
    }

    /// Update `seedMismatch` for a wallet, gated on change to avoid needless
    /// `@Published` churn.
    private func setDashPaySeedMismatch(_ walletId: Data, _ value: Bool) {
        var status = dashPayUnlockStatus[walletId] ?? .init()
        guard status.seedMismatch != value else { return }
        status.seedMismatch = value
        dashPayUnlockStatus[walletId] = status
    }

    /// Update `draining` for a wallet, gated on change.
    private func setDashPayDraining(_ walletId: Data, _ value: Bool) {
        var status = dashPayUnlockStatus[walletId] ?? .init()
        guard status.draining != value else { return }
        status.draining = value
        dashPayUnlockStatus[walletId] = status
    }

    // MARK: - Xpub rendering

    /// Render a bincode-encoded per-account `ExtendedPubKey` (as
    /// stored on `PersistentAccount.accountExtendedPubKeyBytes`) as a
    /// BIP32 base58check string. The encoded key carries its own
    /// network, so `xpub…`/`tpub…` is produced automatically.
    ///
    /// Returns `nil` if the bytes are empty or the decode fails.
    public nonisolated static func accountExtendedPubKeyString(bytes: Data) -> String? {
        guard !bytes.isEmpty else { return nil }
        var outPtr: UnsafeMutablePointer<CChar>? = nil
        do {
            try bytes.withUnsafeBytes { raw in
                guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                    throw PlatformWalletError.nullPointer(
                        "xpub bytes buffer base address was nil"
                    )
                }
                try platform_wallet_account_xpub_to_string(
                    base,
                    UInt(bytes.count),
                    &outPtr
                ).check()
            }
        } catch {
            return nil
        }
        guard let cStr = outPtr else {
            return nil
        }
        let str = String(cString: cStr)
        platform_wallet_free_string(cStr)
        return str
    }

    // MARK: - Per-account balances

    /// Per-account balance snapshot read from Rust's in-memory state.
    ///
    /// `keysUsed` / `keysTotal` are the number of derived addresses
    /// across every pool on the account, with `keysUsed` further
    /// filtered by `AddressInfo.used`. The fields are populated for
    /// both funds and keys variants — the explorer surfaces them as
    /// the headline number on keys-only rows where balance is zero by
    /// construction.
    public struct AccountBalance {
        public let typeTag: UInt8
        public let standardTag: UInt8
        public let index: UInt32
        public let registrationIndex: UInt32
        public let keyClass: UInt32
        public let userIdentityId: Data
        public let friendIdentityId: Data
        public let confirmed: UInt64
        public let unconfirmed: UInt64
        public let immature: UInt64
        public let locked: UInt64
        public let keysUsed: UInt32
        public let keysTotal: UInt32
    }

    /// Query per-account balances directly from the Rust-side
    /// `WalletManager`'s in-memory state. No disk I/O — reads the
    /// live `ManagedCoreAccount.balance` values maintained during SPV
    /// processing.
    public func accountBalances(for walletId: Data) -> [AccountBalance] {
        guard isConfigured, handle != NULL_HANDLE, walletId.count == 32 else {
            return []
        }

        var outEntries: UnsafePointer<AccountBalanceEntryFFI>?
        var outCount: UInt = 0

        let ffiResult = walletId.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            return platform_wallet_manager_get_account_balances(
                handle,
                base,
                &outEntries,
                &outCount
            )
        }

        let result = PlatformWalletResult(ffiResult)


        guard result.isSuccess else {
            self.lastError = PlatformWalletError(result: result)
            return []
        }

        guard let entries = outEntries, outCount > 0 else {
            return []
        }

        defer {
            platform_wallet_manager_free_account_balances(
                UnsafeMutablePointer(mutating: entries),
                outCount
            )
        }

        return (0..<Int(outCount)).map { i in
            var entry = entries[i]
            let uid = withUnsafeBytes(of: &entry.user_identity_id) { Data($0) }
            let fid = withUnsafeBytes(of: &entry.friend_identity_id) { Data($0) }
            return AccountBalance(
                typeTag: entry.type_tag,
                standardTag: entry.standard_tag,
                index: entry.index,
                registrationIndex: entry.registration_index,
                keyClass: entry.key_class,
                userIdentityId: uid,
                friendIdentityId: fid,
                confirmed: entry.confirmed,
                unconfirmed: entry.unconfirmed,
                immature: entry.immature,
                locked: entry.locked,
                keysUsed: entry.keys_used,
                keysTotal: entry.keys_total
            )
        }
    }

    // MARK: - Internals

    /// `internal` so the extensions in sibling files gate on the same check
    /// rather than re-implementing it.
    func ensureConfigured() throws {
        if !isConfigured || handle == NULL_HANDLE {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
    }

    /// Starts the two polling loops. Cancelled by [`shutdown()`] — as soon
    /// as it is decided, before the handle is taken — and by `deinit`.
    ///
    /// They are independent on purpose. The manager-level reads take
    /// milliseconds; the per-wallet needs-unlock read parks behind a
    /// wallet-manager writer for as long as a slow host persistence round
    /// holds it (89–358 s measured). Run in one loop, that park would stop
    /// the manager-level updates for its whole duration — the frozen sync
    /// indicator this change removes — so each stage has its own task and
    /// its own serial queue.
    ///
    /// Both capture their inputs on the main actor (the handle, the wallets
    /// to read, and a [`PlatformWalletPollBaseline`] of the published
    /// values), run the reads on their queue (which park the calling
    /// thread — see [`pollQueue`]), then publish back on the main actor.
    /// Each loop is sequential in itself: a slow tick delays that loop's
    /// next tick rather than overlapping it.
    ///
    /// Ordering against `shutdown()`: both tasks are cancelled before the
    /// handle is taken, [`beginPollTick`] returns `nil` once it is gone, and
    /// [`pollEpoch`] stops work already on a queue from issuing further
    /// reads, so at most the one read already in flight per queue overlaps
    /// `destroy`. Its snapshot is dropped by the handle re-check when it
    /// publishes.
    ///
    /// Ordering against deliberate mirror changes (`stopSpv`,
    /// `resetPlatformAddressPublishedMirror`, …) is the baseline's job — see
    /// its doc.
    ///
    /// `@Published` assignments are gated on inequality so that identical
    /// snapshots don't trigger SwiftUI re-evaluation. A naive 1 Hz reassignment
    /// of a non-Equatable struct caused every observer (sync screens, memory
    /// explorer, global indicator) to re-evaluate every second, accreting
    /// SwiftUI attribute-graph state and burning CPU long after sync settled.
    ///
    /// Internal (not private) so the poll test can start them on a
    /// `configureForTesting` manager, which deliberately does not.
    func startProgressPolling() {
        progressPollTask?.cancel()
        walletPollTask?.cancel()
        let interval = progressPollInterval

        progressPollTask = Task { [weak self] in
            while !Task.isCancelled {
                // Everything the tick needs is captured inside the
                // continuation closure (which runs synchronously in this
                // main-actor turn) and owned by the dispatched block from
                // then on, so nothing stays alive in this task's frame
                // across the suspension.
                let result: PlatformWalletManagerPollResult? =
                    await withCheckedContinuation { continuation in
                        guard let self, let tick = self.beginPollTick() else {
                            continuation.resume(returning: nil)
                            return
                        }
                        let baseline = self.pollBaseline(for: [])
                        let epoch = self.pollEpoch
                        let generation = epoch.current()
                        let calls = tick.calls
                        let handle = tick.handle
                        self.pollQueue.async {
                            let snapshot = Self.performManagerPoll(
                                handle,
                                calls: calls,
                                isStale: { epoch.current() != generation })
                            continuation.resume(
                                returning: PlatformWalletManagerPollResult(
                                    baseline: baseline, snapshot: snapshot))
                        }
                    }
                guard let result, !Task.isCancelled else { return }
                self?.applyManagerSnapshot(result.snapshot, baseline: result.baseline)
                // Unconditional, every tick: the per-wallet loop below skips
                // its body when no wallet is loaded, which is exactly when a
                // status left behind by a removed wallet must still go.
                self?.pruneStaleUnlockStatus()
                try? await Task.sleep(for: interval)
            }
        }

        walletPollTask = Task { [weak self] in
            while !Task.isCancelled {
                let result: PlatformWalletWalletPollResult? =
                    await withCheckedContinuation { continuation in
                        guard let self, let tick = self.beginPollTick(), !tick.wallets.isEmpty
                        else {
                            continuation.resume(returning: nil)
                            return
                        }
                        let baseline = self.pollBaseline(for: tick.wallets.map(\.walletId))
                        let epoch = self.pollEpoch
                        let generation = epoch.current()
                        let calls = tick.calls
                        let wallets = tick.wallets
                        self.walletPollQueue.async {
                            // The block owns the wallet array: a wallet the
                            // main actor dropped meanwhile runs its `deinit`
                            // → `platform_wallet_destroy` (a registry write)
                            // here, not on the main thread.
                            let counts = withExtendedLifetime(wallets) {
                                Self.performWalletPoll(
                                    wallets: wallets.map {
                                        (walletId: $0.walletId, handle: $0.handle)
                                    },
                                    calls: calls,
                                    isStale: { epoch.current() != generation })
                            }
                            continuation.resume(
                                returning: PlatformWalletWalletPollResult(
                                    baseline: baseline, counts: counts))
                        }
                    }
                if let result, !Task.isCancelled {
                    self?.applyWalletCounts(result.counts, baseline: result.baseline)
                }
                try? await Task.sleep(for: interval)
            }
        }
    }

    /// Wait for `queue` to reach a block enqueued now, or for `timeout` —
    /// whichever comes first. Returns whether it drained. `nonisolated
    /// static` so the shutdown task can await it without touching the main
    /// actor mid-teardown.
    @discardableResult
    nonisolated static func drainQueue(_ queue: DispatchQueue, within timeout: Duration) async -> Bool {
        let milliseconds = Int(timeout / .milliseconds(1))
        let once = ResumeOnce()
        return await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
            queue.async {
                if once.claim() { continuation.resume(returning: true) }
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + .milliseconds(milliseconds)) {
                if once.claim() { continuation.resume(returning: false) }
            }
        }
    }

    /// Main-actor snapshot of what one tick needs; `nil` once the handle is
    /// gone (the loop then ends).
    private func beginPollTick() -> (
        handle: Handle, wallets: [ManagedPlatformWallet],
        calls: PlatformWalletNativePollCalls, queue: DispatchQueue
    )? {
        guard handle != NULL_HANDLE else { return nil }
        return (handle, Array(wallets.values), nativePollCalls, pollQueue)
    }

    /// The published values as of now, for [`applyPollSnapshot`]'s
    /// changed-while-parked check.
    private func pollBaseline(for walletIds: [Data]) -> PlatformWalletPollBaseline {
        var pending: [Data: UInt32] = [:]
        for walletId in walletIds {
            if let count = dashPayUnlockStatus[walletId]?.pendingAccountBuilds {
                pending[walletId] = count
            }
        }
        return PlatformWalletPollBaseline(
            spvProgress: spvProgress,
            spvIsRunning: spvIsRunning,
            spvPeers: spvPeers,
            platformAddressSyncIsSyncing: platformAddressSyncIsSyncing,
            shieldedSyncIsSyncing: shieldedSyncIsSyncing,
            dashPaySyncIsSyncing: dashPaySyncIsSyncing,
            spvTipBlockTime: spvTipBlockTime,
            pendingAccountBuilds: pending)
    }

    /// The manager-level native reads of one tick. Pure — no `self`, no
    /// publishing; every read is independent and a failure leaves its
    /// field `nil`. `nonisolated static` so tests can drive it with an
    /// injected call table, mirroring [`performCreateWallet`]. `isStale`
    /// is the [`pollEpoch`] check: once shutdown bumped it, the remaining
    /// reads are skipped rather than issued against a manager being torn
    /// down.
    nonisolated static func performManagerPoll(
        _ handle: Handle,
        calls: PlatformWalletNativePollCalls = .live,
        uptime: @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
        isStale: @Sendable () -> Bool = { false }
    ) -> PlatformWalletPollSnapshot {
        let start = ContinuousClock.now
        var snapshot = PlatformWalletPollSnapshot()
        // Between every read, not once at the top: `sync_progress` parks on
        // the SPV client lock, and shutdown may bump the epoch while it
        // does — the remaining reads must not fire against a manager whose
        // teardown already started.
        guard !isStale() else { return snapshot }
        let readStartedAt = uptime()
        if let progress = try? calls.syncProgress(handle) {
            snapshot.spvProgress = progress
            snapshot.spvProgressReadStartedAt = readStartedAt
        }
        guard !isStale() else { return snapshot }
        snapshot.spvIsRunning = try? calls.isSpvRunning(handle)
        guard !isStale() else { return snapshot }
        snapshot.spvPeers = try? calls.connectedSpvPeers(handle)
        guard !isStale() else { return snapshot }
        snapshot.platformAddressSyncIsSyncing = try? calls.isPlatformAddressSyncing(handle)
        guard !isStale() else { return snapshot }
        snapshot.shieldedSyncIsSyncing = try? calls.isShieldedSyncing(handle)
        guard !isStale() else { return snapshot }
        snapshot.dashPaySyncIsSyncing = try? calls.isDashPaySyncing(handle)
        guard !isStale() else { return snapshot }
        // Not `try?`: it flattens the closure's `Date?` and would turn a
        // thrown read into the same `nil` as the in-band no-tip.
        do {
            snapshot.spvTipBlockTime = .some(try calls.spvTipBlockTime(handle))
        } catch {
            snapshot.spvTipBlockTime = nil
        }
        guard !isStale() else { return snapshot }
        // Every tick, SPV running or not: the poll is the reconcile
        // schedule's clock, and a stopped client arms its next steady-state
        // edge.
        snapshot.txoReconcileDueWallets = try? calls.txoReconcileDueWallets(handle)
        logSlowStage("manager", since: start, walletCount: 0)
        return snapshot
    }

    /// One line when a poll stage parked well past the routine range
    /// (0.7–2.6 s during an initial sync), so the field telemetry shows
    /// which stage waited and for how long, without a warning per tick for
    /// a whole sync.
    nonisolated private static func logSlowStage(
        _ stage: String,
        since start: ContinuousClock.Instant,
        walletCount: Int
    ) {
        let ms = Int((ContinuousClock.now - start) / .milliseconds(1))
        guard ms >= 5000 else { return }
        SDKLogger.event(
            "progress_poll_slow_tick",
            category: .lifecycle,
            severity: .warning,
            fields: [
                "stage": .publicText(stage),
                "duration_ms": .integer(Int64(ms)),
                "off_main_thread": .boolean(!Thread.isMainThread),
                "wallet_count": .integer(Int64(walletCount)),
            ]
        )
    }

    /// The per-wallet needs-unlock reads of one tick — the ones that park
    /// behind a wallet-manager writer. Each count is tagged with the handle
    /// it was read through so the publish can reject a wallet re-created
    /// under the same id meanwhile. Only wallets whose read succeeded are
    /// present.
    nonisolated static func performWalletPoll(
        wallets: [(walletId: Data, handle: Handle)],
        calls: PlatformWalletNativePollCalls = .live,
        isStale: @Sendable () -> Bool = { false }
    ) -> [Data: PlatformWalletPendingBuildCount] {
        let start = ContinuousClock.now
        var counts: [Data: PlatformWalletPendingBuildCount] = [:]
        for wallet in wallets {
            guard !isStale() else { break }
            if let count = try? calls.pendingAccountBuildCount(wallet.handle) {
                counts[wallet.walletId] = PlatformWalletPendingBuildCount(
                    handle: wallet.handle, count: count)
            }
        }
        logSlowStage("wallets", since: start, walletCount: wallets.count)
        return counts
    }

    /// Publishes the manager-level fields: per field, only when the read
    /// succeeded, the published value still equals the tick's `baseline`
    /// (nobody changed it while the tick was parked), and the value
    /// actually differs. Re-checks the handle first: a stage in flight when
    /// [`shutdown()`] took it is dropped whole. Internal so the poll test
    /// can drive the gating directly.
    func applyManagerSnapshot(
        _ snapshot: PlatformWalletPollSnapshot,
        baseline: PlatformWalletPollBaseline
    ) {
        guard handle != NULL_HANDLE else { return }
        if let value = snapshot.spvProgress,
           spvProgress == baseline.spvProgress {
            if value != spvProgress {
                spvProgress = value
            }
            if let readStartedAt = snapshot.spvProgressReadStartedAt {
                spvProgressObservationSubject.send(PlatformSpvProgressObservation(
                    progress: value, readStartedAtSystemUptime: readStartedAt))
            }
        }
        if let value = snapshot.spvIsRunning,
           spvIsRunning == baseline.spvIsRunning, value != spvIsRunning {
            spvIsRunning = value
        }
        if let value = snapshot.spvPeers,
           spvPeers == baseline.spvPeers, value != spvPeers {
            spvPeers = value
        }
        if let value = snapshot.platformAddressSyncIsSyncing,
           platformAddressSyncIsSyncing == baseline.platformAddressSyncIsSyncing,
           value != platformAddressSyncIsSyncing {
            platformAddressSyncIsSyncing = value
        }
        if let value = snapshot.shieldedSyncIsSyncing,
           shieldedSyncIsSyncing == baseline.shieldedSyncIsSyncing,
           value != shieldedSyncIsSyncing {
            shieldedSyncIsSyncing = value
        }
        if let value = snapshot.dashPaySyncIsSyncing,
           dashPaySyncIsSyncing == baseline.dashPaySyncIsSyncing,
           value != dashPaySyncIsSyncing {
            dashPaySyncIsSyncing = value
        }
        if let value = snapshot.spvTipBlockTime,
           spvTipBlockTime == baseline.spvTipBlockTime, value != spvTipBlockTime {
            spvTipBlockTime = value
        }
        if let due = snapshot.txoReconcileDueWallets, !due.isEmpty {
            launchDueCoreTxoReconciles(due)
        }
    }

    /// Publishes the per-wallet needs-unlock counts, with the same
    /// changed-while-parked gating, plus an identity check: the count is
    /// applied only if the wallet under that id is still the one the read
    /// went through (a delete + re-create from the same mnemonic keeps the
    /// id and changes the handle). Internal for the poll test.
    func applyWalletCounts(
        _ counts: [Data: PlatformWalletPendingBuildCount],
        baseline: PlatformWalletPollBaseline
    ) {
        guard handle != NULL_HANDLE else { return }
        for (walletId, read) in counts {
            guard let wallet = wallets[walletId], wallet.handle == read.handle else { continue }
            let published = dashPayUnlockStatus[walletId]?.pendingAccountBuilds
            guard published == baseline.pendingAccountBuilds[walletId], published != read.count
            else { continue }
            var status = dashPayUnlockStatus[walletId] ?? .init()
            status.pendingAccountBuilds = read.count
            dashPayUnlockStatus[walletId] = status
        }
    }

    /// Drop `dashPayUnlockStatus` entries for wallets that are no longer
    /// loaded (removed, wiped, or unloaded), so a wallet re-created under
    /// the same deterministic id starts clean. Runs on every progress tick,
    /// including when no wallet is loaded at all — which is exactly when
    /// the last removed wallet's entry would otherwise be stranded.
    func pruneStaleUnlockStatus() {
        let stale = dashPayUnlockStatus.keys.filter { wallets[$0] == nil }
        for walletId in stale {
            dashPayUnlockStatus.removeValue(forKey: walletId)
        }
    }

    /// Drop the platform-address published mirror after a reset/clear so a
    /// later `configure()` re-subscribe — which Combine replays the current
    /// `@Published` value to a fresh subscriber — can't repaint stale sync
    /// state over a just-cleared UI.
    ///
    /// Lives here (not in the `…AddressSync` extension) because
    /// `platformAddressSyncIsSyncing` is `private(set)`; the generation guard
    /// only blocks *future* stale callbacks and can't un-publish a value
    /// already held on these `@Published` properties. Called by
    /// `resetPlatformAddressSyncState` after the Rust drain returns.
    func resetPlatformAddressPublishedMirror() {
        lastPlatformAddressSyncEvent = nil
        platformAddressSyncIsSyncing = false
    }
}

/// `deleteWallet(walletId:)` failed after the wallet was removed from the
/// running manager. Calling it again with the same wallet id finishes the deletion.
public struct WalletDeletionIncomplete: LocalizedError {
    /// The step that failed. The steps before it are done.
    public enum Step: Sendable {
        case keys
        case storedData
        case recoveryPhrase
    }

    public let step: Step
    public let underlying: Error

    public var errorDescription: String? {
        let left: String
        // What finishes it: the wallet's stored row may already be gone.
        let finish: String
        switch step {
        case .keys:
            left = "Some of its Keychain keys may be deleted; the rest, its stored data and its recovery phrase remain"
            finish = "Delete the wallet again to finish."
        case .storedData:
            left = "Its Keychain keys were deleted; some or all of its stored data and its recovery phrase remain"
            finish = "If the wallet is still listed, delete it again to finish."
        case .recoveryPhrase:
            left = "Its Keychain keys and stored data were deleted; its recovery phrase or the data kept with it may remain"
            finish = "The wallet is no longer stored, so it may not be listed."
        }
        return "The wallet was removed from the running app, but its deletion did not finish: "
            + "\(underlying.localizedDescription). \(left). \(finish)"
    }

    static func wrap(_ step: Step, _ body: () throws -> Void) throws {
        do {
            try body()
        } catch {
            throw WalletDeletionIncomplete(step: step, underlying: error)
        }
    }
}
