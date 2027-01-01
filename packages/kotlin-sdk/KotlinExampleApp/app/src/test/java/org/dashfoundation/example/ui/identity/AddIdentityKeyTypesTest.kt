package org.dashfoundation.example.ui.identity

import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The key types the add-key form offers, and the notice of a typed private key. */
class AddIdentityKeyTypesTest {

    @Test
    fun `should offer every type the wallet derives, and only to encrypt the types that sign nothing`() {
        // BLS is listed but cannot be added; the script and EdDSA hashes are not the wallet's.
        assertEquals(
            KeyType.entries.toSet() - setOf(KeyType.BIP13_SCRIPT_HASH, KeyType.EDDSA_25519_HASH160),
            (SIGNING_KEY_TYPES + ENCRYPTION_KEY_TYPES).toSet(),
        )
        assertEquals(setOf(KeyType.ECDSA_SECP256K1), SIGNING_KEY_TYPES.intersect(ENCRYPTION_KEY_TYPES.toSet()))
        assertEquals(KeyType.ECDSA_SECP256K1, SIGNING_KEY_TYPES.first())
    }

    @Test
    fun `should preset the one level at which Platform takes a lasting P-384 key`() {
        assertEquals(SecurityLevel.MEDIUM, presetLevel(KeyType.ECDSA_P384, SecurityLevel.HIGH))
        assertEquals(SecurityLevel.HIGH, presetLevel(KeyType.ML_DSA_65, SecurityLevel.HIGH))
    }

    @Test
    fun `should say which key a typed private key was stored for`() {
        assertFalse(importedKeyNotice(storedForKeyId = 3, shownKeyId = 3).isError)
        val other = importedKeyNotice(storedForKeyId = 5, shownKeyId = 3)
        assertFalse(other.isError)
        assertTrue(other.text.contains("stored for key #5"))
        val none = importedKeyNotice(storedForKeyId = null, shownKeyId = 3)
        assertTrue(none.isError)
        assertTrue(none.text.contains("Nothing was stored"))
    }
}
