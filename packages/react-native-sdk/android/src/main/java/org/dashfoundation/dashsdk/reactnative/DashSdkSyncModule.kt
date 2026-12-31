package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.wallet.MasternodeCapabilities
import org.dashfoundation.dashsdk.wallet.lastShieldedSyncUnixSeconds
import org.dashfoundation.dashsdk.wallet.locateMasternode
import org.dashfoundation.dashsdk.wallet.masternodeProTxHashes
import org.dashfoundation.dashsdk.wallet.masternodeWithdraw
import org.dashfoundation.dashsdk.wallet.masternodeWithdrawWithWaitResult
import org.dashfoundation.dashsdk.wallet.masternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.masternodes
import org.dashfoundation.dashsdk.wallet.refreshTrackedMasternode
import org.dashfoundation.dashsdk.wallet.setTrackedMasternodeLabel
import org.dashfoundation.dashsdk.wallet.trackMasternode
import org.dashfoundation.dashsdk.wallet.trackedMasternodeWithdraw
import org.dashfoundation.dashsdk.wallet.trackedMasternodeWithdrawWithWaitResult
import org.dashfoundation.dashsdk.wallet.trackedMasternodes
import org.dashfoundation.dashsdk.wallet.trackedMasternodesAreDurable
import org.dashfoundation.dashsdk.wallet.untrackMasternode
import org.dashfoundation.dashsdk.wallet.verifyMasternodeKey

/**
 * The sync area's module, `DashSdkSync`: the codegen spec of
 * `src/NativeDashSdkSync.ts` over the Kotlin SDK.
 *
 * Every call reads its arguments, makes one Kotlin SDK call in
 * [ModuleCalls.run] and converts the result ([SyncResults]). A call that
 * names a manager also starts forwarding that manager's sync events, once
 * ([SyncObservers]).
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

    /**
     * `PlatformWalletManager.startSpv(dataDir, peers, userAgent, restrictToConfiguredPeers[, startFromHeight], devnetName)`,
     * on a devnet with the peers of `Sdk.discoverActiveMasternodes(quorumUrl)` when none are given.
     */
    override fun startSpv(managerId: String?, config: ReadableMap?, promise: Promise) = calls.run(promise) {
        val start = SpvStart.of(config)
        val entry = syncEntry(managerId)
        val devnet = entry.devnet
        if (devnet == null) {
            startSpv(entry, start, start.peers, devnetName = null)
        } else {
            entry.spvStarts.startAfter(
                lookup = {
                    // The lookup blocks on HTTP.
                    withContext(Dispatchers.IO) {
                        start.devnetPeers { Sdk.discoverActiveMasternodes(devnet.quorumUrl)?.map { it.spvPeer } }
                    }
                },
                start = { peers -> startSpv(entry, start, peers, devnet.name) },
            )
        }
        null
    }

    /** Only what the host passed is passed: an omitted start height keeps the Kotlin SDK's default. */
    private suspend fun startSpv(entry: ManagerEntry, start: SpvStart, peers: List<String>, devnetName: String?) {
        if (start.startFromHeight == null) {
            entry.manager.startSpv(
                dataDir = start.dataDir,
                peers = peers,
                userAgent = start.userAgent,
                restrictToConfiguredPeers = start.restrictToConfiguredPeers,
                devnetName = devnetName,
            )
        } else {
            entry.manager.startSpv(
                dataDir = start.dataDir,
                peers = peers,
                userAgent = start.userAgent,
                restrictToConfiguredPeers = start.restrictToConfiguredPeers,
                startFromHeight = start.startFromHeight,
                devnetName = devnetName,
            )
        }
    }

    /** `PlatformWalletManager.stopSpv()`. */
    override fun stopSpv(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = syncEntry(managerId)
        entry.spvStarts.stop { entry.manager.stopSpv() }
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

    /** `PlatformWalletManager.resyncWallet(walletId)`. */
    override fun resyncWallet(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        syncManager(managerId).resyncWallet(wallet)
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

    /** `PlatformWalletManager.syncPlatformAddressNow()`: the pass's id, `"0"` when none ran. */
    override fun syncPlatformAddressNow(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(syncManager(managerId).syncPlatformAddressNow())
    }

    // ── State transition watch ─────────────────────────────────────────

    /** `PlatformWalletManager.isStateTransitionWatchRunning()`. */
    override fun isStateTransitionWatchRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isStateTransitionWatchRunning()
    }

    /** `PlatformWalletManager.isStateTransitionWatchStreaming()`. */
    override fun isStateTransitionWatchStreaming(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).isStateTransitionWatchStreaming()
    }

    /** `PlatformWalletManager.setStreamPlatformAddresses(enabled)`. */
    override fun setStreamPlatformAddresses(managerId: String?, enabled: Boolean?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            val on = Marshal.present(enabled, "enabled")
            syncManager(managerId).setStreamPlatformAddresses(on)
            null
        }

    /** `PlatformWalletManager.streamsPlatformAddresses()`. */
    override fun streamsPlatformAddresses(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).streamsPlatformAddresses()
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

    /** `PlatformWalletManager.lastPlatformAddressSyncEvent`'s current value; `null` before a pass. */
    override fun lastPlatformAddressSyncEvent(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).lastPlatformAddressSyncEvent.value?.let { map(SyncResults.platformAddressSyncEvent(it)) }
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

    /** `PlatformWalletManager.lastShieldedSyncUnixSeconds()`. */
    override fun lastShieldedSyncUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(syncManager(managerId).lastShieldedSyncUnixSeconds())
    }

    // ── Masternodes ────────────────────────────────────────────────────

    /** `PlatformWalletManager.masternodes(walletId)`. */
    override fun masternodes(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        array(syncManager(managerId).masternodes(wallet).map(SyncResults::masternode))
    }

    /** `PlatformWalletManager.masternodeWithdrawalKeys(walletId, proTxHash, ownerKeyIndexHint)`. */
    override fun masternodeWithdrawalKeys(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        ownerKeyIndexHint: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val proTx = proTxHashBytes(proTxHash)
        val hint = ownerKeyIndexHint?.let { Marshal.uint(it, "ownerKeyIndexHint").toLong() }
        map(SyncResults.withdrawalKeys(syncManager(managerId).masternodeWithdrawalKeys(wallet, proTx, hint)))
    }

    /**
     * `PlatformWalletManager.masternodeWithdraw(walletId, proTxHash, amountCredits,
     * signingKey, destinationAddress, ownerKeyIndexHint)`, signed through the
     * manager's mnemonic resolver; the identity's remaining balance.
     */
    override fun masternodeWithdraw(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { masternodeWithdraw(managerId, walletId, proTxHash, args, wantWaitResult = false) }

    /** [masternodeWithdraw] with `PlatformWalletManager.masternodeWithdrawWithWaitResult`: `WalletWriteResult`. */
    override fun masternodeWithdrawWithWaitResult(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { masternodeWithdraw(managerId, walletId, proTxHash, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.masternodeWithdraw(
        managerId: String?,
        walletId: String?,
        proTxHash: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val wallet = walletIdBytes(walletId)
        val proTx = proTxHashBytes(proTxHash)
        val withdraw = Args.of(args, "args")
        val amount = withdraw.decimal("amount")
        val signingKey = SyncArgs.signingKey(withdraw.string("signingKey"), "args.signingKey")
        val destination = withdraw.optString("destinationAddress")
        val hint = withdraw.optNumber("ownerKeyIndexHint")?.let {
            Marshal.uint(it, "args.ownerKeyIndexHint").toLong()
        }
        val manager = syncManager(managerId)
        if (!wantWaitResult) {
            val remaining = manager.masternodeWithdraw(
                walletId = wallet,
                proTxHash = proTx,
                amountCredits = amount,
                signingKey = signingKey,
                destinationAddress = destination,
                ownerKeyIndexHint = hint,
            )
            return Marshal.decimal(remaining)
        }
        val written = manager.masternodeWithdrawWithWaitResult(
            walletId = wallet,
            proTxHash = proTx,
            amountCredits = amount,
            signingKey = signingKey,
            destinationAddress = destination,
            ownerKeyIndexHint = hint,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** `PlatformWalletManager.masternodeProTxHashes(votingKeyId)`. */
    override fun masternodeProTxHashes(managerId: String?, votingKeyId: String?, promise: Promise) =
        calls.run(promise) {
            val key = Marshal.bytes(Marshal.present(votingKeyId, "votingKeyId"), "votingKeyId", VOTING_KEY_ID_LENGTH)
            array(syncManager(managerId).masternodeProTxHashes(key).map(Marshal::hex))
        }

    // ── Tracked masternodes ────────────────────────────────────────────
    //
    // `query` and `key` can be a private key. They are read, passed to the
    // one SDK call and kept nowhere: nothing here logs them, stores them or
    // puts them in an error (a refusal names the argument, never its value).
    // The `String` cannot be zeroed; the Kotlin SDK zeroes the UTF-8 copy it
    // makes for the call. See `sync.ts`.

    /** `PlatformWalletManager.trackedMasternodesAreDurable`. */
    override fun trackedMasternodesAreDurable(managerId: String?, promise: Promise) = calls.run(promise) {
        syncManager(managerId).trackedMasternodesAreDurable
    }

    /** `PlatformWalletManager.locateMasternode(query, searchPlatform)`. */
    override fun locateMasternode(managerId: String?, query: String?, searchPlatform: Boolean?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            val text = Marshal.present(query, "query")
            val platform = Marshal.present(searchPlatform, "searchPlatform")
            map(SyncResults.locateResult(syncManager(managerId).locateMasternode(text, platform)))
        }

    /** `PlatformWalletManager.trackMasternode(proTxHash, label)`: the new record. */
    override fun trackMasternode(managerId: String?, proTxHash: String?, label: String?, promise: Promise) =
        calls.run(promise) {
            val proTx = proTxHashBytes(proTxHash)
            map(SyncResults.masternode(syncManager(managerId).trackMasternode(proTx, label)))
        }

    /** `PlatformWalletManager.untrackMasternode(proTxHash)`: whether a record existed. */
    override fun untrackMasternode(managerId: String?, proTxHash: String?, promise: Promise) = calls.run(promise) {
        val proTx = proTxHashBytes(proTxHash)
        syncManager(managerId).untrackMasternode(proTx)
    }

    /** `PlatformWalletManager.setTrackedMasternodeLabel(proTxHash, label)`. */
    override fun setTrackedMasternodeLabel(managerId: String?, proTxHash: String?, label: String?, promise: Promise) =
        calls.run(promise) {
            val proTx = proTxHashBytes(proTxHash)
            syncManager(managerId).setTrackedMasternodeLabel(proTx, label)
            null
        }

    /** `PlatformWalletManager.trackedMasternodes()`. */
    override fun trackedMasternodes(managerId: String?, promise: Promise) = calls.run(promise) {
        array(syncManager(managerId).trackedMasternodes().map(SyncResults::masternode))
    }

    /** `PlatformWalletManager.refreshTrackedMasternode(proTxHash)`: the refreshed record. */
    override fun refreshTrackedMasternode(managerId: String?, proTxHash: String?, promise: Promise) =
        calls.run(promise) {
            val proTx = proTxHashBytes(proTxHash)
            map(SyncResults.masternode(syncManager(managerId).refreshTrackedMasternode(proTx)))
        }

    /** `PlatformWalletManager.verifyMasternodeKey(proTxHash, role, key)`: the SDK's verdict. */
    override fun verifyMasternodeKey(
        managerId: String?,
        proTxHash: String?,
        role: String?,
        key: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val proTx = proTxHashBytes(proTxHash)
        val keyRole = SyncArgs.keyRole(Marshal.present(role, "role"), "role")
        val text = Marshal.present(key, "key")
        SyncResults.keyVerificationName(syncManager(managerId).verifyMasternodeKey(proTx, keyRole, text))
    }

    /**
     * `PlatformWalletManager.trackedMasternodeWithdraw(proTxHash, amountCredits, role, key,
     * destinationAddress)`, signed with the key given for this one call; the
     * identity's remaining balance.
     */
    override fun trackedMasternodeWithdraw(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { trackedMasternodeWithdraw(managerId, args, wantWaitResult = false) }

    /** [trackedMasternodeWithdraw] with `PlatformWalletManager.trackedMasternodeWithdrawWithWaitResult`: `WalletWriteResult`. */
    override fun trackedMasternodeWithdrawWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { trackedMasternodeWithdraw(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.trackedMasternodeWithdraw(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val withdraw = Args.of(args, "args")
        val proTx = withdraw.hex("proTxHash", PRO_TX_HASH_LENGTH)
        val amount = withdraw.decimal("amountCredits")
        val keyRole = SyncArgs.keyRole(withdraw.string("role"), "args.role")
        val text = withdraw.string("key")
        val destination = withdraw.optString("destinationAddress")
        val manager = syncManager(managerId)
        if (!wantWaitResult) {
            val remaining = manager.trackedMasternodeWithdraw(
                proTxHash = proTx,
                amountCredits = amount,
                role = keyRole,
                key = text,
                destinationAddress = destination,
            )
            return Marshal.decimal(remaining)
        }
        val written = manager.trackedMasternodeWithdrawWithWaitResult(
            proTxHash = proTx,
            amountCredits = amount,
            role = keyRole,
            key = text,
            destinationAddress = destination,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** `MasternodeCapabilities.holding(roles)`: Rust decides; no manager is involved. */
    override fun masternodeCapabilities(roles: ReadableArray?, promise: Promise) = calls.run(promise) {
        val held = SyncArgs.keyRoles(roles, "roles")
        map(SyncResults.capabilities(MasternodeCapabilities.holding(held)))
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
