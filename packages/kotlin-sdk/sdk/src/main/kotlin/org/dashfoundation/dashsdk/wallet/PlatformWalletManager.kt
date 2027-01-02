package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.owningPaidHandle
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.DpnsMarketplaceNative
import org.dashfoundation.dashsdk.ffi.AddressPrivateKeyNative
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.IdentityRemovalNative
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.ShieldedTokenPoolNative
import org.dashfoundation.dashsdk.ffi.ShieldedTokenPurchaseNative
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.ffi.NativeWalletEventBridge
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.PendingOperationRowStore
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.logReference
import org.dashfoundation.dashsdk.persistence.toHex
import org.dashfoundation.dashsdk.persistence.txoReconcileOrNull
import org.dashfoundation.dashsdk.security.AdditionalSigningKey
import org.dashfoundation.dashsdk.security.BiometricGate
import org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver
import org.dashfoundation.dashsdk.security.KeystoreSigner
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyNotStoredException
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore
import org.dashfoundation.dashsdk.security.PendingIdentityKeyDelete
import org.dashfoundation.dashsdk.security.MnemonicResolverAndPersister
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.security.withKeyExchangeSecretStore
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.AcceptedContactRequest
import org.dashfoundation.dashsdk.tokens.ContactRequestResult
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.EstablishedContactRef
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyRefusedException
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyRules
import org.dashfoundation.dashsdk.voting.MasternodeVotingSigner
import org.dashfoundation.dashsdk.voting.withCheckedVotingKey
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicLong

/** Effective native persistence contract exposed for initialization diagnostics. */
data class PlatformWalletPersistenceCapabilities(
    val version: Int,
    val bits: Long,
) {
    fun contains(capability: Long): Boolean = bits and capability == capability

    companion object {
        const val VERSION_1: Int = 1
        const val ATOMIC_CHANGESETS: Long = 1L shl 0
        const val INVITATIONS: Long = 1L shl 1
        const val ASSET_LOCK_FUNDING_INDICES: Long = 1L shl 2
        const val SHIELDED_VIEWING_KEYS: Long = 1L shl 3
        const val PROVIDER_TRANSACTIONS: Long = 1L shl 4
        const val UNSIGNED_TOKEN_STORAGE: Long = 1L shl 5
        const val PENDING_CONTACT_CRYPTO: Long = 1L shl 6
        const val WALLET_RESTORE: Long = 1L shl 7
        const val DPNS_NAME_STATES: Long = 1L shl 8
        const val TRACKED_ASSET_LOCKS: Long = 1L shl 9
        /**
         * The masternodes the user follows without owning them are stored
         * and restored, so they are still tracked after a restart
         * ([trackedMasternodesAreDurable]). Mirrors
         * `PersistenceCapabilities::TRACKED_MASTERNODES` (bit 10); aliased to
         * the bridge's declaration.
         */
        const val TRACKED_MASTERNODES: Long = NativePersistenceBridge.CAPABILITY_TRACKED_MASTERNODES
        /**
         * A stored core changeset's non-empty sweeps are durably applied
         * in order: each swept transaction and its outputs are deleted,
         * each released outpoint of the wallet's own is freed unless a
         * stored network-final spender still claims it, and each
         * non-released input RETAINS a durable spend claim — a stamp on
         * the materialised coin, or a tombstone where the funding TXO has
         * not materialised yet — that outlives the loser's deletion, or a
         * post-restart funding delivery would credit a coin the network
         * already consumed. Mirrors `PersistenceCapabilities::CORE_SWEEP_REMOVAL`;
         * aliased to the bridge's declaration so the mirror cannot drift
         * from the bit the handler attests.
         */
        const val CORE_SWEEP_REMOVAL: Long = NativePersistenceBridge.CAPABILITY_CORE_SWEEP_REMOVAL
        /**
         * DashPay payments are stored in the round that records or changes
         * them. Mirrors `PersistenceCapabilities::DASHPAY_PAYMENTS` (bit 12);
         * aliased to the bridge's declaration.
         */
        const val DASHPAY_PAYMENTS: Long = NativePersistenceBridge.CAPABILITY_DASHPAY_PAYMENTS
        /**
         * The private contact request sync's scan state (each identity's
         * read position in DashPay's private contact request store, and its
         * private contacts' shielded addresses) is stored on its round and
         * restored at load. Mirrors
         * `PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE`.
         */
        const val PRIVATE_CONTACT_REQUEST_SCAN_STATE: Long =
            NativePersistenceBridge.CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE
        /**
         * The Orchard recipient of a shielded asset-lock funding survives
         * store and load with its row, so a resume after a restart pays the
         * recipient the user confirmed. Mirrors
         * `PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS`.
         */
        const val ASSET_LOCK_SHIELDED_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS
        /**
         * A tracked asset lock's operation id survives store and load, so a
         * wallet drain ("Max") can be found again after a restart. Mirrors
         * `PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS`.
         */
        const val ASSET_LOCK_OPERATION_IDS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_OPERATION_IDS

        /**
         * The identity an unbound identity top-up pays survives store and
         * load with its row. Required before native builds a top-up lock for
         * an identity this wallet does not manage
         * ([org.dashfoundation.dashsdk.credits.IdentityCredits.topUpExternalIdentityFromCore])
         * or assigns one a recipient. Mirrors
         * `PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS` (bit 18).
         */
        const val ASSET_LOCK_IDENTITY_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS

        /**
         * The Platform addresses an external Platform-address funding pays
         * survive store and load with its row. Required before native builds
         * one ([ManagedPlatformWallet.fundFromAssetLockExternal],
         * [ManagedPlatformWallet.fundFromAssetLockExternalToDestinations]).
         * Mirrors
         * `PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS`
         * (bit 19).
         */
        const val ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS: Long =
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
    }
}

/** Fully validated native state adopted by [PlatformWalletManager]. */
internal data class PlatformWalletNativeInitialization(
    val bundle: Long,
    val managerHandle: Long,
    val persistenceCapabilities: PlatformWalletPersistenceCapabilities,
)

/**
 * Construct the native manager as one transaction.
 *
 * No partially-constructed [PlatformWalletManager] exists for callers to
 * close, so every failure path must release the resources created by property
 * initializers above the native bundle. Cleanup mirrors the successful close
 * order: stop Kotlin work, destroy the callback-owning native bundle, retire
 * the pending operation store (whether or not a bundle was created: a create
 * that failed may have read the store, and nothing else stops its thread),
 * then release its resolver/signer dependencies and the persistence executor.
 * Cleanup failures are suppressed onto the initialization failure so all
 * resources still receive one close attempt.
 */
internal fun initializePlatformWalletNativeManager(
    nativeCreate: () -> Long,
    nativeManagerHandle: (Long) -> Long,
    nativePersistenceCapabilitiesVersion: (Long) -> Int,
    nativePersistenceCapabilitiesBits: (Long) -> Long,
    nativeDestroy: (Long) -> Unit,
    activatePendingOperationStore: () -> Unit,
    retirePendingOperationStore: () -> Unit,
    cancelScope: () -> Unit,
    closeMnemonicResolver: () -> Unit,
    closeSigner: () -> Unit,
    closePersistenceHandler: () -> Unit,
): PlatformWalletNativeInitialization {
    var bundle = 0L
    try {
        bundle = nativeCreate()
        check(bundle != 0L) { "nativeCreate returned a zero bundle handle" }

        val managerHandle = nativeManagerHandle(bundle)
        check(managerHandle != 0L) { "nativeManagerHandle returned a zero manager handle" }

        val persistenceCapabilities = PlatformWalletPersistenceCapabilities(
            version = nativePersistenceCapabilitiesVersion(bundle),
            bits = nativePersistenceCapabilitiesBits(bundle),
        )

        // Last, and only once the manager exists: a manager that was refused
        // (a second one on this SDK) never gets here, so it cannot take the
        // rows from the live one. Here and not after this function, because
        // a database that cannot be opened fails it, and what was created
        // above is then released below.
        activatePendingOperationStore()

        return PlatformWalletNativeInitialization(
            bundle = bundle,
            managerHandle = managerHandle,
            persistenceCapabilities = persistenceCapabilities,
        )
    } catch (initializationFailure: Throwable) {
        fun cleanup(action: () -> Unit) {
            try {
                action()
            } catch (cleanupFailure: Throwable) {
                if (cleanupFailure !== initializationFailure) {
                    initializationFailure.addSuppressed(cleanupFailure)
                }
            }
        }

        cleanup(cancelScope)
        if (bundle != 0L) {
            // The local owns the bundle until this function returns, so this
            // is the sole destroy attempt on failed initialization.
            cleanup { nativeDestroy(bundle) }
            bundle = 0L
        }
        cleanup(retirePendingOperationStore)
        cleanup(closeMnemonicResolver)
        cleanup(closeSigner)
        cleanup(closePersistenceHandler)
        throw initializationFailure
    }
}

/**
 * The one type SwiftUI's Android counterpart needs for all wallet
 * operations — port of `PlatformWalletManager.swift`.
 *
 * Owns the Rust-side `PlatformWalletManager` (via a native bundle handle)
 * which drives wallet creation from mnemonic, watch-only restore, and the
 * platform-address / identity / shielded sync loops. Persistence flows
 * through [PlatformWalletPersistenceHandler] (Room); mnemonic resolution
 * and signing flow through [MnemonicResolverAndPersister] / [KeystoreSigner]
 * (Keystore-wrapped secrets), which attach to the SDK per-call rather than
 * to the manager — matching how the Swift manager holds only a persistence
 * handler + event handler.
 *
 * ## Network lock
 *
 * The Rust manager is network-locked at construction (`WalletManager::new`
 * binds the SDK's network). This wrapper enforces the same invariant:
 * [network] is immutable and [require]d to match [sdk]'s network. Network
 * switching means closing this instance and creating a new one — see
 * [WalletManagerStore]; there is no reconfiguration path.
 *
 * ## SPV quorum keys
 *
 * On an adaptive SDK ([Sdk.ContextProviderKind.ADAPTIVE], the default) the
 * manager serves the SDK the quorum keys of its own SPV client, which the
 * SDK uses to verify proofs once that client has synced. Only one manager
 * serves an SDK: constructing a second on the same SDK while the first is
 * open throws, so close a manager before constructing another on its SDK.
 *
 * ## Lifecycle
 *
 * [AutoCloseable]. [close] stops the sync loops, destroys the native
 * bundle (which runs the Rust `shutdown()` — a bounded quiesce + join of
 * every callback-firing task; the context `GlobalRef`s themselves are
 * owned and freed by the native manager when its last worker reference
 * drops), then closes the resolver + signer children. Order matters: the
 * native manager must be torn down before the children whose bridges its
 * callbacks reference.
 *
 * Blocking natives are wrapped `suspend` / [withContext] `(Dispatchers.IO)`
 * and errors pass through `mapNativeErrors` at the public boundary.
 *
 * @param sdk the network-locked SDK the manager drives.
 * @param network the network; MUST equal `sdk.network`.
 * @param database the Room database persistence writes into.
 * @param walletStorage Keystore-wrapped secret store (mnemonics + keys).
 * @param biometricGate optional auth gate for out-of-window key access.
 * @param storesP2pqkhAddresses whether the manager stores the wallets' own
 *   post-quantum (P2PQKH) Platform addresses, as Swift's
 *   `configure(sdk:modelContainer:storesP2pqkhAddresses:)`. Off by default:
 *   a wallet then holds no such address, the P2PQKH calls of
 *   [ManagedPlatformWallet] find none, and those that count or derive them
 *   throw the storage-unsupported error. On, native derives them when a
 *   wallet is registered, looks for what they hold in every Platform address
 *   sync and counts it in the wallet's credits. The addresses past a used
 *   group need the mnemonic again: call [discoverP2pqkhAddresses] once when
 *   a wallet is restored and once each time it is unlocked.
 */
class PlatformWalletManager(
    val sdk: Sdk,
    val network: Network,
    internal val database: DashDatabase,
    internal val walletStorage: WalletStorage,
    private val biometricGate: BiometricGate? = null,
    private val storesP2pqkhAddresses: Boolean = false,
) : AutoCloseable {

    init {
        require(network == sdk.network) {
            "PlatformWalletManager is network-locked: network=$network but sdk.network=${sdk.network}"
        }
        // One-time honesty log for the lockless-device identity-key policy
        // degradation (dashpay/platform#4060): if the requested AUTH_GATED
        // policy is effectively DEVICE_BOUND (no secure lock screen), say so
        // once, loudly, at manager construction. Best-effort — the probe
        // touches KeyguardManager/AndroidKeyStore, which may be absent in
        // JVM test fixtures.
        //
        // The OTHER degradation — MO-972's lock-gate drop, where DEVICE_BOUND
        // keys lose setUnlockedDeviceRequired on a device with the
        // false-locked defect on record — is deliberately NOT reported here:
        // effectiveKeySecurityPolicy() cannot express it (see KeySecurityPolicy,
        // "Lock-gate degradation") and the record is a suspending DataStore
        // read with no scope available yet. It is logged loudly at the moment
        // it is recorded (WalletStorage.healFalseLockedMnemonicStore /
        // recordLockBindingDefectFromDeniedRead), and hosts can read it any
        // time via WalletStorage.isMasterKeyLockBindingDefectObserved().
        runCatching {
            val requested = walletStorage.keySecurityPolicy
            val effective = walletStorage.effectiveKeySecurityPolicy()
            if (effective != requested) {
                android.util.Log.w(
                    "PlatformWalletManager",
                    "identity-key security policy degraded: requested=$requested " +
                        "effective=$effective (no secure lock screen; new keys use the " +
                        "device-bound alias — dashpay/platform#4060)",
                )
            }
        }
    }

    // ── Reactive plumbing ─────────────────────────────────────────────

    /**
     * Scope for the SPV progress poll loop and event fan-out. A
     * [SupervisorJob] so one failing collector never tears the loop down;
     * cancelled in [close].
     */
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    /**
     * Fence for operations that borrow this manager's raw native handles
     * ([signerHandle] / [mnemonicResolverHandle]) from THEIR OWN coroutine
     * scopes — the manager-scope join in teardown cannot cover them.
     * Threaded into every wallet wrapper and stateless facade this manager
     * builds; [closeSuspending] awaits it before freeing the signer /
     * resolver boxes (raw, non-refcounted `Box::from_raw` frees on the
     * Rust side).
     *
     * Internal, with [managerHandle], for the wrappers kept in their own
     * files (`PlatformWalletManagerWalletDrain.kt`).
     */
    internal val teardownGate = TeardownGate()

    /**
     * The searches for P2PQKH addresses ([discoverP2pqkhAddresses]) running
     * under [teardownGate]. [closeSuspending] stops them before it waits on
     * the gate, and [removeWallet] those of its wallet: a search left alone
     * runs for several network round trips.
     */
    internal val runningP2pqkhDiscoveries = RunningP2pqkhDiscoveries()

    /**
     * Typed sync events fanned from the native `EventHandlerCallbacks`
     * vtable. `extraBufferCapacity` absorbs bursty completion arrays without
     * blocking the Tokio worker threads the trampolines run on (a
     * `tryEmit`-friendly buffer, matching the Swift handler's
     * fire-and-republish). Replay 0 — services see events from subscription
     * onward and back-fill startup state from Room, exactly as Swift does.
     */
    private val _syncEvents = MutableSharedFlow<WalletSyncEvent>(
        replay = 0,
        extraBufferCapacity = 256,
    )

    /**
     * Hot stream of Rust-owned sync events for the services to reduce.
     *
     * A collector that runs inline on emission (for example on
     * `Dispatchers.Unconfined`) runs on the native callback thread, so it
     * must close this manager with [closeSuspending], never the blocking
     * [close]; see [syncPlatformAddressNow].
     */
    val syncEvents: SharedFlow<WalletSyncEvent> = _syncEvents.asSharedFlow()

    private val platformAddressSyncPasses = PlatformAddressSyncPassRecorder()

    /**
     * The last completed Platform address sync pass of this manager (the
     * loop's or [syncPlatformAddressNow]'s), with each wallet's result; null
     * before the first, after [resetPlatformAddressSyncState] and once the
     * manager closes. Port of Swift's `lastPlatformAddressSyncEvent`
     * (`PlatformWalletManager.swift`). Held in memory only.
     */
    val lastPlatformAddressSyncEvent: StateFlow<PlatformAddressSyncPass?> = platformAddressSyncPasses.last

    private val resolvedPendingOperations = PendingOperationResolvedRecorder()

    /**
     * The last pending operation Rust reported closed, in any wallet of this
     * manager; null before one and once the manager closes. Port of Swift's
     * `lastResolvedPendingOperation`. A signal to read [pendingOperations]
     * again, not a history: an operation closed while no manager ran, and one
     * the user gave up on, are found by listing. Held in memory only.
     *
     * Rust's worker publishes it, so a collector that runs inline on the
     * publishing thread (`Dispatchers.Unconfined`) and closes the manager
     * must use [closeSuspending]: the blocking [close] would wait there for
     * the worker it is running on.
     */
    val lastResolvedPendingOperation: StateFlow<PendingOperation?> = resolvedPendingOperations.last

    private val _shieldedBalances =
        MutableStateFlow<Map<String, ShieldedBalanceUpdate>>(emptyMap())

    /**
     * The latest shielded balance update of each wallet, by hex wallet id,
     * as Rust announced it (`on_shielded_balance_changed_fn`). Rust sends an
     * update whenever a wallet's balance state changes, so this is the
     * balance to show: nothing reads or adds one up on the Kotlin side. A
     * wallet without an entry has not been announced yet. A state, not an
     * event stream, so a collector that starts late still sees the latest.
     * Each update is the latest state Rust read, not one per ledger change.
     * Emptied when the manager closes: a closed manager's balances are no
     * longer anyone's.
     */
    val shieldedBalances: StateFlow<Map<String, ShieldedBalanceUpdate>> =
        _shieldedBalances.asStateFlow()

    /**
     * Guards [shieldedBalances] together with [shieldedBalancesClosed]: an
     * update is published and teardown empties the map under it, so an
     * update that arrives while the manager closes cannot refill the map,
     * also when the map was empty before and after.
     */
    private val shieldedBalancesLock = Any()

    /** Set when teardown starts. Read and written under [shieldedBalancesLock]. */
    private var shieldedBalancesClosed = false

    // ── Children (retained for the manager's lifetime) ────────────────
    //
    // NOTE: [persistenceHandler] is declared below, after [mnemonicResolver],
    // because it needs the resolver handle to derive + persist identity
    // private keys (item 1). Property initializers run top-to-bottom, so the
    // resolver must exist first. It is still constructed before the native
    // bundle create at the bottom of the init region.

    /**
     * Event receiver that republishes every native callback onto
     * [_syncEvents] — the Kotlin analogue of Swift's
     * `PlatformWalletEventHandler`. `tryEmit` is non-blocking (safe on the
     * Tokio worker threads the trampolines attach); a full buffer drops the
     * event, in which case the services' poll fallback (`is*SyncRunning`)
     * and the Room watermark still converge liveness.
     */
    private val eventBridge: NativeWalletEventBridge = object : NativeWalletEventBridge() {
        override fun onWalletEvent(eventDebug: String) {
            _syncEvents.tryEmit(WalletSyncEvent.Generic(eventDebug))
        }

        override fun onError(message: String) {
            _syncEvents.tryEmit(WalletSyncEvent.Error(message))
        }

        override fun onPlatformAddressSyncCompleted(
            walletId: ByteArray,
            success: Boolean,
            foundCount: Long,
            absentCount: Long,
            checkpointHeight: Long,
            newSyncHeight: Long,
            newSyncTimestamp: Long,
            lastKnownRecentBlock: Long,
            errorMessage: String?,
            passId: Long,
        ) {
            val result = WalletSyncEvent.PlatformAddressResult(
                walletId = walletId,
                success = success,
                foundCount = foundCount,
                absentCount = absentCount,
                checkpointHeight = checkpointHeight,
                newSyncHeight = newSyncHeight,
                newSyncTimestamp = newSyncTimestamp,
                lastKnownRecentBlock = lastKnownRecentBlock,
                errorMessage = errorMessage,
                passId = passId,
            )
            platformAddressSyncPasses.walletResult(result)
            _syncEvents.tryEmit(result)
        }

        override fun onPlatformAddressSyncPassCompleted(syncUnixSeconds: Long, walletCount: Int, passId: Long) {
            platformAddressSyncPasses.passCompleted(syncUnixSeconds, passId)
            _syncEvents.tryEmit(
                WalletSyncEvent.PlatformAddressPassCompleted(syncUnixSeconds, walletCount, passId),
            )
        }

        override fun onDpnsMarketplaceSyncCompleted(
            walletId: ByteArray,
            success: Boolean,
            namesTracked: Int,
            namesAdded: Int,
            namesDeparted: Int,
            pricesChanged: Int,
            errorMessage: String?,
        ) {
            _syncEvents.tryEmit(
                WalletSyncEvent.DpnsMarketplaceResult(
                    walletId = walletId,
                    success = success,
                    namesTracked = namesTracked,
                    namesAdded = namesAdded,
                    namesDeparted = namesDeparted,
                    pricesChanged = pricesChanged,
                    errorMessage = errorMessage,
                ),
            )
        }

        override fun onDpnsMarketplaceSyncPassCompleted(
            syncUnixSeconds: Long,
            walletCount: Int,
        ) {
            _syncEvents.tryEmit(
                WalletSyncEvent.DpnsMarketplacePassCompleted(syncUnixSeconds, walletCount),
            )
        }

        override fun onShieldedSyncCompleted(
            walletId: ByteArray,
            success: Boolean,
            skipped: Boolean,
            cooldownSkip: Boolean,
            newNotes: Int,
            totalScanned: Long,
            newlySpent: Int,
            balance: Long,
            errorMessage: String?,
        ) {
            _syncEvents.tryEmit(
                WalletSyncEvent.ShieldedResult(
                    walletId = walletId,
                    success = success,
                    skipped = skipped,
                    cooldownSkip = cooldownSkip,
                    newNotes = newNotes,
                    totalScanned = totalScanned,
                    newlySpent = newlySpent,
                    balance = balance,
                    errorMessage = errorMessage,
                ),
            )
        }

        override fun onShieldedSyncPassCompleted(syncUnixSeconds: Long, walletCount: Int) {
            _syncEvents.tryEmit(
                WalletSyncEvent.ShieldedPassCompleted(syncUnixSeconds, walletCount),
            )
        }

        override fun onShieldedSyncProgress(cumulativeScanned: Long, blockHeight: Long) {
            _syncEvents.tryEmit(WalletSyncEvent.ShieldedProgress(cumulativeScanned, blockHeight))
        }

        override fun onShieldedTreeProgress(leavesCommitted: Long, totalTarget: Long) {
            _syncEvents.tryEmit(WalletSyncEvent.ShieldedTreeProgress(leavesCommitted, totalTarget))
        }

        override fun onPendingOperationResolved(row: ByteArray) {
            resolvedPendingOperations.resolved(row)
        }

        override fun onShieldedBalanceChanged(
            walletId: ByteArray,
            revision: Long,
            status: Int,
            ordinarySpendableCredits: Long,
            ordinaryReservedCredits: Long,
            ordinaryBalanceEstablished: Boolean,
            accounts: LongArray,
        ) {
            // Runs on a native thread: an exception must not travel back
            // into Rust. An update that cannot be read is dropped, and the
            // wallet keeps the last one that could.
            val update = try {
                decodeShieldedBalanceUpdate(
                    walletId,
                    revision,
                    status,
                    ordinarySpendableCredits,
                    ordinaryReservedCredits,
                    ordinaryBalanceEstablished,
                    accounts,
                )
            } catch (e: IllegalStateException) {
                android.util.Log.w("PlatformWalletManager", "Dropped a shielded balance update: ${e.message}")
                return
            }
            synchronized(shieldedBalancesLock) {
                if (!shieldedBalancesClosed) {
                    _shieldedBalances.value = latestShieldedBalances(_shieldedBalances.value, update)
                }
            }
        }
    }

    /**
     * Holder for the four children below, built together so a fallible
     * constructor partway through the group can't strand the ones built
     * before it — see [CoreChildren] and the `run { }` block that builds it.
     */
    private class CoreChildren(
        val mnemonicResolver: MnemonicResolverAndPersister,
        val signer: KeystoreSigner,
        val identityKeyDeriver: IdentityKeyPrivateKeyDeriver,
        val persistenceHandler: PlatformWalletPersistenceHandler,
    )

    /**
     * Builds every signer of this manager's identity keys: its own [signer],
     * the drain's in [unlockWalletFromKeystore] and the one of
     * [startWalletSubsystems]. Each records what signing learns about a
     * stored copy on the identity keys' own rows and pending repairs, through
     * [persistenceHandler] (read when a sign reports: the handler is built
     * after the first signer). Declared before [coreChildren], which builds
     * the first signer with it.
     */
    private val identityKeySigners = IdentityKeySigners(
        storage = walletStorage,
        network = network,
        biometricGate = biometricGate,
        platformAddressDao = database.platformAddressDao(),
        bookkeeping = PersistedIdentityKeyBookkeeping(
            handler = { persistenceHandler },
            isStoredPrivateKeyUsable = ::isStoredPrivateKeyUsable,
        ),
    )

    /**
     * Mnemonic resolver + signer, backed by [walletStorage]; persistence
     * handler (Room writer), constructed after the resolver so it can be
     * handed an [IdentityKeyPrivateKeyDeriver] backed by the resolver
     * handle — the identity-key persist callback derives the private half
     * via a single (deadlock-safe, resolver-keyed) Rust FFI call and
     * encrypts it into [walletStorage] (item 1 — the CLAUDE.md "one allowed
     * exception").
     *
     * [mnemonicResolver] and [signer] each own a JNI handle (freed by their
     * own [AutoCloseable.close]); [persistenceHandler] owns a single-thread
     * `Executor` when constructed without an injected dispatcher, as here.
     * Building all four as locals inside one guarded block — rather than as
     * four independent property initializers — means a throw partway
     * through (e.g. [KeystoreSigner]'s native `createSigner` failing) closes
     * whatever was already built instead of leaking it: with independent
     * initializers, a later one throwing aborts the whole constructor with
     * no [PlatformWalletManager] instance left to call `close()` on the
     * earlier ones.
     */
    private val coreChildren: CoreChildren = run {
        var mnemonicResolver: MnemonicResolverAndPersister? = null
        var signer: KeystoreSigner? = null
        try {
            val resolver = MnemonicResolverAndPersister(walletStorage)
                .also { mnemonicResolver = it }
            // Every identity signer, this one included, comes from the one
            // factory that installs the identity keys' bookkeeping
            // ([identityKeySigners]); its handler is read when a sign
            // reports, after this block has built it.
            val keySigner = identityKeySigners.newSigner().also { signer = it }
            val deriver = IdentityKeyPrivateKeyDeriver(
                network = network,
                mnemonicResolverHandle = resolver.nativeHandle,
                walletStorage = walletStorage,
            )
            val handler = PlatformWalletPersistenceHandler(
                database = database,
                privateKeyDeriver = deriver,
                network = network,
                recordRemovedIdentityKeys = { identityId, deletes ->
                    walletStorage.withPrivateKeyExclusion {
                        recordRemovedIdentityKeys(database, identityId, network, deletes)
                    }
                },
                settlePendingKeyDeletesAfterRound = { inFlight ->
                    walletStorage.withPrivateKeyExclusion {
                        settlePendingIdentityKeyDeletes(database, this, inFlight)
                    }
                },
                storesP2pqkhAddresses = storesP2pqkhAddresses,
            )
            CoreChildren(resolver, keySigner, deriver, handler)
        } catch (constructionFailure: Throwable) {
            // No `handler`-close branch: PlatformWalletPersistenceHandler is
            // built LAST, so it either finishes constructing (assigned to
            // `handler`, adopted by CoreChildren, this catch never runs for
            // it) or its own constructor throws before returning — nothing
            // is ever captured here to close. This assumes that
            // constructor's own resource acquisition (its owned Executor,
            // when no dispatcher is injected, as here) either fully
            // succeeds or fully fails atomically; if it ever grows a
            // fallible step of its own AFTER allocating that executor,
            // this block would need a matching local + cleanup branch.
            fun cleanup(action: () -> Unit) {
                try {
                    action()
                } catch (cleanupFailure: Throwable) {
                    if (cleanupFailure !== constructionFailure) {
                        constructionFailure.addSuppressed(cleanupFailure)
                    }
                }
            }

            cleanup { signer?.close() }
            cleanup { mnemonicResolver?.close() }
            cleanup { scope.cancel() }
            throw constructionFailure
        }
    }
    private val mnemonicResolver get() = coreChildren.mnemonicResolver
    private val signer get() = coreChildren.signer
    private val identityKeyDeriver get() = coreChildren.identityKeyDeriver
    internal val persistenceHandler get() = coreChildren.persistenceHandler

    /**
     * Identity keys whose private half could not be derived/stored during
     * persistence, one entry per identity key (keyed by
     * [PlatformWalletPersistenceHandler.IdentityKeyRef]: wallet, identity,
     * key id and key type): the queryable "keys pending" state of
     * dashpay/platform#4053. Such keys were persisted watch-only and cannot
     * sign; repair via [repairIdentityKey]. Two keys with the same public key
     * data (keys of different types can hold the same bytes) have an entry
     * each. Empty in the healthy case.
     */
    val pendingIdentityKeys: kotlinx.coroutines.flow.StateFlow<
        Map<PlatformWalletPersistenceHandler.IdentityKeyRef, PlatformWalletPersistenceHandler.PendingIdentityKey>,
        >
        get() = persistenceHandler.pendingIdentityKeys

    /** `MnemonicResolverHandle` for FFI calls that derive from a stored mnemonic. */
    val mnemonicResolverHandle: Long get() = mnemonicResolver.nativeHandle

    /** `SignerHandle` for FFI calls that need signatures. */
    val signerHandle: Long get() = signer.nativeHandle

    /**
     * Runs [block] with a signer that can sign with the masternode voting key stored under
     * [identifier], and with nothing else. Port of Swift `MasternodeVoteCall.run`
     * (`MasternodeVoterSection.swift`), which builds a `KeychainSigner` for each vote, and of
     * `KeychainSigner.withStoredMasternodeVotingKey(identityId:isolation:perform:)`
     * (`FFI/KeychainSigner.swift`).
     *
     * A masternode vote is signed with the voting key Rust builds from the voting address
     * (ECDSA_HASH160, data = the address), so the signer is asked for exactly those 20
     * bytes. This creates a [KeystoreSigner] for this call only, on this manager's
     * [walletStorage], bound to exactly that request: the voting address with key type
     * ECDSA_HASH160 reads the identity's own voting entry ([MasternodeVotingKeyStore]), and
     * every other key, wallet keys and platform addresses included, is refused. This
     * manager's own signer never resolves the address to the voting key, so a vote cannot
     * change what a concurrent wallet operation signs with. Pass the [MasternodeVotingSigner] to a signer vote, for example
     * `sdk.decisionProposals.castVote(proposalId, choice, proTxHash, voter)`. When [block]
     * returns or throws, votes still in flight are awaited and the dedicated signer is
     * freed; the voter cannot be used afterwards.
     *
     * Both overloads consult Rust's recorded voting key rule and, when required, check
     * the key against Platform and save the answer before opening the signer.
     * The manager's teardown waits for the whole call.
     *
     * @param identifier the identity's `IdentityEntity.votingPrivateKeyIdentifier`, as
     *   [MasternodeVotingKeyStore.store] returned it.
     * @throws MasternodeVotingKeyRefusedException if the key cannot vote or its check cannot be saved.
     * @throws MasternodeVotingKeyNotStoredException when no identity row names [identifier],
     *   no readable voting key is stored under it, or it is not a voting key identifier.
     * @throws IllegalStateException once the manager is closing; and whatever [block] throws.
     */
    suspend fun <T> withStoredMasternodeVotingKey(
        identifier: String,
        block: suspend (voter: MasternodeVotingSigner) -> T,
    ): T = teardownGate.withOp { signWithStoredVotingKey(identifier, block) }

    /**
     * Runs [block] with a signer that can sign with the masternode voting key stored for the
     * loaded masternode or evonode identity [identityId] on this manager's network, and with
     * nothing else: [withStoredMasternodeVotingKey] with the identifier that identity's row
     * names ([MasternodeVotingKeyStore.storedIdentifierOf]). The Android counterpart of Swift
     * `KeychainSigner.withStoredMasternodeVotingKey(identityId:isolation:perform:)`, which also
     * takes the identity id; for a host that keeps no identifier of its own, such as one that
     * stored the identity with `MasternodeVotingKeyStore.storeLoadedIdentity`.
     *
     * @param identityId the loaded identity's 32-byte id, the one its row is stored under.
     * @throws MasternodeVotingKeyRefusedException if the key cannot vote or its check cannot be saved.
     * @throws MasternodeVotingKeyNotStoredException when no row of [identityId] is stored on
     *   this manager's network, the row names no voting key, or no readable key is stored
     *   under the one it names.
     * @throws IllegalArgumentException when [identityId] is not 32 bytes.
     * @throws IllegalStateException once the manager is closing; and whatever [block] throws.
     */
    suspend fun <T> withStoredMasternodeVotingKey(
        identityId: ByteArray,
        block: suspend (voter: MasternodeVotingSigner) -> T,
    ): T = teardownGate.withOp {
        val id = identityId.copyOf()
        val identifier = MasternodeVotingKeyStore.storedIdentifierOf(database, id, network.ffiValue)
            ?: throw MasternodeVotingKeyNotStoredException()
        signWithStoredVotingKey(identifier, block, id)
    }

    /** The body of both [withStoredMasternodeVotingKey] forms, inside the caller's teardown gate. */
    private suspend fun <T> signWithStoredVotingKey(
        identifier: String,
        block: suspend (voter: MasternodeVotingSigner) -> T,
        expectedIdentityId: ByteArray? = null,
    ): T {
        val keys = MasternodeVotingKeyStore(walletStorage)
        val identityId = try {
            keys.identityIdOf(identifier)
        } catch (_: IllegalArgumentException) {
            throw MasternodeVotingKeyNotStoredException()
        }
        if ((expectedIdentityId != null && !identityId.contentEquals(expectedIdentityId)) || !keys.isStored(identifier)) {
            throw MasternodeVotingKeyNotStoredException()
        }
        return withCheckedVotingKey(
            database, identityId, network.ffiValue, identifier, MasternodeVotingKeyRules.Native,
            sdk.voting::checkMasternodeVotingKey,
        ) { hash, address ->
            withVotingSigner(identifier, hash, address.bytes, block)
        }
    }

    private suspend fun <T> withVotingSigner(
        identifier: String,
        proTxHash: ByteArray?,
        votingAddress: ByteArray,
        block: suspend (MasternodeVotingSigner) -> T,
    ): T {
        // Bound to the one voting key: no fallback to wallet keys, no platform address
        // derivation, and no invalidation hook (that bookkeeping is for wallet keys).
        val dedicated = KeystoreSigner.forBoundKey(
            walletStorage, network, biometricGate, database.platformAddressDao(),
            KeystoreSigner.BoundKey(votingAddress, KeystoreSigner.KEY_TYPE_ECDSA_HASH160, identifier),
        )
        return try {
            val voter = MasternodeVotingSigner.create(votingAddress, dedicated, network, proTxHash)
            try {
                block(voter)
            } finally {
                withContext(NonCancellable) { voter.end() }
            }
        } finally {
            dedicated.close()
        }
    }

    /**
     * Runs [block] with the handle of a signer that signs with this manager's identity keys
     * and, for the whole block, with each of [keys] too — for an operation that has to sign
     * with keys it is adding, for example an identity update that adds an app's encryption
     * keys, which Platform has those new keys sign too. Port of dashwallet-ios wrapping such an
     * update in Swift `KeychainSigner.withAdditionalSigningKeys` (`FFI/KeychainSigner.swift`);
     * see [KeystoreSigner.withAdditionalSigningKeys] for how a held key signs.
     *
     * The signer is made for this call only, through the same factory as this manager's own
     * identity signers, so what signing learns about a wallet key is recorded as always; nothing
     * is recorded about a held key. This manager's own signer ([signerHandle]) never holds
     * [keys], so they cannot change what a concurrent wallet operation signs with. Pass the
     * handle [block] gets wherever the operation takes a signer handle, for example
     * `identityUpdates.update(walletHandle, identityId, addKeys, disableKeyIds, signerHandle,
     * externalKeyIds)`, naming in `externalKeyIds` the ids of the added keys the wallet does not
     * derive.
     * When [block] returns or throws, the held keys are zeroed and the signer is freed, so
     * [block] must not start a signing operation that outlives it.
     *
     * The keys are copied; zeroing [keys]' arrays is the caller's. The manager's teardown waits
     * for the whole call.
     *
     * [block]'s result is returned even when the caller is cancelled after [block] completed,
     * as a paid call's is (`opReturningCompletedResult`), so a confirmed update is not mistaken
     * for one that never happened and retried. The caller is still cancelled, so it must take
     * the result before suspending again.
     *
     * @throws IllegalStateException once the manager is closing; and whatever [block] throws.
     */
    suspend fun <T> withAdditionalSigningKeys(
        keys: List<AdditionalSigningKey>,
        block: suspend (signerHandle: Long) -> T,
    ): T = withAdditionalSigningKeysSigner(keys) { dedicated -> block(dedicated.nativeHandle) }

    /**
     * [withAdditionalSigningKeys], handing [block] the signer made for the call rather than its
     * handle, so a test can sign through it and see it freed afterwards.
     */
    internal suspend fun <T> withAdditionalSigningKeysSigner(
        keys: List<AdditionalSigningKey>,
        block: suspend (signer: KeystoreSigner) -> T,
    ): T = teardownGate.opReturningCompletedResult {
        identityKeySigners.newSigner().use { dedicated ->
            dedicated.withAdditionalSigningKeys(keys) { block(dedicated) }
        }
    }

    /** This manager's own signer, for tests that check what it can sign. */
    internal val signerForTesting: KeystoreSigner get() = signer

    /**
     * Re-derive the private key of one identity key, key [keyId] of identity
     * [identityId], from this wallet's mnemonic and re-encrypt it into
     * [walletStorage] under its public key data's hex: the repair action
     * behind `WalletKeyHealthSheet` (port of the iOS re-derive path in
     * `WalletKeyHealthSheet.swift`, which calls `deriveIdentityAuthKeyAtSlot`).
     *
     * The key is named by its identity and key id, never by its public key
     * data: keys of different types (or on different identities) can hold the
     * same data, and each has its own repair state. The repair clears that
     * key's pending entry and records the stored copy on that key's row only.
     *
     * The derivation slot, key type and public key data are read from the
     * key's PERSISTED `public_keys` row, NEVER from a caller-supplied index
     * (dashpay/platform#4060 blocker 1): a wrong index derives a DIFFERENT
     * valid key that round-trips through encrypt/decrypt fine and would
     * persist an unusable key. The whole `mnemonic → seed → path → key`
     * derivation runs in Rust via the resolver-keyed FFI
     * ([IdentityKeyPrivateKeyDeriver], the CLAUDE.md "one allowed exception"),
     * by the key's type; Kotlin only encrypts the returned private key.
     * Returns the recorded storage identifier (e.g. `privkey.<pubkeyHex>`),
     * or throws on a derivation / verification failure.
     *
     * FORCE-replaces the stored entry (never trusts the shape+fingerprint
     * usability short-circuit), but Rust first checks the derived key is the
     * key whose data the row holds BEFORE anything is persisted: a
     * mismatched slot fails the repair without storing anything or clearing
     * pending. After the store it
     * VERIFIES the blob with the real-decrypt probe
     * ([WalletStorage.probeIdentityKeyRecoverability]); a blob that does not
     * actually decrypt fails the repair with a typed
     * [DashSdkError.PlatformWallet.SigningKeyUnavailable], as does a key not
     * stored on this device.
     *
     * Only after both verifications is the key dropped from
     * [pendingIdentityKeys] and its Room row's `privateKeyKeychainIdentifier`
     * updated so the durable pending-repair reconstruction does not resurrect
     * the key. The full orchestration lives in
     * [PlatformWalletPersistenceHandler.repairIdentityKeyDurably] (this
     * manager cannot be constructed on the JVM; the handler is unit-testable).
     *
     * @param walletId the wallet whose mnemonic derives the key.
     * @param identityId the 32-byte id of the identity holding the key.
     * @param keyId the key's id on that identity.
     */
    suspend fun repairIdentityKey(
        walletId: ByteArray,
        identityId: ByteArray,
        keyId: Int,
    ): String? = teardownGate.op {
        // The whole repair lives in the persistence handler: read the key's
        // PERSISTED row (derivation breadcrumbs, key type, data),
        // force-re-derive, verify the derived public key matches the row's
        // data before persisting, verify the stored blob decrypts, durably
        // record the identifier on that row, and only then clear that key's
        // pending entry. It lives there ([repairIdentityKeyDurably]) so it is
        // unit-testable (this manager cannot be constructed on the JVM) and
        // shares the handler's authoritative pending-key state. The manager
        // only supplies the wallet-scoped collaborators: the resolver-keyed
        // deriver (already wired into the handler) and the real-decrypt probe.
        //
        // deriveAndStore is a synchronous JNI call keyed on the manager's
        // resolver handle — the teardownGate keeps teardown from freeing it
        // mid-derive (callers run on their own Compose scopes).
        //
        // NB (dashpay/platform#4060 blocker 1): the derivation indices are NOT
        // caller-supplied — a caller passing the DPP key id would derive a
        // different valid scalar that round-trips fine and persists an
        // unusable key. They come from the row's derivation breadcrumbs, and
        // the derived public key is checked against the row's data before any
        // store.
        persistenceHandler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = keyId,
            verifyRecoverable = { pubkeyHex, keyType ->
                // UserNotAuthenticatedException counts as verified inside the
                // probe (key present, opens after auth — this manager holds no
                // BiometricGate on this path, and the just-written fingerprint
                // rules out the wrong-key-behind-locked-gate ambiguity because
                // the blob was written under the captured public key). Asked
                // for the repaired key's type: a refusal recorded for another
                // key type with the same data says nothing about this key.
                walletStorage.probeIdentityKeyRecoverability(pubkeyHex, keyType)
            },
            // The identity this key was repaired for was removed meanwhile:
            // record the key, then settle it like an identity removal would
            // (kept while another identity uses it, this wallet's claim
            // released), so a failed delete is retried by the next removal.
            // Under the callback exclusion first, as settling requires: an
            // in-flight round that stores the alias for this wallet commits its
            // row before or after the settle, never between its read and its
            // release.
            abandonStoredKey = { pubkeyHex ->
                persistenceHandler.withCallbackExclusion {
                    walletStorage.withPrivateKeyExclusion {
                        recordPendingIdentityKeyDeletes(listOf(PendingIdentityKeyDelete(pubkeyHex, walletId)))
                        settlePendingIdentityKeyDeletes(
                            database,
                            this,
                            persistenceHandler.aliasesStagedInOpenRounds(),
                        )
                    }
                }
            },
        )
    }

    /**
     * Derive the identity key of [keyType] at an identity key slot, as the
     * wallet derives that key type — the add-key path (AddIdentityKeyView
     * parity, Swift's `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot` in
     * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`):
     * IdentityUpdateTransition rows need the key's data. Lock-free
     * (resolver-keyed), suspend on IO. Caller zeroes the private half.
     *
     * With [expectedPublicKeyData] (an existing identity key's data) Rust
     * returns the key only when it is that key and otherwise throws
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.NotFound].
     * A key type the wallet does not derive (BLS, a script hash) throws as an
     * invalid parameter.
     *
     * @return `privateKey to publicKeyData`: the private key in the form dpp
     *   takes it for the key's type (32 bytes, 48 for `ECDSA_P384`, 64 for the
     *   ML-KEM types, 80 for `ML_DSA_65_ECDSA_P384`, 112 for
     *   `ML_KEM_768_ECDH_P384`), and the
     *   key's data as an identity holds it (the HASH160 for `ECDSA_HASH160`,
     *   the SHA-256 for `ML_DSA_65_HASH256`).
     */
    suspend fun deriveIdentityKeyPair(
        walletId: ByteArray,
        keyType: KeyType,
        identityIndex: Int,
        keyIndex: Int,
        expectedPublicKeyData: ByteArray? = null,
    ): Pair<ByteArray, ByteArray> = teardownGate.opWithCleanupOnCancellation(
        // As in connectKey: withContext's prompt cancellation can discard a
        // completed derive before the caller receives the pair it is
        // documented to wipe; scrub the private half on that handoff failure.
        cleanup = { pair -> pair.first.fill(0) },
    ) {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(keyIndex >= 0) { "keyIndex must be non-negative, got $keyIndex" }
        val pair = org.dashfoundation.dashsdk.errors.mapNativeErrors {
            org.dashfoundation.dashsdk.ffi.IdentityNative.deriveIdentityKeyOfTypeWithResolver(
                networkOrd = network.ffiValue,
                walletId = walletId,
                resolverHandle = mnemonicResolver.nativeHandle,
                keyType = keyType.ffiValue,
                identityIndex = identityIndex,
                keyIndex = keyIndex,
                expectedPublicKeyData = expectedPublicKeyData,
            )
        }
        if (pair.size != 2) {
            pair.firstOrNull()?.fill(0)
            error("key derive returned ${pair.size} elements")
        }
        pair[0] to pair[1]
    }

    /**
     * DIP-13 sub-features DashPay Connect v2 keys live under
     * (`m/9'/coin'/5'/<subFeature>'/0'/identityId'/leaf'[/purpose'/rotation']`),
     * registered by the DIP-13 amendment dashpay/dips#191. Mirror of
     * Swift's `ManagedPlatformWallet.ConnectSubFeature`.
     */
    enum class ConnectSubFeature(val value: Int) {
        /** Session authentication key: the leaf is the connect request id; no purpose level. */
        SESSION_AUTHENTICATION(6),
        /**
         * App encryption key pair: the leaf is the bound data contract's id;
         * the purpose level is a [ConnectKeyPurpose], followed by a rotation level.
         */
        APP_ENCRYPTION(7),
    }

    /**
     * The `purpose'` level of the app-encryption path: the DPP
     * purpose discriminant of the half being derived. Only these two exist
     * in the DIP-13 amendment, so the type makes any other value (in
     * particular 0, the FFI's "no purpose level") unrepresentable. Mirror
     * of Swift's `ManagedPlatformWallet.ConnectKeyPurpose`.
     */
    enum class ConnectKeyPurpose(val value: Int) {
        ENCRYPTION(1),
        DECRYPTION(2),
    }

    /**
     * Derive the DashPay Connect session authentication key at
     * `m/9'/coin'/5'/6'/0'/<identityId>'/<leaf>'` from the wallet's seed,
     * resolved through the mnemonic resolver — the Android analog of Swift's
     * `deriveConnectKey(subFeature:identityId:leaf:network:storage:)`. [identityId]
     * and [leaf] (the connect request id) are DIP-14 256-bit hardened
     * children, so no wallet-local counter is an input. Only
     * [ConnectSubFeature.SESSION_AUTHENTICATION] derives here; app
     * encryption keys need a purpose and rotation, so passing
     * [ConnectSubFeature.APP_ENCRYPTION] throws.
     *
     * @return `(privateKey(32), publicKey(33))`. Caller zeroes the private half.
     */
    suspend fun deriveConnectKey(
        walletId: ByteArray,
        subFeature: ConnectSubFeature,
        identityId: ByteArray,
        leaf: ByteArray,
    ): Pair<ByteArray, ByteArray> = connectKey(identityId, leaf, "leaf") {
        org.dashfoundation.dashsdk.ffi.IdentityNative.deriveConnectKeyV2WithResolver(
            network.ffiValue,
            walletId,
            mnemonicResolver.nativeHandle,
            subFeature.value,
            identityId,
            leaf,
            0,
            0,
        )
    }

    /**
     * Derive one half of a DashPay Connect app encryption pair at
     * `m/9'/coin'/5'/7'/0'/<identityId>'/<leaf>'/<purpose>'/<rotation>'` —
     * the Android analog of Swift's
     * `deriveConnectKey(subFeature:identityId:leaf:purpose:rotation:network:storage:)`.
     * [leaf] is the bound contract's id; [rotation] is the non-negative
     * rotation level, 0 for the first pair. Only
     * [ConnectSubFeature.APP_ENCRYPTION] derives here; anything else throws.
     * Keys registered before DIP-13 gained the rotation level come from
     * [deriveLegacyAppEncryptionKey].
     *
     * @return `(privateKey(32), publicKey(33))`. Caller zeroes the private half.
     */
    suspend fun deriveConnectKey(
        walletId: ByteArray,
        subFeature: ConnectSubFeature,
        identityId: ByteArray,
        leaf: ByteArray,
        purpose: ConnectKeyPurpose,
        rotation: Int,
    ): Pair<ByteArray, ByteArray> = connectKey(identityId, leaf, "leaf") {
        org.dashfoundation.dashsdk.ffi.IdentityNative.deriveConnectKeyV2WithResolver(
            network.ffiValue,
            walletId,
            mnemonicResolver.nativeHandle,
            subFeature.value,
            identityId,
            leaf,
            purpose.value,
            rotation,
        )
    }

    /**
     * Derive one half of a DashPay Connect app encryption pair at the
     * pre-rotation layout `m/9'/coin'/5'/7'/0'/<identityId>'/<contractId>'/<purpose>'`.
     * Only for recognising keys registered on testnet/devnet before DIP-13
     * gained the rotation level; derive new keys with [deriveConnectKey].
     * Mirror of Swift's `deriveLegacyAppEncryptionKey`.
     *
     * @return `(privateKey(32), publicKey(33))`. Caller zeroes the private half.
     */
    suspend fun deriveLegacyAppEncryptionKey(
        walletId: ByteArray,
        identityId: ByteArray,
        contractId: ByteArray,
        purpose: ConnectKeyPurpose,
    ): Pair<ByteArray, ByteArray> = connectKey(identityId, contractId, "contractId") {
        org.dashfoundation.dashsdk.ffi.IdentityNative.deriveLegacyAppEncryptionKeyWithResolver(
            network.ffiValue,
            walletId,
            mnemonicResolver.nativeHandle,
            identityId,
            contractId,
            purpose.value,
        )
    }

    private suspend fun connectKey(
        identityId: ByteArray,
        leaf: ByteArray,
        leafName: String,
        derive: () -> Array<ByteArray>,
    ): Pair<ByteArray, ByteArray> = teardownGate.opWithCleanupOnCancellation(
        // withContext's prompt cancellation can discard a completed derive
        // before the caller receives the pair it is documented to wipe; scrub
        // the private half on that handoff failure.
        cleanup = { pair -> pair.first.fill(0) },
    ) {
        require(identityId.size == 32) { "identityId must be 32 bytes, got ${identityId.size}" }
        require(leaf.size == 32) { "$leafName must be 32 bytes, got ${leaf.size}" }
        val pair = org.dashfoundation.dashsdk.errors.mapNativeErrors(derive)
        check(pair.size == 2) { "connect key derive returned ${pair.size} elements" }
        pair[0] to pair[1]
    }

    /**
     * Identity registration / discovery / DPNS-name bridge. Stateless
     * wrapper over the identity JNI surface; callers thread the wallet
     * handle + [signerHandle] / [mnemonicResolverHandle] into each call.
     * ← the identity slice of `ManagedPlatformWallet.swift`.
     */
    val identityRegistration: org.dashfoundation.dashsdk.identity.IdentityRegistration =
        org.dashfoundation.dashsdk.identity.IdentityRegistration(
            teardownGate,
            managerSignerHandle = { signerHandle },
            managerMnemonicResolverHandle = { mnemonicResolverHandle },
        )

    /**
     * Identity credit-movement bridge — transfer / withdraw / top-up.
     * Stateless wrapper over the credits JNI surface; callers thread the
     * wallet handle + [signerHandle] into each call. ← the credit-movement
     * slice of `ManagedPlatformWallet.swift`.
     */
    val identityCredits: org.dashfoundation.dashsdk.credits.IdentityCredits =
        org.dashfoundation.dashsdk.credits.IdentityCredits(
            teardownGate,
            managerSignerHandle = { signerHandle },
            managerMnemonicResolverHandle = { mnemonicResolverHandle },
        )

    /**
     * Rust-authoritative tracked locks eligible for generic identity
     * registration/top-up recovery. The JNI call copies and frees the native
     * list as one snapshot; Kotlin filters to funding types 0/1/2 and statuses
     * 0…3. Invitations, address/shielded locks, consumed rows, and malformed
     * rows are never offered by this generic surface.
     */
    suspend fun trackedIdentityRecoveryAssetLocks(
        walletId: ByteArray,
    ): List<TrackedAssetLock> = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes" }
        val native = mapNativeErrors {
            WalletManagerNative.trackedAssetLocks(managerHandle, walletId)
        }
        TrackedAssetLock.eligibleFromNative(native)
    }

    /**
     * Identity add/disable-keys bridge — the identity-update slice of
     * `ManagedPlatformWallet.swift` (`updateIdentity(addPublicKeys:...)`,
     * driven by Swift `AddIdentityKeyView`). Stateless; callers thread the
     * wallet handle + [signerHandle] into each call.
     */
    val identityUpdates: org.dashfoundation.dashsdk.identity.IdentityUpdates =
        org.dashfoundation.dashsdk.identity.IdentityUpdates(
            teardownGate,
            managerSignerHandle = { signerHandle },
            managerMnemonicResolverHandle = { mnemonicResolverHandle },
        )

    /**
     * Review, sign and submit a state transition an app built (App Connect
     * `dashpay://sign`), signed by this manager's signer. ← `AppTransition.swift`.
     */
    val appTransitions: org.dashfoundation.dashsdk.identity.AppTransitions =
        org.dashfoundation.dashsdk.identity.AppTransitions(teardownGate) { signerHandle }

    /**
     * Document purchase + set-price bridge — the document state-transition
     * slice of `ManagedPlatformWallet.swift` (driven by Swift
     * `DocumentWithPriceView`). Stateless; callers thread the wallet handle +
     * [signerHandle] into each call.
     */
    val documentTransactions: org.dashfoundation.dashsdk.documents.DocumentTransactions =
        org.dashfoundation.dashsdk.documents.DocumentTransactions(teardownGate)

    /** DPNS marketplace queries, trades, history and per-wallet sync. */
    val dpnsMarketplace: org.dashfoundation.dashsdk.dpns.DpnsMarketplace =
        org.dashfoundation.dashsdk.dpns.DpnsMarketplace(teardownGate)

    /**
     * Masternode contested-resource vote bridge — port of
     * `SDK.castContestedResourceVote` (driven by Swift `ContestDetailView`).
     * Stateless; callers thread the SDK handle into each call.
     */
    val voteCasting: org.dashfoundation.dashsdk.voting.VoteCasting =
        org.dashfoundation.dashsdk.voting.VoteCasting()

    /**
     * Decision proposal create and edit (protocol version 15): the decision proposal
     * slice of `ManagedPlatformWallet` (`ManagedPlatformWalletDecisionProposals.swift`).
     * Stateless; callers thread the wallet handle and [signerHandle] into each call. Reads
     * and the masternode vote are on `Sdk.decisionProposals`.
     */
    val decisionProposals: org.dashfoundation.dashsdk.voting.DecisionProposalTransactions =
        org.dashfoundation.dashsdk.voting.DecisionProposalTransactions(teardownGate)

    /**
     * Multiple choice proposal create and edit, and entering a choice (protocol version
     * 15): the multiple choice proposal slice of `ManagedPlatformWallet`
     * (`ManagedPlatformWalletMultipleChoiceProposals.swift`). Stateless; callers thread the
     * wallet handle and [signerHandle] into each call. Reads and the masternode vote are on
     * `Sdk.multipleChoiceProposals`.
     */
    val multipleChoiceProposals: org.dashfoundation.dashsdk.voting.MultipleChoiceProposalTransactions =
        org.dashfoundation.dashsdk.voting.MultipleChoiceProposalTransactions(teardownGate)

    // ── Native manager bundle ─────────────────────────────────────────

    /**
     * Where Rust keeps this manager's pending operations: Room, so that a
     * restart still knows them. Rust owns the reference it is given; the
     * store answers from [PendingOperationRowStore.activate] to
     * [PendingOperationRowStore.retire].
     */
    private val pendingOperationStore = PendingOperationRowStore(database, network)

    private val nativeInitialization = initializePlatformWalletNativeManager(
        nativeCreate = {
            WalletManagerNative.nativeCreate(
                sdk.handle,
                persistenceHandler,
                eventBridge,
                pendingOperationStore,
            )
        },
        nativeManagerHandle = WalletManagerNative::nativeManagerHandle,
        nativePersistenceCapabilitiesVersion =
            WalletManagerNative::nativePersistenceCapabilitiesVersion,
        nativePersistenceCapabilitiesBits = WalletManagerNative::nativePersistenceCapabilitiesBits,
        nativeDestroy = WalletManagerNative::nativeDestroy,
        activatePendingOperationStore = pendingOperationStore::activate,
        retirePendingOperationStore = pendingOperationStore::retire,
        cancelScope = scope::cancel,
        closeMnemonicResolver = mnemonicResolver::close,
        closeSigner = signer::close,
        closePersistenceHandler = persistenceHandler::close,
    )

    private val bundleRef: AtomicLong = AtomicLong(nativeInitialization.bundle)

    /** Raw native manager `Handle` (for the sync / wallet-accessor calls). */
    internal val managerHandle: Long = nativeInitialization.managerHandle

    /** Effective persistence contract captured during native initialization. */
    val persistenceCapabilities: PlatformWalletPersistenceCapabilities =
        nativeInitialization.persistenceCapabilities

    // ── Published wallet map ──────────────────────────────────────────

    private val _wallets = MutableStateFlow<Map<String, ManagedPlatformWallet>>(emptyMap())

    /**
     * All wallets currently held by the Rust manager, keyed by walletId
     * hex. Mirror of the Swift `wallets` map — the Rust manager holds N
     * wallets concurrently; look up a specific wallet by its hex id.
     */
    val wallets: StateFlow<Map<String, ManagedPlatformWallet>> = _wallets.asStateFlow()

    // ── Wallet creation ───────────────────────────────────────────────

    /**
     * Create a wallet from a BIP39 mnemonic — port of Swift
     * `createWallet(mnemonic:network:name:)`.
     *
     * Ordering (matches Swift `CreateWalletView`): the FFI derives the
     * wallet from the phrase and returns the 32-byte id FIRST; only then
     * do we [WalletStorage.storeMnemonic] keyed by that id (the id is not
     * known until the FFI returns). The mnemonic never crosses to Rust
     * here beyond the derivation input — Kotlin only persists it.
     *
     * @param mnemonic the BIP39 phrase (English).
     * @param name optional label, persisted onto the Room wallet row —
     *   the Rust persister doesn't know user-facing labels, so Kotlin
     *   stamps it after the FFI returns the scoped id, exactly as Swift
     *   `CreateWalletView` writes `walletLabel` onto the persisted wallet
     *   (name via the manager + keychain metadata blob).
     * @param createDefaultAccounts whether to seed default accounts.
     * @param birthHeight the SPV compact-filter scan-start height.
     *   `null` (fresh wallet) resolves the birth height from SPV's
     *   confirmed header tip, so nothing funded before init is scanned.
     *   `0u` requests a full historical scan from genesis — pass it when
     *   **importing/restoring** an existing mnemonic so Core funds and
     *   payments received before this device registered the wallet are
     *   seen (`Some(h)` pins a specific height). Mirror of Swift
     *   `PlatformWalletManager.createWallet(..., birthHeight:)`
     *   (`birthHeight: showImportOption ? 0 : nil`).
     * @throws org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException
     *   (RETRYABLE after unlock) if the device is locked at entry AND the
     *   master key is actually lock-bound — decided by the Keystore itself
     *   via [WalletStorage.ensureMasterKeyNotLockBlocked]'s preflight
     *   encrypt, and thrown BEFORE the native create, so nothing was
     *   created and nothing needs rolling back — or if the Keystore denies
     *   the mnemonic store as device-locked after the false-locked bounded
     *   retry in [WalletStorage.storeMnemonic] is exhausted AND its
     *   last-rung degradation (re-encrypting under the never-lock-bound
     *   master alias) also failed (that path runs the full rollback below
     *   first). A locked device whose master key is NOT lock-bound
     *   (generated before a PIN was enrolled) proceeds normally, as does a
     *   device whose false-locked Keystore defect is already on record
     *   (mnemonic writes target the never-lock-bound alias, which no lock
     *   state can deny).
     *
     * @param mnemonicStorage where the mnemonic lives after this call.
     *   [MnemonicStorage.STORED] (the default) is everything above.
     *   [MnemonicStorage.HOST_HELD] writes no mnemonic: the phrase is held in
     *   memory for this process ([WalletStorage.holdsMnemonic]), so the
     *   Keystore is not asked and a locked device cannot refuse the create.
     *   After a process restart the wallet loads without a mnemonic until
     *   [unlockWalletWithMnemonic] hands it over again. When the create
     *   fails, the held phrase is forgotten, also in the case where the
     *   wallet's rows survive ([WalletCreateRollbackException]). It needs
     *   [createDefaultAccounts]: the check `unlockWalletWithMnemonic` runs
     *   compares the phrase with the wallet's BIP44 account 0, so a wallet
     *   without one could never be unlocked again.
     * @throws IllegalArgumentException for [MnemonicStorage.HOST_HELD] without
     *   [createDefaultAccounts]; nothing is created.
     *
     * @param passphrase the wallet's optional BIP-39 passphrase (the "25th
     *   word"), taken as typed. `null` and `""` create the wallet the phrase
     *   has without one; any other value creates a different wallet with a
     *   different id (`Mnemonic.walletId(mnemonic, passphrase, network)`).
     *   It is kept with the phrase, where [mnemonicStorage] says: stored with
     *   it ([WalletStorage.storeMnemonic]) or held with it in memory, and
     *   every derivation and signature of the wallet reads both. Rust refuses
     *   a passphrase of 1024 UTF-8 bytes or more, and one with a NUL is
     *   refused before the create, as `DashSdkError.InvalidParameter`. Port of
     *   Swift `createWallet(mnemonic:passphrase:...)`.
     *
     * Holds [walletLifecycleLock] for the whole call, rollback included, so a
     * [removeWallet] on any manager of the process waits for it and then
     * sees the rows it wrote.
     */
    suspend fun createWallet(
        mnemonic: String,
        name: String? = null,
        createDefaultAccounts: Boolean = true,
        birthHeight: UInt? = null,
        mnemonicStorage: MnemonicStorage = MnemonicStorage.STORED,
        passphrase: String? = null,
    ): ManagedPlatformWallet = walletLifecycleLock.withLock { withContext(Dispatchers.IO) {
        val hostHeld = mnemonicStorage == MnemonicStorage.HOST_HELD
        require(!hostHeld || createDefaultAccounts) {
            "a host-held mnemonic needs createDefaultAccounts: it is checked against BIP44 account 0 on unlock"
        }
        // Keeps the phrase where [mnemonicStorage] says: in the Keystore-wrapped
        // store, or in memory for a host that stores it itself.
        suspend fun keepMnemonic(walletId: ByteArray) {
            if (hostHeld) {
                walletStorage.holdMnemonic(walletId, mnemonic, passphrase)
            } else {
                walletStorage.storeMnemonic(walletId, mnemonic, passphrase)
            }
        }
        // Fail-fast pre-check BEFORE the native create: on a locked device
        // whose MASTER_ALIAS key is lock-bound (setUnlockedDeviceRequired)
        // the storeMnemonic step below is guaranteed to be denied, which
        // would force the full rollback dance. The pre-check preflights one
        // master-alias encrypt so the Keystore itself renders that verdict
        // (a key generated before any PIN existed carries no lock binding
        // and keeps working while locked — creation must proceed then).
        // Failing here instead means no native wallet was created, no Room
        // rows were written, and there is nothing to roll back — the typed
        // KeystoreDeviceLockedException tells the caller to retry after
        // unlock. A host-held mnemonic is never written, so there is nothing
        // the Keystore could deny.
        if (!hostHeld) walletStorage.ensureMasterKeyNotLockBlocked(operation = "createWallet")
        // Caller-allocated out-buffers: the JNI side validates both BEFORE
        // the native create so no fallible allocation follows the
        // persistence commit (a post-commit publish failure would strand
        // Room rows Kotlin has no id to clean up).
        val outHandle = LongArray(1)
        val walletId = ByteArray(32)
        mapNativeErrors {
            WalletManagerNative.createWalletFromMnemonicWithPassphrase(
                managerHandle,
                mnemonic,
                passphrase,
                network.ffiValue,
                createDefaultAccounts,
                birthHeight != null,
                (birthHeight ?: 0u).toInt(),
                outHandle,
                walletId,
            )
        }
        // Adopt the native handle into its AutoCloseable owner BEFORE the
        // fallible Keystore/Room steps — a raw jlong has no owner, so a
        // throw below would otherwise leak the Rust registry entry.
        val managed = ManagedPlatformWallet(
            handle = outHandle[0],
            walletId = walletId,
            gate = teardownGate,
            managerSignerHandle = { signerHandle },
            managerMnemonicResolverHandle = { mnemonicResolverHandle },
        )
        var mnemonicStored = false
        try {
            // Keep the mnemonic keyed by the id the FFI just derived.
            keepMnemonic(walletId)
            mnemonicStored = true

            // Persist the display name onto the Room row the persistence
            // callbacks just wrote (a persist step, not orchestration —
            // ← CreateWalletView.swift stamping the label per created wallet).
            name?.trim()?.takeIf { it.isNotEmpty() }?.let { label ->
                database.walletDao().updateName(walletId, label, System.currentTimeMillis())
            }

            // Un-tombstone LAST, once every fallible step above has
            // succeeded: wallet ids are deterministic (seed + network), so
            // a delete-then-reimport of the same phrase reuses this id and
            // needs any stale rejection from a prior removeWallet cleared —
            // but clearing it any earlier would open a window (this
            // function's own remaining fallible steps) where a stale
            // in-flight identity-key store from that PRIOR wallet instance
            // could slip through and resurrect owner-index state for a
            // wallet this call might still go on to fail.
            walletStorage.clearTombstone(walletId)
        } catch (t: Throwable) {
            // Default to (re-)arming the tombstone: most paths below fully
            // roll this wallet back (native unregister + Room cascade) or
            // leave it seedless/unusable, so a stale in-flight identity-key
            // store (from a PRIOR instance of this deterministic walletId)
            // resuming after this failure must not be allowed to write.
            // The ONE exception — the wallet actually SURVIVES as a valid,
            // loadable entity (Room rollback itself failed, so the rows
            // the original native create already wrote are still intact,
            // and the mnemonic is durable) — is un-armed again below once
            // that disposition is known. Best-effort: must not shadow the
            // real failure.
            runCatching { walletStorage.withPrivateKeyExclusion { tombstoneWallet(walletId) } }

            // Full rollback, not just the wrapper's Arc clone: the wallet is
            // already REGISTERED in the native manager and its persistence
            // callbacks may have written Room rows. The native remove only
            // unregisters — it fires no Room-cascading persistence callback
            // (same contract as removeWallet step 3) — so scrub the Room
            // footprint explicitly too, or the next loadPersistedWallets
            // resurrects the wallet as an orphan with no Keystore mnemonic.
            val nativeRollback = runCatching {
                mapNativeErrors { WalletManagerNative.removeWallet(managerHandle, walletId) }
            }
            val roomRollback = runCatching { persistenceHandler.deleteWalletData(walletId) }
            if (roomRollback.isFailure) {
                // The persisted rows could not be removed (likely the same
                // storage fault that failed the creation step). Retention
                // only helps if the phrase actually reached storage —
                // storeMnemonic itself may be what threw, and the caller
                // (CreateWalletScreen) holds the phrase only in a local
                // that dies with this failure. So make sure a copy
                // survives: retry the store now, and report the true
                // disposition either way instead of silently abandoning
                // the rows behind the creation error alone.
                if (!mnemonicStored) {
                    mnemonicStored = runCatching { keepMnemonic(walletId) }.isSuccess
                }
                if (!mnemonicStored) {
                    // Neither copy of the phrase is durable. Seedless rows
                    // must not survive if they can possibly be removed —
                    // retry the cascade once before reporting.
                    if (runCatching { persistenceHandler.deleteWalletData(walletId) }.isSuccess) {
                        if (hostHeld) walletStorage.forgetHeldMnemonic(walletId)
                        managed.close()
                        throw t
                    }
                }
                managed.close()
                val disposition = if (mnemonicStored) {
                    // The rows the ORIGINAL native create wrote are still
                    // intact (only this rollback's delete failed, not the
                    // create itself) and the mnemonic is durable — this
                    // wallet is a fully valid, loadable entity per
                    // loadPersistedWallets' contract (it restores whatever
                    // Room says exists, with no tombstone awareness of its
                    // own). Un-arm the tombstone the catch block's default
                    // just set, or every identity-key store against this
                    // wallet fails until process restart or a re-import.
                    runCatching { walletStorage.clearTombstone(walletId) }
                    if (hostHeld) {
                        // The rows survive, but the wallet is not loaded in
                        // this manager any more, so no phrase stays in memory
                        // for it: the host has the durable copy.
                        walletStorage.forgetHeldMnemonic(walletId)
                        "the host holds the mnemonic: load the wallet again and hand it " +
                            "over with unlockWalletWithMnemonic, or remove the wallet " +
                            "via removeWallet"
                    } else {
                        "the mnemonic is stored, so the wallet stays recoverable — " +
                            "retry cleanup via removeWallet"
                    }
                } else {
                    "the mnemonic could NOT be stored either — this exception " +
                        "carries the phrase, and the passphrase of a wallet " +
                        "created with one, as the last remaining copy; back " +
                        "both up now, then re-import them or remove the wallet " +
                        "via removeWallet"
                }
                // Typed, and — in the both-writes-and-both-deletes-failed
                // corner — carrying the phrase itself: the caller's local is
                // the only other copy and it dies with this failure, which
                // would leave the surviving rows permanently seedless.
                throw WalletCreateRollbackException(
                    walletId = walletId,
                    mnemonicStored = mnemonicStored,
                    mnemonic = if (mnemonicStored) null else mnemonic,
                    passphrase = if (mnemonicStored) null else passphrase?.takeIf { it.isNotEmpty() },
                    message = "createWallet failed and its rollback could not delete the " +
                        "persisted rows for wallet ${walletId.toHex()}; $disposition",
                    cause = t,
                ).apply {
                    roomRollback.exceptionOrNull()?.let(::addSuppressed)
                    nativeRollback.exceptionOrNull()?.let(::addSuppressed)
                }
            }
            // The Room rows are gone. INTENTIONALLY keep the stored
            // mnemonic: deleting it here could destroy the only durable
            // copy of the phrase — the UI holds it in a local the failure
            // path discards, and on a re-import/orphan-recovery create
            // the entry predates this call entirely, so scrubbing it
            // would erase a healthy wallet's seed. A wallet-less entry is
            // exactly what the orphan-mnemonic recovery flow surfaces on
            // next launch (recover / keep / delete — the user decides).
            // A host-held phrase is the opposite case: the host has the
            // durable copy, and this wallet is gone, so the copy in memory
            // goes with it.
            if (hostHeld) walletStorage.forgetHeldMnemonic(walletId)
            managed.close()
            throw t
        }
        _wallets.update { it + (walletId.toHex() to managed) }
        // A close that swept this manager's held mnemonics before the wallet
        // was published above did not see this one. Checked after publishing:
        // a close that begins later finds the wallet and forgets its phrase.
        if (hostHeld && isClosed) walletStorage.forgetHeldMnemonic(walletId)
        managed
    } }

    // ── Wallet deletion ───────────────────────────────────────────────

    /**
     * Fully wipe a wallet's Rust, Room, and Keystore footprint — port of
     * Swift `PlatformWalletManager.deleteWallet(walletId:)` (drives the
     * WalletDetailScreen "Delete Wallet" action / test CORE-17).
     *
     * A wallet whose stored row names another network, or does not record
     * its network, is refused with [IllegalArgumentException] before
     * anything is removed: a wallet id belongs to one network, and every step
     * below goes by the id alone, so it would delete that network's wallet.
     * Remove it with the manager of its own network. The check and every
     * step after it run under [walletLifecycleLock], which [createWallet] on
     * any manager of the process also holds, so a wallet another manager is
     * creating is never deleted halfway: this call waits for that create.
     *
     * Ordering is chosen for retry-safety and for serialization against
     * every key-producing path:
     *  1. `platform_wallet_manager_remove_wallet` unregisters the wallet
     *     in the Rust manager FIRST (same FFI the create-rollback path
     *     calls), quiescing the wallet's own operation sources. It must
     *     run BEFORE the exclusion section below and never inside it: a
     *     persistence callback parked at the handler's callback gate can
     *     be holding the native wallet-manager write lock, so taking the
     *     gate and then calling into the manager would deadlock (ABBA).
     *  2. Close + drop the [ManagedPlatformWallet] from [_wallets], and
     *     clear any DashPay unlock-status banner so a re-created wallet with
     *     the same deterministic id can't inherit a stale banner.
     *  3. Snapshot + secret deletion + Room cascade as ONE exclusion
     *     section, serialized against every key producer: the handler's
     *     callback gate excludes persistence callbacks (so no
     *     `onPersistIdentityKeyUpsert` can write a fresh `privkey.*`
     *     alias after the snapshot, and no changeset commit can
     *     resurrect rows after the cascade), and the [WalletStorage]
     *     private-key lock excludes app-side `storePrivateKey` writers —
     *     both taken in the same order the callback path takes them
     *     (gate at entry → key lock inside storePrivateKey). Within the
     *     section: enumerate the identity keys while the `public_keys`
     *     rows still exist, refcount shared aliases (keys another
     *     wallet's identity still references are retained — secrets are
     *     keyed globally by pubkey hex), delete the whole set in ONE
     *     DataStore edit (atomic: a failure deletes nothing, everything
     *     is retryable — every step is idempotent), then run the Room
     *     cascade, which also discards any open changeset round for this
     *     wallet.
     *  4. Delete the Keystore mnemonic last, so a mid-flight retry could
     *     still re-derive any missed key before the phrase is gone. A
     *     failure here PROPAGATES (post-cascade state is still recoverable:
     *     the orphan-mnemonic flow surfaces the leftover phrase on next
     *     launch, and re-running this method is a no-op up to this step) —
     *     silently reporting success would leave the seed behind without
     *     any signal to the caller.
     *
     * The derive/store lifecycle is fenced end to end: the sweep's
     * enumeration unions [PlatformWalletPersistenceHandler.pendingAliasesFor]
     * (aliases whose rows are still buffered in an open round), a late
     * `onPersistIdentityKeyUpsert` from an operation that survived the
     * unregistration skips its derive+store when the wallet row is gone
     * (checked under the same callback gate this section holds), and a
     * rolled-back round deletes the aliases it wrote — so a successful
     * wipe leaves no identity-key ciphertext behind.
     *
     * Deleting an already-removed wallet succeeds (each step is a no-op).
     * A wallet with no stored row is not refused, so the retry of an
     * interrupted removal still succeeds.
     *
     * Before step 1 a running search for the wallet's P2PQKH addresses
     * ([discoverP2pqkhAddresses]) is stopped and waited for, half a minute at
     * most, so its copy of the seed is gone before the phrase is. Rust writes
     * nothing for an unregistered wallet, so one that takes longer leaves no
     * rows behind.
     *
     * The body is [removeWalletFromDevice]; steps 1 and 2 are its
     * `unregister`.
     *
     * @param walletId the 32-byte network-scoped wallet id.
     * @throws IllegalArgumentException when [walletId] is not 32 bytes, or
     *   names a stored wallet of another network or of no recorded network
     *   (nothing is removed).
     */
    suspend fun removeWallet(walletId: ByteArray) = withContext(Dispatchers.IO) {
        require(walletId.size == 32) {
            "walletId must be 32 bytes, got ${walletId.size}"
        }

        // A search for the wallet's P2PQKH addresses may hold its seed.
        runningP2pqkhDiscoveries.withNoneOf(walletId.toHex(), P2PQKH_DISCOVERY_REMOVAL_WAIT) {
            unregisterAndWipe(walletId)
        }
    }

    /** Steps 1 to 4 of [removeWallet]. */
    private suspend fun unregisterAndWipe(walletId: ByteArray) {
        removeWalletFromDevice(walletId, network, persistenceHandler, database, walletStorage) {
            // 1. Unregister in the Rust manager. Native calls are forbidden
            //    inside the exclusion section — see the KDoc.
            mapNativeErrors { WalletManagerNative.removeWallet(managerHandle, walletId) }

            // 2. Drop the wrapper + banner state.
            val key = walletId.toHex()
            _wallets.value[key]?.let { runCatching { it.close() } }
            _wallets.update { it - key }
            _dashPayUnlockStatus.update { it - key }
            // A TXO-store reconcile in flight for any wallet stops at its next
            // page or store step (each re-checks under the callback gate, so
            // none writes after the cascade). Coarse on purpose — the
            // cadence re-runs the others. The native removal above already
            // forgot the wallet's reconcile cadence and place.
            txoReconcileEpoch.incrementAndGet()
        }
    }

    /**
     * Remove one identity from this device. Port of SwiftExampleApp's
     * `IdentitiesContentView.removeIdentityLocally` (#6084), with the live
     * wallet removal of dashpay/platform#6098 done first. Nothing is
     * broadcast and the identity stays on Platform; it can be loaded again.
     *
     * Rust removes the identity from every running wallet that manages it
     * (`platform_wallet_manager_remove_identity_from_device`), so no later
     * sync stores it again, or refuses while its DashPay contact request
     * channel is held. A refusal throws the platform-wallet
     * [org.dashfoundation.dashsdk.errors.DashSdkError] and nothing on the
     * device is deleted. Then the identity's Room rows go in one transaction,
     * then its stored private keys and masternode voting key; a secret the
     * secure storage refuses to delete after the rows are gone is reported in
     * [IdentityDeviceRemovalResult.keysLeft] instead of thrown. A key another
     * identity row references, or another wallet's owner index claims, is
     * kept. See [deleteIdentityFromDevice] for the order.
     *
     * Tied to this manager's [network]: an identity whose stored row is on
     * another network is refused with [IllegalArgumentException] and nothing
     * is removed; remove it with that network's manager.
     *
     * @param identityId the 32-byte identity id.
     */
    suspend fun removeIdentityFromDevice(identityId: ByteArray): IdentityDeviceRemovalResult =
        teardownGate.op {
            deleteIdentityFromDevice(
                identityId,
                network,
                persistenceHandler,
                database,
                walletStorage,
                removeFromLiveWallets = { id ->
                    mapNativeErrors { IdentityRemovalNative.removeIdentityFromDevice(managerHandle, id) }
                },
            )
        }

    // ── Watch-only restore ────────────────────────────────────────────

    /**
     * The restart reconstruction's usability test for the stored copy a row
     * names or left unchecked: [WalletStorage.isStoredCopyDecryptable], the
     * cheap check of whether the copy is there and readable (not stranded; no
     * decrypt, no prompt, no key generation). It does not consult
     * WalletStorage's rejected marker: whether Rust refused the copy as a
     * key's private key is that key's own record on its row
     * ([org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity.privateKeyRefused]),
     * which the reconstruction reads first.
     */
    private suspend fun isStoredPrivateKeyUsable(pubkeyHex: String): Boolean =
        walletStorage.isStoredCopyDecryptable(pubkeyHex)

    /**
     * Rehydrate wallets from Room on app launch — port of Swift
     * `loadFromPersistor()`.
     *
     * Calls `platform_wallet_manager_load_from_persistor`, which fires the
     * `onLoadWalletList` persistence callback; Rust reconstructs each
     * persisted wallet as watch-only. We then [WalletManagerNative.getWallet]
     * per restorable id to obtain a [ManagedPlatformWallet] handle.
     *
     * Idempotent: with no persisted state, leaves [wallets] untouched.
     *
     * On failure the manager is unchanged and still usable — fix the store
     * and call again, or destroy the manager and rebuild it.
     */
    suspend fun loadPersistedWallets(): List<ManagedPlatformWallet> = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.loadFromPersistor(managerHandle) }

        // Rebuild the durable "keys pending repair" state before the manager
        // is handed to the host (dashpay/platform#4060 finding 5): rows with
        // derivation breadcrumbs whose own record says Rust refused their
        // stored copy, or whose private half is missing or fails the CHEAP
        // capability check, re-seed pendingIdentityKeys, so a repair signal
        // recorded before a process death (or a blob stranded by a Keystore
        // keypair replacement) resurfaces on every launch.
        try {
            persistenceHandler.reconstructPendingIdentityKeysFromPersistence(
                isStoredPrivateKeyUsable = ::isStoredPrivateKeyUsable,
            )
        } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
            // NEVER swallow structured-concurrency cancellation from the
            // suspend reconstruction — rethrow so a cancelled load propagates
            // (dashpay/platform#4183 review). A best-effort reconstruction
            // failure is fine to absorb (the repair signal reconstructs on the
            // next launch), but cancellation must not be masked.
            throw cancellation
        } catch (t: Throwable) {
            android.util.Log.w(
                "PlatformWalletManager",
                "pending-identity-key reconstruction failed on load; repair signals will be " +
                    "rebuilt on the next launch",
                t,
            )
        }

        // Finish identity-key deletes an identity removal recorded but could
        // not settle before (a failed round-end settle, a process death):
        // best effort, retried on the next launch or removal.
        try {
            persistenceHandler.settlePendingIdentityKeyDeletesNow()
        } catch (cancellation: kotlin.coroutines.cancellation.CancellationException) {
            throw cancellation
        } catch (t: Throwable) {
            android.util.Log.w(
                "PlatformWalletManager",
                "pending identity-key deletes not settled on load; retried later",
                t,
            )
        }

        // Room is the source of truth for the restorable id list — the same
        // rows the load callback just fed to Rust. Scope to THIS network so
        // a per-network manager only restores its own wallets (matching the
        // network lock and the Swift persistence handler's network scoping).
        val ids = database.walletDao().getByNetwork(network.ffiValue)
            .map { it.walletId }
            .filter { it.size == 32 }

        val restored = ArrayList<ManagedPlatformWallet>(ids.size)
        for (walletId in ids) {
            val handle = try {
                mapNativeErrors { WalletManagerNative.getWallet(managerHandle, walletId) }
            } catch (_: Exception) {
                // One wallet failing (id/xpub drift) doesn't fail the batch.
                continue
            }
            val managed = ManagedPlatformWallet(
                handle = handle,
                walletId = walletId,
                gate = teardownGate,
                managerSignerHandle = { signerHandle },
                managerMnemonicResolverHandle = { mnemonicResolverHandle },
            )
            restored.add(managed)
            // Publish into [wallets] BEFORE unlocking (Swift's per-wallet
            // ordering): the unlock writes onto [dashPayUnlockStatus], and
            // the 1 Hz poll prunes status keys absent from [wallets] — a
            // publish-after-unlock ordering would let the prune silently
            // drop a just-published seedMismatch.
            _wallets.update { it + (walletId.toHex() to managed) }

            // Seedless unlock of the just-restored external-signable wallet:
            // verify the Keystore-resolved seed binds to this wallet and
            // drain any deferred contact-crypto. Best-effort, per wallet —
            // this call is LOAD-BEARING for DashPay recovery: the deferred
            // contact-crypto queue is in-memory only. The load just queued
            // the accounts missing for the restored contacts, and this drain
            // builds them, so the Core sync watches what those contacts pay
            // to. A contact the sweep finds later is queued then, and waits
            // for the next unlock or signer-present DashPay action. Mirrors
            // Swift `loadFromPersistor`.
            try {
                unlockWalletFromKeystore(managed)
            } catch (_: Exception) {
                // Outcome is published on [dashPayUnlockStatus] (seedMismatch
                // for a binding rejection); one wallet's unlock failure can't
                // fail the whole restore — the wallet simply stays
                // external-signable.
            }
        }
        // Banner state (pendingAccountBuilds) must refresh whenever wallets
        // exist, independent of whether the sweep service was started.
        if (restored.isNotEmpty()) startDashPayStatusPolling()
        restored
    }

    /**
     * Reveal the private key of [address], one of the tracked core addresses
     * of the wallet [walletId], as hex and WIF. Port of Swift's
     * `ManagedPlatformWallet.coreAddressPrivateKey(address:)`
     * (`ManagedPlatformWallet.swift`), bridging
     * `platform_wallet_address_private_key`.
     *
     * Rust finds the address in the wallet's account pools, reads the mnemonic
     * through this manager's resolver and derives the key; Kotlin only decodes
     * the result. Which addresses have a key to reveal is Rust's answer: an
     * empty or malformed address, one the wallet does not track, or a DashPay
     * contact's external address whose key the wallet never held, throws the
     * [org.dashfoundation.dashsdk.errors.DashSdkError] Rust reports.
     *
     * Swift builds a resolver per call; here the call borrows this manager's
     * resolver under this manager's teardown gate, so the wallet and the
     * resolver always come from the same live manager and no caller-supplied
     * handle reaches native code.
     *
     * Gate this behind device authentication before calling it. The caller
     * owns the result and should [CoreAddressPrivateKey.clear] it when the key
     * leaves the screen. If the calling coroutine is cancelled after the native
     * call returns, the key is cleared here instead of being handed back.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError.NotFound when no
     *   wallet with [walletId] is loaded in this manager.
     */
    suspend fun coreAddressPrivateKey(
        walletId: ByteArray,
        address: String,
    ): CoreAddressPrivateKey = teardownGate.opWithCleanupOnCancellation(cleanup = { it.clear() }) {
        val wallet = wallet(forWalletId = walletId)
            ?: throw DashSdkError.NotFound("wallet ${walletId.toHex()} is not loaded")
        val blob = mapNativeErrors {
            AddressPrivateKeyNative.revealCoreAddressPrivateKey(
                wallet.handle,
                mnemonicResolverHandle,
                address,
            )
        }
        CoreAddressPrivateKey.decodeAndWipe(blob)
    }

    /**
     * Reveal the private key of [address] at the path
     * [ManagedPlatformWallet.findBip44AddressPath] finds in the wallet
     * [walletId], as hex and WIF. Port of Swift's
     * `ManagedPlatformWallet.bip44AddressPrivateKey(address:storage:)`
     * (`SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`), bridging `platform_wallet_bip44_address_private_key`.
     *
     * Unlike [coreAddressPrivateKey], the address need not be one the wallet
     * tracks: Rust scans BIP-44 account 0 for it. The key source, the resolver
     * borrow, the teardown gate, device authentication and clearing the result
     * are as for [coreAddressPrivateKey].
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError.NotFound when no
     *   wallet with [walletId] is loaded in this manager; the
     *   [org.dashfoundation.dashsdk.errors.DashSdkError] Rust reports when the
     *   scan does not reach [address], the wallet has no BIP-44 account 0, or
     *   the derive fails.
     */
    suspend fun bip44AddressPrivateKey(
        walletId: ByteArray,
        address: String,
    ): CoreAddressPrivateKey = teardownGate.opWithCleanupOnCancellation(cleanup = { it.clear() }) {
        val wallet = wallet(forWalletId = walletId)
            ?: throw DashSdkError.NotFound("wallet ${walletId.toHex()} is not loaded")
        val blob = mapNativeErrors {
            AddressPrivateKeyNative.revealBip44AddressPrivateKey(
                wallet.handle,
                mnemonicResolverHandle,
                address,
            )
        }
        CoreAddressPrivateKey.decodeAndWipe(blob)
    }

    /** The managed wallet with the given 32-byte id, or null if not loaded. */
    fun wallet(forWalletId: ByteArray): ManagedPlatformWallet? =
        _wallets.value[forWalletId.toHex()]

    // ── Sync lifecycle (mirror of Swift start/stop) ───────────────────

    suspend fun startPlatformAddressSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncStart(managerHandle) }
    }

    suspend fun stopPlatformAddressSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncStop(managerHandle) }
    }

    suspend fun isPlatformAddressSyncRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncIsRunning(managerHandle) }
    }

    /**
     * Run one platform-address sync pass across all registered wallets now —
     * port of Swift's `syncPlatformAddressNow()`
     * (`PlatformWalletManagerAddressSync.swift`). Independent of the
     * background loop: it never starts or stops it, so it is safe to call
     * while the loop runs. Returns once the pass ends (network-bound,
     * seconds); returns without doing anything when a pass is already in
     * flight. Per-wallet failures do not throw; they arrive on [syncEvents]
     * like the loop's, and the pass updates [lastPlatformAddressSyncUnixSeconds].
     *
     * Returns the pass's id, the `passId` its [syncEvents] carry, or 0 when
     * no pass ran (one was already in flight, or a reset or teardown was
     * under way). Rust numbers a manager's passes from 1 in the order they
     * start, the loop's included, and never reuses one, a reset included:
     * after [resetPlatformAddressSyncState], drop every event whose id is
     * below the one this returns.
     *
     * Cancelling the caller does not interrupt a pass already started in
     * native code; it finishes in the background.
     *
     * Do not call the blocking [close] from a [syncEvents] collector that
     * runs inline on the event (for example one on `Dispatchers.Unconfined`).
     * The pass's events are delivered while this call still holds the
     * native manager registry, and [close] blocks that delivery until
     * native teardown can take the registry, so neither returns. Use
     * [closeSuspending] there instead: it suspends before the native
     * teardown, so the event delivery returns and the pass can finish.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError on a native failure
     *   (for example after [close]).
     */
    suspend fun syncPlatformAddressNow(): Long = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncNow(managerHandle) }
    }

    /**
     * Whether a platform-address sync pass is in flight right now (from the
     * loop or [syncPlatformAddressNow]) — port of Swift's
     * `isPlatformAddressSyncing()` (`PlatformWalletManagerAddressSync.swift`).
     * Distinct from
     * [isPlatformAddressSyncRunning], which reports whether the loop is alive.
     */
    suspend fun isPlatformAddressSyncing(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncIsSyncing(managerHandle) }
    }

    /**
     * Unix seconds of the last completed platform-address sync pass, or 0
     * when none has run on this manager — port of Swift's
     * `lastPlatformAddressSyncUnixSeconds()`
     * (`PlatformWalletManagerAddressSync.swift`).
     */
    suspend fun lastPlatformAddressSyncUnixSeconds(): Long = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.platformAddressSyncLastSyncUnixSeconds(managerHandle) }
    }

    // ── State transition watch (`state_transition_watch.rs`) ─────────
    //
    // The manager's event subscription that wakes the platform address and
    // DashPay sync coordinators on a match, so their timers are only a
    // backstop while it streams. platform-wallet runs it; these read and set
    // it, one native call each.

    /**
     * Whether the state transition watch's thread runs
     * (`platform_wallet_manager_state_transition_watch_is_running`). The
     * platform address and DashPay sync coordinators start it when their
     * loops start.
     */
    suspend fun isStateTransitionWatchRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.stateTransitionWatchIsRunning(managerHandle) }
    }

    /**
     * Whether a working stream covers at least one running sync coordinator,
     * whose timer is then only a backstop
     * (`platform_wallet_manager_state_transition_watch_is_streaming`).
     */
    suspend fun isStateTransitionWatchStreaming(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.stateTransitionWatchIsStreaming(managerHandle) }
    }

    /**
     * Stream the wallets' platform addresses too, so platform address sync
     * runs on a match and polls only as a backstop, or stop
     * (`platform_wallet_manager_state_transition_watch_set_stream_platform_addresses`).
     * Off by default on every new manager: an app that keeps this as a
     * preference applies it each time it builds one.
     *
     * **What it reveals:** the subscription names every address a wallet has
     * derived, used or not, in one request to each node it streams from, for
     * as long as it runs, so those nodes learn which addresses belong
     * together. Platform address sync on its own reads balances in chunks of
     * the address tree that hide each address among others, and names an
     * address only when it spends from it. Turn this on only where faster
     * balance updates are worth that.
     *
     * A transition that failed is never streamed, though it can still change
     * an address's balance (a failed spend still pays its fee); the backstop
     * pass shows it.
     */
    suspend fun setStreamPlatformAddresses(enabled: Boolean): Unit = withContext(Dispatchers.IO) {
        mapNativeErrors {
            WalletManagerNative.stateTransitionWatchSetStreamPlatformAddresses(managerHandle, enabled)
        }
    }

    /**
     * Whether the wallets' platform addresses are streamed
     * (`platform_wallet_manager_state_transition_watch_streams_platform_addresses`);
     * see [setStreamPlatformAddresses].
     */
    suspend fun streamsPlatformAddresses(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.stateTransitionWatchStreamsPlatformAddresses(managerHandle) }
    }

    /**
     * Whether the native manager has frozen its durable sync watermark this
     * session (dashpay/platform#4069). `true` means the wallet-event adapter
     * had a persistence `store()` rejected — the one remaining fault trigger;
     * the lossless persistence channel cannot drop or lag events —
     * so the persisted `syncedHeight` is deliberately held behind the chain
     * tip and a rescan is pending on the next launch. Poll this to surface a
     * hard "verification failed / rescan pending" state instead of leaving
     * the fault visible only in the error logs.
     *
     * The flag latches: once `true` it stays `true` for this manager
     * instance's lifetime (a destroyed-and-recreated manager — e.g. a network
     * switch through WalletManagerStore — starts unlatched).
     */
    suspend fun syncFaultDetected(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.syncFaultDetected(managerHandle) }
    }

    /**
     * Reset the platform-address (BLAST) sync state — port of Swift
     * `resetPlatformAddressSyncState()`. Quiesces the loop (leaves it
     * restartable, does NOT auto-restart), then clears each wallet's credit
     * balances and the provider watermark/seed so the next start rescans from
     * scratch; the durable address derivation state is preserved. For a host
     * that deletes its own platform-address rows afterwards; to recover a
     * wallet without deleting anything use [resyncWallet].
     *
     * Ends every [discoverP2pqkhAddresses] called before this returns: none
     * writes after the reset. Throws when one does not end within half a
     * minute. The wallets are reset one after another, so the ones before it
     * are reset then and it and the later ones are not: call this again until
     * it succeeds before clearing any stored row.
     */
    suspend fun resetPlatformAddressSyncState() = withContext(Dispatchers.IO) {
        runningP2pqkhDiscoveries.stoppedDuringReset {
            mapNativeErrors { WalletManagerNative.platformAddressSyncReset(managerHandle) }
        }
        // The reset drained the pass in flight, whose events were delivered
        // before it returned: no pass completes between it and this clear.
        platformAddressSyncPasses.clear()
    }

    /**
     * Per-account balance snapshot for [walletId] as a JSON array string
     * (see `DashpayNative.walletManagerAccountBalances` for the row
     * shape) — drives the DashPay tab's account balance display. Port of
     * Swift `PlatformWalletManager.accountBalances(for:)`.
     */
    suspend fun accountBalances(walletId: ByteArray): String? = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.walletManagerAccountBalances(managerHandle, walletId) }
    }

    /**
     * The DashPay profile [identityId] (32 bytes) publishes on Platform now,
     * fetched with proof: any identity, not only one a wallet holds, so it
     * needs no wallet and no key. Returns a JSON object string in the shape
     * of `Dashpay.getProfile` (the same fields, published payment addresses
     * included, sanitized the same way by `platform-wallet`), or null when
     * the identity has no profile, which is also the answer for an identity
     * the network does not hold. A network or proof failure throws. Nothing
     * is read from or written to the wallets' profile caches. Blocking
     * network call; runs on IO. Port of Swift
     * `PlatformWalletManager.fetchDashPayProfile(identityId:)`.
     */
    suspend fun fetchDashPayProfile(identityId: ByteArray): String? = teardownGate.op {
        require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
        mapNativeErrors { DashpayNative.walletManagerFetchDashPayProfile(managerHandle, identityId) }
    }

    /**
     * Reconcile the Room `txos` mirror of [walletId] against the engine,
     * once the SPV scan has reached a trustworthy steady state — the Kotlin
     * port of Swift's `reconcileCoreTxoStore(for:)` (dashpay/platform#4638
     * Part 2). The mirror is what the engine is restored from at every
     * launch, so this inserts engine coins the store lacks and marks spent
     * the rows the engine proves spent; it never deletes a row, never
     * un-marks one, and never acts on absence. See
     * [PlatformWalletPersistenceHandler.reconcileTxos] for the passes.
     *
     * Whether the run may start is the native start gate's decision
     * ([WalletManagerNative.walletManagerTxoReconcileBegin], backed by
     * `platform_wallet::manager::txo_reconcile`): one run per wallet at a
     * time, SPV in steady state with a scan tip, no latched sync fault
     * ([syncFaultDetected]), and the wallet's own scan watermark as the
     * engine holds it within the native margin of the tip. Each refusal is a
     * [TxoReconcileOutcome.Skipped], not an error; so is a closed manager or
     * a wallet this manager has not loaded, checked here first.
     *
     * How much one run reads, and where it starts, are the native
     * reconciler's decisions too: begin says where the run starts, every
     * engine read is one page of the run's budget, and the handler reports
     * each page it applied, which is what moves the wallet's place. A larger
     * inventory is finished by the wallet's later runs, each picking up
     * where the previous one stopped (the report's `stoppedOnBudget` and
     * `resumedFromCheckpoint`).
     *
     * The run holds a [teardownGate] borrow, so the native manager is not
     * destroyed under an engine read. A granted begin is always followed by
     * the release of the last page's engine guard and then the native
     * finish ([endTxoReconcileRun]) — after a completed run, a failed page,
     * an exception or a cancelled caller alike: a claim left behind would
     * refuse every later run of the wallet as
     * [TxoReconcileSkipReason.ALREADY_RUNNING], and a guard left behind
     * would hold the engine's writers off. [closeSuspending] and
     * [removeWallet] move [txoReconcileEpoch] first, and the run stops
     * between pages, reporting `completed = false`; such a run does not
     * restart the wallet's cadence (the native removal already forgot the
     * removed wallet's cadence and place).
     *
     * Runs automatically when the native schedule says so (see
     * [maybeReconcileTxoStores]); hosts may also call it. Logs one skip
     * line (reason and wallet reference) or the handler's summary line —
     * counts and reference digests only.
     */
    suspend fun reconcileTxoStore(walletId: ByteArray): TxoReconcileOutcome {
        val walletRef = logReference(walletId)
        fun skip(reason: TxoReconcileSkipReason): TxoReconcileOutcome {
            android.util.Log.d(
                "PlatformWalletManager",
                "txos reconcile: skipped reason=${reason.name} wallet=$walletRef",
            )
            return TxoReconcileOutcome.Skipped(reason)
        }
        if (isClosed) return skip(TxoReconcileSkipReason.MANAGER_CLOSED)
        if (walletId.size != 32 || _wallets.value[walletId.toHex()] == null) {
            return skip(TxoReconcileSkipReason.WALLET_UNKNOWN)
        }
        val generation = txoReconcileEpoch.get()
        val isCancelled = { isClosed || txoReconcileEpoch.get() != generation }
        // Closed, or a wallet was removed since this run was asked for: a
        // removed and re-added wallet must not be claimed by a run of the
        // lifecycle before it.
        fun stale() = skip(
            if (isClosed) TxoReconcileSkipReason.MANAGER_CLOSED else TxoReconcileSkipReason.WALLET_UNKNOWN,
        )
        return try {
            teardownGate.withOp {
                if (isCancelled()) return@withOp stale()
                val startOut = IntArray(1)
                val storeAfterOut = arrayOfNulls<ByteArray>(1)
                // NonCancellable: a RUN return holds a native claim that only
                // the `finally` below releases. A cancellable withContext would
                // discard that result and throw before the `try` is entered,
                // leaking the claim for the rest of the session. Cancellation
                // is still observed at the first suspension inside the `try`.
                val gate = withContext(NonCancellable + Dispatchers.IO) {
                    mapNativeErrors {
                        WalletManagerNative.walletManagerTxoReconcileBegin(
                            managerHandle, walletId, startOut, storeAfterOut,
                        )
                    }
                }
                if (gate != WalletManagerNative.TXO_RECONCILE_GATE_RUN) {
                    return@withOp skip(TxoReconcileSkipReason.fromGateCode(gate))
                }
                val engine = NativeTxoReconcileEngine(managerHandle, walletId, walletRef)
                var ran = false
                try {
                    // Inside the `try`, so a start this build cannot read
                    // still releases the claim.
                    val start = txoReconcileStart(startOut[0], storeAfterOut[0])
                    if (isCancelled()) return@withOp stale()
                    val report = persistenceHandler.reconcileTxos(
                        walletId = walletId,
                        start = start,
                        engine = engine,
                        isCancelled = isCancelled,
                    )
                    // A run a close or a removal overtook stopped early, and
                    // does not restart the cadence of a wallet that may be
                    // gone or added again.
                    ran = !isCancelled()
                    TxoReconcileOutcome.Reconciled(report)
                } finally {
                    // The teardown borrow is still held, so the handle is live.
                    withContext(NonCancellable + Dispatchers.IO) {
                        endTxoReconcileRun(
                            walletRef = walletRef,
                            freeHeldVerdicts = engine::releaseVerdicts,
                            finish = {
                                mapNativeErrors {
                                    WalletManagerNative.walletManagerTxoReconcileFinish(managerHandle, walletId, ran)
                                }
                            },
                        )
                    }
                }
            }
        } catch (cancelled: CancellationException) {
            // A subclass of IllegalStateException on the JVM: rethrow it
            // before the catch below can turn a cancellation into a skip.
            throw cancelled
        } catch (closing: IllegalStateException) {
            // The teardown gate refuses new borrows once close began.
            if (isClosed) skip(TxoReconcileSkipReason.MANAGER_CLOSED) else throw closing
        }
    }

    /**
     * The handler's view of where a reconcile run starts, from what
     * [WalletManagerNative.walletManagerTxoReconcileBegin] wrote to
     * `outStart[0]` and `outStoreAfter[0]`. A code this build does not know,
     * or a classify start with no store cursor, is a contract violation
     * between the JNI layer and this reader and throws.
     */
    private fun txoReconcileStart(
        code: Int,
        storeAfter: ByteArray?,
    ): PlatformWalletPersistenceHandler.TxoReconcileStart = when (code) {
        WalletManagerNative.TXO_RECONCILE_START_HEAL ->
            PlatformWalletPersistenceHandler.TxoReconcileStart.NewCycle
        WalletManagerNative.TXO_RECONCILE_START_HEAL_RESUMED ->
            PlatformWalletPersistenceHandler.TxoReconcileStart.HealResumed
        WalletManagerNative.TXO_RECONCILE_START_CLASSIFY ->
            PlatformWalletPersistenceHandler.TxoReconcileStart.Classify(
                checkNotNull(storeAfter) { "a classify start carries no store cursor" },
            )
        else -> error("unknown reconcile start $code")
    }

    /**
     * The engine side of one claimed reconcile run, over the native calls —
     * the Kotlin twin of Swift's `NativeCoreTxoReconcileEngine`. Each call
     * runs off the caller's thread; a native failure is logged by kind and
     * exception type only (the message of a native error can echo the input
     * it rejected) and becomes the null the handler's stop-and-report
     * contract is written against.
     *
     * [held] is the engine guard the last heal page or classification is
     * held under, 0 when none is. A held read keeps the guard it wrote to
     * `outHeld` even when the call failed after writing it, and a guard the
     * handler did not release is freed, never overwritten.
     */
    private class NativeTxoReconcileEngine(
        private val managerHandle: Long,
        private val walletId: ByteArray,
        private val walletRef: String,
    ) : PlatformWalletPersistenceHandler.TxoReconcileEngine {
        private val held = AtomicLong(0L)

        override suspend fun healPage(limit: Int): String? = call("engine inventory page") {
            val outHeld = LongArray(1)
            try {
                WalletManagerNative.walletManagerTxoHealPageJson(managerHandle, walletId, limit, outHeld)
            } finally {
                keepHeld(outHeld)
            }
        }

        override suspend fun healPageApplied(): Boolean? = call("heal page applied") {
            WalletManagerNative.walletManagerTxoReconcileHealPageApplied(managerHandle, walletId)
        }

        override suspend fun classify(queriesJson: String): PlatformWalletPersistenceHandler.OutpointVerdicts? =
            call("outpoint classification") {
                val outHeld = LongArray(1)
                val outBudgetSpent = BooleanArray(1)
                try {
                    WalletManagerNative.walletManagerTxoReconcileClassifyOutpoints(
                        managerHandle, walletId, queriesJson, outBudgetSpent, outHeld,
                    )?.let { classes ->
                        PlatformWalletPersistenceHandler.OutpointVerdicts(classes, outBudgetSpent[0])
                    }
                } finally {
                    keepHeld(outHeld)
                }
            }

        override suspend fun classifyPageApplied(nextAfter: ByteArray?): Boolean? = call("classify page applied") {
            WalletManagerNative.walletManagerTxoReconcileClassifyPageApplied(managerHandle, walletId, nextAfter)
        }

        override fun retryStalePage(staleInARow: Int): Boolean =
            // A failed call stops the run: retrying is the engine's call,
            // and an engine that cannot answer has not allowed it.
            runCatching { WalletManagerNative.txoReconcileRetryStalePage(staleInARow) }.getOrDefault(false)

        /**
         * Release the guard [held] carries, at most once (the value is taken
         * out before it is freed). The native free takes no manager handle
         * and never waits: it must complete while a registry writer — a
         * manager being created or destroyed — is queued behind a native
         * read that waits on the engine behind a writer that waits on this
         * guard.
         */
        override fun releaseVerdicts() {
            val token = held.getAndSet(0L)
            if (token != 0L) WalletManagerNative.txoReconcileHeldVerdictsFree(token)
        }

        private fun keepHeld(outHeld: LongArray) {
            val previous = held.getAndSet(outHeld[0])
            if (previous != 0L) WalletManagerNative.txoReconcileHeldVerdictsFree(previous)
        }

        private suspend fun <T> call(what: String, read: () -> T): T? =
            withContext(Dispatchers.IO) {
                txoReconcileOrNull(
                    onFailure = { android.util.Log.w("PlatformWalletManager", it) },
                    what = "$what failed",
                    walletRef = walletRef,
                ) { mapNativeErrors { read() } }
            }
    }

    /**
     * Have Rust store the DashPay payment history of one identity again, so its
     * [org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity]
     * rows are what the wallet holds. Rust stores a payment by itself when it
     * records or changes one; this is for rows that are missing or behind.
     *
     * Rust writes the rows, in order with the chain forks that take a
     * confirmation back. Written from here, a history read before a fork could
     * land after it.
     *
     * Returns the payments JSON, or null when [identityId] isn't managed by the
     * wallet. Port of Swift
     * `PlatformWalletManager.refreshDashPayPayments(walletId:identityId:)`.
     */
    suspend fun refreshDashPayPayments(walletId: ByteArray, identityId: ByteArray): String? =
        withContext(Dispatchers.IO) {
            val managed = requireNotNull(wallet(forWalletId = walletId)) {
                "no loaded wallet with id ${walletId.toHex()}"
            }
            managed.dashpay.payments(identityId) ?: return@withContext null
            mapNativeErrors { DashpayNative.storeDashPayPaymentsAgain(managed.handle, identityId) }
            managed.dashpay.payments(identityId)
        }

    suspend fun startIdentitySync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.identitySyncStart(managerHandle) }
    }

    suspend fun stopIdentitySync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.identitySyncStop(managerHandle) }
    }

    suspend fun isIdentitySyncRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.identitySyncIsRunning(managerHandle) }
    }

    /**
     * Add or replace the identity-token sync registry row for [identityId],
     * watching [tokenIds] (each a 32-byte token id; a repeated id is watched
     * once). Each sync pass then reads these balances and persists them
     * through `onPersistTokenBalanceUpsert` into the `token_balances` table;
     * a token the identity does not hold yet stays watched. A second call
     * replaces the native registry row with zero-balance placeholders and
     * resets its sync timestamp; it does not change rows already stored in
     * Room. An empty [tokenIds] stops the identity's watches.
     *
     * Port of Swift's `PlatformWalletManager.registerIdentityForTokenSync`
     * (`PlatformWalletManagerIdentitySync.swift`).
     */
    suspend fun registerIdentityForTokenSync(
        identityId: ByteArray,
        tokenIds: List<ByteArray>,
    ) = withContext(Dispatchers.IO) {
        val flatTokenIds = flattenTokenSyncIds(identityId, tokenIds)
        mapNativeErrors {
            WalletManagerNative.identitySyncRegisterIdentity(
                managerHandle,
                identityId,
                flatTokenIds,
            )
        }
    }

    /**
     * Run one identity-token sync pass across every registered identity now,
     * returning when it completes. When a pass is already running it first
     * waits for that pass to finish, since it may have read the watch list
     * before the latest [registerIdentityForTokenSync], and then runs a pass
     * that covers it. Throws [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.WalletOperation]
     * when no pass ran (the manager is shutting down, or other passes held
     * the slot past the wait budget).
     *
     * Port of Swift's `PlatformWalletManager.syncIdentityTokensNow()`
     * (`PlatformWalletManagerIdentitySync.swift`).
     */
    suspend fun syncIdentityTokensNow() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.identitySyncSyncNow(managerHandle) }
    }

    /**
     * Start the shielded sync loop. Only meaningful when the native
     * library was built with shielded support ([Sdk.hasShielded]); the
     * Rust entry point is absent otherwise and this throws.
     */
    suspend fun startShieldedSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.shieldedSyncStart(managerHandle) }
    }

    suspend fun stopShieldedSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.shieldedSyncStop(managerHandle) }
    }

    suspend fun isShieldedSyncRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.shieldedSyncIsRunning(managerHandle) }
    }

    /**
     * Whether a shielded sync **pass is currently in flight** — port of
     * Swift's `PlatformWalletManager.isShieldedSyncing()` (polled into
     * `shieldedSyncIsSyncing`). Distinct from [isShieldedSyncRunning], which
     * reports whether the background *loop* is alive and stays `true` for its
     * whole lifetime (including between passes). Use this — not the loop-alive
     * flag — for the UI "syncing…" indicator.
     */
    suspend fun isShieldedSyncing(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.shieldedSyncIsSyncing(managerHandle) }
    }

    /**
     * Configure the network-scoped shielded coordinator — port of Swift's
     * `PlatformWalletManager.configureShielded(dbPath:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Opens (or creates) the
     * per-network commitment-tree SQLite file at [dbPath]; every subsequent
     * [bindShielded] on this manager reuses the one handle. Idempotent at
     * the path level: the same path no-ops, a different path throws (the
     * SQLite handle can't be repointed mid-flight). Must run before any
     * [bindShielded]. Only meaningful on a shielded build ([Sdk.hasShielded]);
     * the native entry point is absent otherwise and this throws.
     *
     * The same file keeps the atomic batches the manager's wallets sign. From
     * this call on `executeBatch`, `listPendingBatches`, `retryPendingBatch` and
     * `resolvePendingBatch` work for every wallet of the manager, the ones
     * created or loaded later included, with no [bindShielded] and no seed.
     * Before it they fail with native code 110
     * (`DashSdkError.PlatformWallet.PendingBatchStoreUnavailable`).
     */
    suspend fun configureShielded(dbPath: String) = withContext(Dispatchers.IO) {
        require(dbPath.isNotBlank()) { "dbPath must not be blank" }
        mapNativeErrors { WalletManagerNative.shieldedConfigure(managerHandle, dbPath) }
    }

    /**
     * Derive Orchard keys for [walletId] from this manager's mnemonic
     * resolver and register the ZIP-32 account indices in [accounts] on the
     * shielded coordinator — port of Swift's
     * `PlatformWalletManager.bindShielded(walletId:resolver:accounts:)`
     * (`PlatformWalletManagerShieldedSync.swift`); the resolver is the
     * manager-owned one rather than a per-call parameter, matching the
     * other resolver-keyed wrappers here. The resolver fires exactly once;
     * mnemonic and seed are zeroized Rust-side before this returns.
     * Requires a prior [configureShielded]; idempotent — a second call
     * replaces the previous binding for the same wallet. Only meaningful on
     * a shielded build ([Sdk.hasShielded]); the native entry point is
     * absent otherwise and this throws.
     */
    suspend fun bindShielded(
        walletId: ByteArray,
        accounts: List<Int> = listOf(0),
    ) = teardownGate.op {
        require(walletId.size == 32) {
            "walletId must be exactly 32 bytes, got ${walletId.size}"
        }
        require(accounts.isNotEmpty()) { "accounts must be non-empty" }
        require(accounts.size <= 64) {
            "accounts must contain at most 64 entries, got ${accounts.size}"
        }
        require(accounts.all { it >= 0 }) { "accounts must be non-negative" }
        mapNativeErrors {
            WalletManagerNative.shieldedBind(
                managerHandle,
                walletId,
                mnemonicResolver.nativeHandle,
                accounts.toIntArray(),
            )
        }
    }

    /**
     * Set the background shielded sync interval — port of Swift's
     * `PlatformWalletManager.setShieldedSyncInterval(seconds:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Only meaningful on a
     * shielded build ([Sdk.hasShielded]); the native entry point is absent
     * otherwise and this throws.
     */
    suspend fun setShieldedSyncInterval(seconds: Long) = withContext(Dispatchers.IO) {
        require(seconds > 0) { "seconds must be positive, got $seconds" }
        mapNativeErrors { WalletManagerNative.shieldedSyncSetInterval(managerHandle, seconds) }
    }

    /**
     * Run one forced shielded sync pass across all registered wallets —
     * port of Swift's `PlatformWalletManager.syncShieldedNow()`
     * (`PlatformWalletManagerShieldedSync.swift`), the user-initiated
     * "Sync Now" entry point (bypasses the caught-up cooldown). Blocks
     * for the pass on `Dispatchers.IO`. Only meaningful on a shielded
     * build ([Sdk.hasShielded]); the native entry point is absent
     * otherwise and this throws.
     */
    suspend fun syncShieldedNow() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.shieldedSyncNow(managerHandle) }
    }

    // ── Shielded funding submits ──────────────────────────────────────
    //
    // These are manager-handle FFI calls (they resolve the wallet + its
    // shielded coordinator Rust-side from the walletId), matching the Swift
    // `PlatformWalletManager.shieldedFundFromAssetLock` / `seedShieldedPoolNotes`
    // shapes — hence they live on the manager, not `ManagedPlatformWallet`.
    // Only meaningful on a shielded build ([Sdk.hasShielded]); the native
    // entry points are absent otherwise and these throw.

    /**
     * The 43-byte raw default Orchard payment address for [account] on the
     * wallet's bound shielded sub-wallet, or null when the wallet has no
     * bound shielded sub-wallet — port of Swift's `shieldedDefaultAddress`.
     * The natural "shield to self" default recipient for
     * [shieldedFundFromAssetLock].
     */
    suspend fun shieldedDefaultAddress(
        walletId: ByteArray,
        account: Int = 0,
    ): ByteArray? = withContext(Dispatchers.IO) {
        require(account >= 0) { "account must be non-negative, got $account" }
        mapNativeErrors {
            FundingNative.shieldedDefaultAddress(managerHandle, walletId, account)
        }
    }

    /**
     * Consensus-pinned flat shielded fee (in credits) for a pool-paid
     * shielded transition of [kind] with [numActions] Orchard actions —
     * port of Swift's `PlatformWalletManager.estimateShieldedFee`
     * (`PlatformWalletManagerShieldedSync.swift`). Computed at this
     * manager's network-tracked platform version (the same version the
     * shielded builders carve fees with), so the preview can't drift from
     * the fee the consensus gate validates even when the connected network
     * hasn't activated the client's latest protocol version yet. No
     * network round-trip: configuring the shielded pool learns the network's
     * version in the background, and an estimate read before that, or
     * offline, is priced at the version the SDK starts from and can be
     * lower. A single-note spend with change is
     * `numActions = 2`.
     */
    suspend fun estimateShieldedFee(
        kind: ShieldedProver.FeeKind,
        numActions: Int = 2,
    ): Long = withContext(Dispatchers.IO) {
        mapNativeErrors {
            FundingNative.estimateShieldedFee(managerHandle, kind.raw, numActions)
        }
    }

    /**
     * Fund a wallet's shielded (Orchard) pool from a fresh Core L1 asset
     * lock — port of Swift's `shieldedFundFromAssetLock`. Blocks for the
     * ~30s Halo 2 proof; the shielded note itself arrives on the next
     * shielded sync pass, so nothing is returned.
     *
     * @param walletId the 32-byte wallet id.
     * @param recipientRaw43 the 43-byte raw Orchard payment address
     *   (11-byte diversifier + 32-byte pk_d).
     * @param fundingAccountIndex the Core BIP44 account funding the lock.
     * @param amountDuffs the L1 lock amount in duffs.
     * @param surplusOutput optional remainder platform address as its storage
     *   bytes (21 or 33; see [PlatformAddressDestination]), decoded by Rust.
     * @param onAssetLockBuilt called at most once with the new lock's
     *   outpoint, after the lock transaction is signed and before the lock's
     *   row is persisted or the lock is broadcast; it is not called when the
     *   build itself fails. The outpoint is what
     *   [shieldedResumeFundFromAssetLock] takes. It runs on the SDK's runtime
     *   thread, inside this call: keep it short, record what it needs
     *   synchronously, and do not call any wallet or SDK function from it. It
     *   cannot stop the funding: an exception it throws is discarded. As
     *   Swift's `onAssetLockBuilt` (an `AssetLockBuiltHandler`). Null for
     *   none.
     *
     * Cancellation: a funding that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]). Handle the return
     * before the next suspension point.
     */
    suspend fun shieldedFundFromAssetLock(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amountDuffs: Long,
        fundingAccountIndex: Int = 0,
        surplusOutput: ByteArray? = null,
        onAssetLockBuilt: ((ManagedPlatformWallet.AssetLockBuiltOutPoint) -> Unit)? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        sendShieldedFundFromAssetLock(
            managerHandle, { mnemonicResolverHandle }, walletId, recipientRaw43, amountDuffs, fundingAccountIndex,
            surplusOutput, onAssetLockBuilt, false, ShieldedAssetLockWritesNative.Jni,
        )
    }

    /**
     * [shieldedFundFromAssetLock] with the evidence of its wait: the same call, refusing, failing
     * and succeeding exactly as it does. The write is one state transition, and its one step,
     * [WriteStep.ShieldFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.ShieldFromAssetLock],
     * carries what its wait established: the state the transition affects (the lock, consumed).
     * The evidence form of Swift's `shieldedFundFromAssetLock`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * The write holds an asset lock. Under [PaymentDelivery.LOCK_HELD][org.dashfoundation.dashsdk.errors.PaymentDelivery.LOCK_HELD]
     * the error names it ([DashSdkError.heldAssetLock]): finish it with
     * [shieldedResumeFundFromAssetLock], never by funding again. A panic in the native call comes
     * back as [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]: maybe sent, not
     * retryable, with no lock named; reconcile the lock before sending a replacement.
     */
    suspend fun shieldedFundFromAssetLockWithWaitResult(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amountDuffs: Long,
        fundingAccountIndex: Int = 0,
        surplusOutput: ByteArray? = null,
        onAssetLockBuilt: ((ManagedPlatformWallet.AssetLockBuiltOutPoint) -> Unit)? = null,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        walletWriteEvidenceResult(
            sendShieldedFundFromAssetLock(
                managerHandle, { mnemonicResolverHandle }, walletId, recipientRaw43, amountDuffs,
                fundingAccountIndex, surplusOutput, onAssetLockBuilt, true, ShieldedAssetLockWritesNative.Jni,
            ),
        )
    }

    /**
     * Fund a wallet's shielded (Orchard) pool by DRAINING its CoinJoin account
     * (`m/9'/coinType'/4'/coinJoinAccountIndex'`) into a single asset lock —
     * port of Swift's `shieldedFundFromCoinJoinDrain`.
     *
     * Sibling of [shieldedFundFromAssetLock] with drain funding, which is what
     * makes this the CoinJoin → Shielded migration path: every final mixed-coin
     * UTXO is consumed and the lock value is `Σ inputs − L1 fee`, computed
     * Rust-side, so the mixed coins never hop through a transparent BIP44
     * address on the way in. Hence no amount parameter, and no surplus output
     * (the single-recipient remainder flow pins the consensus surplus to zero).
     *
     * The recipient receives `lockValue − poolFee` credits. The Rust preflight
     * rejects a drain whose balance could not clear the Type 18 pool fee, so an
     * unrecoverable dust lock is never broadcast; a drain of an empty account
     * fails with the typed asset-lock shortfall
     * ([org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockInsufficientFunds]).
     * A stuck lock resumes via [shieldedResumeFundFromAssetLock] exactly like a
     * BIP44-funded one.
     *
     * Blocks for the ~30s Halo 2 proof; the shielded note itself arrives on the
     * next shielded sync pass, so nothing is returned.
     *
     * Cancellation: a shield that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]): do not run it again.
     *
     * @param walletId the 32-byte wallet id.
     * @param recipientRaw43 the 43-byte raw Orchard payment address
     *   (11-byte diversifier + 32-byte pk_d).
     * @param coinJoinAccountIndex the CoinJoin account whose whole balance
     *   funds the asset lock (account 0 for every current wallet).
     */
    suspend fun shieldedFundFromCoinJoinDrain(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        coinJoinAccountIndex: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        require(coinJoinAccountIndex >= 0) {
            "coinJoinAccountIndex must be non-negative, got $coinJoinAccountIndex"
        }
        mapNativeErrors {
            FundingNative.shieldedFundFromCoinJoinDrain(
                managerHandle,
                walletId,
                coinJoinAccountIndex,
                recipientRaw43,
                mnemonicResolverHandle,
            )
        }
    }

    /**
     * Shield from Platform balance (Type 15) — port of Swift's
     * `shieldedShield`. Spends [amount] credits from the wallet's
     * [paymentAccount] Platform-Payment addresses (auto-selected in
     * lexicographic Platform-address order) into its own bound shielded pool
     * ([shieldedAccount]). Signed by the Keystore address signer
     * ([signerHandle]); self-shield only (Rust always targets this wallet's
     * own default Orchard address, so there is no recipient parameter).
     * Blocks for the ~30s Halo 2 proof; the note arrives on the next
     * shielded sync pass.
     *
     * Cancellation: a shield that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]): do not run it again.
     *
     * @param walletId the 32-byte wallet id.
     * @param amount credits to shield (1 DASH = 1e11).
     */
    suspend fun shieldedShield(
        walletId: ByteArray,
        amount: Long,
        shieldedAccount: Int = 0,
        paymentAccount: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shield cannot be made")
        require(amount > 0) { "amount must be positive, got $amount" }
        require(shieldedAccount >= 0) {
            "shieldedAccount must be non-negative, got $shieldedAccount"
        }
        require(paymentAccount >= 0) {
            "paymentAccount must be non-negative, got $paymentAccount"
        }
        mapNativeErrors {
            FundingNative.shieldedShield(
                managerHandle,
                walletId,
                shieldedAccount,
                paymentAccount,
                amount,
                signerHandle,
            )
        }
    }

    /**
     * Platform → EXTERNAL shielded (Type 15) — port of Swift's
     * `PlatformWalletManager.shieldedShieldToRecipient(walletId:shieldedAccount:paymentAccount:recipientRaw43:amount:memo:addressSigner:)`
     * in
     * packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldedSync.swift.
     *
     * This is the same Type 15 shield as [shieldedShield], with the same
     * input selection (the [paymentAccount] Platform-Payment addresses,
     * lexicographic Platform-address order), the same fees, the same error
     * shapes and the same Keystore address signer ([signerHandle]). The only
     * difference is that the note is assigned to [recipientRaw43], a third
     * party's raw 43-byte Orchard payment address, instead of this wallet's
     * own default address.
     *
     * The recipient must actually be a third party: Rust rejects an address
     * the account's own IVK recognizes (default or any diversified index).
     * Self-shields must use [shieldedShield].
     *
     * A bound shielded account ([shieldedAccount]) is still required: the
     * send is OVK-encrypted to that account and recorded there, which is how
     * the wallet's own scan later shows it as sent history.
     *
     * [memo] is optional: null or empty means no memo. When set, its UTF-8
     * byte length must be at most 32. Rust owns these rules (and the 36-byte
     * on-chain encoding), so an over-long memo surfaces as a native error,
     * not a Kotlin precondition.
     *
     * Throws
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
     * when the broadcast was accepted but its execution result couldn't be
     * confirmed. The shield may already be on chain, so the caller must NOT
     * retry: a retry rebuilds the bundle and could double-pay. A sync can
     * confirm it, but one that does not show it yet does not prove it failed.
     * A shield spends no notes, so nothing is
     * reserved wallet-side.
     *
     * Cancellation: if the caller is cancelled after the native call has
     * completed, this still returns normally (see
     * [opReturningCompletedResult]), so a completed shield is never hidden.
     * Handle the return before the next suspension point.
     *
     * Blocks for the ~30s Halo 2 proof.
     *
     * @param walletId the 32-byte wallet id.
     * @param recipientRaw43 the recipient's raw 43-byte Orchard payment
     *   address (11-byte diversifier + 32-byte pk_d), the same shape
     *   [shieldedTransfer] takes.
     * @param amount credits to shield (1 DASH = 1e11). Negative values are
     *   rejected here; Rust rejects zero.
     * @param memo optional UTF-8 memo for the recipient's note.
     */
    suspend fun shieldedShieldToRecipient(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        shieldedAccount: Int = 0,
        paymentAccount: Int = 0,
        memo: String? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shield cannot be made")
        // Sign check only, before the native unsigned cast; zero is Rust's call.
        require(amount >= 0) { "amount must be non-negative, got $amount" }
        require(shieldedAccount >= 0) {
            "shieldedAccount must be non-negative, got $shieldedAccount"
        }
        require(paymentAccount >= 0) {
            "paymentAccount must be non-negative, got $paymentAccount"
        }
        require(recipientRaw43.size == 43) {
            "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
        }
        mapNativeErrors {
            FundingNative.shieldedShieldToRecipient(
                managerHandle,
                walletId,
                shieldedAccount,
                paymentAccount,
                recipientRaw43,
                amount,
                memo,
                signerHandle,
            )
        }
    }

    /**
     * Shield from a Platform IDENTITY's balance (Type 21). Sibling of
     * [shieldedShield] with the identity, rather than the transparent
     * Platform-Payment addresses, as the funding side: [amount] credits move
     * straight out of [identityId]'s balance into this wallet's own bound
     * shielded pool ([shieldedAccount]), and the identity is debited [amount]
     * plus the metered fee plus the shielded compute fee
     * ([ShieldedProver.FeeKind.ShieldFromIdentity]). The identity must be
     * managed by this wallet. Signed by the Keystore identity signer
     * ([signerHandle]) with the identity's TRANSFER key, the same handle
     * [org.dashfoundation.dashsdk.credits.IdentityCredits.transferToAddresses]
     * threads through. Swift counterpart:
     * `PlatformWalletManager.shieldedShieldFromIdentity` in
     * packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldedSync.swift. Self-shield only (Rust always targets this wallet's own
     * default Orchard address, so there is no recipient parameter). Blocks for
     * the ~30s Halo 2 proof; the note arrives on the next shielded sync pass.
     *
     * Refused before anything is signed or broadcast, so nothing was debited:
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.InsufficientIdentityCredits]:
     *    the identity's proved balance cannot cover [amount] plus the
     *    admission fee floor. The error reports the required and available
     *    credits, not the final metered fee, which can be lower.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityBalanceUnavailable]:
     *    Platform has no balance for the identity yet; retry later.
     *
     * The wallet records the shield as a pending operation
     * ([pendingOperations]) before it first sends it, and looks for its
     * outcome by itself, also after a restart. A completed shielded sync is
     * not permission to send the payment again.
     *
     * Do NOT retry on any of these errors; the original debit may have executed:
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]:
     *    the transition may already have executed. A panic in the native call
     *    comes back as this error.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.PendingOperationInProgress]:
     *    an earlier shield from this identity, whoever it pays, is not settled,
     *    so this one was never signed or broadcast.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]:
     *    the same for a shield an older build of the app sent. Only those are
     *    in [shieldedIdentityDebitRecoveryRecords].
     *
     * The shield debits the identity and spends no shielded notes.
     *
     * Cancellation: if the native call successfully returns a balance,
     * cancellation during the handoff does not discard it (see
     * [opReturningCompletedResult]). Handle the result before the next
     * suspension point.
     *
     * @param walletId the 32-byte wallet id.
     * @param identityId the 32-byte funding identity id.
     * @param amount credits to shield (1 DASH = 1e11).
     * @return the funding identity's credit balance from the verified snapshot,
     *   or a newer balance already known to the wallet. This balance does not
     *   confirm the debit; the shielded scan confirms the activity separately.
     */
    suspend fun shieldedShieldFromIdentity(
        walletId: ByteArray,
        identityId: ByteArray,
        amount: Long,
        shieldedAccount: Int = 0,
    ): Long = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shield from an identity cannot be made")
        sendShieldFromIdentity(
            managerHandle, { signerHandle }, walletId, identityId, amount, shieldedAccount, null,
            ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedShieldFromIdentity] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.ShieldFromIdentity][org.dashfoundation.dashsdk.batch.WriteStep.ShieldFromIdentity],
     * holds what the wait established, or, when the wait returned no verified result, names what the
     * proved reads made afterwards showed:
     * - [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]: a proved block holds this call's own shield, with result code 0;
     * - [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]: only its effect was read, the nonce it signed used and the pool recording the
     *   nullifiers of its bundle as spent.
     *
     * The value is the balance [shieldedShieldFromIdentity] returns, not a receipt for this debit.
     * The evidence form of Swift's `PlatformWalletManager.shieldedShieldFromIdentity`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the identity debit may have
     * executed and must not be sent again: if it was sent, it is one of the wallet's
     * [pendingOperations] until its outcome is known. A panic in the native call comes back as that error. An evidence with
     * no steps means this call holds no result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedShieldFromIdentityWithWaitResult(
        walletId: ByteArray,
        identityId: ByteArray,
        amount: Long,
        shieldedAccount: Int = 0,
    ): WalletWriteResult<Long> = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shield from an identity cannot be made")
        sendWithWaitResult { out ->
            sendShieldFromIdentity(
                managerHandle, { signerHandle }, walletId, identityId, amount, shieldedAccount, out,
                ShieldedWritesNative.Jni,
            )
        }
    }

    /**
     * Identity → EXTERNAL shielded (Type 21). The same `ShieldFromIdentity`
     * transition as [shieldedShieldFromIdentity], with the same identity
     * debit ([amount] plus the metered fee plus the shielded compute fee),
     * the same Keystore identity signer ([signerHandle], TRANSFER key) and
     * the same error shapes. The only difference is that the note is
     * assigned to [recipientRaw43], a third party's raw 43-byte Orchard
     * payment address, instead of this wallet's own default address.
     *
     * The recipient must actually be a third party: Rust rejects an address
     * the account's own IVK recognizes (default or any diversified index).
     * Self-shields must use [shieldedShieldFromIdentity]. A bound shielded
     * account ([shieldedAccount]) is still required: the send is
     * OVK-encrypted to that account and recorded there, which is how the
     * wallet's own scan later shows it as sent history.
     *
     * [memo] is optional: null or empty means no memo. When set, its UTF-8
     * byte length must be at most 32. Rust owns these rules, as it owns the
     * zero-amount rejection, so a violation surfaces as a native error, not a
     * Kotlin precondition.
     *
     * Refused before anything is signed or broadcast, so nothing was debited:
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.InsufficientIdentityCredits]:
     *    the identity's proved balance cannot cover [amount] plus the
     *    admission fee floor. The error reports the required and available
     *    credits, not the final metered fee, which can be lower.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityBalanceUnavailable]:
     *    Platform has no balance for the identity yet; retry later.
     *
     * The wallet records the shield as a pending operation
     * ([pendingOperations]) before it first sends it, and looks for its
     * outcome by itself, also after a restart. A completed shielded sync is
     * not permission to send the payment again.
     *
     * Do NOT retry on any of these errors; the original debit may have executed:
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]:
     *    the transition may already have executed.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.PendingOperationInProgress]:
     *    an earlier shield from this identity, whoever it pays, is not settled,
     *    so this one was never signed or broadcast.
     *  - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]:
     *    the same for a shield an older build of the app sent. Only those are
     *    in [shieldedIdentityDebitRecoveryRecords].
     *
     * Cancellation: if the native call successfully returns a balance,
     * cancellation during the handoff does not discard it (see
     * [opReturningCompletedResult]). Handle the result before the next
     * suspension point.
     *
     * Blocks for the ~30s Halo 2 proof. A successful return does not confirm
     * that this debit executed or that the recipient received the note. The
     * wallet confirms the outgoing activity when shielded sync observes its
     * note commitments on-chain. Do not use the returned balance as a receipt.
     *
     * @param walletId the 32-byte wallet id.
     * @param identityId the 32-byte funding identity id; must be managed by
     *   this wallet.
     * @param recipientRaw43 the recipient's raw 43-byte Orchard payment
     *   address (11-byte diversifier + 32-byte pk_d), the same shape
     *   [shieldedTransfer] takes.
     * @param amount credits to shield (1 DASH = 1e11).
     * @param memo optional UTF-8 memo for the recipient's note.
     * @return the funding identity's credit balance from the verified
     *   snapshot, or a newer balance already known to the wallet.
     */
    suspend fun shieldedShieldFromIdentityToRecipient(
        walletId: ByteArray,
        identityId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        shieldedAccount: Int = 0,
        memo: String? = null,
    ): Long = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shield from an identity cannot be made")
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(recipientRaw43.size == 43) {
            "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
        }
        // Sign checks only, before the native unsigned casts; zero is Rust's call.
        require(amount >= 0) { "amount must be non-negative, got $amount" }
        require(shieldedAccount >= 0) {
            "shieldedAccount must be non-negative, got $shieldedAccount"
        }
        mapNativeErrors {
            FundingNative.shieldedShieldFromIdentityToRecipient(
                managerHandle,
                walletId,
                shieldedAccount,
                identityId,
                recipientRaw43,
                amount,
                memo,
                signerHandle,
            )
        }
    }

    /**
     * What holds the shielded transfers of [walletId]: every shielded transfer
     * from it whose outcome is not known, read from the records Rust saved
     * before sending them. Rust refuses another shielded transfer while one is
     * listed, and a payment into the pool for the recipient of one
     * ([DashSdkError.PlatformWallet.ShieldedTransferUnresolved]). An entry
     * leaves the list when a shielded sync sees its transfer executed or
     * proves that it can never execute, or when the user releases it
     * ([releaseShieldedTransferHold]). Read it again after a shielded sync
     * and after every send, and keep no record of it. Removing the wallet
     * does not end the hold: a wallet added again under the same id is held
     * by the same transfer, so read this before a wallet is deleted.
     * ← Swift `PlatformWalletManager.shieldedTransferHold`.
     */
    suspend fun shieldedTransferHold(walletId: ByteArray): ShieldedTransferHold = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        mapNativeErrors {
            ShieldedTransferHold.fromNative(
                FundingNative.shieldedTransferHold(managerHandle, walletId),
            )
        }
    }

    /**
     * Release the hold of the shielded transfer `(walletId, accountIndex,
     * activityId)`, one of [ShieldedTransferHold.transfers], on the user's
     * word. Rust's own proof ends the hold by itself; this is for the user
     * who checked and does not wait for it.
     *
     * This DOES NOT cancel the transfer: it may have executed, or may still,
     * so a payment made after the release can pay a second time.
     * [acknowledgePossibleExecution] has no default and must be true after
     * the user was told so, following a shielded sync (a sync may settle the
     * transfer with no risk). After a release Rust keeps the record and the
     * notes it reserves until a proof settles it, sends it no more, and shows
     * its history row as unknown until then.
     * ← Swift `PlatformWalletManager.releaseShieldedTransferHold`.
     */
    suspend fun releaseShieldedTransferHold(
        walletId: ByteArray,
        accountIndex: UInt,
        activityId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    ) = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        require(activityId.size == 32) { "activityId must be exactly 32 bytes, got ${activityId.size}" }
        mapNativeErrors {
            FundingNative.releaseShieldedTransferHold(
                managerHandle,
                walletId,
                accountIndex.toInt(),
                activityId,
                acknowledgePossibleExecution,
            )
        }
    }

    /**
     * Release the hold that the saved shielded spends of [walletId] that do
     * not read back put on it ([ShieldedTransferHold.unreadable]), on the
     * user's word. No sync can settle a record it cannot read, so this is the
     * one way out of that hold. What such a record pays is not known, so a
     * payment made after the release can pay a second time:
     * [acknowledgePossibleExecution] has no default and must be true after
     * the user was told so. It releases the records that hold the wallet now:
     * one that stops reading back later holds it again.
     * ← Swift `PlatformWalletManager.releaseUnreadableShieldedTransferHold`.
     */
    suspend fun releaseUnreadableShieldedTransferHold(
        walletId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    ) = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        mapNativeErrors {
            FundingNative.releaseUnreadableShieldedTransferHold(
                managerHandle,
                walletId,
                acknowledgePossibleExecution,
            )
        }
    }

    /**
     * The identity-funded shields of this manager's wallet that an older build of the app
     * sent, active and archived. A shield this build sends is never among them: it is one of
     * the wallet's [pendingOperations].
     */
    suspend fun shieldedIdentityDebitRecoveryRecords(
        walletId: ByteArray,
    ): List<ShieldedIdentityDebitRecoveryRecord> = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        mapNativeErrors {
            FundingNative.shieldedIdentityDebitRecoveryRecords(managerHandle, walletId)
                .map { ShieldedIdentityDebitRecoveryRecord.fromNative(it) }
        }
    }

    /**
     * Stop automatic retry of exactly `(walletId, accountIndex, activityId)`.
     * Archives the complete signed record for later scan confirmation and audit,
     * preserves an Unknown outcome, and permits a new identity debit after saving.
     *
     * This does not cancel an already relayed or in-flight payment. A new payment
     * may cause an additional debit even if the old nonce is still usable. Obtain
     * the user's informed acknowledgement before passing true. Acknowledgement
     * is mandatory, has no default, and false is rejected by the wallet.
     */
    suspend fun abandonShieldedIdentityDebit(
        walletId: ByteArray,
        accountIndex: UInt,
        activityId: ByteArray,
        acknowledgePossibleExecution: Boolean,
    ) = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        require(activityId.size == 32) { "activityId must be exactly 32 bytes, got ${activityId.size}" }
        mapNativeErrors {
            FundingNative.abandonShieldedIdentityDebit(
                managerHandle, walletId, accountIndex.toInt(), activityId,
                acknowledgePossibleExecution,
            )
        }
    }

    /**
     * Create an identity funded from the shielded pool (Type 20) — port of
     * Swift's `shieldedIdentityCreateFromPool`. Spends a note of the fixed
     * exit [denomination] (credits — a member of the ACTIVE protocol
     * version's on-chain exit-denomination set: 0.1/0.3/0.5/1.0 DASH through
     * PV12, 0.03/0.1/0.25/0.5/1.0 DASH from PV13; a non-member is rejected
     * at validation) from the wallet's bound Orchard pool
     * ([account]) to fund
     * a new identity at [identityIndex]. [keys] are the rich registration rows
     * (from `IdentityRegistration.provisionNewIdentity`, at the slot it picked,
     * or the new identity's own keys from `IdentityRegistration.newIdentityKeys`,
     * then any rows `RegistrationKeys.buildRegistrationRows` adds), encoded to the same
     * blob every registration path uses; each row's private half must already
     * be persisted. [fallbackAddress] is the REQUIRED PlatformAddress, as its
     * storage bytes (21 for a P2PKH or P2SH address, 33 for a P2PQKH or
     * P2PQSH one; see [PlatformAddressDestination]), that receives the value
     * (minus a penalty) if creation fails a stateful check. Rust decodes it
     * and refuses a malformed one, and from protocol version 16 the protocol
     * refuses a P2PKH or P2SH fallback. Signed by the Keystore identity signer
     * ([signerHandle]). Blocks for the ~30s Halo 2 proof.
     *
     * Cancellation: a create that completed after the caller was cancelled
     * still returns the new id ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     *
     * @return the new 32-byte identity id.
     */
    suspend fun shieldedIdentityCreateFromPool(
        walletId: ByteArray,
        identityIndex: Int,
        keys: List<org.dashfoundation.dashsdk.identity.IdentityPubkey>,
        denomination: Long,
        fallbackAddress: ByteArray,
        account: Int = 0,
    ): ByteArray = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an identity cannot be created from the shielded pool")
        sendShieldedIdentityCreateFromPool(
            managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, identityIndex, keys,
            denomination, fallbackAddress, account, null, ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedIdentityCreateFromPool] with the evidence of its wait beside the new identity's
     * id: the same call, refusing, failing and succeeding exactly as it does, an unconfirmed
     * create included ([DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed]). The evidence form
     * of Swift's `PlatformWalletManager.shieldedIdentityCreateFromPool`.
     *
     * Its one step is
     * [WriteStep.IdentityCreateFromShieldedPool][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreateFromShieldedPool].
     * It holds what the create's wait established, or, when that wait returned no result and
     * proved reads then found an identity at the id the create derives that holds every
     * submitted key, it is absent with
     * [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead], the only absent reason this write gives.
     * Those reads show that such an identity exists. They do not show which transition created
     * it: the id commits to the spent notes, so another device with the same seed that spends the
     * same notes for the same keys makes the same identity.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedIdentityCreateFromPoolWithWaitResult(
        walletId: ByteArray,
        identityIndex: Int,
        keys: List<org.dashfoundation.dashsdk.identity.IdentityPubkey>,
        denomination: Long,
        fallbackAddress: ByteArray,
        account: Int = 0,
    ): WalletWriteResult<ByteArray> = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an identity cannot be created from the shielded pool")
        sendWithWaitResult { out ->
            sendShieldedIdentityCreateFromPool(
                managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, identityIndex, keys,
                denomination, fallbackAddress, account, out, ShieldedWritesNative.Jni,
            )
        }
    }

    /**
     * Resume a stuck shielded fund-from-asset-lock from an already-tracked
     * lock — port of Swift's `shieldedResumeFundFromAssetLock`.
     *
     * Cancellation: a resume that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]). Handle the return
     * before the next suspension point.
     *
     * @param outPointTxid the 32-byte raw txid (little-endian wire order).
     */
    suspend fun shieldedResumeFundFromAssetLock(
        walletId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        recipientRaw43: ByteArray,
        surplusOutput: ByteArray? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        sendShieldedResumeFundFromAssetLock(
            managerHandle, { mnemonicResolverHandle }, walletId, outPointTxid, outPointVout, recipientRaw43,
            surplusOutput, false, ShieldedAssetLockWritesNative.Jni,
        )
    }

    /**
     * [shieldedResumeFundFromAssetLock] with the evidence of its wait: the same call, refusing,
     * failing and succeeding exactly as it does. The evidence form of Swift's
     * `shieldedResumeFundFromAssetLock`.
     *
     * The write is one state transition, and its one step,
     * [WriteStep.ShieldFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.ShieldFromAssetLock],
     * carries what its wait established. A wallet drain can complete with no wait of this call,
     * and the step then carries the reason and no wait:
     *  - [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]:
     *    before anything was priced, proved or sent, Platform proved the drain's lock consumed by
     *    an earlier attempt. This call sent nothing.
     *  - [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]:
     *    this call submitted the transition, a node refused it as spending a lock that is already
     *    consumed, and a proved read made afterwards showed the lock consumed. That read proves
     *    the lock is consumed. It does not say which submission consumed it, this call's or an
     *    earlier attempt's.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * The write holds an asset lock. Under [PaymentDelivery.LOCK_HELD][org.dashfoundation.dashsdk.errors.PaymentDelivery.LOCK_HELD]
     * the error names it ([DashSdkError.heldAssetLock]): finish it with
     * [shieldedResumeFundFromAssetLock], never by funding again. A panic in the native call comes
     * back as [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]: maybe sent, not
     * retryable, with no lock named; reconcile the lock before sending a replacement.
     */
    suspend fun shieldedResumeFundFromAssetLockWithWaitResult(
        walletId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        recipientRaw43: ByteArray,
        surplusOutput: ByteArray? = null,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        walletWriteEvidenceResult(
            sendShieldedResumeFundFromAssetLock(
                managerHandle, { mnemonicResolverHandle }, walletId, outPointTxid, outPointVout, recipientRaw43,
                surplusOutput, true, ShieldedAssetLockWritesNative.Jni,
            ),
        )
    }

    /**
     * Seed a wallet's shielded note pool toward [targetTotalNotes] in
     * batches — port of Swift's `seedShieldedPoolNotes`. Each batch builds a
     * real + zero-value filler note set behind one ~30s Halo 2 proof, run
     * serially. [onProgress] (optional) fires once per batch; it is invoked
     * on a background thread and marshalled onto the caller via the
     * [FundingNative.SeedPoolProgressBridge]. A [targetTotalNotes] the pool
     * already meets, zero included, is a run that sends nothing: only its
     * sign is checked here, and the wallet answers the rest.
     *
     * Cancellation: a run that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]). Handle the return
     * before the next suspension point.
     *
     * @param walletId the 32-byte wallet id.
     * @param account the shielded account (usually 0).
     * @param fundingAccountIndex the Core BIP44 account funding the locks.
     */
    suspend fun seedShieldedPoolNotes(
        walletId: ByteArray,
        targetTotalNotes: Long,
        account: Int = 0,
        fundingAccountIndex: Int = 0,
        onProgress: ((batchIndex: Long, batchesTotalEstimate: Long, poolNotesNow: Long, target: Long) -> Unit)? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        sendSeedShieldedPoolNotes(
            managerHandle, { mnemonicResolverHandle }, walletId, targetTotalNotes, account, fundingAccountIndex,
            onProgress, false, ShieldedAssetLockWritesNative.Jni,
        )
    }

    /**
     * [seedShieldedPoolNotes] with the evidence of its waits: the same run, refusing, failing and
     * succeeding exactly as it does. The evidence form of Swift's `seedShieldedPoolNotes`.
     *
     * A run sends one transition per batch, so its evidence has one step per batch, in the order
     * the batches were sent, and every one of them is
     * [WriteStep.ShieldFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.ShieldFromAssetLock].
     * Read the whole list ([WalletWriteEvidence.steps][org.dashfoundation.dashsdk.batch.WalletWriteEvidence.steps]):
     * [waitEvidenceFor][org.dashfoundation.dashsdk.batch.WalletWriteEvidence.waitEvidenceFor] finds
     * the first batch only. A run that found the pool at its target sends nothing, and its evidence
     * has no steps. A run that fails throws its error and hands out no evidence, also when earlier
     * batches succeeded; the notes of those batches stay in the pool.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * Each batch holds an asset lock. Under [PaymentDelivery.LOCK_HELD][org.dashfoundation.dashsdk.errors.PaymentDelivery.LOCK_HELD]
     * the error names it ([DashSdkError.heldAssetLock]): finish it with
     * [shieldedResumeFundFromAssetLock], never by funding again. A panic in the native call comes
     * back as [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]: maybe sent, not
     * retryable, with no lock named; reconcile the lock before sending a replacement.
     */
    suspend fun seedShieldedPoolNotesWithWaitResult(
        walletId: ByteArray,
        targetTotalNotes: Long,
        account: Int = 0,
        fundingAccountIndex: Int = 0,
        onProgress: ((batchIndex: Long, batchesTotalEstimate: Long, poolNotesNow: Long, target: Long) -> Unit)? = null,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("the shielded pool cannot be funded from an asset lock")
        walletWriteEvidenceResult(
            sendSeedShieldedPoolNotes(
                managerHandle, { mnemonicResolverHandle }, walletId, targetTotalNotes, account, fundingAccountIndex,
                onProgress, true, ShieldedAssetLockWritesNative.Jni,
            ),
        )
    }

    // ── Identity shielded accounts ─────────────────────────────────────

    /**
     * Prepare the dedicated shielded account of the wallet-owned identity
     * [identityId] on [walletId] and return the account's default 43-byte raw
     * Orchard address. Port of Swift's
     * `PlatformWalletManager.prepareShieldedIdentityAddress(walletId:identityId:resolver:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Publishes nothing and
     * moves no funds.
     *
     * Rust proves the identity's slot with the seed this manager's mnemonic
     * resolver supplies, binds the identity's account next to the wallet's
     * bound accounts and records the preparation for this session. A contact
     * request sent afterwards carries the sender's per-contact shielded
     * address only once this preparation stands. Requires a prior
     * [bindShielded] of [walletId]. Repeated calls are idempotent. Only
     * meaningful on a shielded build ([Sdk.hasShielded]); the native entry
     * point is absent otherwise and this throws.
     *
     * Throws [DashSdkError.NotFound] when the wallet holds no identity
     * [identityId], [DashSdkError.PlatformWallet.ShieldedRecoveryCorrupted] or
     * [DashSdkError.PlatformWallet.ShieldedRecoveryKeysRequired] when the bind
     * meets unusable persisted shielded state, and
     * [DashSdkError.PlatformWallet.WalletOperation] for every other failure
     * (an unbound wallet, a seed that does not derive the identity's key),
     * with the wallet's reason in the message.
     */
    suspend fun prepareShieldedIdentityAddress(
        walletId: ByteArray,
        identityId: ByteArray,
    ): ByteArray = teardownGate.op {
        mapNativeErrors {
            FundingNative.prepareShieldedIdentityAddress(
                managerHandle,
                walletId,
                mnemonicResolver.nativeHandle,
                identityId,
            )
        }
    }

    // ── Shielded activity ──────────────────────────────────────────────

    /**
     * The text a shielded note memo carries, for display, or null when it
     * carries none. Port of Swift's `PlatformWalletManager.shieldedMemoText`
     * (`PlatformWalletManagerShieldedActivity.swift`). A pure read: no
     * wallet, no network, and it does not wait.
     *
     * Rust owns the rule (`platform-wallet`'s `shielded_memo_text`): a text
     * memo's text, or a payment reference that is text once its zero padding
     * is removed. Null for no memo, an empty text, a memo that is not text (a
     * payment reference that is a hash, or a kind this version does not
     * read), bytes that are not one 36-byte memo, and a text with a NUL
     * character in it. Show the memo's bytes in hexadecimal then. Do not
     * parse the memo on the host.
     *
     * @param memo the memo bytes a shielded activity row stores
     *   ([org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity.memo]),
     *   passed as stored; empty when the row has none.
     */
    fun shieldedMemoText(memo: ByteArray): String? =
        mapNativeErrors { FundingNative.shieldedMemoText(memo) }

    // ── Shielded tips to a DashPay username ────────────────────────────
    //
    // A tip is an ordinary shielded transfer to the shielded address a
    // name's DashPay profile publishes. Rust
    // (`platform-wallet`'s `wallet/shielded/tip_payment.rs`) decides
    // everything a payment screen would otherwise decide for itself: what
    // the typed amount is, whom the name pays, whether that changed, whether
    // an earlier payment is unresolved, which account pays, whether the tip
    // may be sent now and whether an identity's balance is known. These
    // wrappers pass the arguments in and the results out, as the Swift
    // ones in `PlatformWalletManagerShieldedTips.swift` do.

    /**
     * Parse a tip amount the user typed in DASH into exact credits. Port of
     * Swift's `PlatformWalletManager.parseShieldedTipAmount`. A pure parse:
     * no wallet, no network, and it does not wait.
     *
     * Rust accepts ASCII digits with one optional decimal separator, `.` or
     * `,`, ignoring surrounding whitespace, and refuses everything else (a
     * sign, digit grouping, an exponent, zero, digits finer than one
     * credit). Show the returned amount in the confirmation, not the typed
     * text: `1,000` is one DASH. Do not parse the text on the host.
     *
     * Throws [DashSdkError.PlatformWallet.Generic] with native code 2
     * (`ErrorInvalidParameter`) and Rust's reason for a text it refuses, and
     * [DashSdkError.InvalidParameter] for an amount past what a `Long` of
     * credits carries.
     */
    fun parseShieldedTipAmount(text: String): Long =
        mapNativeErrors { FundingNative.parseShieldedTipAmount(text) }

    /**
     * Resolve [username] for the user to confirm a shielded tip from
     * [walletId], paid from [source]: whom it pays now (the identity the DPNS
     * name resolves to and the shielded address its DashPay profile
     * publishes, both fetched with proof), how that compares with the
     * recipient [source] last confirmed for the name or may have paid
     * ([ShieldedTipRecipientChange.MaybePaid]), and whether an earlier
     * shielded payment to that recipient is still unresolved. Pass the
     * [source] the send will pay from: the review only reads what is on file
     * for it. Port of Swift's
     * `PlatformWalletManager.reviewShieldedTip`. Changes nothing and moves
     * no funds. Accepts `alice` and `alice.dash`.
     *
     * Show [ShieldedTipReview.recipient] and [ShieldedTipReview.change],
     * then pass the recipient back to [sendShieldedTip] unchanged. While
     * [ShieldedTipReview.unresolved] is set a send is refused. Requires a
     * prior [bindShielded] of [walletId].
     *
     * When the tip starts from a saved contact, pass the contact's 32-byte
     * identity id as [contactIdentityId]: Rust refuses the review with
     * [DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch] when the
     * name now belongs to another identity, instead of showing that
     * identity as a first tip to the contact. Leave it null when the user
     * typed the name. Do not compare the ids on the host.
     *
     * Throws [DashSdkError.PlatformWallet.ShieldedRecoveryCorrupted] or
     * [DashSdkError.PlatformWallet.ShieldedRecoveryKeysRequired] when the
     * wallet cannot tell whom a saved shielded spend pays,
     * [DashSdkError.PlatformWallet.ShieldedTipNameNotFound] for a name that
     * does not exist, [DashSdkError.PlatformWallet.ShieldedTipNoShieldedAddress]
     * for an identity with no profile, or whose profile publishes no valid
     * shielded address, and [DashSdkError.PlatformWallet.WalletOperation] for
     * every other failure (an unbound wallet among them), with the wallet's
     * reason in the message.
     */
    suspend fun reviewShieldedTip(
        walletId: ByteArray,
        source: ShieldedTipSource,
        username: String,
        contactIdentityId: ByteArray? = null,
    ): ShieldedTipReview = teardownGate.op {
        val (sourceIdentityId, sourceAccount) = source.nativeArguments()
        decodeShieldedTipReview(
            mapNativeErrors {
                FundingNative.reviewShieldedTip(
                    managerHandle,
                    walletId,
                    sourceIdentityId,
                    sourceAccount,
                    username,
                    contactIdentityId,
                )
            },
        )
    }

    /**
     * Send a shielded tip of [amount] credits from [walletId] to [username],
     * paid from [source], with [memo] on the recipient's note. Port of
     * Swift's `PlatformWalletManager.sendShieldedTip`. Blocks for the Halo 2
     * proof.
     *
     * The tip pays [expectedRecipient], the [ShieldedTipReview.recipient]
     * the user confirmed, and nothing else: Rust resolves the name and its
     * profile again and refuses a recipient that differs, for the user to
     * review again. There is no fallback to a transparent address.
     *
     * Throws:
     * - [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]: the tip may
     *   have left the wallet and may still execute. Never send it again; a
     *   shielded sync resolves it. Read
     *   [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed] and
     *   [DashSdkError.StateTransitionResultUnconfirmed] the same way, as
     *   for [shieldedTransfer].
     * - [DashSdkError.PlatformWallet.ShieldedTipPending]: this call sent
     *   nothing. Another tip from this wallet is being sent, or an earlier
     *   shielded payment to the recipient may still execute. That earlier
     *   payment may be this same tip and may pay the recipient: a shielded
     *   sync resolves it as executed or as unable to execute, and the
     *   refusal ends either way. Do not send again because the refusal
     *   ended; send again only once the earlier payment is known to have
     *   failed (its shielded activity entry reads failed, not confirmed).
     *   This call returns no id for that entry, so when the exact attempt
     *   cannot be identified, treat its outcome as unknown and do not send
     *   again.
     * - [DashSdkError.NotFound]: the wallet holds no identity
     *   [ShieldedTipSource.Identity.identityId]. Nothing was sent.
     * - [DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch]:
     *   [contactIdentityId] was given and the reviewed recipient is another
     *   identity. Nothing was sent.
     * - [DashSdkError.PlatformWallet.ShieldedTipNameNotFound] /
     *   [DashSdkError.PlatformWallet.ShieldedTipNoShieldedAddress]: the name
     *   does not exist, or no valid shielded address is published for it, as
     *   for the review. Nothing was sent.
     * - [DashSdkError.PlatformWallet.ShieldedTipRecipientChanged]: the name
     *   now resolves to another recipient than the reviewed one: another
     *   identity, another shielded address, or both. Nothing was sent;
     *   review and confirm again.
     * - any other error: this call sent nothing.
     *
     * A caller cancelled while the native call runs still gets its outcome
     * when the call completes ([opReturningCompletedResult]): native code
     * cannot see the cancellation, so the tip can be sent after it, and a
     * sent tip must never read as a cancelled one. Handle the result before
     * suspending again.
     *
     * @param amount credits to send, as [parseShieldedTipAmount] returned
     *   them.
     * @param memo optional UTF-8 memo on the recipient's note (null or
     *   empty: no memo; Rust refuses more than 32 UTF-8 bytes).
     * @param contactIdentityId the saved contact's 32-byte identity id when
     *   the tip starts from a contact, as for [reviewShieldedTip]; null when
     *   the user typed the name.
     */
    suspend fun sendShieldedTip(
        walletId: ByteArray,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        amount: Long,
        memo: String? = null,
        contactIdentityId: ByteArray? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded tip cannot be paid for")
        sendShieldedTipPayment(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, source, username, expectedRecipient, amount,
            memo, contactIdentityId, PoolSpend.Selected(wantWaitResult = false), ShieldedWritesNative.Jni,
        )
    }

    /**
     * [sendShieldedTip] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.ShieldedTransfer][org.dashfoundation.dashsdk.batch.WriteStep.ShieldedTransfer],
     * holds what the wait established. A tip is paid as a shielded transfer, so its step is the transfer's. The plan form has no twin yet. The evidence form of Swift's
     * `PlatformWalletManager.sendShieldedTip`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    @Suppress("LongParameterList")
    suspend fun sendShieldedTipWithWaitResult(
        walletId: ByteArray,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        amount: Long,
        memo: String? = null,
        contactIdentityId: ByteArray? = null,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded tip cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedTipPayment(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, source, username, expectedRecipient,
                amount, memo, contactIdentityId, PoolSpend.Selected(wantWaitResult = true), ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * [sendShieldedTip] against [plan], a [ShieldedSpendKind.Transfer] plan
     * of the paying account from [shieldedPlanSpend] whose amount and fee the
     * user confirmed; pass the plan's [ShieldedSpendPlan.amount] as [amount].
     * Port of Swift's `sendShieldedTip(…, plan:)`
     * (`PlatformWalletManagerShieldedTips.swift`).
     *
     * Rust spends exactly the plan's notes for its fee, or throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged] with nothing reserved
     * or sent when the plan no longer holds (the notes, the fee or the
     * network's protocol version moved, or the plan is for another account,
     * amount or kind): plan again and have the user confirm the new fee.
     * That refusal leaves the recipient on file for the name as it was.
     * Every other error is the one [sendShieldedTip] throws for the same
     * call, and a caller cancelled while the native call runs still gets its
     * outcome, as there.
     */
    suspend fun sendShieldedTip(
        walletId: ByteArray,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        amount: Long,
        memo: String? = null,
        contactIdentityId: ByteArray? = null,
        plan: ShieldedSpendPlan,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded tip cannot be paid for")
        sendShieldedTipPayment(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, source, username, expectedRecipient, amount,
            memo, contactIdentityId, PoolSpend.Planned(plan), ShieldedWritesNative.Jni,
        )
    }

    /**
     * The shielded balance of the wallet identity [identityId]'s own account
     * on [walletId], with what the wallet knows about it. Port of Swift's
     * `PlatformWalletManager.shieldedIdentityBalance`. Reads local state
     * only.
     *
     * Show the returned state; do not add up stored notes, which cannot
     * tell an empty account from one whose ledger was cleared.
     * [ShieldedIdentityBalance.Unverified] stands until
     * [prepareShieldedIdentityAddress] has proved the identity's account in
     * this session.
     *
     * Throws [DashSdkError.PlatformWallet.ShieldedBalanceBusy] when the read
     * did not finish within its wait budget, because the wallet's state or
     * its shielded store was held: the only error of this call that means
     * keep the last state and read again later. Any other error is a
     * failure to show: [DashSdkError.NotFound] when the wallet holds no
     * identity [identityId], [DashSdkError.PlatformWallet.WalletOperation]
     * with the reason in the message otherwise.
     */
    suspend fun shieldedIdentityBalance(
        walletId: ByteArray,
        identityId: ByteArray,
    ): ShieldedIdentityBalance = teardownGate.op {
        decodeShieldedIdentityBalance(
            mapNativeErrors {
                FundingNative.shieldedIdentityBalance(managerHandle, walletId, identityId)
            },
        )
    }

    /**
     * The shielded payments the wallet identity [identityId] of [walletId]
     * received in its own account, spent ones included, each with the contact
     * whose address was paid. Port of Swift's
     * `PlatformWalletManager.receivedShieldedPayments`. Reads local state only.
     *
     * The contact is whom the address was given to, not who paid. After an app
     * start the wallet knows the address of the newest request to each contact,
     * and those of earlier requests through a key exchange once the contact
     * requests through key exchanges were read.
     *
     * Throws as [shieldedIdentityBalance] does:
     * [DashSdkError.PlatformWallet.ShieldedBalanceBusy] says to keep what was
     * read last and read again later, any other error is a failure to show.
     */
    suspend fun receivedShieldedPayments(
        walletId: ByteArray,
        identityId: ByteArray,
    ): ReceivedShieldedPayments = teardownGate.op {
        decodeReceivedShieldedPayments(
            mapNativeErrors {
                FundingNative.receivedShieldedPayments(managerHandle, walletId, identityId)
            },
        )
    }

    // ── Shielded outgoing spends (types 16/17/19) ──────────────────────
    //
    // Manager-handle FFI calls like the funding submits above; each signs
    // with the bound shielded sub-wallet's own Orchard spend key Rust-side
    // (cached by [bindShielded]), so no signer or resolver handle crosses
    // JNI — matching the Swift counterparts, which take no signer either.
    // Each blocks for the ~30s Halo 2 proof on Dispatchers.IO. On the
    // AMBIGUOUS outcome (the spend may have reached a node and its result is
    // not proved, a node's refusal or verdict included) they
    // throw [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]:
    // the caller must NOT retry (the spent notes stay reserved Rust-side
    // until a later shielded sync resolves them).

    /**
     * Plan a shielded spend from [account]'s notes before it is confirmed —
     * port of Swift's `shieldedPlanSpend(walletId:account:kind:amount:coreFeePerByte:)`
     * (`PlatformWalletManagerShieldedSync.swift`): the notes Rust would
     * select now and their exact fee, which grows with the number of notes.
     * Nothing is reserved or broadcast. Pass the plan as `plan` to the
     * matching spend overload to run exactly it.
     *
     * [coreFeePerByte] is the Core fee rate of a [ShieldedSpendKind.Withdrawal],
     * required for it and ignored for the other kinds. A withdrawal's amount
     * is the reserve for Core, which the spend checks with the fee. The
     * plan's [ShieldedSpendPlan.recipientAmount] is a quote at the plan's
     * protocol version of what reaches the Core address: the reserve's whole
     * duffs at versions 12 and 13, minus the Core fee as well from 14; a
     * withdrawal still queued when a later version pools it is paid at that
     * version. The withdrawal must run with the same rate: another rate
     * that passes Rust's withdrawal check throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], and an invalid one
     * (zero, or not a Fibonacci number) is refused by that check instead. A
     * withdrawal sweep is capped at the protocol's largest withdrawal.
     *
     * A withdrawal planned here is priced for a P2PKH Core address. From
     * protocol version 16 the fee counts the bytes of the transition, so a
     * P2SH destination costs a different fee there and its plan is refused
     * with [DashSdkError.PlatformWallet.ShieldedPlanChanged] every time: plan
     * a withdrawal with [shieldedPlanWithdrawal], which prices the
     * destination itself.
     *
     * For an unshield, an identity top-up and a withdrawal the plan's
     * [ShieldedSpendPlan.fee] and [ShieldedSpendPlan.recipientAmount] are
     * quotes at the plan's protocol version: what the pool is debited is
     * fixed when the spend is submitted, but the fee taken from it, and so
     * what the recipient is credited, is the one of the block that executes
     * it.
     *
     * Throws [DashSdkError.PlatformWallet.Generic] with native code 2
     * (`ErrorInvalidParameter`) for a kind or amount Rust refuses,
     * [DashSdkError.PlatformWallet.ShieldedWithdrawalAmountOutOfRange] for a
     * withdrawal amount outside the protocol bounds for its rate,
     * [DashSdkError.PlatformWallet.WalletOperation] when the notes cannot pay
     * the amount and its fee (or the amount is zero),
     * [DashSdkError.PlatformWallet.ShieldedSpendTooManyNotes] when only more
     * notes than one transition spends would cover the amount, and
     * [DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported] when the
     * network runs a protocol version this SDK has no tables for, as the
     * spends do. A withdrawal without [coreFeePerByte], or with a negative
     * one, throws [IllegalArgumentException], as Swift throws
     * `invalidParameter`; the other kinds ignore it (any value is sent as 0).
     *
     * @param walletId the 32-byte wallet id.
     * @param kind the spend to plan.
     * @param amount an exact credit amount, or [ShieldedSpendAmount.SweepAll].
     * @param account the ZIP-32 shielded account to spend from (usually 0).
     * @param coreFeePerByte the withdrawal's Core fee rate in duffs/byte.
     */
    suspend fun shieldedPlanSpend(
        walletId: ByteArray,
        kind: ShieldedSpendKind,
        amount: ShieldedSpendAmount,
        account: Int = 0,
        coreFeePerByte: Int? = null,
    ): ShieldedSpendPlan = teardownGate.op {
        require(account >= 0) { "account must be non-negative, got $account" }
        // The rate is a withdrawal's only: the other kinds ignore it, so it
        // is sent as 0 for them whatever was passed.
        val rate = if (kind == ShieldedSpendKind.Withdrawal) {
            requireNotNull(coreFeePerByte) { "a withdrawal plan needs coreFeePerByte" }
            require(coreFeePerByte >= 0) {
                "coreFeePerByte must be non-negative, got $coreFeePerByte"
            }
            coreFeePerByte
        } else {
            0
        }
        val (credits, sweepAll) = planAmount(amount)
        val data = mapNativeErrors {
            FundingNative.shieldedPlanSpend(
                managerHandle,
                walletId,
                account,
                kind.native,
                credits,
                sweepAll,
                rate,
            )
        }
        ShieldedSpendPlan.fromNative(data)
    }

    /**
     * Plan a withdrawal to [toCoreAddress], priced for that address's Core
     * script — port of Swift's
     * `shieldedPlanWithdrawal(walletId:account:toCoreAddress:amount:coreFeePerByte:)`
     * (`PlatformWalletManagerShieldedSync.swift`). It plans as
     * [shieldedPlanSpend] does for a [ShieldedSpendKind.Withdrawal], but a
     * P2SH destination is priced for its own script rather than for P2PKH.
     * Pass the plan to [shieldedWithdraw]'s `plan` overload with the same
     * [toCoreAddress] and [coreFeePerByte]. Rust parses the address and
     * checks its network; nothing is reserved or broadcast.
     *
     * Throws as [shieldedPlanSpend] does for a withdrawal, and
     * [DashSdkError.PlatformWallet.WalletOperation] for a malformed Core
     * address or one of another network.
     *
     * @param walletId the 32-byte wallet id.
     * @param toCoreAddress the L1 recipient as a Base58Check string.
     * @param amount an exact credit amount, or [ShieldedSpendAmount.SweepAll].
     * @param coreFeePerByte the withdrawal's Core fee rate in duffs/byte.
     * @param account the ZIP-32 shielded account to spend from (usually 0).
     */
    suspend fun shieldedPlanWithdrawal(
        walletId: ByteArray,
        toCoreAddress: String,
        amount: ShieldedSpendAmount,
        coreFeePerByte: Int,
        account: Int = 0,
    ): ShieldedSpendPlan = teardownGate.op {
        require(account >= 0) { "account must be non-negative, got $account" }
        require(coreFeePerByte >= 0) {
            "coreFeePerByte must be non-negative, got $coreFeePerByte"
        }
        val (credits, sweepAll) = planAmount(amount)
        val data = mapNativeErrors {
            FundingNative.shieldedPlanWithdrawal(
                managerHandle,
                walletId,
                account,
                toCoreAddress,
                credits,
                sweepAll,
                coreFeePerByte,
            )
        }
        ShieldedSpendPlan.fromNative(data)
    }

    /** The native (credits, sweepAll) pair of a plan's [amount]. */
    private fun planAmount(amount: ShieldedSpendAmount): Pair<Long, Boolean> = when (amount) {
        is ShieldedSpendAmount.Exact -> {
            require(amount.credits >= 0) {
                "amount must be non-negative, got ${amount.credits}"
            }
            amount.credits to false
        }
        ShieldedSpendAmount.SweepAll -> 0L to true
    }

    /**
     * Shielded → shielded transfer (Type 16) — port of Swift's
     * `PlatformWalletManager.shieldedTransfer(walletId:account:recipientRaw43:amount:memo:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Spends notes from
     * [account] on [walletId] and creates a new note for [recipientRaw43].
     *
     * @param walletId the 32-byte wallet id.
     * @param recipientRaw43 the recipient's raw 43-byte Orchard payment
     *   address (11-byte diversifier + 32-byte pk_d) — same shape
     *   [shieldedDefaultAddress] returns.
     * @param amount credits to transfer (1 DASH = 1e11 credits).
     * @param account the ZIP-32 shielded account to spend from (usually 0).
     * @param memo optional UTF-8 memo attached to the recipient's note
     *   (null / empty = no memo; the UTF-8 byte length must be at most 32
     *   or Rust rejects it — the 36-byte on-chain encoding is Rust-side).
     */
    suspend fun shieldedTransfer(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        account: Int = 0,
        memo: String? = null,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded transfer cannot be paid for")
        sendShieldedTransfer(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, recipientRaw43, amount, account, memo, null,
            false, ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedTransfer] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.ShieldedTransfer][org.dashfoundation.dashsdk.batch.WriteStep.ShieldedTransfer],
     * holds what the wait established. The evidence form of Swift's
     * `PlatformWalletManager.shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedTransferWithWaitResult(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        account: Int = 0,
        memo: String? = null,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded transfer cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedTransfer(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, recipientRaw43, amount, account, memo,
                null, true, ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * [shieldedTransfer] against a plan from [shieldedPlanSpend] — port of
     * Swift's `shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:plan:)`
     * (`PlatformWalletManagerShieldedSync.swift`). The spend runs
     * exactly that plan or throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], with nothing
     * reserved or sent, when the wallet's notes no longer select it: plan
     * again. The plan's digest covers the protocol version, the kind,
     * [amount], the fee and the selected notes (and a withdrawal's Core fee
     * rate), so pass the plan's [ShieldedSpendPlan.amount]. It does not cover
     * the recipient or a memo: pass the ones the user confirmed. A zero
     * [amount] is Rust's refusal here.
     */
    suspend fun shieldedTransfer(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        account: Int = 0,
        memo: String? = null,
        plan: ShieldedSpendPlan,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded transfer cannot be paid for")
        sendShieldedTransfer(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, recipientRaw43, amount, account, memo, plan,
            false, ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedTransfer] against [plan] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.ShieldedTransfer][org.dashfoundation.dashsdk.batch.WriteStep.ShieldedTransfer],
     * holds what the wait established. The evidence form of Swift's
     * `shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:plan:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedTransferWithWaitResult(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        amount: Long,
        account: Int = 0,
        memo: String? = null,
        plan: ShieldedSpendPlan,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded transfer cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedTransfer(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, recipientRaw43, amount, account, memo,
                plan, true, ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * Shielded → Platform unshield (Type 17) — port of Swift's
     * `PlatformWalletManager.shieldedUnshield(walletId:account:toPlatformAddress:amount:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Spends notes from
     * [account] on [walletId] and credits [toPlatformAddress].
     *
     * @param toPlatformAddress the recipient as a bech32m string
     *   (`dash1…` mainnet / `tdash1…` testnet). Forwarded as-is — Rust
     *   parses it via `PlatformAddress::from_bech32m_string` and verifies
     *   the network, so hosts never hand-roll the storage variant tag.
     * @param amount credits to unshield (1 DASH = 1e11 credits).
     */
    suspend fun shieldedUnshield(
        walletId: ByteArray,
        toPlatformAddress: String,
        amount: Long,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an unshield cannot be paid for")
        sendShieldedUnshield(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, toPlatformAddress, amount, account,
            PoolSpend.Selected(wantWaitResult = false), ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedUnshield] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.Unshield][org.dashfoundation.dashsdk.batch.WriteStep.Unshield],
     * holds what the wait established. The plan form has no twin yet. The evidence form of Swift's
     * `PlatformWalletManager.shieldedUnshield(walletId:account:toPlatformAddress:amount:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedUnshieldWithWaitResult(
        walletId: ByteArray,
        toPlatformAddress: String,
        amount: Long,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an unshield cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedUnshield(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, toPlatformAddress, amount, account,
                PoolSpend.Selected(wantWaitResult = true), ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * [shieldedUnshield] against a plan from [shieldedPlanSpend] — port of
     * Swift's `shieldedUnshield(walletId:resolver:account:toPlatformAddress:amount:plan:)`
     * (`PlatformWalletManagerShieldedSync.swift`). The spend runs
     * exactly that plan or throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], with nothing
     * reserved or sent, when the wallet's notes no longer select it: plan
     * again. The plan's digest covers the protocol version, the kind,
     * [amount], the fee and the selected notes (and a withdrawal's Core fee
     * rate), so pass the plan's [ShieldedSpendPlan.amount]. It does not cover
     * the recipient or a memo: pass the ones the user confirmed. A zero
     * [amount] is Rust's refusal here.
     */
    suspend fun shieldedUnshield(
        walletId: ByteArray,
        toPlatformAddress: String,
        amount: Long,
        account: Int = 0,
        plan: ShieldedSpendPlan,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an unshield cannot be paid for")
        sendShieldedUnshield(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, toPlatformAddress, amount, account,
            PoolSpend.Planned(plan), ShieldedWritesNative.Jni,
        )
    }

    /**
     * Shielded to existing-identity top-up (Type 22), a port of Swift's
     * `PlatformWalletManager.shieldedIdentityTopUpFromPool`
     * (`PlatformWalletManagerShieldedSync.swift`). Spends notes from
     * [account] on [walletId] and credits [identityId]'s Platform balance.
     *
     * The identity only has to exist on Platform; it does not have to be
     * one this wallet manages. The flat pool-paid fee
     * ([ShieldedProver.FeeKind.IdentityTopUpFromPool], i.e.
     * [estimateShieldedFee] kind 4) is spent from the notes on top of
     * [amount].
     *
     * @param walletId the 32-byte wallet id.
     * @param identityId the 32-byte id of the identity being topped up.
     * @param amount credits the identity receives (1 DASH = 1e11 credits).
     * @param account the ZIP-32 shielded account to spend from (usually 0).
     */
    suspend fun shieldedIdentityTopUpFromPool(
        walletId: ByteArray,
        identityId: ByteArray,
        amount: Long,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an identity top-up from the shielded pool cannot be paid for")
        sendShieldedIdentityTopUpFromPool(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, identityId, amount, account,
            PoolSpend.Selected(wantWaitResult = false), ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedIdentityTopUpFromPool] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.IdentityTopUpFromShieldedPool][org.dashfoundation.dashsdk.batch.WriteStep.IdentityTopUpFromShieldedPool],
     * holds what the wait established. The plan form has no twin yet. The evidence form of Swift's
     * `PlatformWalletManager.shieldedIdentityTopUpFromPool`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedIdentityTopUpFromPoolWithWaitResult(
        walletId: ByteArray,
        identityId: ByteArray,
        amount: Long,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an identity top-up from the shielded pool cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedIdentityTopUpFromPool(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, identityId, amount, account,
                PoolSpend.Selected(wantWaitResult = true), ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * [shieldedIdentityTopUpFromPool] against a plan from [shieldedPlanSpend]
     * — port of Swift's
     * `shieldedIdentityTopUpFromPool(walletId:resolver:account:identityId:amount:plan:)`
     * (`PlatformWalletManagerShieldedSync.swift`). The spend runs
     * exactly that plan or throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], with nothing
     * reserved or sent, when the wallet's notes no longer select it: plan
     * again. The plan's digest covers the protocol version, the kind,
     * [amount], the fee and the selected notes (and a withdrawal's Core fee
     * rate), so pass the plan's [ShieldedSpendPlan.amount]. It does not cover
     * the recipient or a memo: pass the ones the user confirmed. A zero
     * [amount] is Rust's refusal here.
     */
    suspend fun shieldedIdentityTopUpFromPool(
        walletId: ByteArray,
        identityId: ByteArray,
        amount: Long,
        account: Int = 0,
        plan: ShieldedSpendPlan,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("an identity top-up from the shielded pool cannot be paid for")
        sendShieldedIdentityTopUpFromPool(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, identityId, amount, account,
            PoolSpend.Planned(plan), ShieldedWritesNative.Jni,
        )
    }

    /**
     * Buy [tokenCount] tokens at their direct purchase price from this
     * wallet's shielded notes: the Type 28 `TokenPurchaseFromShieldedPool`
     * transition. Port of Swift's
     * `PlatformWalletManager.shieldedTokenPurchaseFromPool`
     * (`PlatformWalletManagerShieldedSync.swift`).
     *
     * The notes of [account] pay [totalAgreedPrice] plus the pool-paid fee
     * ([ShieldedProver.FeeKind.TokenPurchaseFromPool]), and the tokens are
     * minted as a note to the account's own address in the token's shielded
     * pool. No identity is involved. Rust checks the token count, the
     * network's protocol version, the token's shielded pool and the note
     * count, selects the notes, builds, broadcasts, records the activity
     * and requests the shielded sync that looks for it.
     *
     * Returning means SUBMITTED, not confirmed: Platform accepted the
     * purchase, and its result proof alone does not show that it executed.
     * It stays pending, with its notes reserved, until a shielded sync finds
     * it. Do not show it as complete and do not retry it.
     *
     * Throws [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] once the
     * purchase may have reached a node and its result is not known: it may
     * already be on chain or may still execute, so the caller must NOT
     * retry. That is the error Rust reports this case with, and a panic in
     * the native call comes back as it. A caller should read
     * [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed] and
     * [DashSdkError.StateTransitionResultUnconfirmed] the same way, as the
     * example app does for every shielded operation: they also say a result
     * is not known. Read any other error's payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable])
     * before buying again.
     *
     * Cancellation: a purchase that completed after its caller was cancelled
     * still returns normally ([opReturningCompletedResult]). Handle the
     * return before the next suspension point.
     *
     * @param walletId the 32-byte wallet id.
     * @param contractId the 32-byte id of the token's data contract.
     * @param tokenPosition the token's position in that contract.
     * @param tokenCount tokens to buy, in the token's base units.
     * @param totalAgreedPrice credits the buyer agrees to pay; Platform
     *   refuses the purchase unless it covers the token's configured price
     *   for [tokenCount].
     * @param account the ZIP-32 shielded account to spend from (usually 0).
     */
    suspend fun shieldedTokenPurchaseFromPool(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        tokenCount: ULong,
        totalAgreedPrice: ULong,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        sendShieldedTokenPurchaseFromPool(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition, tokenCount,
            totalAgreedPrice, account, false, ShieldedTokenPoolWritesNative.Jni,
        )
    }

    /**
     * [shieldedTokenPurchaseFromPool] with the evidence of its wait: the same call, refusing,
     * failing and succeeding exactly as it does. Its one step,
     * [WriteStep.TokenPurchaseFromShieldedPool][org.dashfoundation.dashsdk.batch.WriteStep.TokenPurchaseFromShieldedPool],
     * carries the wait as it came. The evidence form of Swift's
     * `PlatformWalletManager.shieldedTokenPurchaseFromPool`.
     *
     * The write is one state transition, and its step carries the wait as it came. The proof in
     * that wait shows the state the transition affects, which alone does not prove that this
     * transition executed. A verified receipt of its success, when the node sent one, does:
     * [WaitEvidence.executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
     * says which. The wallet keeps the write pending until a shielded sync confirms it either way,
     * as the plain form's return says.
     *
     * A returned result means the purchase was submitted and its wait came back, not that it
     * executed: read the wait as the paragraph above says, and the purchase stays pending until a
     * shielded sync settles it. A thrown error is the plain form's, and does not by itself mean
     * that nothing was sent: read its payment class ([DashSdkError.delivery],
     * [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the purchase may have executed
     * and must not be sent again: its credit pool notes stay reserved until a shielded sync
     * resolves it. A panic in the native call comes back as that error.
     */
    suspend fun shieldedTokenPurchaseFromPoolWithWaitResult(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        tokenCount: ULong,
        totalAgreedPrice: ULong,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        walletWriteEvidenceResult(
            sendShieldedTokenPurchaseFromPool(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition, tokenCount,
                totalAgreedPrice, account, true, ShieldedTokenPoolWritesNative.Jni,
            ),
        )
    }

    /**
     * A token position is a u16 on the Rust side: refuse one that does not
     * fit before the native call, with the same error `Tokens` raises.
     */
    private fun requireTokenPosition(tokenPosition: Int) {
        require(tokenPosition in 0..0xFFFF) {
            "tokenPosition must be in 0..65535, got $tokenPosition"
        }
    }

    /**
     * Whether the token at [tokenPosition] of [contractId] can be bought
     * with [shieldedTokenPurchaseFromPool], from the same verified read of
     * its configuration that purchase refuses on. Port of Swift's
     * `PlatformWalletManager.shieldedTokenPurchaseAvailability` (same file).
     * A purchase form offers the shielded payment on
     * [ShieldedTokenPurchaseAvailability.Available] only.
     *
     * Throws when the question itself could not be asked (a closed
     * manager); a configuration that could not be read is the
     * [ShieldedTokenPurchaseAvailability.ConfigurationUnreadable] answer.
     */
    suspend fun shieldedTokenPurchaseAvailability(
        contractId: ByteArray,
        tokenPosition: Int,
    ): ShieldedTokenPurchaseAvailability = teardownGate.op {
        require(contractId.size == 32) {
            "contractId must be exactly 32 bytes, got ${contractId.size}"
        }
        requireTokenPosition(tokenPosition)
        ShieldedTokenPurchaseAvailability.fromNative(
            mapNativeErrors {
                ShieldedTokenPurchaseNative.availability(managerHandle, contractId, tokenPosition)
            },
        )
    }

    // ── Token shielded pools (types 26/27) ─────────────────────────────
    //
    // The wallet's notes in token shielded pools, kept by Rust in the
    // shielded store's own SQLite file (no Room table). The watched pools
    // are scanned by the ordinary shielded sync ([syncShieldedNow] and the
    // background loop); a type 28 purchase watches its token's pool by
    // itself. Ports of the same-named Swift methods in
    // `PlatformWalletManagerShieldedSync.swift`.

    /**
     * Watch the shielded pool of the token at [tokenPosition] of
     * [contractId] for [walletId], so every later shielded sync scans it for
     * the wallet's notes. Returns the token's 32-byte id. Rust reads the
     * token's configuration from Platform with proofs first and refuses a
     * token without a shielded pool, or one whose configuration cannot be
     * read (asking again may succeed), with its reason in the error message.
     * Watching a watched pool again changes nothing.
     */
    suspend fun shieldedTokenPoolWatch(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
    ): ByteArray = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        require(contractId.size == 32) {
            "contractId must be exactly 32 bytes, got ${contractId.size}"
        }
        requireTokenPosition(tokenPosition)
        mapNativeErrors {
            ShieldedTokenPoolNative.watch(managerHandle, walletId, contractId, tokenPosition)
        }
    }

    /**
     * Stop watching [tokenId]'s shielded pool for [walletId], forgetting the
     * wallet's notes and scan state there. Unwatching a pool not watched
     * changes nothing.
     */
    suspend fun shieldedTokenPoolUnwatch(walletId: ByteArray, tokenId: ByteArray): Unit =
        teardownGate.op {
            require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
            require(tokenId.size == 32) { "tokenId must be exactly 32 bytes, got ${tokenId.size}" }
            mapNativeErrors { ShieldedTokenPoolNative.unwatch(managerHandle, walletId, tokenId) }
        }

    /**
     * [walletId]'s tokens in every shielded pool it watches, one row per
     * watched pool and bound account, in Rust's order, from the local scan
     * alone (no network read). Empty when the wallet watches no pool.
     */
    suspend fun shieldedTokenPoolBalances(walletId: ByteArray): List<ShieldedTokenPoolBalance> =
        teardownGate.op {
            require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
            mapNativeErrors {
                ShieldedTokenPoolNative.balances(managerHandle, walletId)
                    .map { ShieldedTokenPoolBalance.fromNative(it) }
            }
        }

    /**
     * Send [amount] of the token at [tokenPosition] of [contractId] from the
     * notes of [account] in that token's shielded pool to the Orchard
     * address [recipientRaw43] in the same pool: the Type 26
     * `TokenShieldedTransferWithShieldedFee` transition. The change goes
     * back to the account and the fee is paid from the account's notes in
     * the credit pool. Rust checks the amount, the token, the network and
     * the note counts, selects both note sets, builds, broadcasts, records a
     * Token Transfer activity row (kind tag 11, amount in the token's
     * smallest unit) and requests a shielded sync.
     *
     * Returning means SUBMITTED, not confirmed: the transfer stays pending,
     * its notes reserved ([ShieldedTokenPoolBalance.reservedBalance]), until
     * a shielded sync confirms it. Do not show it as complete and do not
     * retry it. A caller cancelled while the native call runs still gets
     * this return once the call finished ([opReturningCompletedResult]), so
     * a submitted transfer is never reported as a cancellation. Errors are
     * read as for [shieldedTokenPurchaseFromPool]:
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] (and the other
     * "result not known" errors) mean it may have gone through.
     *
     * @param amount tokens to send, in the token's smallest unit, exactly as
     *   the user typed them.
     * @param recipientRaw43 the recipient's raw 43-byte Orchard payment
     *   address, the shape [shieldedDefaultAddress] returns.
     */
    @Suppress("LongParameterList")
    suspend fun shieldedTokenTransfer(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        recipientRaw43: ByteArray,
        amount: ULong,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        sendShieldedTokenTransfer(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition, recipientRaw43,
            amount, account, false, ShieldedTokenPoolWritesNative.Jni,
        )
    }

    /**
     * [shieldedTokenTransfer] with the evidence of its wait: the same call, refusing, failing and
     * succeeding exactly as it does. Its one step,
     * [WriteStep.TokenShieldedTransferWithShieldedFee][org.dashfoundation.dashsdk.batch.WriteStep.TokenShieldedTransferWithShieldedFee],
     * carries the wait as it came. The evidence form of Swift's
     * `PlatformWalletManager.shieldedTokenTransfer`.
     *
     * The write is one state transition, and its step carries the wait as it came. The proof in
     * that wait shows the state the transition affects, which alone does not prove that this
     * transition executed. A verified receipt of its success, when the node sent one, does:
     * [WaitEvidence.executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
     * says which. The wallet keeps the write pending until a shielded sync confirms it either way,
     * as the plain form's return says.
     *
     * A returned result means the transfer was submitted and its wait came back, not that it
     * executed: read the wait as the paragraph above says, and the transfer stays pending until a
     * shielded sync settles it. A thrown error is the plain form's, and does not by itself mean
     * that nothing was sent: read its payment class ([DashSdkError.delivery],
     * [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the transfer may have executed
     * and must not be sent again: its token notes and the credit pool notes of its fee stay
     * reserved until a shielded sync resolves it. A panic in the native call comes back as that
     * error.
     */
    @Suppress("LongParameterList")
    suspend fun shieldedTokenTransferWithWaitResult(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        recipientRaw43: ByteArray,
        amount: ULong,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        walletWriteEvidenceResult(
            sendShieldedTokenTransfer(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition,
                recipientRaw43, amount, account, true, ShieldedTokenPoolWritesNative.Jni,
            ),
        )
    }

    /**
     * Move [amount] of the token at [tokenPosition] of [contractId] from the
     * notes of [account] in that token's shielded pool into the token
     * balance of the existing identity [recipientIdentityId]: the Type 27
     * `TokenUnshieldWithShieldedFee` transition. The change goes back to the
     * account and the fee is paid from the account's credit pool notes.
     * Rust checks and selects as for [shieldedTokenTransfer] and records a
     * Token Unshield activity row (kind tag 12).
     *
     * Submitted, never confirmed, exactly as for [shieldedTokenTransfer]
     * (including its cancellation rule): do not retry it.
     */
    @Suppress("LongParameterList")
    suspend fun shieldedTokenUnshield(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        recipientIdentityId: ByteArray,
        amount: ULong,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        sendShieldedTokenUnshield(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition,
            recipientIdentityId, amount, account, false, ShieldedTokenPoolWritesNative.Jni,
        )
    }

    /**
     * [shieldedTokenUnshield] with the evidence of its wait: the same call, refusing, failing and
     * succeeding exactly as it does. Its one step,
     * [WriteStep.TokenUnshieldWithShieldedFee][org.dashfoundation.dashsdk.batch.WriteStep.TokenUnshieldWithShieldedFee],
     * carries the wait as it came. The evidence form of Swift's
     * `PlatformWalletManager.shieldedTokenUnshield`.
     *
     * The write is one state transition, and its step carries the wait as it came. The proof in
     * that wait shows the state the transition affects, which alone does not prove that this
     * transition executed. A verified receipt of its success, when the node sent one, does:
     * [WaitEvidence.executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
     * says which. The wallet keeps the write pending until a shielded sync confirms it either way,
     * as the plain form's return says.
     *
     * A returned result means the unshield was submitted and its wait came back, not that it
     * executed: read the wait as the paragraph above says, and the unshield stays pending until a
     * shielded sync settles it. A thrown error is the plain form's, and does not by itself mean
     * that nothing was sent: read its payment class ([DashSdkError.delivery],
     * [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the unshield may have executed
     * and must not be sent again: its token notes and the credit pool notes of its fee stay
     * reserved until a shielded sync resolves it. A panic in the native call comes back as that
     * error.
     */
    @Suppress("LongParameterList")
    suspend fun shieldedTokenUnshieldWithWaitResult(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        recipientIdentityId: ByteArray,
        amount: ULong,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a token's shielded pool cannot be paid from")
        walletWriteEvidenceResult(
            sendShieldedTokenUnshield(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, contractId, tokenPosition,
                recipientIdentityId, amount, account, true, ShieldedTokenPoolWritesNative.Jni,
            ),
        )
    }

    /**
     * What a token pool spend of [kind] moving [amount] would take from
     * [account]'s notes, chosen as the spend chooses them: the fee in
     * credits (paid from the credit pool) and the token and credit note
     * counts. Local notes, priced at the network's protocol version, which one
     * proved read learns first when it is not known yet. Nothing reserved, no seed.
     * Throws Rust's refusal when the spend would be refused on these notes
     * (a zero amount, too few tokens, too few credits for the fee, too many
     * notes); a form shows that message in place of the fee.
     */
    suspend fun shieldedTokenSpendPreview(
        walletId: ByteArray,
        contractId: ByteArray,
        tokenPosition: Int,
        kind: ShieldedTokenPoolSpendKind,
        amount: ULong,
        account: Int = 0,
    ): ShieldedTokenSpendPreview = teardownGate.op {
        require(account >= 0) { "account must be non-negative, got $account" }
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        require(contractId.size == 32) {
            "contractId must be exactly 32 bytes, got ${contractId.size}"
        }
        requireTokenPosition(tokenPosition)
        ShieldedTokenSpendPreview.fromNative(
            mapNativeErrors {
                ShieldedTokenPoolNative.spendPreview(
                    managerHandle,
                    walletId,
                    account,
                    contractId,
                    tokenPosition,
                    kind.raw,
                    amount.toLong(),
                )
            },
        )
    }

    /**
     * Send a DashPay private contact request (protocol version 15) from
     * [senderIdentityId] to [recipientIdentityId], paying for it from
     * [account]'s shielded notes on [walletId], so nothing on chain names
     * either identity. Port of Swift's
     * `PlatformWalletManager.sendPrivateContactRequest`
     * (`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift`).
     *
     * The request is signed by this manager's identity signer
     * ([signerHandle], the handle the public `Dashpay.sendContactRequest`
     * is given) and sealed with DashPay keys derived through this manager's
     * resolver, which also supplies the Orchard spend authority. The
     * request carries an Orchard address the contact may pay us at
     * privately, which the wallet derives for this contact alone. Blocks
     * for the Halo 2 proof.
     *
     * Before anything is paid the wallet reads DashPay's private store for
     * the sender to its end. Throws
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] when the payment
     * may already be on chain,
     * [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed] when the
     * SDK could not confirm a transition it may have accepted, and
     * [DashSdkError.PlatformWallet.PrivateContactRequestPending] when the
     * pair is held for a private request: in each case do not send again.
     * [DashSdkError.PlatformWallet.PrivateContactStoreNotRead] sent nothing;
     * calling again continues the read.
     * [DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored] and
     * [DashSdkError.PlatformWallet.PrivateContactRecoveryUnsupported] refuse
     * before the read.
     *
     * @param intent which request is wanted: the user's to say.
     * @param shieldedAddress whether it gives the contact a shielded address: the
     *   user's to say too.
     * @return the request the contact has, whether this call paid for it, and
     *   why one it paid for carries no shielded address; close it (or `use {}`)
     *   when done.
     */
    suspend fun sendPrivateContactRequest(
        walletId: ByteArray,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: ContactRequestIntent,
        accountLabel: String? = null,
        autoAcceptProof: ByteArray? = null,
        account: Int = 0,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): ContactRequestResult = teardownGate.opReturningCompletedResult {
        privateContactRequestSend(
            managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, senderIdentityId,
            recipientIdentityId, intent, accountLabel, autoAcceptProof, account, shieldedAddress, null,
            ShieldedDashPayWritesNative.Jni,
        )
    }

    /**
     * [sendPrivateContactRequest] with the evidence of its wait beside the request: the same call,
     * refusing, failing and returning exactly as it does, the reason a request it paid for carries
     * no shielded address included. The evidence form of Swift's
     * `PlatformWalletManager.sendPrivateContactRequest`.
     *
     * The request is one state transition, the private document create that appends it, paid from
     * the shielded pool, under
     * [WriteStep.DashPayPrivateContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayPrivateContactRequest].
     * With [ContactRequestOutcome.SENT][org.dashfoundation.dashsdk.tokens.ContactRequestOutcome.SENT]
     * its step holds what the wait for that payment established. With
     * [ContactRequestOutcome.ALREADY_SENT][org.dashfoundation.dashsdk.tokens.ContactRequestOutcome.ALREADY_SENT]
     * nothing was paid, and the evidence is one of two. Where a proved read of this call returned
     * the very request handed back, a public one (the same sender, recipient, account reference and
     * kind), its step is
     * [WriteStep.DashPayContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactRequest]
     * with
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted],
     * as a public send reports it. Where the wallet only tracked the request as sent, the evidence
     * has no steps. Empty steps say that this call holds no result of a wait, and no more: never
     * that nothing was sent, and not that any call waited for the request.
     *
     * Where this call paid, which a step under
     * [WriteStep.DashPayPrivateContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayPrivateContactRequest]
     * holding a wait shows, the wait proves the notes the payment spent; that alone does not prove
     * that this transition executed. A verified receipt of its success, when the node sent one,
     * does: [WaitEvidence.executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
     * says which. So such a result means the payment was submitted and its wait came back. A result with nothing
     * paid by this call, an adopted public request or one the wallet tracked (above), says nothing
     * of a payment of this call.
     *
     * A thrown error is the plain form's, and does not by itself mean that nothing was sent: read
     * its payment class ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before
     * sending again. [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the payment may be
     * on chain, and a panic in the native call comes back as that error too (maybe sent, not
     * retryable). Do not start another send for it: not seeing it after a shielded sync does not
     * prove it failed. The wallet saved the transition before broadcasting it and may broadcast the
     * same saved bytes again during a later shielded sync while the spend is still eligible, so the
     * request can still land later; that is not a second payment. Its notes stay reserved until a
     * shielded sync settles it.
     */
    suspend fun sendPrivateContactRequestWithWaitResult(
        walletId: ByteArray,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: ContactRequestIntent,
        accountLabel: String? = null,
        autoAcceptProof: ByteArray? = null,
        account: Int = 0,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<ContactRequestResult> = teardownGate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            privateContactRequestSend(
                managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, senderIdentityId,
                recipientIdentityId, intent, accountLabel, autoAcceptProof, account, shieldedAddress, out,
                ShieldedDashPayWritesNative.Jni,
            )
        }
    }

    /**
     * Accept a DashPay contact request that came privately, replying
     * privately and paying for the reply from [account]'s shielded notes on
     * [walletId]. Port of Swift's
     * `PlatformWalletManager.acceptPrivateContactRequest`
     * (`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift`).
     *
     * A host accepts with [acceptContactRequestReplyingInKind], which
     * picks this reply itself; this explicit accept stays for a host that
     * wants a private reply. The reply is signed by this manager's identity
     * signer ([signerHandle]). It carries an Orchard address the contact
     * may pay us at privately, which the wallet derives for this contact
     * alone. Blocks for the Halo 2 proof.
     *
     * @return the established contact, and why a reply this call sent carries no
     *   shielded address; close it (or `use {}`) when done.
     */
    suspend fun acceptPrivateContactRequest(
        walletId: ByteArray,
        request: ContactRequestRef,
        account: Int = 0,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): AcceptedContactRequest = teardownGate.opReturningCompletedResult {
        privateContactRequestAccept(
            managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, request, account,
            shieldedAddress, null, ShieldedDashPayWritesNative.Jni,
        )
    }

    /**
     * [acceptPrivateContactRequest] with the evidence of its wait beside the contact: the same
     * call, refusing, failing and returning exactly as it does. The evidence form of Swift's
     * `PlatformWalletManager.acceptPrivateContactRequest`.
     *
     * An accept sends one state transition at most, its private reply, under
     * [WriteStep.DashPayPrivateContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayPrivateContactRequest]:
     * its step holds what the wait for that payment established. Where nothing was paid because a
     * reply was sent before, the evidence is that of a request sent already, as
     * [sendPrivateContactRequestWithWaitResult] gives it:
     * [WriteStep.DashPayContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayContactRequest]
     * with
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]
     * for a public reply a proved read of this call returned, and no steps for one the wallet only
     * tracked. Empty steps say that this call holds no result of a wait, never that no reply was
     * sent.
     *
     * Where this call paid, which a step under
     * [WriteStep.DashPayPrivateContactRequest][org.dashfoundation.dashsdk.batch.WriteStep.DashPayPrivateContactRequest]
     * holding a wait shows, the wait proves the notes the payment spent; that alone does not prove
     * that this transition executed. A verified receipt of its success, when the node sent one,
     * does: [WaitEvidence.executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
     * says which. So such a result means the payment was submitted and its wait came back. A result with nothing
     * paid by this call, a reply sent before (above), says nothing of a payment of this call.
     *
     * A thrown error is the plain form's, and does not by itself mean that nothing was sent: read
     * its payment class ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before
     * accepting again. [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the reply's
     * payment may be on chain, and a panic in the native call comes back as that error too (maybe
     * sent, not retryable). Do not start another accept for it: not seeing it after a shielded sync
     * does not prove it failed. The wallet saved the transition before broadcasting it and may
     * broadcast the same saved bytes again during a later shielded sync while the spend is still
     * eligible, so the reply can still land later; that is not a second payment. Its notes stay
     * reserved until a shielded sync settles it.
     */
    suspend fun acceptPrivateContactRequestWithWaitResult(
        walletId: ByteArray,
        request: ContactRequestRef,
        account: Int = 0,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): WalletWriteResult<AcceptedContactRequest> = teardownGate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            privateContactRequestAccept(
                managerHandle, { mnemonicResolver.nativeHandle }, { signerHandle }, walletId, request, account,
                shieldedAddress, out, ShieldedDashPayWritesNative.Jni,
            )
        }
    }

    /**
     * Accept a DashPay contact request replying the way it came: privately,
     * paid from [account]'s shielded notes on [walletId], when it came
     * privately and no reply exists yet; otherwise with a `contactRequest`
     * document, or by adopting the reply already sent. Which reply a request
     * takes is the wallet's decision, so this is the accept a host calls.
     * Port of Swift's `PlatformWalletManager.acceptContactRequestReplyingInKind`
     * (`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift`).
     *
     * [request] is the incoming request (`Dashpay.incomingContactRequest`).
     * The reply is signed by this manager's identity signer ([signerHandle]);
     * the Orchard spend authority comes from this manager's resolver and is
     * derived only for a private reply. A private reply carries an Orchard
     * address the contact may pay us at privately, which the wallet derives
     * for this contact alone.
     *
     * A public or adopted reply needs neither shielded support nor a
     * mnemonic read for the payment. Throws
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] (or
     * [DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]) when a
     * private reply may already be on chain, or
     * [DashSdkError.PlatformWallet.PrivateContactRequestPending] when the pair
     * is held for one: do not accept again;
     * [DashSdkError.PlatformWallet.PrivateContactStoreNotRead] when the
     * private store read every accept runs first did not finish (nothing
     * sent; calling again continues it); and
     * [DashSdkError.PlatformWallet.ShieldedBuildRequired] when the request
     * needs a private reply and the native library has no shielded support.
     *
     * @return the established contact, and why a reply this call sent carries no
     *   shielded address; close it (or `use {}`) when done.
     */
    suspend fun acceptContactRequestReplyingInKind(
        walletId: ByteArray,
        request: ContactRequestRef,
        account: Int = 0,
        shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ): AcceptedContactRequest = teardownGate.opReturningCompletedResult {
        require(account >= 0) { "account must be non-negative, got $account" }
        val accepted = mapNativeErrors {
            DashpayNative.acceptContactRequestReplyingInKind(
                managerHandle,
                walletId,
                mnemonicResolver.nativeHandle,
                account,
                request.value,
                shieldedAddress.leavesOut,
                signerHandle,
            )
        }
        AcceptedContactRequest.of(accepted)
    }

    /**
     * Read DashPay's contact requests through a key exchange (protocol version
     * 16, the only ones that can be created from it) for every identity of
     * [walletId], and track them as contact requests and contacts. They reach
     * Room through the persister, as every other contact request does. Rust
     * reads the wallet's key exchanges first.
     *
     * The entries are opened with keys derived from the wallet's mnemonic,
     * read through this manager's resolver. Each exchange's secret is kept
     * wrapped under a key this manager's [WalletStorage] keeps, encrypted by
     * the Android Keystore. A Keystore that refuses that key as locked ends
     * nothing: [Dashpay.KeyExchangeContactSyncResult.wrappingKeyUnavailable]
     * is set and a later read opens what this one left. That covers this key
     * only. The mnemonic is read several times during the call, so on a device
     * that is locked, or locks meanwhile, the call may throw instead: treat
     * either as a reason to read again after an unlock.
     *
     * Throws [DashSdkError.PlatformWallet.ProtocolVersionNotActive] below
     * protocol version 16, and
     * [DashSdkError.PlatformWallet.SigningKeyUnavailable] when no recovery
     * phrase of the wallet is stored on this device: the wallet knows the
     * requests it sent by a key that comes from it, so reading again does not
     * help. What was tracked before an error stays tracked, the requests
     * received included. An identity whose request was not saved
     * ([Dashpay.KeyExchangeContactSyncResult.unpersistedIdentityCount]) counts
     * as not read.
     * Port of Swift's
     * `ManagedPlatformWallet.syncKeyExchangeContactRequests(secretStore:)`,
     * here on the manager so the key is only ever kept in the storage
     * [removeWallet] deletes it from.
     *
     * @throws IllegalArgumentException when this manager has not loaded [walletId].
     */
    suspend fun syncKeyExchangeContactRequests(
        walletId: ByteArray,
    ): Dashpay.KeyExchangeContactSyncResult = teardownGate.op {
        val wallet = requireNotNull(_wallets.value[walletId.toHex()]) { "the wallet is not loaded" }
        val counters = mapNativeErrors {
            withKeyExchangeSecretStore(walletStorage) { secretStoreHandle ->
                KeyExchangesNative.syncContactRequests(
                    wallet.handle,
                    mnemonicResolver.nativeHandle,
                    secretStoreHandle,
                )
            }
        }
        Dashpay.KeyExchangeContactSyncResult.of(
            checkNotNull(counters) { "native syncContactRequests returned no report" },
        )
    }

    /**
     * Shielded → Core L1 withdrawal (Type 19) — port of Swift's
     * `PlatformWalletManager.shieldedWithdraw(walletId:account:toCoreAddress:amount:coreFeePerByte:)`
     * (`PlatformWalletManagerShieldedSync.swift`). Spends notes from
     * [account] on [walletId] and creates an L1 withdrawal to
     * [toCoreAddress].
     *
     * @param toCoreAddress the L1 recipient as a Base58Check string; Rust
     *   parses it and verifies it matches the wallet's network.
     * @param amount credits to withdraw (1 DASH = 1e11 credits); the
     *   network converts to L1 duffs at the 1000:1 rate.
     * @param coreFeePerByte the L1 fee rate in duffs/byte, a non-zero
     *   Fibonacci number; defaults to [WithdrawalFees.defaultCoreFeePerByte].
     */
    suspend fun shieldedWithdraw(
        walletId: ByteArray,
        toCoreAddress: String,
        amount: Long,
        coreFeePerByte: Int = WithdrawalFees.defaultCoreFeePerByte,
        account: Int = 0,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded withdrawal cannot be paid for")
        sendShieldedWithdraw(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, toCoreAddress, amount, coreFeePerByte,
            account, PoolSpend.Selected(wantWaitResult = false), ShieldedWritesNative.Jni,
        )
    }

    /**
     * [shieldedWithdraw] with the evidence of its wait: the same call, refusing, failing and succeeding
     * exactly as it does. Its one step, [WriteStep.ShieldedWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.ShieldedWithdrawal],
     * holds what the wait established. The plan form has no twin yet. The evidence form of Swift's
     * `PlatformWalletManager.shieldedWithdraw(walletId:account:toCoreAddress:amount:coreFeePerByte:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before sending again.
     * [DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed] means the write may have executed and
     * must not be sent again: its notes stay reserved until a shielded sync resolves it. A panic in
     * the native call comes back as that error. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     */
    suspend fun shieldedWithdrawWithWaitResult(
        walletId: ByteArray,
        toCoreAddress: String,
        amount: Long,
        coreFeePerByte: Int = WithdrawalFees.defaultCoreFeePerByte,
        account: Int = 0,
    ): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded withdrawal cannot be paid for")
        walletWriteEvidenceResult(
            sendShieldedWithdraw(
                managerHandle, { mnemonicResolver.nativeHandle }, walletId, toCoreAddress, amount, coreFeePerByte,
                account, PoolSpend.Selected(wantWaitResult = true), ShieldedWritesNative.Jni,
            ),
        )
    }

    /**
     * [shieldedWithdraw] against a plan from [shieldedPlanWithdrawal] (or,
     * for a P2PKH address, [shieldedPlanSpend]) — port of Swift's
     * `shieldedWithdraw(walletId:resolver:account:toCoreAddress:amount:coreFeePerByte:plan:)`
     * (`PlatformWalletManagerShieldedSync.swift`). The spend runs
     * exactly that plan or throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], with nothing
     * reserved or sent, when the wallet's notes no longer select it: plan
     * again. The plan's digest covers the protocol version, the kind,
     * [amount], the fee and the selected notes (and a withdrawal's Core fee
     * rate), so pass the plan's [ShieldedSpendPlan.amount]. It does not cover
     * the recipient or a memo: pass the ones the user confirmed. A zero
     * [amount] is Rust's refusal here.
     *
     * [coreFeePerByte] has no default here: pass the rate the plan was made
     * at ([ShieldedSpendPlan.coreFeePerByte]). Another rate that passes
     * Rust's withdrawal check also throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged]; an invalid one
     * (zero, or not a Fibonacci number) is refused by that check instead.
     */
    suspend fun shieldedWithdraw(
        walletId: ByteArray,
        toCoreAddress: String,
        amount: Long,
        coreFeePerByte: Int,
        account: Int = 0,
        plan: ShieldedSpendPlan,
    ): Unit = teardownGate.opReturningCompletedResult {
        requireShieldedLibrary("a shielded withdrawal cannot be paid for")
        sendShieldedWithdraw(
            managerHandle, { mnemonicResolver.nativeHandle }, walletId, toCoreAddress, amount, coreFeePerByte,
            account, PoolSpend.Planned(plan), ShieldedWritesNative.Jni,
        )
    }

    /**
     * Start the Core SPV client — port of Swift `startSpv(...)`. Flattened
     * `platform_wallet_manager_spv_start`; the native side owns the sync
     * loop from here (this wrapper only launches it). Starts the 1 Hz
     * progress poll ([spvProgress]) mirroring Swift's `startProgressPolling`.
     *
     * @param dataDir SPV storage directory (required).
     * @param peers `host:port` seeds; empty for the network defaults.
     * @param userAgent optional; null → the FFI default.
     * @param devnetName required iff [network] is [Network.DEVNET].
     */
    suspend fun startSpv(
        dataDir: String,
        peers: List<String> = emptyList(),
        userAgent: String? = null,
        restrictToConfiguredPeers: Boolean = false,
        startFromHeight: Int = 0,
        devnetName: String? = null,
        llmqDevnetSize: Int = 0,
        llmqDevnetThreshold: Int = 0,
    ) {
        withContext(Dispatchers.IO) {
            mapNativeErrors {
                WalletManagerNative.spvStart(
                    managerHandle,
                    dataDir,
                    network.ffiValue,
                    userAgent,
                    peers.toTypedArray(),
                    restrictToConfiguredPeers,
                    startFromHeight,
                    devnetName,
                    llmqDevnetSize,
                    llmqDevnetThreshold,
                )
            }
        }
        startSpvProgressPolling()
    }

    /** Whether the Core SPV client is running. */
    suspend fun isSpvRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.spvIsRunning(managerHandle) }
    }

    suspend fun stopSpv() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.spvStop(managerHandle) }
    }

    /**
     * Restart sync for a wallet: its Core filters from the wallet's birth
     * height, its Platform address balances with a full scan, and the
     * shielded pools from their first note. Port of Swift's
     * `PlatformWalletManager.resyncWallet(walletId:)`.
     *
     * The recovery for a wallet whose synced data is wrong or stuck. Deletes
     * nothing, in Rust or in Room, and the caller deletes nothing either:
     * history, keys, contacts and unresolved payments stay, and the scans
     * correct the data held as they read it again. The shielded pools are
     * scanned once per network, so that scan restarts for the network's
     * other wallets too; a shielded note can be spent again once the scan
     * reaches it.
     *
     * Starts no sync loop: a running one carries on from the start on its
     * next pass. Safe to call again after an error.
     */
    suspend fun resyncWallet(walletId: ByteArray) = withContext(Dispatchers.IO) {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes" }
        mapNativeErrors { WalletManagerNative.resyncWallet(managerHandle, walletId) }
    }

    /** Clear all persisted SPV storage (headers, filters, state). */
    suspend fun clearSpvStorage() = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.spvClearStorage(managerHandle) }
    }

    /**
     * Arm a compact-filter rescan by rewinding [walletId]'s in-memory SPV
     * checkpoint to [fromHeight]. This call does not scan and is not a
     * cancellable/durable rescan job: a running filter loop observes it on
     * its next tick; a stopped loop observes it on next start. Equal/forward
     * heights are harmless no-ops for scan purposes. If the process dies
     * before the loop consumes and persists progress, the user must reissue
     * the request. Unknown wallets surface as typed
     * [DashSdkError.PlatformWallet.NotFound] (native code 98).
     */
    suspend fun rescanSpvFilters(walletId: ByteArray, fromHeight: Int) =
        withContext(Dispatchers.IO) {
            require(walletId.size == 32) { "walletId must be exactly 32 bytes" }
            require(fromHeight >= 0) { "fromHeight must be non-negative" }
            mapNativeErrors {
                WalletManagerNative.spvRescanFilters(managerHandle, walletId, fromHeight)
            }
        }

    /** One-shot SPV progress poll (the same call [spvProgress] loops on). */
    suspend fun spvSyncProgress(): SpvSyncProgressData = withContext(Dispatchers.IO) {
        val longs = LongArray(17)
        val percentages = DoubleArray(5)
        mapNativeErrors { WalletManagerNative.spvSyncProgress(managerHandle, longs, percentages) }
        SpvSyncProgressData.fromNative(longs, percentages)
    }

    /** Unix seconds of the SPV header tip, or 0 if not running / no headers. */
    suspend fun spvTipUnixSeconds(): Long = withContext(Dispatchers.IO) {
        mapNativeErrors { WalletManagerNative.spvTipUnixSeconds(managerHandle) }
    }

    // ── DAPI address ban list (Wave-1B) ───────────────────────────────

    /**
     * Snapshot of every DAPI address' ban state as a JSON array string, or
     * null when the list is empty — port of the manager-level ban query
     * behind Swift `BannedAddressesView`. Bridges
     * `platform_wallet_manager_address_ban_info`. Each element:
     * `{"address","banned","banCount","bannedUntilMs","reason"}`.
     *
     * Synchronous by design (the native side takes a cheap `blocking_read`);
     * callers that need to stay off the main thread wrap it themselves.
     */
    fun addressBanInfo(): String? =
        mapNativeErrors { WalletManagerNative.managerAddressBanInfo(managerHandle) }

    // ── SPV progress (fast-cadence StateFlow) ─────────────────────────

    private val _spvProgress = MutableStateFlow(SpvSyncProgressData.EMPTY)

    /**
     * SPV sync progress, refreshed on a 1 Hz loop while [startSpv] is
     * active — port of Swift `PlatformWalletManager.spvProgress`. The
     * StateFlow REFLECTS the Rust-owned SPV loop's state (via
     * `platform_wallet_manager_sync_progress`); Kotlin makes no sync
     * decisions. The app maps this into its own overlay shape.
     */
    val spvProgress: StateFlow<SpvSyncProgressData> = _spvProgress.asStateFlow()

    private val _spvTipUnixSeconds = MutableStateFlow(0L)

    /** SPV header-tip block time (unix seconds), refreshed with [spvProgress]. */
    val spvTipUnixSecondsFlow: StateFlow<Long> = _spvTipUnixSeconds.asStateFlow()

    private var progressPollJob: Job? = null

    /**
     * Launch the 1 Hz SPV progress poll (idempotent — a running loop is
     * reused). Mirrors Swift's `startProgressPolling`: poll
     * `sync_progress` + `tip_unix_seconds`, publish only on change to avoid
     * StateFlow churn, and stop once SPV is no longer running.
     */
    private fun startSpvProgressPolling() {
        if (progressPollJob?.isActive == true) return
        progressPollJob = scope.launch {
            while (isActive && !isClosed) {
                val running = runCatching { isSpvRunning() }.getOrDefault(false)
                if (running) {
                    runCatching { spvSyncProgress() }.getOrNull()?.let { next ->
                        if (next != _spvProgress.value) _spvProgress.value = next
                    }
                    runCatching { spvTipUnixSeconds() }.getOrNull()?.let { tip ->
                        if (tip != _spvTipUnixSeconds.value) _spvTipUnixSeconds.value = tip
                    }
                } else if (_spvProgress.value != SpvSyncProgressData.EMPTY) {
                    // SPV stopped — reset so the overlay clears.
                    _spvProgress.value = SpvSyncProgressData.EMPTY
                }
                // Every tick, running or not: the poll is the native
                // reconcile schedule's clock, and a stopped client arms its
                // next steady-state edge.
                maybeReconcileTxoStores()
                delay(POLL_INTERVAL_MS)
            }
        }
    }

    /**
     * Cancellation generation of the TXO-store reconcile: moved by
     * [closeSuspending] and [removeWallet]; a run captures it at start and
     * stops between pages once it moves.
     */
    private val txoReconcileEpoch = AtomicLong()

    /** The automatic runs [maybeReconcileTxoStores] launched that have not
     *  ended yet: one per wallet ([TxoReconcileLaunches]). */
    private val txoReconcileLaunches = TxoReconcileLaunches()

    /**
     * SDK-internal trigger for [reconcileTxoStore], called on every tick of
     * the progress poll, SPV running or not: the poll is the native
     * schedule's clock, and a stopped client arms its next steady-state
     * edge. Launches a run for each loaded wallet the native schedule
     * reports due ([WalletManagerNative.walletManagerTxoReconcileDueWallets],
     * which owns the steady-state edge and the cadence) — never inline, so
     * the poll tick stays cheap. A wallet the engine already holds but this
     * manager has not wrapped yet (creation and restore publish the native
     * wallet first) is skipped; being reported spends none of its cadence —
     * only the native claim in [reconcileTxoStore] restarts it — so it is
     * reported again on the next tick. A wallet whose launched run has not
     * ended is not launched again ([txoReconcileLaunches]). Lives here
     * rather than in the host apps so every host gets the repair without
     * wiring anything. A run that throws is logged (exception type and
     * wallet reference only) and retried when the schedule next reports it
     * due — never allowed to kill the progress poll.
     */
    private suspend fun maybeReconcileTxoStores() {
        if (isClosed) return
        val due = runCatching {
            withContext(Dispatchers.IO) {
                mapNativeErrors { WalletManagerNative.walletManagerTxoReconcileDueWallets(managerHandle) }
            }
        }.getOrNull() ?: return
        val loaded = wallets.value
        for (id in splitIds(due)) {
            val key = id.toHex()
            val walletId = loaded[key]?.walletId ?: continue
            txoReconcileLaunches.launch(scope, key) {
                txoReconcileOrNull(
                    onFailure = { android.util.Log.w("PlatformWalletManager", it) },
                    what = "run failed",
                    walletRef = logReference(walletId),
                ) { reconcileTxoStore(walletId) }
            }
        }
    }

    // ── DashPay sync + seedless unlock ────────────────────────────────
    //
    // Port of `PlatformWalletManagerDashPaySync.swift` + the unlock flow
    // in `PlatformWalletManager.swift` (563-668). The recurring sweep is
    // Rust-owned and manager-scoped; like the SPV/identity/shielded loops
    // above, its surface lives on the manager (Swift keeps it in a manager
    // extension). Status is REFLECTED via the same 1 Hz change-gated poll
    // pattern as [spvProgress] — polling, not events, is deliberate: it is
    // exactly how iOS does it, and naive re-assignment burned CPU there.

    private val _dashPaySyncIsSyncing = MutableStateFlow(false)

    /** Whether a DashPay sweep pass is executing right now (1 Hz poll). */
    val dashPaySyncIsSyncing: StateFlow<Boolean> = _dashPaySyncIsSyncing.asStateFlow()

    private val _dashPayUnlockStatus =
        MutableStateFlow<Map<String, DashPayUnlockStatus>>(emptyMap())

    /**
     * Per-wallet seedless-unlock status, keyed by wallet-id hex — Swift
     * `dashPayUnlockStatus`. `draining` while a deferred-contact-crypto
     * drain is in flight; `seedMismatch` when the stored seed failed the
     * binding verify (security-relevant: a mis-mapped Keystore slot);
     * `pendingAccountBuilds` from the 1 Hz poll (drives the unlock banner).
     */
    val dashPayUnlockStatus: StateFlow<Map<String, DashPayUnlockStatus>> =
        _dashPayUnlockStatus.asStateFlow()

    private var dashPayPollJob: Job? = null

    /** Start the recurring DashPay sweep + the 1 Hz status poll. */
    suspend fun startDashPaySync() = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncStart(managerHandle) }
        startDashPayStatusPolling()
    }

    /**
     * Stop the recurring sweep (restartable). The 1 Hz status poll keeps
     * running — it also serves the unlock banner (`pendingAccountBuilds`),
     * which must stay fresh while wallets exist regardless of the sweep;
     * it dies with the manager scope in [close].
     */
    suspend fun stopDashPaySync() = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncStop(managerHandle) }
        _dashPaySyncIsSyncing.value = false
    }

    suspend fun isDashPaySyncRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncIsRunning(managerHandle) }
    }

    suspend fun isDashPaySyncing(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncIsSyncing(managerHandle) }
    }

    /** Unix seconds of the last completed sweep; 0 when never. */
    suspend fun dashPayLastSyncUnixSeconds(): Long = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncLastSyncUnixSeconds(managerHandle) }
    }

    /** Set the sweep interval (seconds); applies from the next tick. */
    suspend fun setDashPaySyncInterval(seconds: Long) = withContext(Dispatchers.IO) {
        mapNativeErrors { DashpayNative.dashPaySyncSetInterval(managerHandle, seconds) }
    }

    /**
     * Run one sweep pass NOW (pull-to-refresh), blocking until it
     * completes. ← Swift `dashPaySyncNow()`.
     */
    suspend fun dashPaySyncNow(): DashPaySyncSummary = withContext(Dispatchers.IO) {
        val json = mapNativeErrors { DashpayNative.dashPaySyncNow(managerHandle) }
            ?: return@withContext DashPaySyncSummary(0, 0, 0)
        val obj = org.json.JSONObject(json)
        DashPaySyncSummary(
            success = obj.optInt("success"),
            errors = obj.optInt("errors"),
            syncUnixSeconds = obj.optLong("syncUnixSeconds"),
        )
    }

    // ── DPNS marketplace sync ─────────────────────────────────────────

    /** Start the recurring cross-wallet DPNS marketplace sweep. */
    suspend fun startDpnsSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { DpnsMarketplaceNative.syncStart(managerHandle) }
    }

    /** Stop the recurring DPNS marketplace sweep; it may be started again. */
    suspend fun stopDpnsSync() = withContext(Dispatchers.IO) {
        mapNativeErrors { DpnsMarketplaceNative.syncStop(managerHandle) }
    }

    suspend fun isDpnsSyncRunning(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { DpnsMarketplaceNative.syncIsRunning(managerHandle) }
    }

    suspend fun isDpnsSyncing(): Boolean = withContext(Dispatchers.IO) {
        mapNativeErrors { DpnsMarketplaceNative.syncIsSyncing(managerHandle) }
    }

    suspend fun dpnsLastSyncUnixSeconds(): Long = withContext(Dispatchers.IO) {
        mapNativeErrors { DpnsMarketplaceNative.syncLastUnixSeconds(managerHandle) }
    }

    suspend fun setDpnsSyncInterval(seconds: Long) = withContext(Dispatchers.IO) {
        require(seconds > 0) { "seconds must be positive" }
        mapNativeErrors { DpnsMarketplaceNative.syncSetInterval(managerHandle, seconds) }
    }

    /** Run one DPNS marketplace sweep across every registered wallet now. */
    suspend fun dpnsSyncNow(): org.dashfoundation.dashsdk.dpns.DpnsManagerSyncSummary =
        withContext(Dispatchers.IO) {
            val values = mapNativeErrors { DpnsMarketplaceNative.syncNow(managerHandle) }
            check(values.size == 3) { "DPNS sync result must contain three values" }
            org.dashfoundation.dashsdk.dpns.DpnsManagerSyncSummary(
                successCount = values[0].toInt(),
                errorCount = values[1].toInt(),
                syncUnixSeconds = values[2],
            )
        }

    /** Deferred contact-crypto entries queued on [walletId]'s wallet. */
    suspend fun contactCryptoPendingCount(walletId: ByteArray): Int =
        withContext(Dispatchers.IO) {
            val managed = wallet(forWalletId = walletId) ?: return@withContext 0
            mapNativeErrors { DashpayNative.pendingContactCryptoCount(managed.handle) }
        }

    /**
     * Seedless unlock of a restored external-signable wallet — port of
     * Swift `unlockWalletFromKeychain` (verify → drain; the identity-key
     * breadcrumb backfill step is deliberately NOT ported: the Kotlin SDK
     * has no pre-breadcrumb installs to heal).
     *
     * 1. **Verify** the Keystore-resolved seed binds to this wallet
     *    (derives the BIP44 account-0 xpub through the resolver and
     *    compares with the persisted one) — a mis-mapped Keystore slot
     *    fails here, no drain runs, and the wallet stays
     *    external-signable, so a wrong seed can never produce a
     *    network-valid signature for it (the enforcement is on-chain key
     *    ownership — the signer itself is not gated on this verify).
     * 2. **Drain** deferred contact-crypto in the background (network +
     *    ECDH per entry). Guarded against stacking on an in-flight drain.
     *
     * The seed never crosses into Kotlin: the mnemonic → seed conversion
     * happens inside the resolver vtable, and the existence check is
     * [WalletStorage.hasMnemonic] (no decrypt).
     *
     * @return true when the seed verified (drain scheduled); false when
     *   no mnemonic is stored (a genuine watch-only wallet).
     * @throws DashSdkError when the verify fails — a seed mismatch is
     *   published on [dashPayUnlockStatus] before rethrowing.
     */
    suspend fun unlockWalletFromKeystore(managed: ManagedPlatformWallet): Boolean {
        val walletId = managed.walletId
        require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }

        val key = walletId.toHex()
        // Pure delegation — the WHOLE guard sequence (storage read, status-key
        // derivation, stale-mismatch clear, early-return decision) lives in
        // [isGenuineWatchOnly] so `WatchOnlySeedMismatchTest` pins it without
        // the native library. Don't inline any of it back here: logic at this
        // call site is exactly what the unit tests cannot see.
        if (isGenuineWatchOnly(
                walletId = walletId,
                hasMnemonic = walletStorage::hasMnemonic,
                updateUnlockStatus = { statusKey, transform ->
                    updateUnlockStatus(statusKey, transform)
                },
            )
        ) {
            return false
        }
        // Wrong-seed / wrong-wallet gate. `seedMismatch` is published from
        // the verify result itself, scoped to JUST this call: the verify
        // FFI maps Rust `SeedMismatch` → ErrorInvalidParameter (de-offset
        // native code 2), and scoping the check here keeps any other
        // invalid-parameter failure elsewhere from being mistaken for a
        // seed mismatch. Rethrown so callers keep their own handling.
        try {
            // Gated: the verify borrows the manager's resolver handle from
            // the CALLER's scope (DashPayTabScreen / loadPersistedWallets)
            // — invisible to the scope join, so it must be counted by the
            // gate. The drain below stays ungated on the manager scope: it
            // creates and owns its own resolver/signer.
            teardownGate.op {
                mapNativeErrors {
                    DashpayNative.verifySeedBindsToWallet(
                        managed.handle,
                        mnemonicResolver.nativeHandle,
                    )
                }
            }
            updateUnlockStatus(key) { it.copy(seedMismatch = false) }
        } catch (e: DashSdkError.PlatformWallet.Generic) {
            if (e.nativeCode == PWFFI_INVALID_PARAMETER) {
                updateUnlockStatus(key) { it.copy(seedMismatch = true) }
            }
            throw e
        }

        // Don't stack a second drain on an in-flight one: a banner Unlock
        // tap while a drain runs would duplicate the network re-fetch +
        // ECDH work and race the channel-broken writes. The false→true
        // transition happens inside ONE atomic flow update — a separate
        // check-then-set would let two concurrent unlocks (auto-unlock
        // racing a banner tap) both pass the check and stack drains.
        var wonDrainSlot = false
        _dashPayUnlockStatus.update { map ->
            val prev = map[key] ?: DashPayUnlockStatus()
            if (prev.draining) {
                wonDrainSlot = false
                map
            } else {
                wonDrainSlot = true
                map + (key to prev.copy(draining = true))
            }
        }
        if (!wonDrainSlot) return true

        // Drain in the background — it re-fetches and decrypts over the
        // network, so it must not block the caller. The drain gets its OWN
        // resolver + signer, owned by this coroutine (the Swift
        // Task.detached + withExtendedLifetime shape), so a manager swap
        // never races their teardown. Launched on the manager scope so
        // close() can JOIN it before nativeDestroy — the drain's store()
        // path reaches the manager-owned PersistenceCallbacks context, so
        // it must have returned before that context is freed. The raw
        // wallet handle is captured, not the wrapper: a wallet destroyed
        // before the drain runs just misses Rust-side (NotFound) — wallet
        // handles are storage-keyed, unlike the resolver/signer boxes. An
        // auth-gated signing failure inside the drain (Android-only:
        // identity keys are biometric-gated here, unlike iOS) leaves the
        // entry queued — the sweep self-heals — and surfaces like any
        // other drain error.
        val walletHandle = managed.handle
        scope.launch(Dispatchers.IO) {
            val drainResolver = MnemonicResolverAndPersister(walletStorage)
            // Its own handle, with the identity keys' bookkeeping: a key Rust
            // refuses during the drain is recorded on its rows and listed as
            // pending, as the manager's own signer records it.
            val drainSigner = identityKeySigners.newSigner()
            try {
                mapNativeErrors {
                    DashpayNative.drainPendingContactCrypto(
                        walletHandle,
                        drainSigner.nativeHandle,
                        drainResolver.nativeHandle,
                    )
                }
            } catch (_: Exception) {
                // Not fatal: the next signer-present DashPay action (or the
                // next unlock) re-attempts; the queue rebuilds via the sweep.
            } finally {
                updateUnlockStatus(key) { it.copy(draining = false) }
                runCatching { drainResolver.close() }
                runCatching { drainSigner.close() }
            }
        }
        return true
    }

    /**
     * Hand over the mnemonic of a wallet whose mnemonic the host holds
     * ([MnemonicStorage.HOST_HELD]), after a process start: the phrase is kept
     * in memory until [lockWallet], [removeWallet] or this manager's close, and
     * the wallet is unlocked as
     * [unlockWalletFromKeystore] unlocks a stored one (the deferred
     * contact-crypto drain runs in the background).
     *
     * The phrase is held only once Rust has confirmed it reproduces this
     * wallet's key material ([holdMnemonicOnceVerified]). Another wallet's
     * phrase, or text that is not a mnemonic, throws, and the refused phrase
     * is not held; a mnemonic already held for the wallet stays ([lockWallet]
     * drops it).
     *
     * The check and the hold are one operation of this manager and of the
     * wallet's life: they run under [walletLifecycleLock] and are counted
     * against teardown. So a phrase is never held for a wallet [removeWallet]
     * has removed, and a close that began first refuses the call, while one
     * that begins later waits for it and then forgets the phrase.
     *
     * Calling it for a wallet with a stored mnemonic is allowed: the held
     * phrase is then the one read, from memory, until [lockWallet].
     *
     * [passphrase] is the wallet's BIP-39 passphrase (`null` or `""` for
     * none): the phrase and the passphrase are checked and held together, so
     * a passphrase wallet is unlocked only with both. Text that is not
     * well-formed UTF-16 is refused with [IllegalArgumentException], as
     * [createWallet] refuses it.
     *
     * Port of Swift `PlatformWalletManager.unlockWallet(_:mnemonic:passphrase:)`.
     *
     * @throws DashSdkError when the phrase is refused or the check cannot run.
     * @throws IllegalArgumentException when [managed] is not a wallet this
     *   manager has loaded (it was removed, or belongs to another manager).
     * @throws IllegalStateException once this manager is closing, or when a
     *   [lockWallet], [removeWallet] or close that ran during the call dropped
     *   the phrase again before the unlock finished.
     */
    suspend fun unlockWalletWithMnemonic(
        managed: ManagedPlatformWallet,
        mnemonic: String,
        passphrase: String? = null,
    ) {
        walletLifecycleLock.withLock {
            // One gated operation around the check AND the hold: the wallet
            // handle belongs to the caller's scope (as for the verify in
            // [unlockWalletFromKeystore]), and a hold made after the gate was
            // released could land after close had already swept the held
            // mnemonics.
            teardownGate.op {
                require(_wallets.value[managed.walletIdHex] === managed) {
                    "the wallet is not loaded in this manager"
                }
                holdMnemonicOnceVerified(walletStorage, managed.walletId, mnemonic, passphrase) { candidate ->
                    val resolver = MnemonicNative.createResolver(candidate)
                    try {
                        mapNativeErrors {
                            DashpayNative.verifySeedBindsToWallet(managed.handle, resolver)
                        }
                    } finally {
                        MnemonicNative.destroyResolver(resolver)
                    }
                }
            }
        }
        // `false` means the wallet has no mnemonic any more: the phrase held
        // above was dropped by a `lockWallet`, a removal or a close that ran
        // since. Reporting an unlock then would promise calls that now fail.
        check(unlockWalletFromKeystore(managed)) {
            "the mnemonic handed over for the wallet was dropped before the unlock finished"
        }
    }

    /**
     * Wipe and drop the mnemonic the host handed over for [walletId]
     * ([MnemonicStorage.HOST_HELD], [unlockWalletWithMnemonic]). The wallet
     * stays loaded; calls that need its mnemonic then fail as for a wallet
     * that has none, until the next [unlockWalletWithMnemonic]. A stored
     * mnemonic is untouched, so a wallet created as [MnemonicStorage.STORED]
     * keeps signing. A call already reading the phrase finishes with it. A
     * search for the wallet's P2PQKH addresses ([discoverP2pqkhAddresses])
     * can hold the seed for minutes, so this manager's are told to stop. This
     * does not wait for them: a step under way, such as a balance pass, is
     * finished first and can still end or fail the search in its own way.
     * Rust wipes the seed when the search returns. One called later runs if
     * the mnemonic can still be read, as every call that needs it does.
     *
     * The key exchange wrapping key Rust holds for a loaded wallet is dropped
     * too, so the next key exchange read asks the Keystore for it again.
     *
     * @return whether a mnemonic was held.
     */
    fun lockWallet(walletId: ByteArray): Boolean {
        require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }
        runningP2pqkhDiscoveries.stopThoseOf(walletId.toHex())
        // Fails only for a wallet Rust no longer knows, which holds no key.
        _wallets.value[walletId.toHex()]?.let { runCatching { KeyExchangesNative.forgetWrappingKey(it.handle) } }
        return walletStorage.forgetHeldMnemonic(walletId)
    }

    private inline fun updateUnlockStatus(
        key: String,
        transform: (DashPayUnlockStatus) -> DashPayUnlockStatus,
    ) {
        _dashPayUnlockStatus.update { map ->
            val next = transform(map[key] ?: DashPayUnlockStatus())
            if (map[key] == next) map else map + (key to next)
        }
    }

    /**
     * Launch the 1 Hz DashPay status poll (idempotent). Change-gated like
     * [startSpvProgressPolling]: `isSyncing` plus per-wallet
     * `pendingAccountBuilds`, with stale wallet keys pruned — mirror of
     * the Swift `startProgressPolling` DashPay block.
     */
    private fun startDashPayStatusPolling() {
        if (dashPayPollJob?.isActive == true) return
        dashPayPollJob = scope.launch {
            while (isActive && !isClosed) {
                val syncing = runCatching {
                    DashpayNative.dashPaySyncIsSyncing(managerHandle)
                }.getOrDefault(false)
                if (syncing != _dashPaySyncIsSyncing.value) {
                    _dashPaySyncIsSyncing.value = syncing
                }

                val current = _wallets.value
                _dashPayUnlockStatus.update { map ->
                    var next = map
                    // Prune wallets that no longer exist on this manager.
                    for (staleKey in map.keys - current.keys) next = next - staleKey
                    for ((hexId, managed) in current) {
                        val pending = runCatching {
                            DashpayNative.pendingContactCryptoCount(managed.handle)
                        }.getOrDefault(0)
                        val prev = next[hexId] ?: DashPayUnlockStatus()
                        if (prev.pendingAccountBuilds != pending) {
                            next = next + (hexId to prev.copy(pendingAccountBuilds = pending))
                        }
                    }
                    next
                }
                delay(POLL_INTERVAL_MS)
            }
        }
    }

    // ── Ordered wallet bring-up ───────────────────────────────────────

    /**
     * Bring one wallet's DashPay state up in dependency order — identity →
     * contacts → contact-account drain — then return so the caller can
     * start Core SPV. Port of Swift's `startWalletSubsystems`
     * (`PlatformWalletManagerStartup.swift`); the ordering, the retry
     * policy and the budget all live Rust-side
     * (`platform_wallet::manager::startup`) — this is a thin bridge.
     *
     * A contact's DIP-15 payment addresses are derived from its contact
     * account, and an address the wallet is not watching when the
     * compact-filter scan passes its funding height produces no
     * transaction at all. Call this once per wallet load, immediately
     * before [startSpv], so the first filter set already covers them —
     * a restored wallet then needs no receival-payment rescan at all.
     *
     * Budget expiry is reported in the outcome, never thrown: Core sync is
     * the wallet's primary function and must not be held hostage to
     * Platform being slow. Start SPV regardless of the returned status;
     * inspect [WalletStartupOutcome.contactAccountsPending] for
     * diagnostics.
     *
     * Key material follows the drain's per-call contract: the mnemonic
     * resolver and identity signer are built for this call and closed when
     * it returns — Rust borrows and never retains them. An auth-gated
     * signing failure (identity keys are biometric-gated on Android)
     * leaves the affected entries queued; the recurring sweep self-heals.
     *
     * Throws only for a malformed request (bad wallet id, negative
     * arguments, unknown wallet, torn-down manager).
     *
     * @param walletId the 32-byte wallet id.
     * @param budgetSecs ceiling for the whole sequence in seconds; 0 = SDK
     *   default (20s). Never unbounded — this call gates Core SPV.
     * @param gapLimit identity-discovery gap limit; 0 = SDK default.
     */
    suspend fun startWalletSubsystems(
        walletId: ByteArray,
        budgetSecs: Long = 0,
        gapLimit: Int = 0,
    ): WalletStartupOutcome = teardownGate.op {
        require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }
        require(budgetSecs >= 0) { "budgetSecs must be non-negative, got $budgetSecs" }
        require(gapLimit >= 0) { "gapLimit must be non-negative, got $gapLimit" }
        withContext(Dispatchers.IO) {
            // Each handle is guarded from the moment it exists: the signer's
            // constructor can throw (Keystore unlock, DAO access), and a single
            // try covering both would leak the resolver's native handle when it
            // does. Closed in reverse construction order.
            val startupResolver = MnemonicResolverAndPersister(walletStorage)
            try {
                // Its own handle, with the identity keys' bookkeeping: a key
                // Rust refuses during startup is recorded on its rows and
                // listed as pending, as the manager's own signer records it.
                val startupSigner = identityKeySigners.newSigner()
                try {
                    val blob = mapNativeErrors {
                        WalletManagerNative.startWalletSubsystems(
                            managerHandle,
                            walletId,
                            startupResolver.nativeHandle,
                            startupSigner.nativeHandle,
                            budgetSecs,
                            gapLimit,
                        )
                    }
                    val rawStatus = blob.firstOrNull()?.toInt()?.and(0xFF)
                    if (rawStatus != null && !WalletStartupStatus.isKnownRaw(rawStatus)) {
                        // Append-only ABI: a newer native library reported a status
                        // this build predates. decode() maps it to PARTIAL_NO_IDENTITY
                        // (Swift parity); say so once so the mismatch is visible.
                        android.util.Log.w(
                            "PlatformWalletManager",
                            "startWalletSubsystems: unknown WalletStartupStatus discriminant " +
                                "$rawStatus from the native library; treating as PARTIAL_NO_IDENTITY " +
                                "(update the Kotlin SDK to match the native build)",
                        )
                    }
                    WalletStartupOutcome.decode(blob)
                } finally {
                    runCatching { startupSigner.close() }
                }
            } finally {
                runCatching { startupResolver.close() }
            }
        }
    }

    // ── Lifecycle ─────────────────────────────────────────────────────

    val isClosed: Boolean get() = bundleRef.get() == 0L

    /**
     * Tear down in dependency order:
     * 1. Stop the sync loops (best-effort — the native destroy also runs
     *    `shutdown()`, so failures here are non-fatal).
     * 2. Destroy the native bundle — runs Rust `shutdown()` to quiesce
     *    every callback-firing task, THEN frees the persistence + event
     *    context `GlobalRef`s. Nothing may fire a callback after this.
     * 3. Close the resolver + signer children (their bridge `GlobalRef`s
     *    are released) — safe only after the native manager can no longer
     *    invoke them.
     *
     * Idempotent: the [AtomicLong] guard destroys the bundle exactly once.
     * Closing the wallet wrappers is left to their owners (each is its own
     * `AutoCloseable`); the map is cleared so no stale handle leaks.
     */
    /**
     * Suspending teardown — the production path (`WalletManagerStore`'s
     * network switch runs on the Compose Main dispatcher, so teardown must
     * never block the caller's thread; joins suspend and the blocking JNI
     * teardown hops to [Dispatchers.IO]).
     */
    suspend fun closeSuspending() {
        // Stale any TXO-store reconcile in flight first: it stops at its next
        // page or store step instead of holding teardown behind the rest of
        // its walk.
        txoReconcileEpoch.incrementAndGet()
        val bundle = bundleRef.getAndSet(0)
        if (bundle == 0L) return
        // NonCancellable from the moment the bundle is claimed: bundleRef
        // is already 0, so a caller cancelled mid-teardown could never
        // retry (the guard above no-ops) — the native manager, its
        // callback GlobalRefs, the signer/resolver boxes, and the
        // persistence executor would all leak silently. Teardown must run
        // to completion once started.
        withContext(NonCancellable) { closeInternal(bundle) }
    }

    private suspend fun closeInternal(bundle: Long) {
        // A search for P2PQKH addresses holds the teardown gate for many
        // balance passes. Stop each one first, and each that still starts:
        // Rust ends a stopped search before its next step, so a search
        // holds the gate below for one more pass at most.
        runningP2pqkhDiscoveries.stopAll()
        // The native emitter stops with the manager, so what it last sent
        // would otherwise stay on screen for good.
        synchronized(shieldedBalancesLock) {
            shieldedBalancesClosed = true
            _shieldedBalances.value = emptyMap()
        }
        platformAddressSyncPasses.close()
        resolvedPendingOperations.close()
        // Stop the progress poll loops + event fan-out scope before teardown
        // so no collector touches a destroyed handle.
        progressPollJob?.cancel()
        dashPayPollJob?.cancel()
        scope.cancel()
        // Cancellation is cooperative: a coroutine already inside a
        // synchronous JNI call — the DashPay contact-crypto drain, or a
        // poll mid-call — keeps running until that call returns, and the
        // drain can still reach persister.store(), whose
        // PersistenceCallbacks context nativeDestroy() below frees. Join
        // the scope (suspending — no thread is blocked) so every in-flight
        // native call has returned before the contexts it can reach are
        // torn down (polls exit at their next suspension; the drain when
        // its JNI call returns, bounded by the FFI's own network timeouts).
        scope.coroutineContext[Job]?.join()
        // Operations that borrow signerHandle / mnemonicResolverHandle run
        // on their CALLERS' scopes (e.g. Dashpay.sendPayment), which the
        // join above does not cover. The gate rejects new borrows and
        // awaits in-flight ones, so the raw signer/resolver boxes below
        // (non-refcounted Box::from_raw frees) are never freed mid-call.
        teardownGate.closeAndAwait()

        withContext(Dispatchers.IO) {
            // Best-effort stop; ignore failures (destroy shuts it all down).
            runCatching { DashpayNative.dashPaySyncStop(managerHandle) }
            runCatching { DpnsMarketplaceNative.syncStop(managerHandle) }
            runCatching { WalletManagerNative.platformAddressSyncStop(managerHandle) }
            runCatching { WalletManagerNative.identitySyncStop(managerHandle) }
            runCatching { WalletManagerNative.shieldedSyncStop(managerHandle) }
            runCatching { WalletManagerNative.spvStop(managerHandle) }

            // Destroy the native manager (shutdown + free contexts).
            WalletManagerNative.nativeDestroy(bundle)

            // A native worker that outlived the destroy still holds the
            // store: from here its calls are refused, so it cannot write
            // into rows the next manager uses.
            runCatching { pendingOperationStore.retire() }

            // Now safe to release the resolver / signer bridges.
            runCatching { mnemonicResolver.close() }
            runCatching { signer.close() }

            // The persistence handler's owned single-thread executor is only
            // safe to shut down once the native manager can no longer fire
            // callbacks into it (a network switch replaces the manager;
            // without this, every switch leaks a live non-daemon
            // "dash-persistence" thread).
            runCatching { persistenceHandler.close() }

            // Drop wallet wrappers we handed out; each still self-destructs
            // via its own Cleaner, but clearing avoids stale handles.
            // A mnemonic the host handed over is held for the wallet's session
            // with this manager: it ends here, so a host that closes the
            // manager leaves no phrase in memory. Stored mnemonics stay.
            _wallets.value.values.forEach { runCatching { walletStorage.forgetHeldMnemonic(it.walletId) } }
            _wallets.value.values.forEach { runCatching { it.close() } }
            _wallets.value = emptyMap()
        }
    }

    /**
     * Blocking convenience for non-suspend contexts (tests, JVM shutdown
     * paths). Blocks the calling thread until teardown completes —
     * including any in-flight network-bound drain — so NEVER call this on
     * the Android main thread; production teardown goes through
     * [closeSuspending] (see `WalletManagerStore`).
     */
    override fun close() {
        runBlocking { closeSuspending() }
    }

    private companion object {
        /** SPV progress poll cadence — matches Swift's 1 Hz `startProgressPolling`. */
        const val POLL_INTERVAL_MS = 1_000L

        /** De-offset `PlatformWalletFFIResultCode::ErrorInvalidParameter`. */
        const val PWFFI_INVALID_PARAMETER = 2
    }
}

/**
 * Marshal [PlatformWalletManager.registerIdentityForTokenSync]'s arguments
 * into the FFI layout: the token ids back to back in one `32 * N` buffer, in
 * the order given. Rejects an identity id or token id that is not 32 bytes,
 * as Swift's wrapper does; which tokens to watch is the caller's input, not
 * decided here.
 */
internal fun flattenTokenSyncIds(identityId: ByteArray, tokenIds: List<ByteArray>): ByteArray {
    require(identityId.size == 32) { "identityId must be 32 bytes, got ${identityId.size}" }
    val flat = ByteArray(32 * tokenIds.size)
    tokenIds.forEachIndexed { index, tokenId ->
        require(tokenId.size == 32) { "token id must be 32 bytes, got ${tokenId.size}" }
        tokenId.copyInto(flat, destinationOffset = 32 * index)
    }
    return flat
}

/**
 * Per-wallet seedless-unlock status — Swift `DashPayUnlockStatus`.
 * Published on [PlatformWalletManager.dashPayUnlockStatus]; drives the
 * DashPay tab's unlock banner.
 */
data class DashPayUnlockStatus(
    /** A deferred-contact-crypto drain is in flight for this wallet. */
    val draining: Boolean = false,
    /**
     * The stored seed failed the binding verify — a mis-mapped Keystore
     * slot. Security-relevant: no drain runs and the wallet stays
     * external-signable, so the wrong seed can never produce a
     * network-valid signature for it (its identity keys derive from the
     * correct seed; a foreign-seed signature fails on-chain validation).
     */
    val seedMismatch: Boolean = false,
    /**
     * Deferred contact-crypto operations waiting for an unlock (from the 1 Hz poll): payment
     * accounts of contacts to build, up to two for one contact, and requests made with a contact
     * code to check. Not a number of contacts. Contact details to decrypt are not counted.
     */
    val pendingAccountBuilds: Int = 0,
)

/**
 * One `dashPaySyncNow` result — Swift `DashPaySyncSummary`:
 * per-identity success/error counts + the sweep's unix-seconds stamp.
 */
data class DashPaySyncSummary(
    val success: Int,
    val errors: Int,
    val syncUnixSeconds: Long,
)

/**
 * The genuine-watch-only guard of
 * [PlatformWalletManager.unlockWalletFromKeystore] — the COMPLETE sequence
 * the unlock runs ahead of the binding verify: probe mnemonic existence
 * through [hasMnemonic] ([WalletStorage.hasMnemonic] in production — an
 * existence check, no decrypt), and when nothing is stored clear any stale
 * `seedMismatch` under the wallet's hex status key BEFORE reporting
 * watch-only.
 *
 * A wallet with no stored mnemonic (imported by xpub, or one whose Keystore
 * entry was removed) is genuine watch-only. Reporting that MUST first clear
 * any stale `seedMismatch`: no mnemonic is not a mismatch, and a wallet whose
 * seed once failed to bind and whose Keystore entry was then deleted would
 * otherwise keep publishing the unlock banner forever for a seed that is no
 * longer there — nothing downstream of the early return can clear it.
 *
 * The ordering is the whole contract, which is why the WHOLE guard — the
 * storage read, the status-key derivation, the clearing transform, and the
 * early-return decision — lives here rather than inline. The call site in
 * [PlatformWalletManager.unlockWalletFromKeystore] is pure delegation, so
 * this function IS the call-site shape and `WatchOnlySeedMismatchTest` pins
 * it without the native library. (An earlier cut took a pre-computed
 * `hasMnemonic: Boolean` and a bare clear lambda, which left the real
 * read/clear/return sequence living untested at the call site.) Mirror of
 * the Swift `verifySeedBinding` watch-only arm
 * (PlatformWalletManager.swift:764-770).
 *
 * @param hasMnemonic the storage existence probe, invoked with [walletId].
 * @param updateUnlockStatus the manager's status-map updater, invoked with
 *   the wallet's hex status key and the `seedMismatch = false` transform.
 * @return true when the wallet is watch-only and the caller must report it as
 *   such; false when a mnemonic exists and the binding verify must run —
 *   this path must not touch `seedMismatch` (the verify publishes the real
 *   result).
 */
internal suspend fun isGenuineWatchOnly(
    walletId: ByteArray,
    hasMnemonic: suspend (walletId: ByteArray) -> Boolean,
    updateUnlockStatus: (key: String, transform: (DashPayUnlockStatus) -> DashPayUnlockStatus) -> Unit,
): Boolean {
    if (hasMnemonic(walletId)) return false
    updateUnlockStatus(walletId.toHex()) { it.copy(seedMismatch = false) }
    return true
}

/**
 * Decode the tagged shielded-create payload the JNI returns
 * (`shielded_create_payload` in `rs-unified-sdk-jni/src/funding.rs`):
 * `[0 || identity_id[32] || delivery || retryable]`, or
 * `[4 || identity_id[32] || delivery || retryable || consensus_code_le[4] ||
 * consensus_kind || platform_refusal || diagnostic_utf8...]`.
 *
 * - tag 0 → returns the 32-byte identity id (success). An earlier native
 *   library's 33-byte success (no delivery and retry bytes) is a success too.
 * - tag 3 is an earlier native library's unconfirmed result without the
 *   Platform refusal byte: read like tag 4, its diagnostic from byte 40 and
 *   [DashSdkError.isPlatformRefusal] `false`.
 * - tag 2 is an earlier native library's unconfirmed result without the
 *   consensus bytes either: read like tag 3, its diagnostic from byte 35.
 * - any other tag than 0, 2, 3 and 4 is an older library's unconfirmed
 *   result, `[1 || identity_id[32] || diagnostic_utf8...]`: it throws
 *   [DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed] with the id, the
 *   diagnostic from byte 33, no delivery class and no retry, so a stale
 *   `.so` never turns diagnostic bytes into retry permission.
 * - tag 4 → throws [DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed]
 *   carrying the id AND the native diagnostic from bytes 41.. (the
 *   underlying DAPI / result-proof confirmation failure); an empty
 *   diagnostic falls back to a generic message. The C ABI writes the id
 *   on the unconfirmed outcome too: the identity may already be live,
 *   so the caller must hold the derivation slot instead of retrying.
 *   `delivery` is the native result's `PlatformWalletFFIPaymentDelivery`
 *   discriminant, `retryable` its retry (`0|1`) and `platform_refusal` its
 *   Platform refusal marker (`0|1`); they reach [DashSdkError.delivery],
 *   [DashSdkError.isRetryable] and [DashSdkError.isPlatformRefusal], and a
 *   node's refusal (code 0 without one) [DashSdkError.consensusError],
 *   through a [DashSDKException] cause built from the native values, as on
 *   every other platform-wallet error.
 *
 * Extracted from [PlatformWalletManager.shieldedIdentityCreateFromPool]
 * so the codec boundary is unit-testable without the native library
 * (Rust encodes, Kotlin decodes — a silent drift would lose the id,
 * delivery class or diagnostic on an ambiguous broadcast).
 */
internal fun decodeShieldedCreatePayload(packed: ByteArray): ByteArray {
    check(packed.size >= 33) { "expected >=33-byte tagged identity id, got ${packed.size}" }
    val identityId = packed.copyOfRange(1, 33)
    val tag = packed[0].toInt()
    if (tag == 0) return identityId
    val withRefusal = tag == SHIELDED_CREATE_UNCONFIRMED_TAG
    val withConsensus = withRefusal || tag == SHIELDED_CREATE_UNCONFIRMED_TAG_WITHOUT_REFUSAL
    val withClass = withConsensus || tag == SHIELDED_CREATE_UNCONFIRMED_TAG_WITHOUT_CONSENSUS
    val diagnosticStart = when {
        withRefusal -> 41
        withConsensus -> 40
        withClass -> 35
        else -> 33
    }
    check(packed.size >= diagnosticStart) {
        "expected >=$diagnosticStart-byte unconfirmed payload, got ${packed.size}"
    }
    val diagnostic = if (packed.size > diagnosticStart) {
        packed.copyOfRange(diagnosticStart, packed.size).decodeToString()
    } else {
        "shielded identity create broadcast unconfirmed"
    }
    throw DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed(
        identityId = identityId,
        message = diagnostic,
        cause = DashSDKException(
            code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + SHIELDED_BROADCAST_UNCONFIRMED_CODE,
            message = diagnostic,
            consensusCode = if (withConsensus) {
                ByteBuffer.wrap(packed, 35, 4).order(ByteOrder.LITTLE_ENDIAN).int
            } else {
                0
            },
            consensusKind = if (withConsensus) packed[39].toInt() else 0,
            paymentDelivery = if (withClass) packed[33].toInt() and 0xFF else 0,
            retryable = withClass && packed[34].toInt() != 0,
            platformRefusal = withRefusal && packed[40].toInt() != 0,
        ),
    )
}

/**
 * The unconfirmed tag of the payload that carries the delivery, retry,
 * consensus and Platform refusal bytes.
 */
private const val SHIELDED_CREATE_UNCONFIRMED_TAG = 4

/** The earlier unconfirmed tag, whose diagnostic follows the consensus bytes. */
private const val SHIELDED_CREATE_UNCONFIRMED_TAG_WITHOUT_REFUSAL = 3

/** The earlier unconfirmed tag, whose diagnostic follows the delivery and retry bytes. */
private const val SHIELDED_CREATE_UNCONFIRMED_TAG_WITHOUT_CONSENSUS = 2

/** `ErrorShieldedBroadcastUnconfirmed`, the native code the unconfirmed tag stands for. */
private const val SHIELDED_BROADCAST_UNCONFIRMED_CODE = 17
