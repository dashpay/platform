package org.dashfoundation.dashsdk.ffi

import android.util.Log

/**
 * Receiving side of the platform-wallet-ffi `EventHandlerCallbacks`
 * vtable, reached from Rust via the trampolines in
 * `rs-unified-sdk-jni/src/events.rs`.
 *
 * Every slot of the legacy vtable is wired, and the versioned extension
 * carries DPNS marketplace completion: the two ABI-simple slots
 * ([onWalletEvent] / [onError]) plus the platform-address, DPNS, and shielded
 * completion / progress events. The completion callbacks fan the Rust-owned
 * `results` arrays out into one flat per-entry call, with a trailing
 * `…PassCompleted` boundary call carrying the pass's unix timestamp and
 * entry count. This mirrors `PlatformWalletManager.swift`'s
 * `PlatformWalletEventHandler`, which republishes each result as a Combine
 * `@Published` event; the Kotlin manager republishes onto a `SharedFlow`
 * that the sync services collect (see `PlatformWalletManager.kt`).
 *
 * ## Threading
 *
 * Callbacks fire on Rust Tokio worker threads (attached as JNI daemons).
 * Keep the bodies non-blocking and never throw across the boundary — the
 * Rust trampolines clear any pending JNI exception but cannot recover
 * work. The base implementations are inert; subclasses override to fan
 * events into their own reactive state.
 */
abstract class NativeWalletEventBridge {

    /** `on_wallet_event_fn` — descriptor `(Ljava/lang/String;)V`. */
    open fun onWalletEvent(eventDebug: String) {
        Log.v(TAG, "wallet event: $eventDebug")
    }

    /** `on_error_fn` — descriptor `(Ljava/lang/String;)V`. */
    open fun onError(message: String) {
        Log.w(TAG, "wallet manager error: $message")
    }

    /**
     * `on_platform_address_sync_pass_completed_fn` (event extension), once
     * per wallet result: descriptor `([BZJJJJJJLjava/lang/String;J)V`.
     *
     * @param walletId 32-byte wallet id.
     * @param success whether this wallet synced without error.
     * @param foundCount addresses found this pass.
     * @param absentCount addresses confirmed absent this pass.
     * @param checkpointHeight platform checkpoint height used.
     * @param newSyncHeight the new incremental-sync watermark height.
     * @param newSyncTimestamp unix seconds of [newSyncHeight]'s block.
     * @param lastKnownRecentBlock compaction marker.
     * @param errorMessage failure message, or null on success.
     * @param passId the id of the pass the result belongs to (see
     *   [onPlatformAddressSyncPassCompleted]).
     */
    open fun onPlatformAddressSyncCompleted(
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
    }

    /**
     * `on_platform_address_sync_pass_completed_fn` pass boundary:
     * descriptor `(JIJ)V`. Fires once after all per-wallet
     * [onPlatformAddressSyncCompleted] calls for the pass (including when
     * [walletCount] is 0).
     *
     * @param syncUnixSeconds unix seconds the pass completed.
     * @param walletCount number of per-wallet results that preceded this.
     * @param passId the pass's id: Rust numbers a manager's passes from 1 in
     *   the order they start (the loop's and `syncPlatformAddressNow`'s
     *   alike) and never reuses one, a reset of the sync state included.
     */
    open fun onPlatformAddressSyncPassCompleted(syncUnixSeconds: Long, walletCount: Int, passId: Long) {
    }

    /**
     * Versioned DPNS marketplace completion extension, once per wallet —
     * descriptor `([BZIIIILjava/lang/String;)V`. Values are copied before
     * the native callback returns, so no native ownership escapes here.
     */
    open fun onDpnsMarketplaceSyncCompleted(
        walletId: ByteArray,
        success: Boolean,
        namesTracked: Int,
        namesAdded: Int,
        namesDeparted: Int,
        pricesChanged: Int,
        errorMessage: String?,
    ) {
    }

    /** DPNS marketplace pass boundary — descriptor `(JI)V`. */
    open fun onDpnsMarketplaceSyncPassCompleted(syncUnixSeconds: Long, walletCount: Int) {
    }

    /**
     * `on_shielded_sync_completed_fn`, once per wallet result — descriptor
     * `([BZZZIJIJLjava/lang/String;)V`.
     *
     * @param walletId 32-byte wallet id.
     * @param success sync succeeded; numeric fields are meaningful.
     * @param skipped wallet had no bound shielded sub-wallet (mutually
     *   exclusive with [success]).
     * @param cooldownSkip success but short-circuited by the caught-up
     *   cooldown — every numeric field is zero; preserve the prior cache.
     * @param newNotes new decrypted notes this pass.
     * @param totalScanned total encrypted notes scanned (cumulative in pass).
     * @param newlySpent notes newly detected as spent this pass.
     * @param balance current unspent shielded balance after the pass.
     * @param errorMessage failure message, or null on success / skipped.
     */
    open fun onShieldedSyncCompleted(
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
    }

    /**
     * `on_shielded_sync_completed_fn` pass boundary — descriptor `(JI)V`.
     * Fires once after all per-wallet [onShieldedSyncCompleted] calls.
     */
    open fun onShieldedSyncPassCompleted(syncUnixSeconds: Long, walletCount: Int) {
    }

    /**
     * `on_shielded_sync_progress_fn` — descriptor `(JJ)V`. Fires ~every
     * 2048 notes during a shielded pass with the cumulative downloaded-note
     * count and the latest observed block height.
     */
    open fun onShieldedSyncProgress(cumulativeScanned: Long, blockHeight: Long) {
    }

    /**
     * `on_shielded_balance_changed_fn`, one wallet's shielded balance state
     * after it changed. Descriptor `([BJIJJZ[J)V`.
     *
     * @param walletId 32-byte wallet id.
     * @param revision counts this wallet's updates, starting at 1.
     * @param status 0 unbound, 1 restore incomplete, 2 ready. The remaining
     *   arguments carry numbers only when ready.
     * @param ordinarySpendableCredits spendable credits of the wallet's
     *   ordinary accounts (identity accounts left out), a `u64` bit pattern.
     * @param ordinaryReservedCredits credits of the ordinary accounts held by
     *   payments that are not settled yet; not in the spendable credits.
     * @param ordinaryBalanceEstablished whether every ordinary account has
     *   evidence behind its amount; when false the credits are not the
     *   wallet's balance.
     * @param accounts every bound account as rows of seven values: account
     *   index, spendable credits, established (0 or 1: whether Rust takes
     *   the credits for a known amount), has last scanned index (0 or 1),
     *   last scanned index, source (0 no history, 1 restored, 2 scanned
     *   this session), reserved credits. Empty unless ready.
     */
    open fun onShieldedBalanceChanged(
        walletId: ByteArray,
        revision: Long,
        status: Int,
        ordinarySpendableCredits: Long,
        ordinaryReservedCredits: Long,
        ordinaryBalanceEstablished: Boolean,
        accounts: LongArray,
    ) {
    }

    /**
     * `on_pending_operation_resolved_fn`, a pending operation was closed.
     * Descriptor `([B)V`.
     *
     * Rust calls this from inside the wallet call or the resume pass that
     * closed the operation, which can hold the wallet's lifecycle gate: an
     * override hands the row on and returns, and never calls the manager.
     *
     * @param row the closed operation as one row of the BLOB
     *   `pending_operations.rs` documents, without a count.
     */
    open fun onPendingOperationResolved(row: ByteArray) {
    }

    /**
     * `on_shielded_tree_progress_fn` — descriptor `(JJ)V`. Fires per
     * committed batch as decrypted commitments append to the local Orchard
     * tree. [totalTarget] `== 0` means the on-chain total is indeterminate.
     */
    open fun onShieldedTreeProgress(leavesCommitted: Long, totalTarget: Long) {
    }

    private companion object {
        const val TAG = "DashWalletEvent"
    }
}
