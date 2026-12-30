package org.dashfoundation.dashsdk.batch

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertTrue

/**
 * A native stand-in that blocks until the test lets it finish, as a blocking JNI call does: it
 * cannot observe coroutine cancellation.
 */
internal class BlockingNative {
    val entered = CountDownLatch(1)
    val release = CountDownLatch(1)

    /** Called by the stand-in: reports that the native call started, then waits to be let go. */
    fun block() {
        entered.countDown()
        check(release.await(5, TimeUnit.SECONDS)) { "the test never let the native call finish" }
    }
}

/**
 * Runs [call] on its own coroutine, cancels that coroutine while [native] is in flight, then lets
 * the native call finish, and returns what the cancelled caller still received. Fails when the
 * completed result was dropped, as `IdentityTransferToDestinationsTest` checks for the typed
 * transfer.
 */
internal fun <T> resultReachingACancelledCaller(native: BlockingNative, call: suspend () -> T): T = runBlocking {
    val received = CompletableDeferred<T>()
    val op = launch(Dispatchers.Default) { received.complete(call()) }
    try {
        assertTrue("the native call never started", native.entered.await(5, TimeUnit.SECONDS))
    } finally {
        // Always let the stand-in finish: a failed start would otherwise hang runBlocking.
        op.cancel()
        native.release.countDown()
    }
    withTimeout(5_000) { op.join() }
    assertTrue(op.isCancelled)
    assertTrue("the completed write's result was dropped", received.isCompleted)
    received.await()
}
