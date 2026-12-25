package org.dashfoundation.example.ui.shielded

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ProverReadinessTest {

    /** The warm-up returns at once, long before the key is built. */
    @Test
    fun shouldFollowTheKeyBuildToItsEnd() = runTest {
        var warmUps = 0
        var ready = false
        val done = async { awaitProverReady(warmUp = { warmUps++ }, isReady = { ready }) }
        advanceTimeBy(30_000)
        assertFalse(done.isCompleted)

        ready = true
        advanceTimeBy(PROVER_POLL_MILLIS)
        runCurrent()
        assertTrue(done.isCompleted)
        assertEquals(1, warmUps)
    }

    @Test
    fun shouldKeepAskingAfterAFailedRead() = runTest {
        var reads = 0
        awaitProverReady(
            warmUp = { error("no library") },
            isReady = { if (++reads < 3) error("read failed") else true },
        )
        assertEquals(3, reads)
    }
}
