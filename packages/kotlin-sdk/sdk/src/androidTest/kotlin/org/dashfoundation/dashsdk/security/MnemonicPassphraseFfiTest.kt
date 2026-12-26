package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.KeyWalletNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The BIP-39 passphrase (the "25th word") through JNI: the resolver's
 * passphrase callback (`dash_sdk_mnemonic_resolver_create_with_passphrase`)
 * and the platform-address signer's passphrase argument. Port of the resolver
 * half of Swift `MnemonicPassphraseTests`.
 *
 * The rule the bridge must not get wrong is the fail-closed one: a wallet
 * whose passphrase cannot be handed over derives nothing, never the keys of
 * the phrase alone. Which passphrases are valid is Rust's rule; these tests
 * pin that Kotlin hands the bytes over and reports Rust's answer.
 */
@RunWith(AndroidJUnit4::class)
class MnemonicPassphraseFfiTest {

    private val walletId = ByteArray(32) { 0x5A }
    private val network = Network.TESTNET.ffiValue
    private val phrase =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"
    private val passphrase = "TREZOR"
    private val ecdsaSecp256k1 = 0
    private val identityIndex = 3
    private val keyIndex = 2
    private val message = "passphrase signer".encodeToByteArray()

    /** What [Bridge.resolvePassphraseInto] answers. */
    private sealed interface Answer {
        /** The wallet has no passphrase: length 0. */
        data object None : Answer

        /** These bytes. */
        class Bytes(val utf8: ByteArray) : Answer

        /** A sentinel return: a read that failed. */
        class Code(val code: Int) : Answer
    }

    /** Resolves [phrase] for [walletId], and the passphrase as [answer] says. */
    private inner class Bridge(private val answer: Answer) : NativeMnemonicBridge() {
        var passphraseReads = 0
        var discards = 0

        override fun discardPendingPassphrase() {
            discards++
        }

        override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
            if (!walletId.contentEquals(this@MnemonicPassphraseFfiTest.walletId)) return RESOLVE_NOT_FOUND
            val bytes = phrase.encodeToByteArray()
            if (bytes.size > out.size) return RESOLVE_BUFFER_TOO_SMALL
            bytes.copyInto(out)
            return bytes.size
        }

        override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int {
            passphraseReads++
            return when (answer) {
                Answer.None -> 0
                is Answer.Code -> answer.code
                is Answer.Bytes -> if (answer.utf8.size > out.size) {
                    RESOLVE_BUFFER_TOO_SMALL
                } else {
                    answer.utf8.copyInto(out)
                    answer.utf8.size
                }
            }
        }
    }

    @Before
    fun setUp() {
        NativeLoader.ensureLoaded()
    }

    /** The private key and key data of the identity key at the test slot, derived through [bridge]. */
    private fun deriveThroughResolver(
        bridge: Bridge,
        walletId: ByteArray = this.walletId,
    ): Array<ByteArray> {
        val resolver = MnemonicNative.createResolver(bridge)
        try {
            return IdentityNative.deriveIdentityKeyOfTypeWithResolver(
                networkOrd = network,
                walletId = walletId,
                resolverHandle = resolver,
                keyType = ecdsaSecp256k1,
                identityIndex = identityIndex,
                keyIndex = keyIndex,
                expectedPublicKeyData = null,
            )
        } finally {
            MnemonicNative.destroyResolver(resolver)
        }
    }

    /** The signature of [message] by the key at the test slot, from the phrase and [passphrase] directly. */
    private fun signDirectly(passphrase: String?): ByteArray {
        val path = KeyWalletNative.identityKeyDerivationPath(network, ecdsaSecp256k1, identityIndex, keyIndex)
        val mnemonicUtf8 = phrase.encodeToByteArray()
        val passphraseUtf8 = passphrase?.encodeToByteArray()
        try {
            return SignerNative.signWithMnemonicAndPathInto(mnemonicUtf8, passphraseUtf8, path, network, message)!!
        } finally {
            mnemonicUtf8.fill(0)
            passphraseUtf8?.fill(0)
        }
    }

    /** The signature of [message] by the key [deriveThroughResolver] gave. */
    private fun signWith(key: Array<ByteArray>): ByteArray =
        SignerNative.signWithIdentityPrivateKey(ecdsaSecp256k1, key[1], key[0], network, message)!!

    @Test
    fun shouldDeriveTheKeyOfTheWalletWithItsPassphrase() {
        val bridge = Bridge(Answer.Bytes(passphrase.encodeToByteArray()))
        val withPassphrase = deriveThroughResolver(bridge)
        val phraseAlone = deriveThroughResolver(Bridge(Answer.None))

        assertEquals(1, bridge.passphraseReads)
        assertEquals("nothing is left to discard", 0, bridge.discards)
        assertFalse(
            "the passphrase gives another key",
            withPassphrase[1].contentEquals(phraseAlone[1]),
        )
        // The platform-address signer derives from its passphrase argument
        // the key the resolver derived: the same deterministic signature.
        assertArrayEquals(signWith(withPassphrase), signDirectly(passphrase))
        assertArrayEquals(signWith(phraseAlone), signDirectly(null))
        assertFalse(signDirectly(passphrase).contentEquals(signDirectly(null)))
    }

    @Test
    fun shouldDeriveTheKeyOfThePhraseAloneForAnEmptyPassphrase() {
        // An empty passphrase is no passphrase, for the signer as for the resolver.
        assertArrayEquals(signDirectly(null), signDirectly(""))
        assertArrayEquals(
            deriveThroughResolver(Bridge(Answer.None))[1],
            deriveThroughResolver(Bridge(Answer.Bytes(ByteArray(0))))[1],
        )
    }

    @Test
    fun shouldHandOverTheLongestPassphraseTheBufferHolds() {
        val longest = "a".repeat(1023)

        val key = deriveThroughResolver(Bridge(Answer.Bytes(longest.encodeToByteArray())))

        assertArrayEquals(signWith(key), signDirectly(longest))
    }

    @Test
    fun shouldDeriveNothingWhenThePassphraseCannotBeHandedOver() {
        // The native side ignores a discard it cannot call, so only the count
        // shows that it still finds the callback.
        val failedCallbacks = listOf(
            "a failed read" to Answer.Code(NativeMnemonicBridge.RESOLVE_OTHER),
            "not found" to Answer.Code(NativeMnemonicBridge.RESOLVE_NOT_FOUND),
            "too long for the buffer" to Answer.Bytes(ByteArray(1025) { 'a'.code.toByte() }),
        )
        // These reach Rust's buffer as handed over, and Rust refuses them. The
        // callback itself succeeded, so nothing is left to discard.
        val refusedByRust = listOf(
            "longer than any wallet's" to Answer.Bytes(ByteArray(1024) { 'a'.code.toByte() }),
            "a NUL byte" to Answer.Bytes("TRE\u0000ZOR".encodeToByteArray()),
            "not UTF-8" to Answer.Bytes(byteArrayOf(0xFF.toByte(), 0xFE.toByte())),
        )
        for ((cases, discards) in listOf(failedCallbacks to 1, refusedByRust to 0)) {
            for ((name, answer) in cases) {
                val bridge = Bridge(answer)
                assertThrows(name, DashSDKException::class.java) { deriveThroughResolver(bridge) }
                assertEquals(name, 1, bridge.passphraseReads)
                assertEquals(name, discards, bridge.discards)
            }
        }
    }

    @Test
    fun shouldDiscardWhatIsKeptWhenThePhraseCannotBeHandedOver() {
        val bridge = Bridge(Answer.None)

        assertThrows(DashSDKException::class.java) {
            deriveThroughResolver(bridge, walletId = ByteArray(32) { 0x5B })
        }

        assertEquals(0, bridge.passphraseReads)
        assertEquals(1, bridge.discards)
    }

    @Test
    fun shouldRefuseASignerPassphraseWithANul() {
        assertThrows(DashSDKException::class.java) { signDirectly("TRE\u0000ZOR") }
    }
}
