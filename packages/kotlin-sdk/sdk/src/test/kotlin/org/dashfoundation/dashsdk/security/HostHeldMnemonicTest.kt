package org.dashfoundation.dashsdk.security

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.wallet.holdMnemonicOnceVerified
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Pins the mnemonics a host holds itself (`MnemonicStorage.HOST_HELD`): they
 * live in [WalletStorage]'s memory only, every mnemonic read finds them
 * without the Keystore or the DataStore, and one is held only after Rust's
 * check of it returned ([holdMnemonicOnceVerified]).
 *
 * The native binding check itself cannot run on the JVM, so the tests stand
 * in for it with a lambda.
 */
@RunWith(RobolectricTestRunner::class)
class HostHeldMnemonicTest {

    private val walletId = ByteArray(32) { (it + 1).toByte() }
    private val otherWalletId = ByteArray(32) { (it + 101).toByte() }
    private val mnemonic = "abandon abandon abandon abandon abandon abandon " +
        "abandon abandon abandon abandon abandon about"
    private val otherMnemonic = "legal winner thank year wave sausage worth useful legal winner thank yellow"

    private lateinit var keystore: CountingKeystoreManager
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() = runBlocking {
        keystore = CountingKeystoreManager()
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), keystore)
        storage.deleteAll()
    }

    @Test
    fun shouldReadAHeldMnemonicWithoutTheKeystoreOrTheStore() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic)

        assertTrue(storage.holdsMnemonic(walletId))
        assertTrue(storage.hasMnemonic(walletId))
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
        assertEquals(mnemonic, storage.retrieveMnemonic(walletId))
        // Nothing was written, so nothing is listed as stored and the Keystore
        // was never asked.
        assertEquals(emptyList<String>(), storage.listWalletIdsWithMnemonic())
        assertEquals(0, keystore.calls)
        // Another wallet is not answered with it.
        assertFalse(storage.hasMnemonic(otherWalletId))
        assertNull(storage.retrieveMnemonicUtf8(otherWalletId))
    }

    @Test
    fun shouldHandOutACopyOfAHeldMnemonic() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic)

        // The reader owns what it gets and wipes it, as the resolver does.
        storage.retrieveMnemonicUtf8(walletId)!!.fill(0)

        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    @Test
    fun shouldReadTheHeldMnemonicBeforeAStoredOne() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)
        val callsAfterStore = keystore.calls
        storage.holdMnemonic(walletId, otherMnemonic)

        assertArrayEquals(otherMnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
        assertEquals(callsAfterStore, keystore.calls)
    }

    @Test
    fun shouldWipeAndDropAForgottenMnemonicAndKeepAStoredOne() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)
        val held = otherMnemonic.encodeToByteArray()
        storage.holdMnemonicUtf8(walletId, held)

        assertTrue(storage.forgetHeldMnemonic(walletId))

        assertTrue(held.all { it == 0.toByte() })
        assertFalse(storage.holdsMnemonic(walletId))
        assertFalse(storage.forgetHeldMnemonic(walletId))
        // The stored copy is untouched and is what is read again.
        assertTrue(storage.hasMnemonic(walletId))
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    @Test
    fun shouldLeaveAWalletWithoutAMnemonicOnceItsHeldOneIsForgotten() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic)

        storage.forgetHeldMnemonic(walletId)

        assertFalse(storage.hasMnemonic(walletId))
        assertNull(storage.retrieveMnemonicUtf8(walletId))
    }

    @Test
    fun shouldWipeTheMnemonicAHoldReplaces() {
        val first = mnemonic.encodeToByteArray()
        storage.holdMnemonicUtf8(walletId, first)

        storage.holdMnemonic(walletId, otherMnemonic)

        assertTrue(first.all { it == 0.toByte() })
    }

    @Test
    fun shouldRemoveTheHeldAndTheStoredMnemonicOnDelete() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)
        storage.holdMnemonic(walletId, mnemonic)

        storage.deleteMnemonic(walletId)

        assertFalse(storage.holdsMnemonic(walletId))
        assertFalse(storage.hasMnemonic(walletId))
    }

    @Test
    fun shouldForgetEveryHeldMnemonicOnDeleteAll() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic)
        storage.holdMnemonic(otherWalletId, otherMnemonic)

        storage.deleteAll()

        assertFalse(storage.holdsMnemonic(walletId))
        assertFalse(storage.holdsMnemonic(otherWalletId))
    }

    @Test
    fun shouldRefuseAWalletIdThatIsNot32Bytes() {
        assertThrows(IllegalArgumentException::class.java) {
            storage.holdMnemonic(ByteArray(31), mnemonic)
        }
    }

    // ── holdMnemonicOnceVerified ─────────────────────────────────────────

    @Test
    fun shouldHoldAMnemonicOnlyAfterTheCheckReturned() = runBlocking {
        var heldDuringCheck: Boolean? = null
        var shownToCheck: ByteArray? = null

        holdMnemonicOnceVerified(storage, walletId, mnemonic) { candidate ->
            heldDuringCheck = storage.holdsMnemonic(walletId)
            shownToCheck = resolve(candidate, walletId)
        }

        // While Rust checks the phrase no other call can read it.
        assertEquals(false, heldDuringCheck)
        assertArrayEquals(mnemonic.encodeToByteArray(), shownToCheck)
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    @Test
    fun shouldHoldNothingWhenTheCheckRefusesTheMnemonic() = runBlocking {
        val refusal = IllegalStateException("not this wallet's mnemonic")

        val thrown = assertThrows(IllegalStateException::class.java) {
            runBlocking {
                holdMnemonicOnceVerified(storage, walletId, otherMnemonic) { throw refusal }
            }
        }

        assertSame(refusal, thrown)
        assertFalse(storage.holdsMnemonic(walletId))
        assertFalse(storage.hasMnemonic(walletId))
    }

    @Test
    fun shouldKeepTheMnemonicAlreadyHeldWhenTheCheckRefusesAnother() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic)

        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                holdMnemonicOnceVerified(storage, walletId, otherMnemonic) { error("refused") }
            }
        }

        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    @Test
    fun shouldAnswerTheCheckForItsOwnWalletOnly() = runBlocking {
        holdMnemonicOnceVerified(storage, walletId, mnemonic) { candidate ->
            assertEquals(
                NativeMnemonicBridge.RESOLVE_NOT_FOUND,
                candidate.resolveMnemonicInto(otherWalletId, ByteArray(1024)),
            )
            assertEquals(
                NativeMnemonicBridge.RESOLVE_BUFFER_TOO_SMALL,
                candidate.resolveMnemonicInto(walletId, ByteArray(8)),
            )
        }
    }

    @Test
    fun shouldWipeTheCandidateAfterTheCheck() = runBlocking {
        var candidate: NativeMnemonicBridge? = null

        holdMnemonicOnceVerified(storage, walletId, mnemonic) { candidate = it }

        // The bridge borrowed the bytes; once the call is over they are zero,
        // and what the storage holds is its own copy.
        val after = resolve(candidate!!, walletId)
        assertTrue(after.all { it == 0.toByte() })
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    private fun resolve(bridge: NativeMnemonicBridge, walletId: ByteArray): ByteArray {
        val out = ByteArray(1024)
        val length = bridge.resolveMnemonicInto(walletId, out)
        check(length >= 0) { "resolve failed: $length" }
        return out.copyOf(length)
    }
}

/** A Keystore that counts every encrypt and decrypt, with a reversible stand-in for the crypto. */
private class CountingKeystoreManager : KeystoreManager() {
    var calls = 0

    override fun sampleDeviceLockState(): DeviceLockState =
        DeviceLockState(isDeviceLocked = false, isKeyguardLocked = false)

    override fun hasUnboundMasterKey(): Boolean = false

    override fun encrypt(plaintext: ByteArray, alias: String): EncryptedBlob {
        calls++
        return EncryptedBlob(iv = byteArrayOf(1), ciphertext = plaintext.copyOf())
    }

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        calls++
        return blob.ciphertext.copyOf()
    }
}
