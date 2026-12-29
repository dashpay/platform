package org.dashfoundation.dashsdk.security

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.copyPassphraseInto
import org.dashfoundation.dashsdk.wallet.holdMnemonicOnceVerified
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.security.GeneralSecurityException

/**
 * The BIP-39 passphrase (the "25th word") of a wallet in [WalletStorage]: kept
 * beside the mnemonic, stored or held, and read back for the resolver and the
 * platform-address signer. Port of the storage half of Swift
 * `MnemonicPassphraseTests`.
 *
 * The rule the storage must not get wrong is the fail-closed one: `null` means
 * "this wallet has no passphrase" and is said only when that is known. A
 * passphrase that cannot be read throws, because deriving without it gives
 * another wallet's keys. Which passphrases are valid is Rust's rule.
 */
@RunWith(RobolectricTestRunner::class)
class WalletStoragePassphraseTest {

    private companion object {
        /** A lone high surrogate: not well-formed UTF-16. */
        const val UNPAIRED_SURROGATE = "pass\uD800word"
    }

    private val walletId = ByteArray(32) { (it + 1).toByte() }
    private val otherWalletId = ByteArray(32) { (it + 101).toByte() }
    private val mnemonic = "abandon abandon abandon abandon abandon abandon " +
        "abandon abandon abandon abandon abandon about"
    private val passphrase = "TREZOR"

    private lateinit var keystore: ReversibleKeystoreManager
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() = runBlocking {
        keystore = ReversibleKeystoreManager()
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), keystore)
        storage.deleteAll()
    }

    // ── Stored ───────────────────────────────────────────────────────────

    @Test
    fun shouldRoundTripThePassphraseBesideTheMnemonic() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)

        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
        assertArrayEquals(passphrase.encodeToByteArray(), storage.retrievePassphraseUtf8(walletId))
        // It went through the Keystore, as the phrase did.
        assertTrue(keystore.encrypted.any { it.contentEquals(passphrase.encodeToByteArray()) })
    }

    @Test
    fun shouldAnswerNoPassphraseForAWalletStoredWithoutOne() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)

        assertNull(storage.retrievePassphraseUtf8(walletId))
        assertTrue(storage.listEntryNames().none { it.startsWith("passphrase") })
    }

    @Test
    fun shouldStoreAnEmptyPassphraseAsNone() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase = "")

        assertNull(storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldRemoveAStoredPassphraseWhenTheMnemonicIsStoredAgainWithoutOne() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)

        storage.storeMnemonic(walletId, mnemonic)

        assertNull(storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldDeleteThePassphraseWithTheMnemonic() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)

        storage.deleteMnemonic(walletId)

        assertTrue(storage.listEntryNames().none { it.startsWith("passphrase") })
        // A phrase stored again later is not paired with the deleted passphrase.
        storage.storeMnemonic(walletId, mnemonic)
        assertNull(storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldNotAnswerNoPassphraseForAWalletItHasNoMnemonicFor() {
        // Without the mnemonic there is nothing to say "no passphrase" about.
        assertThrows(IllegalStateException::class.java) {
            runBlocking { storage.retrievePassphraseUtf8(otherWalletId) }
        }
    }

    @Test
    fun shouldThrowWhenTheStoredPassphraseCannotBeDecrypted() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)
        keystore.failDecryptOf = passphrase.encodeToByteArray()

        assertThrows(GeneralSecurityException::class.java) {
            runBlocking { storage.retrievePassphraseUtf8(walletId) }
        }
        // The phrase alone still reads: only the passphrase failed.
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
    }

    // ── Held ─────────────────────────────────────────────────────────────

    @Test
    fun shouldReadAHeldPassphraseWithoutTheKeystore() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic, passphrase)

        assertArrayEquals(passphrase.encodeToByteArray(), storage.retrievePassphraseUtf8(walletId))
        assertArrayEquals(mnemonic.encodeToByteArray(), storage.retrieveMnemonicUtf8(walletId))
        assertEquals(0, keystore.calls)
    }

    @Test
    fun shouldAnswerOnlyTheHeldEntryForAHeldMnemonic() = runBlocking {
        // A stored wallet with a passphrase, then the same id held without
        // one: the held entry is the answer, so a held phrase is never paired
        // with a stored passphrase.
        storage.storeMnemonic(walletId, mnemonic, passphrase)
        storage.holdMnemonic(walletId, mnemonic)

        assertNull(storage.retrievePassphraseUtf8(walletId))

        // Once the held entry is forgotten the stored pair answers again.
        storage.forgetHeldMnemonic(walletId)
        assertArrayEquals(passphrase.encodeToByteArray(), storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldHandOutACopyOfAHeldPassphrase() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic, passphrase)

        storage.retrievePassphraseUtf8(walletId)!!.fill(0)

        assertArrayEquals(passphrase.encodeToByteArray(), storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldForgetTheHeldPassphraseWithTheHeldMnemonic() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)
        storage.holdMnemonic(walletId, mnemonic, passphrase)

        storage.forgetHeldMnemonic(walletId)

        assertNull(storage.retrievePassphraseUtf8(walletId))
    }

    // ── Unlock with a phrase and a passphrase ───────────────────────────

    @Test
    fun shouldShowTheCheckThePassphraseAndHoldItOnceTheCheckReturned() = runBlocking {
        var shown: ByteArray? = null

        holdMnemonicOnceVerified(storage, walletId, mnemonic, passphrase) { candidate ->
            assertFalse(storage.holdsMnemonic(walletId))
            val out = ByteArray(1024)
            val length = candidate.resolvePassphraseInto(walletId, out)
            shown = out.copyOf(length)
        }

        assertArrayEquals(passphrase.encodeToByteArray(), shown)
        assertArrayEquals(passphrase.encodeToByteArray(), storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldShowTheCheckNoPassphraseForAnUnlockWithoutOne() = runBlocking {
        holdMnemonicOnceVerified(storage, walletId, mnemonic) { candidate ->
            assertEquals(0, candidate.resolvePassphraseInto(walletId, ByteArray(1024)))
            // Another wallet's passphrase is a failed read, never "none".
            assertEquals(
                NativeMnemonicBridge.RESOLVE_OTHER,
                candidate.resolvePassphraseInto(otherWalletId, ByteArray(1024)),
            )
        }

        assertNull(storage.retrievePassphraseUtf8(walletId))
    }

    @Test
    fun shouldHoldNoPassphraseWhenTheCheckRefuses() = runBlocking {
        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                holdMnemonicOnceVerified(storage, walletId, mnemonic, passphrase) { error("refused") }
            }
        }

        assertFalse(storage.holdsMnemonic(walletId))
    }

    // ── Both secrets in one read ────────────────────────────────────────

    @Test
    fun shouldReadAStoredPhraseAndItsPassphraseTogether() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)

        val secrets = storage.retrieveSeedSecretsUtf8(walletId)!!

        assertArrayEquals(mnemonic.encodeToByteArray(), secrets.mnemonicUtf8)
        assertArrayEquals(passphrase.encodeToByteArray(), secrets.passphraseUtf8)
        secrets.wipe()
        assertTrue(secrets.mnemonicUtf8.all { it == 0.toByte() })
        assertTrue(secrets.passphraseUtf8!!.all { it == 0.toByte() })
    }

    @Test
    fun shouldReadNoPassphraseWithAPhraseStoredWithoutOne() = runBlocking {
        storage.storeMnemonic(walletId, mnemonic)

        val secrets = storage.retrieveSeedSecretsUtf8(walletId)!!

        assertArrayEquals(mnemonic.encodeToByteArray(), secrets.mnemonicUtf8)
        assertNull(secrets.passphraseUtf8)
    }

    @Test
    fun shouldReadNothingTogetherForAWalletWithNoMnemonic() = runBlocking {
        assertNull(storage.retrieveSeedSecretsUtf8(otherWalletId))
    }

    @Test
    fun shouldThrowFromTheTogetherReadWhenThePassphraseCannotBeDecrypted(): Unit = runBlocking {
        storage.storeMnemonic(walletId, mnemonic, passphrase)
        keystore.failDecryptOf = passphrase.encodeToByteArray()

        assertThrows(GeneralSecurityException::class.java) {
            runBlocking { storage.retrieveSeedSecretsUtf8(walletId) }
        }
    }

    @Test
    fun shouldReadAHeldPairTogetherAsCopiesTheLockDoesNotWipe() = runBlocking {
        storage.holdMnemonic(walletId, mnemonic, passphrase)

        val secrets = storage.retrieveSeedSecretsUtf8(walletId)!!
        storage.forgetHeldMnemonic(walletId)

        assertArrayEquals(mnemonic.encodeToByteArray(), secrets.mnemonicUtf8)
        assertArrayEquals(passphrase.encodeToByteArray(), secrets.passphraseUtf8)
        assertEquals(0, keystore.calls)
    }

    // ── Malformed text ──────────────────────────────────────────────────

    @Test
    fun shouldRefuseToStoreAPassphraseThatIsNotWellFormedUtf16() = runBlocking {
        assertThrows(IllegalArgumentException::class.java) {
            runBlocking { storage.storeMnemonic(walletId, mnemonic, UNPAIRED_SURROGATE) }
        }

        assertFalse(storage.hasMnemonic(walletId))
        assertEquals(0, keystore.calls)
    }

    @Test
    fun shouldRefuseToUnlockWithAPassphraseThatIsNotWellFormedUtf16() = runBlocking {
        var checked = false

        assertThrows(IllegalArgumentException::class.java) {
            runBlocking {
                holdMnemonicOnceVerified(storage, walletId, mnemonic, UNPAIRED_SURROGATE) { checked = true }
            }
        }

        assertFalse("nothing reached the check", checked)
        assertFalse(storage.holdsMnemonic(walletId))
    }

    @Test
    fun shouldRefuseAMalformedPassphraseAndConvertAWellFormedPair() {
        assertThrows(IllegalArgumentException::class.java) {
            strictSeedSecretsUtf8(mnemonic, UNPAIRED_SURROGATE)
        }
        // A well-formed pair converts as typed, an empty passphrase to none.
        val (phraseUtf8, passphraseUtf8) = strictSeedSecretsUtf8(mnemonic, "")
        assertArrayEquals(mnemonic.encodeToByteArray(), phraseUtf8)
        assertNull(passphraseUtf8)
    }

    // ── What the resolver answers ───────────────────────────────────────

    @Test
    fun shouldAnswerTheResolverWithTheLengthNoneOrAFailure() {
        val out = ByteArray(1024)

        assertEquals("no passphrase", 0, copyPassphraseInto(null, out))

        val bytes = passphrase.encodeToByteArray()
        assertEquals(bytes.size, copyPassphraseInto(bytes, out))
        assertArrayEquals(passphrase.encodeToByteArray(), out.copyOf(bytes.size))
        assertTrue("the bytes read are wiped", bytes.all { it == 0.toByte() })

        // An empty passphrase is never stored, so it is a failed read, not "none".
        assertEquals(NativeMnemonicBridge.RESOLVE_OTHER, copyPassphraseInto(ByteArray(0), out))

        val tooLong = ByteArray(out.size + 1) { 'a'.code.toByte() }
        assertEquals(NativeMnemonicBridge.RESOLVE_BUFFER_TOO_SMALL, copyPassphraseInto(tooLong, out))
        assertTrue(tooLong.all { it == 0.toByte() })
    }
}

/**
 * A Keystore with a reversible stand-in for the crypto that counts every call,
 * remembers what it encrypted, and fails the decrypt of [failDecryptOf].
 */
private class ReversibleKeystoreManager : KeystoreManager() {
    var calls = 0
    val encrypted = mutableListOf<ByteArray>()
    var failDecryptOf: ByteArray? = null

    override fun sampleDeviceLockState(): DeviceLockState =
        DeviceLockState(isDeviceLocked = false, isKeyguardLocked = false)

    override fun hasUnboundMasterKey(): Boolean = false

    override fun encrypt(plaintext: ByteArray, alias: String): EncryptedBlob {
        calls++
        encrypted += plaintext.copyOf()
        // Reversed so the stored ciphertext is not the plaintext.
        return EncryptedBlob(iv = byteArrayOf(1), ciphertext = plaintext.reversedArray())
    }

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        calls++
        val plain = blob.ciphertext.reversedArray()
        if (failDecryptOf?.contentEquals(plain) == true) {
            plain.fill(0)
            throw GeneralSecurityException("simulated decrypt failure")
        }
        return plain
    }
}
