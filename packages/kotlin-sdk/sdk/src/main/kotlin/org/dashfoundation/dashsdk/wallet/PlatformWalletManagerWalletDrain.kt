package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.WalletDrainNative
import java.util.UUID
import java.util.concurrent.atomic.AtomicInteger

// Core to shielded "Max" (a wallet drain): preview, execution and status by a
// durable operation id. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerWalletDrain.swift`,
// kept in its own file as there. Manager-handle calls like the other shielded
// funding wrappers; only meaningful on a shielded build ([org.dashfoundation.dashsdk.Sdk.hasShielded]).

/**
 * Drain calls of this process that have not returned. Such a call may not
 * have reached Rust's operation registry yet (it sits between this wrapper
 * and that registry while it waits for a thread), which is a fact only the
 * host knows; what a status read reports in that window is Rust's rule
 * ([WalletDrainRules.statusDuringHostCall]). Counted, so one returning call
 * cannot clear another caller's protection. Process-wide, as the Swift
 * wrapper's `walletDrainCalls` is.
 */
internal object WalletDrainActiveCalls {
    private data class Key(val managerHandle: Long, val walletIdHex: String, val operationId: UUID)

    /**
     * One counter per operation. Changed in [enter] and read in [isActive]
     * under this object's lock; [leave] only decrements the counter it was
     * handed, so it touches no map and allocates nothing: a drain leaves
     * after its outcome was chosen, possibly under heap pressure. Counters
     * left at zero are dropped by the next [enter]; one can be incremented
     * again only inside the lock, so dropping one there loses no call.
     */
    private val counts = HashMap<Key, AtomicInteger>()

    private fun key(managerHandle: Long, walletId: ByteArray, operationId: UUID) =
        Key(managerHandle, walletId.joinToString("") { "%02x".format(it) }, operationId)

    /** Count one call in, returning the counter to hand back to [leave]. */
    fun enter(managerHandle: Long, walletId: ByteArray, operationId: UUID): AtomicInteger {
        val key = key(managerHandle, walletId, operationId)
        synchronized(this) {
            counts.values.removeIf { it.get() == 0 }
            return counts.getOrPut(key) { AtomicInteger() }.also { it.incrementAndGet() }
        }
    }

    fun leave(entry: AtomicInteger) {
        entry.decrementAndGet()
    }

    fun isActive(managerHandle: Long, walletId: ByteArray, operationId: UUID): Boolean {
        val key = key(managerHandle, walletId, operationId)
        return synchronized(this) { (counts[key]?.get() ?: 0) > 0 }
    }

    /** Counters held now, including ones at zero not yet dropped. For tests. */
    internal fun trackedForTest(): Int = synchronized(this) { counts.size }
}

/**
 * Estimate a Max of [fundingAccountIndex] without reserving inputs, deriving
 * addresses, signing or broadcasting. Port of Swift's
 * `shieldedWalletDrainPreview`. Show the amounts as estimates.
 */
suspend fun PlatformWalletManager.shieldedWalletDrainPreview(
    walletId: ByteArray,
    fundingAccountIndex: Int = 0,
): WalletDrainPreview = teardownGate.op {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(fundingAccountIndex >= 0) {
        "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
    }
    mapNativeErrors {
        WalletDrainPreview.decode(
            WalletDrainNative.preview(managerHandle, walletId, fundingAccountIndex),
        )
    }
}

/**
 * Drain the permitted transparent accounts at [fundingAccountIndex] into one
 * Orchard recipient. Port of Swift's `shieldedFundFromWalletDrain`.
 *
 * This does not ask [WalletDrainRules.startOffered]: a caller that starts a
 * NEW drain asks it first and does not call this where the answer is false
 * (mainnet, until dashpay/platform#5580). The example app does.
 *
 * Store [operationId] durably BEFORE calling. A repeated id names the same
 * operation; never replace it with a new one after an unknown result. Rust
 * picks the inputs and the amount, and associates the asset lock with the id
 * before it is sent. [minimumLockDuffs] is the lowest asset-lock value the
 * caller accepts, normally the preview's [WalletDrainPreview.estimatedLockDuffs].
 * Pass [WalletDrainPreview.estimatedRecipientCredits] as [minimumRecipientCredits]
 * to refuse a lower net payout before dispatch.
 *
 * Never throws for a failed drain: the returned outcome carries the state,
 * the asset lock if one exists and the error together, and a failure that
 * happens before Rust is reached is returned as pending, because it cannot
 * show that an earlier call under the same id sent nothing. A native library
 * that lacks this entry point is a packaging error, not a failed drain: the
 * JVM's `UnsatisfiedLinkError` is not caught, and nothing has run by then.
 * Blocks for the asset-lock proof wait and the Halo 2 proof.
 */
suspend fun PlatformWalletManager.shieldedFundFromWalletDrain(
    walletId: ByteArray,
    operationId: UUID,
    fundingAccountIndex: Int = 0,
    recipientRaw43: ByteArray,
    minimumLockDuffs: Long? = null,
    minimumRecipientCredits: Long? = null,
): WalletDrainOutcome {
    val entry = WalletDrainActiveCalls.enter(managerHandle, walletId, operationId)
    var handbackOutcome: WalletDrainOutcome? = null
    // Everything after the entry runs inside the try, so leave() runs even
    // when building the fallback below fails.
    try {
        // Built before dispatch: the outcome returned when, after the drain
        // ran, the heap cannot hold one built for its error. Pending, with
        // Rust's prepared handback failure (MAYBE_SENT): no second drain is
        // offered, and the status read finds the operation by its id.
        handbackOutcome = DashSdkError.preparedHandbackFailure?.let(WalletDrainOutcome::unresolved)
        return teardownGate.op {
            require(walletId.size == 32) {
                "walletId must be exactly 32 bytes, got ${walletId.size}"
            }
            require(fundingAccountIndex >= 0) {
                "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
            }
            require(recipientRaw43.size == 43) {
                "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
            }
            val packed = mapNativeErrors {
                WalletDrainNative.fundFromWalletDrainV4(
                    managerHandle,
                    walletId,
                    operationId.toWalletDrainOperationIdBytes(),
                    fundingAccountIndex,
                    recipientRaw43,
                    minimumLockDuffs ?: 0L,
                    minimumRecipientCredits ?: 0L,
                    mnemonicResolverHandle,
                )
            }
            // The drain ran: an outcome Kotlin cannot read carries Rust's
            // handback class, whether decoding throws (returned unresolved
            // below) or reports it (kept pending with any readable outpoint).
            readingPaidOutput("the wallet drain outcome") {
                WalletDrainOutcome.decode(packed).withHandbackClass(::handbackFailure)
            }
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: DashSdkError) {
        return unresolvedOrPrepared(e, handbackOutcome)
    } catch (e: Exception) {
        // A closed manager or a rejected argument.
        return WalletDrainOutcome.unresolved(
            DashSdkError.InvalidState(e.message ?: e.toString(), e),
        )
    } finally {
        WalletDrainActiveCalls.leave(entry)
    }
}

/**
 * This outcome of a drain that ran, with an error [decode][WalletDrainOutcome.decode]
 * reported itself (an outcome it could not read in full) replaced by
 * [failure]'s, which carries Rust's handback class. An error Rust returned
 * keeps its own class. [failure] as in [readingPaidOutput].
 */
internal inline fun WalletDrainOutcome.withHandbackClass(
    failure: (String, Throwable) -> DashSdkError,
): WalletDrainOutcome {
    val problem = error ?: return this
    if (problem.native != null) return this
    return WalletDrainOutcome(state, outpoint, failure("the wallet drain outcome", problem))
}

/**
 * The pending outcome for [error], or [prepared] (built before dispatch)
 * when the heap cannot hold a new one. [build] is replaced by tests to raise
 * the OOM. Inline, so nothing is allocated before the `try`.
 */
internal inline fun unresolvedOrPrepared(
    error: DashSdkError,
    prepared: WalletDrainOutcome?,
    build: (DashSdkError) -> WalletDrainOutcome = WalletDrainOutcome::unresolved,
): WalletDrainOutcome =
    try {
        build(error)
    } catch (oom: OutOfMemoryError) {
        prepared ?: throw oom
    }

/**
 * Read one operation by its id, including after a restart. Port of Swift's
 * `shieldedWalletDrainStatus`. Never touches the network and sends nothing.
 *
 * Throws when the read fails. Neither a failed read nor a pending result is
 * evidence that the operation was not sent.
 */
suspend fun PlatformWalletManager.shieldedWalletDrainStatus(
    walletId: ByteArray,
    operationId: UUID,
): WalletDrainOutcome {
    // Read before the native call: a drain that starts during it has entered
    // Rust's registry by the time it returns, or is covered by the caller's
    // own overlap accounting.
    val callActive = WalletDrainActiveCalls.isActive(managerHandle, walletId, operationId)
    val native = teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        val outcome = WalletDrainOutcome.decode(
            mapNativeErrors {
                WalletDrainNative.statusV2(
                    managerHandle,
                    walletId,
                    operationId.toWalletDrainOperationIdBytes(),
                )
            },
        )
        // The status call returns no error beside its outcome, so one here
        // means the outcome could not be decoded.
        outcome.error?.let { throw it }
        outcome
    }
    // What to report while this host's own call is active is Rust's rule;
    // this wrapper only supplies the fact that one is.
    val state = WalletDrainRules.statusDuringHostCall(native.state, hostCallActive = callActive)
    return if (state == native.state) native else WalletDrainOutcome(state, native.outpoint)
}
