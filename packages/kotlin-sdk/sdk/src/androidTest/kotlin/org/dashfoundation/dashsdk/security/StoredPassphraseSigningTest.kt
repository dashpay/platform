package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.GeneralSecurityException

/**
 * A wallet's stored BIP-39 passphrase on the production paths that read it:
 * the platform-address signer ([KeystoreSigner], through the dispatcher its
 * native callback uses) and the resolver ([MnemonicResolverAndPersister]).
 * The direct native calls are pinned by [MnemonicPassphraseFfiTest]; these
 * tests pin that the storage hands those calls the passphrase of the wallet
 * being signed for, read together with its phrase, and that a passphrase that
 * cannot be read signs nothing.
 */
@RunWith(AndroidJUnit4::class)
class StoredPassphraseSigningTest {

    private val walletId = ByteArray(32) { 0x3C }
    private val addressHash = ByteArray(20) { 0x21 }
    private val derivationPath = "m/9'/1'/17'/0'/0'/0"
    private val network = Network.TESTNET
    private val phrase =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"
    private val passphrase = "TREZOR"
    private val payload = "platform address payload".encodeToByteArray()

    private lateinit var database: DashDatabase
    private lateinit var keystore: ReversibleKeystoreManager
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        NativeLoader.ensureLoaded()
        database = DashDatabase.createInMemory(context)
        keystore = ReversibleKeystoreManager()
        storage = WalletStorage(context, keystore)
        storage.deleteAll()
        database.platformAddressDao().upsert(
            PlatformAddressEntity(
                address = "tdash1-passphrase-test",
                addressType = 0,
                addressHash = addressHash,
                accountIndex = 0,
                addressIndex = 0,
                derivationPath = derivationPath,
                balance = 0,
                walletId = walletId,
            ),
        )
    }

    @After
    fun tearDown() = runBlocking {
        storage.deleteAll()
        database.close()
    }

    /** The signature of [payload] at [derivationPath], from the phrase and [passphrase] directly. */
    private fun signDirectly(passphrase: String?): ByteArray =
        SignerNative.signWithMnemonicAndPathInto(
            phrase.encodeToByteArray(),
            passphrase?.encodeToByteArray(),
            derivationPath,
            network.ffiValue,
            payload,
        )!!

    private suspend fun signThroughSigner(): KeystoreSigner.SignCompletion =
        KeystoreSigner(
            storage = storage,
            network = network,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            signer.signWithStoredKeyForTesting(addressHash, PLATFORM_ADDRESS_KEY_TYPE, payload)
        }

    @Test
    fun shouldSignAPlatformAddressWithTheStoredPassphrase() = runBlocking {
        storage.storeMnemonic(walletId, phrase, passphrase)

        val signature = signThroughSigner().signature

        assertNotNull(signature)
        assertArrayEquals(signDirectly(passphrase), signature)
        assertFalse(signature!!.contentEquals(signDirectly(null)))
    }

    @Test
    fun shouldSignAPlatformAddressOfAWalletWithoutAPassphraseWithThePhraseAlone() = runBlocking {
        storage.storeMnemonic(walletId, phrase)

        assertArrayEquals(signDirectly(null), signThroughSigner().signature)
    }

    @Test
    fun shouldSignNothingWhenTheStoredPassphraseCannotBeRead() = runBlocking {
        storage.storeMnemonic(walletId, phrase, passphrase)
        keystore.failDecryptOf = passphrase.encodeToByteArray()

        val completion = signThroughSigner()

        assertNull("never the signature of the phrase alone", completion.signature)
        assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, completion.code)
    }

    @Test
    fun shouldSignWithTheNextWalletRowWhenTheFirstRowsSecretsCannotBeRead() = runBlocking {
        // Rows come back by wallet id, so this wallet's row is tried first.
        val unreadableWalletId = ByteArray(32) { 0x01 }
        database.platformAddressDao().upsert(
            PlatformAddressEntity(
                address = "tdash1-passphrase-test-unreadable",
                addressType = 0,
                addressHash = addressHash,
                accountIndex = 0,
                addressIndex = 0,
                derivationPath = derivationPath,
                balance = 0,
                walletId = unreadableWalletId,
            ),
        )
        storage.storeMnemonic(unreadableWalletId, phrase, "unreadable")
        keystore.failDecryptOf = "unreadable".encodeToByteArray()
        storage.storeMnemonic(walletId, phrase, passphrase)

        assertArrayEquals(signDirectly(passphrase), signThroughSigner().signature)
    }

    @Test
    fun shouldWipeAPassphraseKeptForACallbackThatNeverCame() {
        runBlocking { storage.storeMnemonic(walletId, phrase, passphrase) }
        MnemonicResolverAndPersister(storage).use { resolver ->
            val wiped = ByteArray(passphrase.encodeToByteArray().size)
            resolver.resolveMnemonicInto(walletId, ByteArray(1024))
            val discarded = resolver.keptPassphrases.single()
            assertArrayEquals(passphrase.encodeToByteArray(), discarded)

            // What the native side calls when the passphrase callback failed
            // before it reached the bridge.
            resolver.discardPendingPassphrase()
            assertEquals(0, resolver.keptPassphrases.size)
            assertArrayEquals(wiped, discarded)

            // Kept on another thread, wiped by close.
            val other = Thread { resolver.resolveMnemonicInto(walletId, ByteArray(1024)) }
            other.start()
            other.join()
            val closed = resolver.keptPassphrases.single()
            assertArrayEquals(passphrase.encodeToByteArray(), closed)
            resolver.close()
            assertEquals(0, resolver.keptPassphrases.size)
            assertArrayEquals(wiped, closed)
        }
    }

    @Test
    fun shouldResolveThePassphraseReadWithThePhraseAfterAHeldWalletIsLocked() {
        runBlocking { storage.holdMnemonic(walletId, phrase, passphrase) }
        MnemonicResolverAndPersister(storage).use { resolver ->
            val mnemonicOut = ByteArray(1024)
            val mnemonicLength = resolver.resolveMnemonicInto(walletId, mnemonicOut)
            assertEquals(phrase.encodeToByteArray().size, mnemonicLength)

            // Locked between the two callbacks of one derivation.
            storage.forgetHeldMnemonic(walletId)

            val passphraseOut = ByteArray(1024)
            val passphraseLength = resolver.resolvePassphraseInto(walletId, passphraseOut)
            assertArrayEquals(passphrase.encodeToByteArray(), passphraseOut.copyOf(passphraseLength))

            // The next derivation reads storage again, and the wallet is locked.
            assertEquals(NativeMnemonicBridge.RESOLVE_OTHER, resolver.resolvePassphraseInto(walletId, ByteArray(1024)))
        }
    }

    @Test
    fun shouldNotHandOneWalletsPassphraseToAnother() {
        val otherWalletId = ByteArray(32) { 0x4D }
        runBlocking {
            storage.storeMnemonic(walletId, phrase, passphrase)
            storage.storeMnemonic(otherWalletId, phrase)
        }
        MnemonicResolverAndPersister(storage).use { resolver ->
            resolver.resolveMnemonicInto(walletId, ByteArray(1024))

            // A passphrase callback for another wallet reads that wallet's own.
            assertEquals(0, resolver.resolvePassphraseInto(otherWalletId, ByteArray(1024)))
        }
    }

    private companion object {
        const val PLATFORM_ADDRESS_KEY_TYPE = 0xFF
    }
}

/**
 * A Keystore with a reversible stand-in for the crypto, so these tests need no
 * device-lock window, that fails the decrypt of [failDecryptOf].
 */
private class ReversibleKeystoreManager : KeystoreManager() {
    var failDecryptOf: ByteArray? = null

    override fun sampleDeviceLockState(): DeviceLockState =
        DeviceLockState(isDeviceLocked = false, isKeyguardLocked = false)

    override fun hasUnboundMasterKey(): Boolean = false

    override fun encrypt(plaintext: ByteArray, alias: String): EncryptedBlob =
        EncryptedBlob(iv = byteArrayOf(1), ciphertext = plaintext.reversedArray())

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        val plain = blob.ciphertext.reversedArray()
        if (failDecryptOf?.contentEquals(plain) == true) {
            plain.fill(0)
            throw GeneralSecurityException("simulated decrypt failure")
        }
        return plain
    }
}
