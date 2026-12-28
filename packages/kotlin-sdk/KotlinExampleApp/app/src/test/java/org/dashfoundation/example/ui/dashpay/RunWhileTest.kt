package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The avatar download of a profile save ends with the edit it belongs to (TEST_PLAN DP-04). */
class RunWhileTest {
    private var editing by mutableStateOf(true)

    @Test
    fun `should stop the work as soon as it is no longer wanted`() = runTest {
        var stopped = false
        val saved = async {
            runWhile({ editing }) {
                try {
                    awaitCancellation()
                } finally {
                    stopped = true
                }
            }
        }
        runCurrent()
        editing = false
        Snapshot.sendApplyNotifications()
        assertNull(saved.await())
        assertTrue(stopped)
    }

    @Test
    fun `should return the result or the failure of wanted work`() = runTest {
        assertEquals("image", runWhile({ editing }) { "image" })
        val failure = runCatching { runWhile<String>({ editing }) { throw IllegalStateException("404") } }
        assertEquals("404", failure.exceptionOrNull()?.message)
    }
}
