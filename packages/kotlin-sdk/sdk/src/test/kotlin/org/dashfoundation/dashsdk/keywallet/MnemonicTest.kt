package org.dashfoundation.dashsdk.keywallet

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * Host-JVM tests of the phrases [Mnemonic.normalizePhrase] and
 * [Mnemonic.cleanupPhrase] hand back without calling Rust. Every input here
 * returns before the native library is loaded; the device test
 * `KeyWalletHelpersTest` covers the phrases Rust does read.
 */
class MnemonicTest {

    @Test
    fun `should hand back a phrase holding U+0000 unchanged`() {
        val withNul = "abandon\u0000about"
        assertEquals(withNul, Mnemonic.normalizePhrase(withNul))
        assertEquals(withNul, Mnemonic.cleanupPhrase(withNul))
    }

    @Test
    fun `should hand back a phrase holding an unpaired surrogate unchanged`() {
        // A paste cut in the middle of an emoji leaves one half of its pair.
        val emoji = "😀"
        for (phrase in listOf(
            "abandon about " + emoji[0],
            emoji[1] + " abandon about",
            "abandon " + emoji[0] + "x about",
            "abandon " + emoji[1] + emoji[0] + " about",
        )) {
            assertEquals(phrase, Mnemonic.normalizePhrase(phrase))
            assertEquals(phrase, Mnemonic.cleanupPhrase(phrase))
        }
    }
}
