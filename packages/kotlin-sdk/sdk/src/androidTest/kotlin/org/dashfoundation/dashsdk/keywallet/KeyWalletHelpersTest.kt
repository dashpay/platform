package org.dashfoundation.dashsdk.keywallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.KeyType
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.text.Normalizer

/**
 * The stateless KeyWallet helpers end to end through JNI, pinned to the
 * values Swift's `NonEnglishMnemonicTests`, `MnemonicPassphraseTests` and
 * `IdentityKeyBreadcrumbTests` pin, so the two SDKs give one phrase the same
 * wallet id and address. Offline: nothing connects.
 */
@RunWith(AndroidJUnit4::class)
class KeyWalletHelpersTest {

    private val english =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"

    // Entropy 000102…0f in the official French list, which publishes its
    // accented words decomposed. Normalize explicitly: a source file keeps
    // whichever form its editor saved.
    private val french = Normalizer.normalize(
        "abaisser agréable inductif agréable éligible achat bolide boucle amateur exister dérober bloquer",
        Normalizer.Form.NFKD,
    )
    private val frenchNfc = Normalizer.normalize(french, Normalizer.Form.NFC)

    private val gibberish = "definitely not a bip39 phrase at all zz"

    @Test
    fun shouldKeepTheTwoFrenchFixturesDistinctEncodings() {
        assertNotEquals(french.toByteArray().toList(), frenchNfc.toByteArray().toList())
    }

    @Test
    fun shouldValidatePhrasesInAnyLanguageAndRefuseOthers() {
        assertTrue(Mnemonic.validate(english))
        assertTrue(Mnemonic.validate(french))
        assertTrue(Mnemonic.validate(frenchNfc))
        assertFalse(Mnemonic.validate(gibberish))
        assertFalse(Mnemonic.validate(english + "\u0000"))
    }

    @Test
    fun shouldGiveThePinnedWalletIds() {
        val vectors = listOf(
            Triple(french, Network.MAINNET, "446a4d98c6937d73ceb088f6800fddf4b8404734d7bb1946a130eb48aac02830"),
            Triple(french, Network.TESTNET, "b9dc02956dd9e3e65169d38b02cdd5a38d492f5171aab1420590297bfc4d382e"),
            Triple(english, Network.MAINNET, "0b91f36de2613a410303e8309b4f92a150738ae018695d2030b33e64ccea7b2e"),
            Triple(english, Network.TESTNET, "0c9776ef403f2da80ef4cb3884a96d591805934effc0e014eadd2bb98a94ea6c"),
        )
        for ((phrase, network, id) in vectors) {
            assertEquals("$network", id, Mnemonic.walletId(phrase, network).toHex())
        }
        val mainnet = Mnemonic.walletId(french, Network.MAINNET).toHex()
        assertEquals(mainnet, Mnemonic.walletId(frenchNfc, Network.MAINNET).toHex())
        assertNotEquals(mainnet, Mnemonic.walletId(french, Network.DEVNET).toHex())
    }

    @Test
    fun shouldGiveThePhraseAlonesIdForANullOrEmptyPassphraseOnly() {
        val plain = Mnemonic.walletId(english, Network.TESTNET).toHex()
        assertEquals(plain, Mnemonic.walletId(english, null, Network.TESTNET).toHex())
        assertEquals(plain, Mnemonic.walletId(english, "", Network.TESTNET).toHex())
        val trezor = Mnemonic.walletId(english, "TREZOR", Network.TESTNET)
        assertEquals(32, trezor.size)
        assertNotEquals(plain, trezor.toHex())
    }

    @Test
    fun shouldGiveThePinnedFirstReceiveAddresses() {
        assertEquals("XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5", Mnemonic.firstReceiveAddress(english, Network.MAINNET))
        assertEquals("XvdJKc1Qf9QWHfHTp8rpiNZ3ZWLGcFnoqV", Mnemonic.firstReceiveAddress(french, Network.MAINNET))
        assertEquals("yiz7bBUGQUJ4cTfUWqwwPq7g8XTc7ynEEw", Mnemonic.firstReceiveAddress(french, Network.TESTNET))
    }

    @Test
    fun shouldRefuseAPhraseInNoWordlistOrHoldingANul() {
        val nulPhrase = english + "\u0000junk"
        for ((name, call) in listOf<Pair<String, () -> Any>>(
            "walletId gibberish" to { Mnemonic.walletId(gibberish, Network.MAINNET) },
            "walletId NUL" to { Mnemonic.walletId(nulPhrase, Network.MAINNET) },
            "passphrase NUL" to { Mnemonic.walletId(english, "a\u0000b", Network.MAINNET) },
            "address gibberish" to { Mnemonic.firstReceiveAddress(gibberish, Network.MAINNET) },
            "address NUL" to { Mnemonic.firstReceiveAddress(nulPhrase, Network.MAINNET) },
        )) {
            val error = runCatching { call() }.exceptionOrNull()
            assertTrue("$name throws a DashSdkError, got $error", error is DashSdkError)
        }
    }

    @Test
    fun shouldValidateAddressesForTheirNetworkOnly() {
        val mainnet = Mnemonic.firstReceiveAddress(english, Network.MAINNET)
        assertTrue(Address.validate(mainnet, Network.MAINNET))
        assertFalse(Address.validate(mainnet, Network.TESTNET))
        assertFalse(Address.validate(mainnet + "\u0000junk", Network.MAINNET))
        assertFalse(Address.validate("", Network.MAINNET))
    }

    @Test
    fun shouldGiveIdentityPathsAndRefuseAnIndexOfTwoToThe31() {
        assertEquals(
            "m/9'/5'/5'/0'/0'/0'/0'",
            KeyDerivation.identityAuthenticationPath(Network.MAINNET, identityIndex = 0, keyIndex = 0),
        )
        assertEquals(
            KeyDerivation.identityAuthenticationPath(Network.TESTNET, identityIndex = 3, keyIndex = 1),
            KeyDerivation.identityKeyDerivationPath(Network.TESTNET, KeyType.ECDSA_SECP256K1, 3, 1),
        )
        assertEquals(
            "m/9'/1'/5'/0'/5'/3'/0'",
            KeyDerivation.identityKeyDerivationPath(Network.TESTNET, KeyType.ML_DSA_65, 3, 0),
        )
        val tooLarge = runCatching {
            KeyDerivation.identityAuthenticationPath(Network.MAINNET, identityIndex = 1 shl 31, keyIndex = 0)
        }.exceptionOrNull()
        assertTrue("index 2^31 is refused, got $tooLarge", tooLarge is DashSdkError)
        val bls = runCatching {
            KeyDerivation.identityKeyDerivationPath(Network.TESTNET, KeyType.BLS12_381, 0, 0)
        }.exceptionOrNull()
        assertTrue("BLS is not derived by the wallet, got $bls", bls is DashSdkError)
    }

    @Test
    fun shouldGiveEveryWordListAndCleanUpPhrases() {
        for (language in Mnemonic.Language.entries) {
            assertEquals("$language", 2048, Mnemonic.wordList(language).size)
        }
        assertEquals("abandon", Mnemonic.wordList(Mnemonic.Language.ENGLISH).first())
        assertEquals("abandon about", Mnemonic.normalizePhrase("Abandon   ABOUT"))
        val withNul = "abandon\u0000about"
        assertEquals(withNul, Mnemonic.normalizePhrase(withNul))
        assertEquals(withNul, Mnemonic.cleanupPhrase(withNul))
        // A whole emoji reaches Rust; half of one is handed back unchanged.
        assertEquals("abandon about \uD83D\uDE00", Mnemonic.normalizePhrase("Abandon About \uD83D\uDE00"))
        // JNI hands it back: at either end, in a word, or with the halves reversed.
        for (halfEmoji in listOf(
            "abandon about \uD83D",
            "\uDE00 abandon about",
            "abandon \uD83Dx about",
            "abandon \uDE00\uD83D about",
        )) {
            assertEquals(halfEmoji, Mnemonic.normalizePhrase(halfEmoji))
            assertEquals(halfEmoji, Mnemonic.cleanupPhrase(halfEmoji))
            assertFalse(Mnemonic.validate(halfEmoji))
        }
        assertEquals(english, Mnemonic.cleanupPhrase(english))
    }

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
}
