package org.dashfoundation.dashsdk.security

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Wallet metadata kept beside the mnemonic in [WalletStorage] (Swift
 * `WalletStorage.metadata`, `setMetadata`, `deleteMetadata`).
 */
@RunWith(RobolectricTestRunner::class)
class WalletMetadataStorageTest {

    private lateinit var storage: WalletStorage
    private val walletId = ByteArray(32) { 0x21 }
    private val otherWalletId = ByteArray(32) { 0x22 }

    @Before
    fun setUp() = runBlocking {
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), PlaintextIdentityKeysKeystore())
        storage.deleteAll()
    }

    @Test
    fun `should store read replace and delete a wallet's metadata`() = runBlocking {
        assertNull(storage.metadata(walletId))
        val first = WalletMetadata(name = "Savings", networks = listOf("testnet"), birthHeight = 1_234_567)

        storage.setMetadata(first, walletId)
        assertEquals(first, storage.metadata(walletId))
        assertNull(storage.metadata(otherWalletId))

        val second = WalletMetadata(name = "Spending", walletDescription = "daily", networks = listOf("mainnet"))
        storage.setMetadata(second, walletId)
        assertEquals(second, storage.metadata(walletId))

        storage.deleteMetadata(walletId)
        assertNull(storage.metadata(walletId))
        storage.deleteMetadata(walletId)
    }

    @Test
    fun `should not list a wallet with metadata only as one with a mnemonic`() = runBlocking {
        storage.setMetadata(WalletMetadata(name = "Watch"), walletId)

        assertTrue(storage.listWalletIdsWithMnemonic().isEmpty())
        assertTrue(storage.listEntryNames().contains("metadata." + "21".repeat(32)))
    }

    @Test
    fun `should read a corrupted blob as no metadata`() {
        assertNull(WalletMetadata.decodeOrNull("{not json"))
        assertNull(WalletMetadata.decodeOrNull("""{"birthHeight":-5}"""))
    }

    @Test
    fun `should write the Swift SDK's field names`() {
        val text = WalletMetadata.encode(
            WalletMetadata(name = "A", walletDescription = "B", networks = listOf("devnet"), birthHeight = 7),
        )

        assertEquals("""{"name":"A","walletDescription":"B","networks":["devnet"],"birthHeight":7}""", text)
        assertEquals(
            WalletMetadata(name = "A", walletDescription = "B", networks = listOf("devnet"), birthHeight = 7),
            WalletMetadata.decodeOrNull("""{"name":"A","walletDescription":"B","networks":["devnet"],"birthHeight":7,"later":1}"""),
        )
    }

    @Test
    fun `should refuse a birth height outside 32 bits`() {
        assertThrows(IllegalArgumentException::class.java) { WalletMetadata(birthHeight = -1) }
        assertThrows(IllegalArgumentException::class.java) { WalletMetadata(birthHeight = 1L shl 32) }
    }
}

