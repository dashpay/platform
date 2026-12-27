package org.dashfoundation.example.services

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class WalletSyncCoordinatorLifecycleTest {

    @Test
    fun shouldRunTheLaterSyncsAfterAnEarlierOneFails() = runTest {
        val attempted = mutableListOf<String>()
        val failures = mutableListOf<String>()

        runWalletSyncOperationsBestEffort(
            "platform address" to { attempted += "platform address"; error("failed") },
            "DPNS" to { attempted += "DPNS"; error("failed") },
            "token" to { attempted += "token" },
        ) { name, _ -> failures += name }

        assertEquals(listOf("platform address", "DPNS", "token"), attempted)
        assertEquals(listOf("platform address", "DPNS"), failures)
    }

    @Test
    fun shouldStopWhenCancelled() = runTest {
        var later = false

        val cancelled = runCatching {
            runWalletSyncOperationsBestEffort(
                "DPNS" to { throw CancellationException("cancelled") },
                "token" to { later = true },
            ) { _, _ -> }
        }.exceptionOrNull()

        assertTrue(cancelled is CancellationException)
        assertTrue(!later)
    }
}
