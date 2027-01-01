package org.dashfoundation.example.services

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.services.assetlock.UnfinishedLockRefusal
import org.dashfoundation.example.util.PaymentFailure

/**
 * Per-slot state for a single identity registration attempt — 1:1 port of
 * `IdentityRegistrationController.swift`.
 *
 * One controller is created per `(walletId, identityIndex)` slot when the
 * user submits the create-identity flow. It owns the in-flight [Job],
 * exposes its current [phase] via a [StateFlow], and survives view
 * dismissal via [RegistrationCoordinator] on the app container. Multiple
 * controllers can be active simultaneously (one per slot).
 *
 * State mutations run on [scope] (the app's main-immediate scope, the
 * Kotlin analog of Swift's `@MainActor`) so Compose observers see
 * consistent transitions; the [submit] body runs off that scope and only
 * hops back to flip the terminal phase.
 */
class IdentityRegistrationController(
    val walletId: ByteArray,
    val identityIndex: Int,
    val fundingKind: FundingKind = FundingKind.AssetLock,
    private val scope: CoroutineScope,
    private val now: () -> Long = System::currentTimeMillis,
) {
    /**
     * How this registration is funded. Drives which step set the progress
     * screen renders: the asset-lock funding paths (Core / Platform-Payment
     * / resume) walk the build → IS/CL → register steps; the shielded-pool
     * path has no asset lock — its long pole is the ZK proof — so it renders
     * its own step set. ← `IdentityRegistrationController.FundingKind`.
     */
    enum class FundingKind { AssetLock, PlatformAddresses, ShieldedPool }

    /**
     * Registration phase. Flow: [Idle] → [PreparingKeys] (caller) →
     * [InFlight] (submit) → [Completed] | [Failed] | [Unconfirmed].
     * ← the Swift `Phase` enum, case-for-case.
     */
    sealed interface Phase {
        /** Pre-submit; controller exists but [submit] hasn't fired. */
        data object Idle : Phase

        /** Step 1: pre-deriving + persisting the identity keys. */
        data object PreparingKeys : Phase

        /** Steps 2–4: the FFI registration call is in flight. */
        data object InFlight : Phase

        /** Step 5: identity registered; [identityId] is the 32-byte id. */
        data class Completed(val identityId: ByteArray) : Phase {
            override fun equals(other: Any?): Boolean =
                other is Completed && identityId.contentEquals(other.identityId)

            override fun hashCode(): Int = identityId.contentHashCode()
        }

        /**
         * Failure terminal state, presented by [PaymentFailure] from the
         * native wallet's class: its message is shown inline, and its action
         * says what may run again (a retry, or only the resume of the held
         * lock). Stays until dismissed. [refusal] when the wallet refused it
         * beside unfinished registration locks: nothing was sent, and the slot
         * is free again.
         */
        data class Failed(
            val failure: PaymentFailure,
            val refusal: UnfinishedLockRefusal? = null,
        ) : Phase {
            val message: String get() = failure.message
        }

        /**
         * Unconfirmed terminal state (shielded only): the transition may have
         * reached a node and its result is not proved. The identity at
         * [identityId] MAY already be live; the slot must stay held so a
         * re-submission can't burn funds against the registered-key-hash check.
         */
        data class Unconfirmed(val identityId: ByteArray, val message: String) : Phase {
            override fun equals(other: Any?): Boolean =
                other is Unconfirmed &&
                    identityId.contentEquals(other.identityId) &&
                    message == other.message

            override fun hashCode(): Int = 31 * identityId.contentHashCode() + message.hashCode()
        }

        /**
         * Whether the controller is currently holding its slot against a
         * fresh registration. [PreparingKeys], [InFlight], [Unconfirmed] hold
         * it; [Idle], [Completed], [Failed] release it — what may run on a
         * failed slot again is [permitsSubmit]'s to decide from the
         * failure's payment class. ← Swift `isActive`.
         */
        val isActive: Boolean
            get() = this is PreparingKeys || this is InFlight || this is Unconfirmed

        /**
         * Whether an operation resuming [resuming] (null for a fresh
         * registration) may start from this phase: from [Idle] and
         * [PreparingKeys], from [Failed] only as its class allows
         * ([PaymentFailure.permitsRestart]). ← Swift `permitsSubmit`.
         */
        fun permitsSubmit(resuming: AssetLockBuiltOutPoint?): Boolean = when (this) {
            is Idle, is PreparingKeys -> true
            is Failed -> failure.permitsRestart(resuming)
            is InFlight, is Completed, is Unconfirmed -> false
        }

        /**
         * The failure that keeps an operation resuming [resuming] (null for a
         * fresh registration) from starting on this slot, null when no
         * failure does. ← Swift `holdAgainst`.
         */
        fun holdAgainst(resuming: AssetLockBuiltOutPoint?): PaymentFailure? =
            (this as? Failed)?.failure?.takeUnless { permitsSubmit(resuming) }
    }

    /**
     * Which stage a shielded [Phase.Failed] failed at, so the progress
     * screen can attribute the red marker. Only [BroadcastNotSent] (the
     * transition was refused before anything was sent) is attributable with
     * confidence; every other failure leaves this null and the progress
     * screen falls back to its elapsed-time heuristic.
     * ← Swift `FailureStage`.
     */
    enum class FailureStage { BroadcastNotSent }

    private val _phase = MutableStateFlow<Phase>(Phase.Idle)
    val phase: StateFlow<Phase> = _phase.asStateFlow()

    private val _failureStage = MutableStateFlow<FailureStage?>(null)
    val failureStage: StateFlow<FailureStage?> = _failureStage.asStateFlow()

    /** Timestamp (millis) of the most recent [submit] — drives the coordinator's TTL. */
    var lastSubmittedAt: Long? = null
        private set

    /** Timestamp (millis) of the most recent terminal transition — freezes the shielded step heuristic. */
    var terminalAt: Long? = null
        private set

    private var task: Job? = null

    /** Composite id for stable list diffing — wallet hex + slot (← `registrationRowID`). */
    val slotRowId: String
        get() = walletId.joinToString("") { "%02x".format(it) } + "-" + identityIndex

    /** Transition to [Phase.PreparingKeys]; the caller calls this before [submit]. */
    fun enterPreparingKeys() {
        _phase.value = Phase.PreparingKeys
    }

    /**
     * Submit the registration. Defensively rejects [Phase.InFlight],
     * [Phase.Completed], and [Phase.Unconfirmed] (re-firing would race a
     * duplicate FFI call or re-register a live identity), and a
     * [Phase.Failed] whose class does not allow this operation
     * ([Phase.permitsSubmit]: a fresh registration only after a NOT_SENT
     * failure, a resume only of the lock it holds). [resuming] names the
     * lock [body] resumes, null for a fresh registration. ← Swift `submit`.
     *
     * [body] performs the actual FFI call and returns the 32-byte identity
     * id, or throws. It runs on its own dispatcher; the terminal phase flip
     * hops back to [scope].
     */
    fun submit(
        body: suspend () -> ByteArray,
        isUnconfirmed: (Throwable) -> ByteArray? = { null },
        isBroadcastNotSent: (Throwable) -> Boolean = { false },
        resuming: AssetLockBuiltOutPoint? = null,
    ) {
        if (!_phase.value.permitsSubmit(resuming)) return
        _phase.value = Phase.InFlight
        _failureStage.value = null
        lastSubmittedAt = now()
        terminalAt = null
        task = scope.launch {
            try {
                val identityId = body()
                terminalAt = now()
                _phase.value = Phase.Completed(identityId)
            } catch (e: Throwable) {
                val unconfirmedId = isUnconfirmed(e)
                if (unconfirmedId != null) {
                    terminalAt = now()
                    _phase.value = Phase.Unconfirmed(unconfirmedId, e.message ?: "Confirmation pending")
                } else {
                    _failureStage.value = if (isBroadcastNotSent(e)) FailureStage.BroadcastNotSent else null
                    terminalAt = now()
                    _phase.value = Phase.Failed(
                        PaymentFailure.of(e),
                        UnfinishedLockRefusal.of(e, UnfinishedLockRefusal.Payment.REGISTRATION),
                    )
                }
            }
        }
    }
}
