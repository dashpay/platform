package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap

/**
 * The sync area's module, `DashSdkSync`: the codegen spec of
 * `src/NativeDashSdkSync.ts` over the Kotlin SDK.
 *
 * Every call reads its arguments, makes one Kotlin SDK call in
 * [ModuleCalls.run] and converts the result ([SyncResults]). A call that
 * names a manager also starts forwarding that manager's sync events, once
 * ([SyncObservers]). The masternode calls and two status reads have no
 * Kotlin SDK method: they read their arguments, then reject with a `bridge`
 * error ([Unavailable]).
 */
class DashSdkSyncModule(reactContext: ReactApplicationContext) : NativeDashSdkSyncSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    private val events = calls.eventGate { emitOnEvent(it) }

    private val observers = SyncObservers(events::emit, calls::logFailure)

    /** Stops events first (see [EventGate]), then the collectors, then the calls in flight, whose promises reject. */
    override fun invalidate() {
        events.close()
        observers.close()
        calls.close()
        super.invalidate()
    }

    /** The open manager [managerId] names, its events forwarded from now on. */
    private fun syncEntry(managerId: String?): ManagerEntry = calls.entry(managerId).also(observers::observe)

    private fun syncManager(managerId: String?) = syncEntry(managerId).manager

    // ── Core SPV ───────────────────────────────────────────────────────

    /** `PlatformWalletManager.startSpv(dataDir, peers, userAgent, restrictToConfiguredPeers[, startFromHeight])`. */
    override fun startSpv(managerId: String?, config: ReadableMap?, promise: Promise) = calls.run(promise) {
        val start = SpvStart.of(config)
        val manager = syncManager(managerId)
        // Only what the host passed is passed: an omitted start height keeps
        // the Kotlin SDK's default.
        if (start.startFromHeight == null) {
            manager.startSpv(
                dataDir = start.dataDir,
                peers = start.peers,
                userAgent = start.userAgent,
                restrictToConfiguredPeers = start.restrictToConfiguredPeers,
            )
        } else {
            manager.startSpv(
                dataDir = start.dataDir,
                peers = start.peers,
                userAgent = start.userAgent,
                restrictToConfiguredPeers = start.restrictToConfiguredPeers,
                startFromHeight = start.startFromHeight,
            )
        }
        null
    }

    /** `PlatformWalletManager.stopSpv()`. */
    override fun stopSpv(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).stopSpv()
        null
    }

    /** `PlatformWalletManager.isSpvRunning()`. */
    override fun isSpvRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isSpvRunning()
    }

    /** `PlatformWalletManager.spvSyncProgress()`. */
    override fun spvSyncProgress(managerId: String?, promise: Promise) = calls.run(promise) {
        map(SyncResults.spvProgress(syncManager(managerId).spvSyncProgress()))
    }

    /** `PlatformWalletManager.spvTipUnixSeconds()`; its 0 ("none") is `null`. */
    override fun spvTipUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        SyncResults.tipSeconds(syncManager(managerId).spvTipUnixSeconds())
    }

    /** `PlatformWalletManager.clearSpvStorage()`. */
    override fun clearSpvStorage(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).clearSpvStorage()
        null
    }

    /** `PlatformWalletManager.rescanSpvFilters(walletId, fromHeight)`. */
    override fun rescanSpvFilters(managerId: String?, walletId: String?, fromHeight: Double?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            val height = Marshal.count(fromHeight, "fromHeight")
            syncManager(managerId).rescanSpvFilters(wallet, height)
            null
        }

    /** `PlatformWalletManager.addressBanInfo()`, its JSON array as `NativeAddressBanInfo[]`. */
    override fun addressBanInfo(managerId: String?, promise: Promise) = calls.run(promise) {
        array(SyncResults.banInfo(syncManager(managerId).addressBanInfo()))
    }

    // ── Platform address sync ──────────────────────────────────────────

    /** `PlatformWalletManager.startPlatformAddressSync()`. */
    override fun startPlatformAddressSync(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).startPlatformAddressSync()
        null
    }

    /** `PlatformWalletManager.stopPlatformAddressSync()`. */
    override fun stopPlatformAddressSync(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).stopPlatformAddressSync()
        null
    }

    /** `PlatformWalletManager.isPlatformAddressSyncRunning()`. */
    override fun isPlatformAddressSyncRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isPlatformAddressSyncRunning()
    }

    /** `PlatformWalletManager.isPlatformAddressSyncing()`. */
    override fun isPlatformAddressSyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isPlatformAddressSyncing()
    }

    /** `PlatformWalletManager.syncPlatformAddressNow()`. */
    override fun syncPlatformAddressNow(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).syncPlatformAddressNow()
        null
    }

    /** `PlatformWalletManager.resetPlatformAddressSyncState()`; no stored row is changed. */
    override fun resetPlatformAddressSyncState(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).resetPlatformAddressSyncState()
        null
    }

    /** `PlatformWalletManager.lastPlatformAddressSyncUnixSeconds()`. */
    override fun lastPlatformAddressSyncUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(syncManager(managerId).lastPlatformAddressSyncUnixSeconds())
    }

    /** Not available: the Kotlin SDK keeps no last pass. The argument is still read first, as on iOS. */
    override fun lastPlatformAddressSyncEvent(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        throw BridgeException(
            Unavailable.onAndroid("lastPlatformAddressSyncEvent", "PlatformWalletManager.lastPlatformAddressSyncEvent"),
        )
    }

    // ── DashPay sync status ────────────────────────────────────────────

    /** `PlatformWalletManager.isDashPaySyncRunning()`. */
    override fun isDashPaySyncRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isDashPaySyncRunning()
    }

    /** `PlatformWalletManager.isDashPaySyncing()`. */
    override fun isDashPaySyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isDashPaySyncing()
    }

    /** `PlatformWalletManager.dashPayLastSyncUnixSeconds()`. */
    override fun dashPayLastSyncUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(syncManager(managerId).dashPayLastSyncUnixSeconds())
    }

    // ── Shielded sync status ───────────────────────────────────────────

    /** `PlatformWalletManager.isShieldedSyncRunning()`. */
    override fun isShieldedSyncRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isShieldedSyncRunning()
    }

    /** `PlatformWalletManager.isShieldedSyncing()`. */
    override fun isShieldedSyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isShieldedSyncing()
    }

    /** Not available: the Kotlin SDK has no last shielded sync read. The argument is still read first, as on iOS. */
    override fun lastShieldedSyncUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        throw BridgeException(
            Unavailable.onAndroid("lastShieldedSyncUnixSeconds", "PlatformWalletManager.lastShieldedSyncUnixSeconds"),
        )
    }

    /** `PlatformWalletManager.clearShieldedStorage()`; the Kotlin SDK deletes the stored shielded rows. */
    override fun clearShielded(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).clearShieldedStorage()
        null
    }

    // ── Masternodes (not available: the Kotlin SDK has no masternode calls) ──

    override fun masternodes(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        throw BridgeException(Unavailable.onAndroid("masternodes", "PlatformWalletManager.masternodes"))
    }

    override fun masternodeWithdrawalKeys(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        ownerKeyIndexHint: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        proTxHashBytes(proTxHash)
        ownerKeyIndexHint?.let { Marshal.count(it, "ownerKeyIndexHint") }
        throw BridgeException(
            Unavailable.onAndroid("masternodeWithdrawalKeys", "PlatformWalletManager.masternodeWithdrawalKeys"),
        )
    }

    override fun masternodeWithdraw(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        proTxHashBytes(proTxHash)
        val withdraw = Args.of(args, "args")
        withdraw.decimal("amount")
        SyncArgs.signingKey(withdraw.string("signingKey"), "args.signingKey")
        withdraw.optString("destinationAddress")
        withdraw.optCount("ownerKeyIndexHint")
        throw BridgeException(Unavailable.onAndroid("masternodeWithdraw", "PlatformWalletManager.masternodeWithdraw"))
    }

    override fun masternodeProTxHashes(managerId: String?, votingKeyId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            Marshal.bytes(Marshal.present(votingKeyId, "votingKeyId"), "votingKeyId", VOTING_KEY_ID_LENGTH)
            throw BridgeException(
                Unavailable.onAndroid("masternodeProTxHashes", "PlatformWalletManager.masternodeProTxHashes"),
            )
        }

    private fun proTxHashBytes(hex: String?) =
        Marshal.bytes(Marshal.present(hex, "proTxHash"), "proTxHash", PRO_TX_HASH_LENGTH)

    companion object {
        const val NAME = NativeDashSdkSyncSpec.NAME

        /** A masternode's proTxHash: a txid. */
        private const val PRO_TX_HASH_LENGTH = 32

        /** A voting key id: HASH160 of the voting public key. */
        private const val VOTING_KEY_ID_LENGTH = 20
    }
}
