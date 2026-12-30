package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** One key of the key health sheet: what it offers and how a repair ended (TEST_PLAN ID-42). */
@RunWith(RobolectricTestRunner::class)
class WalletKeyHealthRowTest {

    @get:Rule
    val compose = createComposeRule()

    private var repair by mutableStateOf<KeyRepair?>(null)
    private var repairs = 0

    private fun key(recoverable: Boolean = false, slot: Boolean = true, stored: Boolean = false) = KeyHealthRow(
        keyId = 7,
        keyType = "0",
        purpose = "0",
        securityLevel = "2",
        pubkeyHex = "02".repeat(33),
        publicKeyData = ByteArray(33) { 2 },
        isRecoverable = recoverable,
        hasDerivationSlot = slot,
        hasStoredCopy = stored,
    )

    private fun show(key: KeyHealthRow) = compose.setContent {
        Column { KeyRow(key, repair, onRepair = { repairs++ }) }
    }

    @Test
    fun `should show why a repair failed and offer it again`() {
        show(key())
        compose.onNodeWithTag("walletKeyHealth.repair.7").performClick()
        assertEquals(1, repairs)

        compose.runOnIdle { repair = KeyRepair.Running }
        compose.onNodeWithTag("walletKeyHealth.repair.7").assertIsNotEnabled()

        compose.runOnIdle { repair = KeyRepair.Failed("no recovery phrase is stored") }
        compose.onNodeWithTag("walletKeyHealth.repairError.7")
            .assertTextContains("no recovery phrase is stored", substring = true)
        compose.onNodeWithTag("walletKeyHealth.repair.7").performClick()
        assertEquals(2, repairs)
    }

    @Test
    fun `should confirm a repair that worked`() {
        repair = KeyRepair.Done
        show(key(recoverable = true))
        compose.onNodeWithTag("walletKeyHealth.repaired.7").assertIsDisplayed()
        compose.onNodeWithTag("walletKeyHealth.repair.7").assertDoesNotExist()
    }

    @Test
    fun `should call a key without a derivation slot external and offer no repair`() {
        show(key(slot = false))
        compose.onNodeWithText("External key", substring = true)
            .assertTextContains("not on this device", substring = true)
        compose.onNodeWithTag("walletKeyHealth.repair.7").assertDoesNotExist()
    }

    @Test
    fun `should say that the copy stored for an external key cannot be used`() {
        show(key(slot = false, stored = true))
        compose.onNodeWithText("External key", substring = true)
            .assertTextContains("cannot be used", substring = true)
    }

    @Test
    fun `should count an imported key that opens as healthy`() {
        assertEquals(KeyStatus.HEALTHY, key(recoverable = true, slot = false).status)
        assertEquals(KeyStatus.NEEDS_REPAIR, key().status)
        assertEquals(KeyStatus.EXTERNAL, key(slot = false).status)
    }

    @Test
    fun `should not carry a repair over to another key under the same key id`() {
        val repaired = RepairedKey("aa", key())
        assertEquals("the same key, whatever its state", repaired, RepairedKey("aa", key(recoverable = true)))
        assertNotEquals(repaired, RepairedKey("aa", key().copy(pubkeyHex = "03".repeat(33))))
        assertNotEquals(repaired, RepairedKey("aa", key().copy(keyType = "2")))
        assertNotEquals(repaired, RepairedKey("bb", key()))
    }

    @Test
    fun `should report every end of a repair`() = runTest {
        assertEquals(KeyRepair.Done, runKeyRepair { "privkey.02" })
        assertEquals(KeyRepair.Failed("wrong slot"), runKeyRepair { throw IllegalStateException("wrong slot") })
        assertEquals(KeyRepair.Failed("IllegalStateException"), runKeyRepair { throw IllegalStateException() })
        assertTrue(runKeyRepair { null } is KeyRepair.Failed)
        val left = runCatching { runKeyRepair { throw CancellationException("sheet closed") } }
        assertTrue(left.exceptionOrNull() is CancellationException)
    }
}
