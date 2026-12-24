package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint

/**
 * Hub for in-flight "shield funds from an asset lock" attempts — 1:1 port
 * of `ShieldedFundFromAssetLockCoordinator.swift`. Held on the app
 * container so fundings survive screen dismissal and network-toggle
 * pressure.
 *
 * Keyed by `(walletId, recipientRaw43)`. Beyond the per-slot single-flight
 * that [org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockCoordinator]
 * has, this coordinator ALSO enforces **per-wallet serialization**: while
 * one recipient is shielding on a wallet, a start for a *different*
 * recipient on the same wallet is rejected as
 * [StartFundingResult.BlockedByOtherWalletFunding] (mirroring the Rust-side
 * `shield_guard` mutex — two concurrent Orchard builds on one wallet would
 * race the note-commitment tree).
 *
 * Reuse of a controller additionally requires a matching **operation
 * identity** (`operationId` — the resumed lock's outpoint, or a unique
 * per-submission fresh-shield id): resumable locks normally default to
 * the same wallet-owned shielded recipient, so two different locks share
 * one slot key, and reusing the first lock's controller would silently
 * drop the second lock's resume body. A different operation is blocked
 * while the slot is in flight and replaces the retained controller once
 * it has completed. Fresh shields mint a NEW id per submission for the
 * same reason: a fixed marker would match the retained completed
 * controller and suppress the next fresh shield's body.
 */
class ShieldedFundFromAssetLockCoordinator(
    private val scope: CoroutineScope,
    private val retentionMillis: Long = 30_000L,
    private val pollMillis: Long = 1_000L,
    private val now: () -> Long = System::currentTimeMillis,
) {
    /** Composite slot key. Binary ids compared as hex. ← Swift `SlotKey`. */
    data class SlotKey(val walletIdHex: String, val recipientRaw43Hex: String)

    /** Result of a [startFunding] attempt. ← Swift `StartFundingResult`. */
    sealed interface StartFundingResult {
        /**
         * The controller for this slot. [bodyScheduled] is false when the
         * call re-presented a controller that already runs (or just ran) the
         * same operation, or a failed one whose class refuses this
         * operation, so the body passed to this call will never run.
         * ← Swift `.started(controller, bodyScheduled:)`.
         */
        data class Started(
            val controller: ShieldedFundFromAssetLockController,
            val bodyScheduled: Boolean = true,
        ) : StartFundingResult

        /**
         * Another recipient is already shielding on this wallet; the
         * blocker is returned so the UI can name it. No new funding starts.
         */
        data class BlockedByOtherWalletFunding(
            val blocker: ShieldedFundFromAssetLockController,
        ) : StartFundingResult
    }

    private val _controllers =
        MutableStateFlow<Map<SlotKey, ShieldedFundFromAssetLockController>>(emptyMap())

    /** Active controllers keyed by slot, observable by the pending-fundings list. */
    val controllers: StateFlow<Map<SlotKey, ShieldedFundFromAssetLockController>> =
        _controllers.asStateFlow()

    /** True when at least one slot is InFlight — network-picker gate. ← Swift. */
    val hasInFlightFundings: Boolean
        get() = _controllers.value.values.any { it.phase.value.isActive }

    /** The controller for a slot, or null. ← Swift `controller(...)`. */
    fun controller(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
    ): ShieldedFundFromAssetLockController? =
        _controllers.value[key(walletId, recipientRaw43)]

    /** Every active controller, most-recently-submitted first. ← Swift. */
    fun activeControllers(): List<ShieldedFundFromAssetLockController> =
        _controllers.value.values.sortedByDescending { it.lastSubmittedAt ?: Long.MIN_VALUE }

    /**
     * Start a funding for the slot. Reuses the existing controller only
     * when the SAME operation ([operationId]) is already in flight / just
     * completed on the slot — a re-tap. A DIFFERENT operation on an
     * in-flight slot is reported as
     * [StartFundingResult.BlockedByOtherWalletFunding] rather than
     * silently reusing the controller (which would drop its body: two
     * resumable locks normally share the wallet's default shielded
     * recipient, so the slot key alone cannot tell them apart). A
     * different operation on a *completed* slot is a fresh start — the
     * retained controller is replaced. Rejects a DIFFERENT recipient
     * while another is in flight on the same wallet. [Phase.Idle] /
     * [Phase.Failed] on the same slot are legitimate restarts.
     * ← Swift `startFunding`.
     *
     * [operationId] is the identity of the requested operation: the
     * resumed lock's outpoint for a resume (stable, so a re-tap of the
     * same lock rebinds), a unique per-submission id for a fresh shield
     * (so a second fresh shield never rebinds to the previous one's
     * retained result). Wallet-wide serialization is unchanged — at most
     * one shield-class operation runs per wallet either way.
     */
    fun startFunding(
        walletId: ByteArray,
        recipientRaw43: ByteArray,
        operationId: String,
        resuming: AssetLockBuiltOutPoint? = null,
        body: suspend () -> Unit,
    ): StartFundingResult {
        val key = key(walletId, recipientRaw43)
        val existing = _controllers.value[key]

        // Per-wallet serialization: a DIFFERENT recipient in flight blocks.
        val walletHex = walletId.toHex()
        val blocker = _controllers.value.entries.firstOrNull { (k, c) ->
            k.walletIdHex == walletHex && k != key && c.phase.value.isActive
        }?.value
        if (blocker != null) {
            return StartFundingResult.BlockedByOtherWalletFunding(blocker)
        }

        if (existing != null) {
            when (val phase = existing.phase.value) {
                is ShieldedFundFromAssetLockController.Phase.InFlight,
                is ShieldedFundFromAssetLockController.Phase.Completed,
                -> {
                    if (existing.operationId == operationId) {
                        // Re-tap of the same operation: bind to its state.
                        return StartFundingResult.Started(existing, bodyScheduled = false)
                    }
                    if (phase is ShieldedFundFromAssetLockController.Phase.InFlight) {
                        // A different operation while one is running on this
                        // wallet: same serialization verdict as a different
                        // recipient — the caller gets the blocker, not a
                        // controller that will never run its body.
                        return StartFundingResult.BlockedByOtherWalletFunding(existing)
                    }
                    // Completed slot + different operation: a fresh start,
                    // not a re-tap. Fall through and REPLACE the retained
                    // controller (its sweep is identity-guarded, so the old
                    // retention timer can't evict the replacement).
                }
                is ShieldedFundFromAssetLockController.Phase.Idle,
                is ShieldedFundFromAssetLockController.Phase.Failed,
                -> {
                    // The failure's class forbids this operation (the payment
                    // may have left, or it holds a lock this call does not
                    // resume): re-present the failed state instead of paying
                    // again. The body passed here never runs.
                    if (!existing.permitsStart(operationId, resuming)) {
                        return StartFundingResult.Started(existing, bodyScheduled = false)
                    }
                    existing.submit(operationId, body, resuming)
                    scheduleRetentionSweep(key, existing)
                    return StartFundingResult.Started(existing)
                }
            }
        }
        val controller = ShieldedFundFromAssetLockController(walletId, recipientRaw43, scope, now)
        _controllers.update { it + (key to controller) }
        controller.submit(operationId, body, resuming)
        scheduleRetentionSweep(key, controller)
        return StartFundingResult.Started(controller)
    }

    /**
     * Manually drop a controller — the UI's "Dismiss" on a failed row.
     * ← Swift `dismiss`.
     *
     * A failed slot is dropped only when its failure releases it
     * (`PaymentFailure.holdsSlot`, any NOT_SENT): [startFunding] gates a
     * restart only on a slot it still holds, so dropping a failure that may
     * have left, holds a lock, or has no class would let a fresh lock be
     * funded for the same recipient. Such a slot stays until its lock is
     * resumed, the user releases it after reconciling ([release]), or the
     * app restarts. Returns whether the controller was dropped
     * (← [RegistrationCoordinator.dismiss]).
     */
    fun dismiss(walletId: ByteArray, recipientRaw43: ByteArray): Boolean {
        val key = key(walletId, recipientRaw43)
        val phase = _controllers.value[key]?.phase?.value
        if (phase is ShieldedFundFromAssetLockController.Phase.Failed && phase.failure.holdsSlot) return false
        _controllers.update { it - key }
        return true
    }

    /**
     * The exit of a hold [dismiss] refuses, once the user reconciled the
     * original payment from the history: drops a [Phase.Failed] controller
     * only when its failure holds the slot without a held lock
     * (`PaymentFailure.releasableAfterReconciliation`). A held lock is
     * resumed instead. Returns whether the controller was dropped.
     * ← Swift `release`.
     */
    fun release(walletId: ByteArray, recipientRaw43: ByteArray): Boolean {
        val key = key(walletId, recipientRaw43)
        val phase = _controllers.value[key]?.phase?.value
        if (phase !is ShieldedFundFromAssetLockController.Phase.Failed ||
            !phase.failure.releasableAfterReconciliation
        ) {
            return false
        }
        _controllers.update { it - key }
        return true
    }

    /**
     * Auto-purge a [Phase.Completed] controller ~[retentionMillis] after
     * success; [Phase.Failed] stays until dismissed. Polls every
     * [pollMillis]. ← Swift `scheduleRetentionSweep`.
     */
    private fun scheduleRetentionSweep(
        key: SlotKey,
        controller: ShieldedFundFromAssetLockController,
    ) {
        scope.launch {
            var completedAt: Long? = null
            while (true) {
                // The slot may have been handed to a REPLACEMENT controller
                // (a different operation started during this controller's
                // completed-retention window). This sweep then owns nothing:
                // exit without touching the slot, leaving the replacement's
                // own sweep in charge.
                if (_controllers.value[key] !== controller) return@launch
                when (controller.phase.value) {
                    is ShieldedFundFromAssetLockController.Phase.Completed -> {
                        val nowMs = now()
                        if (completedAt == null) {
                            completedAt = nowMs
                        } else if (nowMs - completedAt >= retentionMillis) {
                            _controllers.update { it - key }
                            return@launch
                        }
                    }
                    is ShieldedFundFromAssetLockController.Phase.Failed -> return@launch
                    else -> completedAt = null
                }
                delay(pollMillis)
            }
        }
    }

    private fun key(walletId: ByteArray, recipientRaw43: ByteArray): SlotKey =
        SlotKey(walletId.toHex(), recipientRaw43.toHex())

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
}
