package org.dashfoundation.shielded.reactnative

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class OpenWalletsTest {
    private val abandoned = mutableListOf<String>()
    private val wallets = OpenWallets { abandoned += it }

    @Test
    fun `should give up the wallets that are open and no others`() {
        wallets.opening("open") {}
        wallets.opening("stopped") {}
        wallets.closed("stopped")
        assertThrows(IllegalStateException::class.java) { wallets.opening("failed") { error("no") } }

        wallets.abandonAll()
        wallets.abandonAll()

        assertEquals(listOf("open"), abandoned)
    }

    @Test
    fun `should still give up a wallet whose second open failed`() {
        wallets.opening("main") {}
        assertThrows(IllegalStateException::class.java) { wallets.opening("main") { error("already open") } }

        wallets.abandonAll()

        assertEquals(listOf("main"), abandoned)
    }

    @Test
    fun `should give up a wallet that opened after the instance went away`() {
        wallets.opening("main") {
            wallets.abandonAll()
            abandoned.clear()
        }

        assertEquals(listOf("main"), abandoned)
    }
}
