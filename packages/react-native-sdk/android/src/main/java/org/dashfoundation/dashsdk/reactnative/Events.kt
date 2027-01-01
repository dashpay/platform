package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent

/**
 * The SDK's signals as `NativeEvent` maps (`DashSdkEvent` in `src/types.ts`).
 * Each names the manager it came from.
 */
internal object Events {
    /**
     * The event for one of the manager's `syncEvents`, or `null` for a kind
     * the contract does not carry (platform address, DPNS marketplace and
     * per-wallet shielded results, generic and error notices).
     */
    fun syncEvent(managerId: String, event: WalletSyncEvent): Map<String, Any?>? = when (event) {
        is WalletSyncEvent.ShieldedProgress -> mapOf(
            "type" to "shieldedSyncProgress",
            "managerId" to managerId,
            "scanned" to Marshal.decimal(event.cumulativeScanned),
            "blockHeight" to Marshal.decimal(event.blockHeight),
        )
        is WalletSyncEvent.ShieldedTreeProgress -> mapOf(
            "type" to "shieldedTreeProgress",
            "managerId" to managerId,
            "committed" to Marshal.decimal(event.leavesCommitted),
            "total" to Marshal.decimal(event.totalTarget),
        )
        is WalletSyncEvent.ShieldedPassCompleted -> mapOf(
            "type" to "shieldedSyncCompleted",
            "managerId" to managerId,
            "syncUnixSeconds" to Marshal.decimal(event.syncUnixSeconds),
            "walletCount" to event.walletCount,
        )
        else -> null
    }

    /** A `shieldedBalance` event for one wallet's update. */
    fun shieldedBalance(managerId: String, update: ShieldedBalanceUpdate): Map<String, Any?> =
        mapOf("type" to "shieldedBalance", "managerId" to managerId) + Results.shieldedBalanceUpdate(update)

    /** A `dashPaySyncing` event. */
    fun dashPaySyncing(managerId: String, syncing: Boolean): Map<String, Any?> = mapOf(
        "type" to "dashPaySyncing",
        "managerId" to managerId,
        "syncing" to syncing,
    )

    /** A `pendingOperationResolved` event for the operation Rust reported closed. */
    fun pendingOperationResolved(managerId: String, operation: PendingOperation): Map<String, Any?> = mapOf(
        "type" to "pendingOperationResolved",
        "managerId" to managerId,
        "operation" to WalletResults.pendingOperation(operation),
    )

    /**
     * The updates of [next] that [previous] did not hold: the SDK's
     * `shieldedBalances` is the latest update per wallet, so a wallet whose
     * update changed between two values has a new one to announce. A wallet
     * that left the map (the manager closed) announces nothing.
     */
    fun changedBalances(
        previous: Map<String, ShieldedBalanceUpdate>,
        next: Map<String, ShieldedBalanceUpdate>,
    ): List<ShieldedBalanceUpdate> = next.entries
        .filter { (wallet, update) -> previous[wallet] != update }
        .map { it.value }
}
