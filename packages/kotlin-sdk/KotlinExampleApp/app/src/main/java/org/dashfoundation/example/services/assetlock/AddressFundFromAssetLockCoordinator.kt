package org.dashfoundation.example.services.assetlock

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint

/**
 * Hub for in-flight "fund a Platform address from an asset lock" attempts
 * — 1:1 port of `AddressFundFromAssetLockCoordinator.swift`. Held on the
 * app container (the Kotlin analog of hosting it on `PlatformWalletManager`)
 * so fundings survive screen dismissal and network-toggle pressure.
 *
 * Keyed by `(walletId, platformAccountIndex, recipientHash)` — a wallet can
 * fund many addresses concurrently on the same account, so the slot key is
 * composite. Completing a payment to someone else ([completeRecordedPayment])
 * is keyed by the wallet and its lock instead: it picks no address. Taking
 * that payment back ([refundRecordedPayment]) has the same key, so one lock is
 * never paid and refunded at the same time.
 * [startFunding] single-flights on the slot key, and
 * [hasInFlightFundings] gates the Settings network picker alongside the
 * registration coordinator.
 *
 * Mirrors [org.dashfoundation.example.services.RegistrationCoordinator]:
 * state lives behind [controllers] (a [StateFlow] map) so Compose observers
 * pick up mutations; the retention sweep runs on [scope] so `.Completed`
 * rows auto-purge ~[retentionMillis] after success. [retentionMillis] /
 * [pollMillis] / [now] are injectable so tests drive the sweep on virtual
 * time.
 */
class AddressFundFromAssetLockCoordinator(
    private val scope: CoroutineScope,
    private val retentionMillis: Long = 30_000L,
    private val pollMillis: Long = 1_000L,
    private val now: () -> Long = System::currentTimeMillis,
) {
    /** Composite slot key. Binary ids compared as hex. ← Swift `SlotKey`. */
    data class SlotKey(
        val walletIdHex: String,
        val platformAccountIndex: Int?,
        val recipientHashHex: String?,
        /** The lock whose recorded payment the slot makes or takes back, null for an address of this wallet. */
        val recordedLockOutPointHex: String? = null,
    )

    private val _controllers =
        MutableStateFlow<Map<SlotKey, AddressFundFromAssetLockController>>(emptyMap())

    /** Active controllers keyed by slot, observable by the pending-fundings list. */
    val controllers: StateFlow<Map<SlotKey, AddressFundFromAssetLockController>> =
        _controllers.asStateFlow()

    /**
     * True when at least one slot is [AddressFundFromAssetLockController.Phase.InFlight]
     * — used by the network picker's enabled gate. ← Swift `hasInFlightFundings`.
     */
    val hasInFlightFundings: Boolean
        get() = _controllers.value.values.any { it.phase.value.isActive }

    /** The controller for a slot, or null if none is active. ← Swift `controller(...)`. */
    fun controller(
        walletId: ByteArray,
        platformAccountIndex: Int,
        recipientHash: ByteArray,
    ): AddressFundFromAssetLockController? =
        _controllers.value[key(walletId, platformAccountIndex, recipientHash)]

    /**
     * The controller completing the payment recorded on the lock at
     * [outPointHex], or taking it back
     * ([AddressFundFromAssetLockController.purpose]), or null.
     */
    fun recordedPayment(walletId: ByteArray, outPointHex: String): AddressFundFromAssetLockController? =
        _controllers.value[recordedKey(walletId, outPointHex)]

    /**
     * Every active controller, most-recently-submitted first — the order
     * the pending-fundings list renders. ← Swift `activeControllers()`.
     */
    fun activeControllers(): List<AddressFundFromAssetLockController> =
        _controllers.value.values.sortedByDescending { it.lastSubmittedAt ?: Long.MIN_VALUE }

    /**
     * Start a funding for the slot, or reuse the existing controller if one
     * is already in flight. Single-flighting is enforced HERE: a second tap
     * during the FFI window returns the existing controller and does NOT
     * re-fire the body. [Phase.Idle] / [Phase.Failed] are legitimate
     * restarts. ← Swift `startFunding`.
     */
    fun startFunding(
        walletId: ByteArray,
        platformAccountIndex: Int,
        recipientHash: ByteArray,
        recipientType: Int,
        resuming: AssetLockBuiltOutPoint? = null,
        body: suspend () -> Long?,
    ): AddressFundFromAssetLockController =
        start(key(walletId, platformAccountIndex, recipientHash), resuming, body) {
            AddressFundFromAssetLockController(
                walletId,
                platformAccountIndex,
                recipientHash,
                recipientType,
                scope,
                now,
            )
        }

    /**
     * Complete the payment to someone else recorded on [lock], under the
     * rules of [startFunding]: a second tap returns the running controller,
     * and one whose outcome is unknown is kept instead of paid again. [body]
     * resumes the lock to its recorded recipients.
     */
    fun completeRecordedPayment(
        walletId: ByteArray,
        lock: AssetLockBuiltOutPoint,
        body: suspend () -> Unit,
    ): AddressFundFromAssetLockController {
        // The result holds this wallet's own remainder, never a payee's
        // balance: report none.
        return startRecorded(walletId, lock, FundingPurpose.ExternalPayment, body)
    }

    /**
     * Take back the payment to someone else recorded on [lock], in the slot
     * [completeRecordedPayment] uses: while either runs or once it is done,
     * its controller is returned and [body] does not run. Unlike the payment,
     * a refund runs again after any failure
     * ([AddressFundFromAssetLockController.Phase.permitsSubmit]).
     */
    fun refundRecordedPayment(
        walletId: ByteArray,
        lock: AssetLockBuiltOutPoint,
        body: suspend () -> Unit,
    ): AddressFundFromAssetLockController =
        startRecorded(walletId, lock, FundingPurpose.Refund, body)

    private fun startRecorded(
        walletId: ByteArray,
        lock: AssetLockBuiltOutPoint,
        purpose: FundingPurpose,
        body: suspend () -> Unit,
    ): AddressFundFromAssetLockController =
        start(
            recordedKey(walletId, lock.outPointHex),
            resuming = lock,
            body = { body(); null },
            purpose = purpose,
        ) { previous ->
            AddressFundFromAssetLockController(
                walletId = walletId,
                platformAccountIndex = null,
                recipientHash = null,
                recipientType = null,
                scope = scope,
                now = now,
                recordedLockOutPointHex = lock.outPointHex,
                purpose = purpose,
                earlier = previous,
            )
        }

    /**
     * Run the failed refund of [controller] again in its slot, with the payees
     * the user confirmed for it. Does nothing once another controller took the
     * slot. Returns whether it started. ← Swift `retryRefund`.
     */
    fun retryRefund(controller: AddressFundFromAssetLockController): Boolean {
        val key = ownSlot(controller) ?: return false
        if (!controller.submitRefundAgain()) return false
        scheduleRetentionSweep(key, controller)
        return true
    }

    /**
     * Drop the failed refund of [controller] when it may be cleared
     * ([AddressFundFromAssetLockController.isRefundDismissible]). Its lock
     * stays in the pending list, where the refund can be opened again. Returns
     * whether it was dropped.
     */
    fun dismissRefund(controller: AddressFundFromAssetLockController): Boolean {
        val key = ownSlot(controller) ?: return false
        if (!controller.isRefundDismissible) return false
        _controllers.update { it - key }
        return true
    }

    /** The slot of the recorded lock [controller] still holds, or null. */
    private fun ownSlot(controller: AddressFundFromAssetLockController): SlotKey? =
        controller.recordedLockOutPointHex
            ?.let { recordedKey(controller.walletId, it) }
            ?.takeIf { _controllers.value[it] === controller }

    private fun start(
        key: SlotKey,
        resuming: AssetLockBuiltOutPoint?,
        body: suspend () -> Long?,
        purpose: FundingPurpose = FundingPurpose.OwnAddress,
        create: (previous: AddressFundFromAssetLockController?) -> AddressFundFromAssetLockController,
    ): AddressFundFromAssetLockController {
        val existing = _controllers.value[key]
        if (existing != null) {
            when (existing.phase.value) {
                is AddressFundFromAssetLockController.Phase.InFlight,
                is AddressFundFromAssetLockController.Phase.Completed,
                -> return existing // active / just-completed — don't re-enter
                is AddressFundFromAssetLockController.Phase.Idle,
                is AddressFundFromAssetLockController.Phase.Failed,
                -> {
                    // The failure's class forbids this operation (the payment
                    // may have left, or it holds a lock this call does not
                    // resume): keep the failed state instead of paying again.
                    if (!existing.phase.value.permitsSubmit(resuming, purpose)) return existing
                    // An attempt of the other kind gets its own controller in
                    // the slot, so no screen shows a refund as the payment
                    // before it, or the reverse.
                    if (existing.purpose == purpose) {
                        existing.submit(body, resuming)
                        scheduleRetentionSweep(key, existing)
                        return existing
                    }
                }
            }
        }
        val controller = create(existing)
        _controllers.update { it + (key to controller) }
        controller.submit(body, resuming)
        scheduleRetentionSweep(key, controller)
        return controller
    }

    /**
     * Manually drop a controller from the map — the UI's "Dismiss" action
     * on a [Phase.Failed] row. ← Swift `dismiss`.
     *
     * A failed slot is dropped only when its failure releases it
     * (`PaymentFailure.holdsSlot`, any NOT_SENT): [startFunding] gates a
     * restart only on a slot it still holds, so dropping a failure that may
     * have left, holds a lock, or has no class would let a fresh lock be
     * funded for the same recipient. Such a slot stays until its lock is
     * resumed, the user releases it after reconciling ([release]), or the
     * app restarts. A funding in flight is never dropped either: a retry may
     * have started since the button was drawn, and a second funding could
     * then run beside it. Returns whether the controller was dropped
     * (← [RegistrationCoordinator.dismiss]).
     */
    fun dismiss(walletId: ByteArray, platformAccountIndex: Int, recipientHash: ByteArray): Boolean {
        val key = key(walletId, platformAccountIndex, recipientHash)
        val phase = _controllers.value[key]?.phase?.value
        if (phase?.isActive == true) return false
        if (phase is AddressFundFromAssetLockController.Phase.Failed && phase.failure.holdsSlot) return false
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
    fun release(walletId: ByteArray, platformAccountIndex: Int, recipientHash: ByteArray): Boolean =
        release(key(walletId, platformAccountIndex, recipientHash))

    /**
     * [release] for the payment recorded on the lock at [outPointHex]. The
     * lock stays in the pending list and can only be resumed to the same
     * recipients, so releasing the slot cannot pay twice. A failed refund is
     * not released here but runs again ([retryRefund]) or is dismissed
     * ([dismissRefund]): when it went through and could not be stored, only
     * running it again stores it.
     */
    fun releaseRecordedPayment(walletId: ByteArray, outPointHex: String): Boolean =
        release(recordedKey(walletId, outPointHex))

    private fun release(key: SlotKey): Boolean {
        val controller = _controllers.value[key]
        val phase = controller?.phase?.value
        if (phase !is AddressFundFromAssetLockController.Phase.Failed ||
            controller.purpose == FundingPurpose.Refund ||
            !phase.failure.releasableAfterReconciliation
        ) {
            return false
        }
        _controllers.update { it - key }
        return true
    }

    /**
     * Auto-purge a [Phase.Completed] controller ~[retentionMillis] after
     * the success transition so the pending list doesn't accumulate stale
     * rows. [Phase.Failed] stays indefinitely until the user dismisses it.
     * Polls every [pollMillis]. ← Swift `scheduleRetentionSweep`.
     */
    private fun scheduleRetentionSweep(
        key: SlotKey,
        controller: AddressFundFromAssetLockController,
    ) {
        scope.launch {
            var completedAt: Long? = null
            while (true) {
                when (controller.phase.value) {
                    is AddressFundFromAssetLockController.Phase.Completed -> {
                        val nowMs = now()
                        if (completedAt == null) {
                            completedAt = nowMs
                        } else if (nowMs - completedAt >= retentionMillis) {
                            _controllers.update { it - key }
                            return@launch
                        }
                    }
                    is AddressFundFromAssetLockController.Phase.Failed -> return@launch
                    else -> completedAt = null
                }
                delay(pollMillis)
            }
        }
    }

    private fun key(
        walletId: ByteArray,
        platformAccountIndex: Int,
        recipientHash: ByteArray,
    ): SlotKey = SlotKey(walletId.toHex(), platformAccountIndex, recipientHash.toHex())

    private fun recordedKey(walletId: ByteArray, outPointHex: String): SlotKey = SlotKey(
        walletId.toHex(),
        platformAccountIndex = null,
        recipientHashHex = null,
        recordedLockOutPointHex = outPointHex,
    )

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
}
