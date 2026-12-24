package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.util.concurrent.atomic.AtomicInteger

/**
 * Suspend-friendly teardown fence for operations that borrow a manager's
 * raw native handles (`signerHandle` / `mnemonicResolverHandle`).
 *
 * Those handles are freed by `PlatformWalletManager.closeSuspending()`
 * with an unconditional, non-refcounted `Box::from_raw` on the Rust side
 * (`dash_sdk_signer_destroy` and the resolver equivalent), so an
 * operation still holding one across a blocking JNI call when the owning
 * manager is torn down would dereference freed memory. Callers run on
 * their OWN coroutine scopes (`withContext(Dispatchers.IO)`), so the
 * manager-scope join in teardown cannot cover them — this gate does:
 *
 * - [withOp] brackets one borrowing operation. It rejects new operations
 *   once teardown has begun (the manager is being replaced; the op is
 *   doomed anyway) and runs the body on [Dispatchers.IO], replacing the
 *   facades' previous `withContext(Dispatchers.IO)` wrapping.
 * - [closeAndAwait] flips the gate closed and suspends until every
 *   in-flight operation has returned — after which the native boxes are
 *   safe to free.
 *
 * The Swift host doesn't need this: its manager children are freed via
 * ARC after the last strong reference (including any in-flight call's)
 * drops. Kotlin hands out raw `Long`s, so the lifetime must be fenced
 * explicitly.
 */
class TeardownGate internal constructor(
    /** How [closeAndAwait] waits between looks at the count; [delay] outside tests. */
    private val pause: suspend (Long) -> Unit,
) {
    constructor() : this({ delay(it) })

    /**
     * The in-flight count, with [CLOSING] set once [closeAndAwait] began: one
     * word, so entering checks "not closing" and counts itself atomically.
     */
    private val state = AtomicInteger(0)

    /**
     * Run one borrowing operation on [Dispatchers.IO], counted against
     * teardown. Throws [IllegalStateException] once [closeAndAwait] has
     * begun — matching the "closed wrapper fails fast" convention of
     * `ManagedPlatformWallet.handle`.
     */
    suspend fun <T> withOp(block: suspend () -> T): T {
        while (true) {
            val current = state.get()
            check(current and CLOSING == 0) { CLOSED_MESSAGE }
            if (state.compareAndSet(current, current + 1)) break
        }
        try {
            return withContext(Dispatchers.IO) { block() }
        } finally {
            release()
        }
    }

    /**
     * Give back one slot: one atomic decrement. Not suspending, so it runs
     * even when the operation's coroutine is cancelled (a skipped decrement
     * would hang [closeAndAwait] forever), and allocation-free: it runs after
     * a paid native call returned, and an OutOfMemoryError here would replace
     * the classed result on its way to the caller. It signals no one, so
     * there is no signal to fail: [closeAndAwait] watches the count.
     */
    private fun release() {
        state.decrementAndGet()
    }

    internal companion object {
        /** The [IllegalStateException] message [withOp] refuses with once closing. */
        const val CLOSED_MESSAGE = "PlatformWalletManager is closed"

        /** [state]'s closing flag; the bits below it count operations. */
        private const val CLOSING = 1 shl 30

        /** How often [closeAndAwait] looks at the count while operations run. */
        private const val IDLE_POLL_MS = 20L
    }

    /**
     * Reject new operations and suspend until all in-flight ones finish.
     * Idempotent; safe to call from any dispatcher (suspends, never
     * blocks a thread, except as below). Polls the count every
     * [IDLE_POLL_MS] rather than waiting for a signal, so releasing a slot
     * never has to wake anyone.
     *
     * Teardown has already claimed the native bundle when it waits here, so
     * the wait must not fail part way: an OutOfMemoryError while scheduling
     * a timer sleeps the thread for that interval instead, which allocates
     * nothing, and the wait goes on.
     */
    suspend fun closeAndAwait() {
        while (true) {
            val current = state.get()
            if (current and CLOSING != 0) break
            if (state.compareAndSet(current, current or CLOSING)) break
        }
        while (state.get() != CLOSING) {
            try {
                pause(IDLE_POLL_MS)
            } catch (oom: OutOfMemoryError) {
                Thread.sleep(IDLE_POLL_MS)
            }
        }
    }
}

/**
 * Gate-or-fallback bracket for SDK facades: facades constructed by a
 * manager (or by a wallet the manager built) carry its gate; facades
 * constructed bare — unit tests, ad-hoc use — fall back to plain
 * [Dispatchers.IO] with no fence, preserving their old behavior.
 */
internal suspend fun <T> TeardownGate?.op(block: suspend () -> T): T =
    if (this != null) withOp(block) else withContext(Dispatchers.IO) { block() }

/**
 * Run [block] like [op], but invoke [cleanup] if a completed result is discarded
 * by coroutine cancellation while [withContext] dispatches back to its caller.
 *
 * This matters for blocking JNI calls that return private material: they cannot
 * observe cancellation while native code is running, and `withContext` provides
 * prompt cancellation when it resumes the original dispatcher. Without this
 * handoff guard, the completed secret-bearing result can be dropped before the
 * caller ever receives a reference it can scrub.
 */
internal suspend fun <T> TeardownGate?.opWithCleanupOnCancellation(
    cleanup: (T) -> Unit,
    block: suspend () -> T,
): T {
    class CompletedResult<T>(val value: T)

    var completed: CompletedResult<T>? = null
    try {
        val value = op {
            block().also { completed = CompletedResult(it) }
        }
        // No suspension point exists between the successful handoff and this
        // clear, so ownership has moved to the caller from here onward.
        completed = null
        return value
    } finally {
        completed?.let { cleanup(it.value) }
    }
}

/**
 * Run [block] like [op], but if the block completed and only the handoff back
 * to a cancelled caller failed, return its result instead of throwing.
 *
 * For blocking JNI calls that move funds. Native code cannot observe coroutine
 * cancellation, so a payment can finish after the caller was cancelled, and
 * `withContext`'s prompt cancellation would then drop the result: the caller
 * could not tell the payment happened and might retry it. Returning the result
 * keeps it visible. Swift behaves the same way: its credit-movement calls run in
 * `Task.detached`, whose value comes back even when the caller is cancelled.
 *
 * Cancellation before [block] completes (gate entry, dispatch, a native error)
 * still throws. The coroutine stays cancelled, so its next suspension point
 * throws: the caller must handle the result before suspending again.
 */
internal suspend fun <T> TeardownGate?.opReturningCompletedResult(
    block: suspend () -> T,
): T {
    // The result itself, or NotCompleted: holding it needs no allocation
    // after a paid call returned, so a payment's result is never lost to the
    // heap between its return and the caller.
    var completed: Any? = NotCompleted
    try {
        return op {
            block().also { completed = it }
        }
    } catch (e: CancellationException) {
        val result = completed
        @Suppress("UNCHECKED_CAST")
        if (result !== NotCompleted) return result as T
        throw e
    }
}

/** [opReturningCompletedResult]'s marker for a block that has not returned. */
private object NotCompleted
