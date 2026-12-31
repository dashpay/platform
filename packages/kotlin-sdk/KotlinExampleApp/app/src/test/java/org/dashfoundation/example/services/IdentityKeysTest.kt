package org.dashfoundation.example.services

import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Pure-logic coverage for the key-management helpers behind
 * `AddIdentityKeyScreen` / `KeyDetailScreen`:
 * DPP-name normalization for the two Room encodings (stringified rawValue
 * vs enum name) and the add-key slot / validation rules of
 * [IdentityKeyAdditionFlow].
 */
class IdentityKeysTest {

    @Test
    fun normalizesNumericAndNameEncodings() {
        assertEquals("AUTHENTICATION", IdentityKeys.purposeName("0"))
        assertEquals("AUTHENTICATION", IdentityKeys.purposeName("authentication"))
        assertEquals("TRANSFER", IdentityKeys.purposeName("3"))
        assertEquals("MASTER", IdentityKeys.securityLevelName("0"))
        assertEquals("HIGH", IdentityKeys.securityLevelName("high"))
        assertEquals("ECDSA_HASH160", IdentityKeys.keyTypeName("2"))
        // Unknown values pass through upper-cased rather than crashing.
        assertEquals("MYSTERY", IdentityKeys.purposeName("mystery"))
    }

    @Test
    fun `should show key purpose, security level and type by name as Swift does`() {
        // The QA row "Key #0 · 0" / "0 · 0" read raw Room values.
        assertEquals("Authentication", IdentityKeys.purposeLabel("0"))
        assertEquals("Transfer", IdentityKeys.purposeLabel("TRANSFER"))
        assertEquals("Master", IdentityKeys.securityLevelLabel("0"))
        assertEquals("Medium", IdentityKeys.securityLevelLabel("medium"))
        assertEquals("ECDSA secp256k1", IdentityKeys.keyTypeLabel("0"))
        assertEquals("BLS12-381", IdentityKeys.keyTypeLabel("1"))
        // Unknown values keep the raw value with what it is.
        assertEquals("Purpose 9", IdentityKeys.purposeLabel("9"))
        assertEquals("Level 7", IdentityKeys.securityLevelLabel("7"))
        assertEquals("Type mystery", IdentityKeys.keyTypeLabel("mystery"))
    }

    @Test
    fun `should name the post-quantum key types by their rs-dpp numbers`() {
        assertEquals("ML_DSA_65", IdentityKeys.keyTypeName("5"))
        assertEquals("ML_KEM_768", IdentityKeys.keyTypeName("6"))
        assertEquals("ML_KEM_1024", IdentityKeys.keyTypeName("7"))
        assertEquals("SLH_DSA_SHA2_128S", IdentityKeys.keyTypeName("8"))
        assertEquals("ML-DSA-65", IdentityKeys.keyTypeLabel("5"))
        assertEquals("ML-KEM-768", IdentityKeys.keyTypeLabel("6"))
        assertEquals("ML-KEM-1024", IdentityKeys.keyTypeLabel("ml_kem_1024"))
        assertEquals(6, KeyType.ML_KEM_768.ffiValue)
        assertEquals(7, KeyType.ML_KEM_1024.ffiValue)
        assertEquals("SLH-DSA-SHA2-128s", IdentityKeys.keyTypeLabel("8"))
        assertEquals("SLH-DSA-SHA2-128s", IdentityKeys.keyTypeLabel("slh_dsa_sha2_128s"))
        assertEquals(8, KeyType.SLH_DSA_SHA2_128S.ffiValue)
        assertEquals("ML_DSA_65_HASH256", IdentityKeys.keyTypeName("9"))
        assertEquals("ML-DSA-65 Hash256", IdentityKeys.keyTypeLabel("9"))
        assertEquals("ML-DSA-65 Hash256", IdentityKeys.keyTypeLabel("ml_dsa_65_hash256"))
        assertEquals(9, KeyType.ML_DSA_65_HASH256.ffiValue)
    }

    @Test
    fun `should name the ECDSA P-384 key type by its rs-dpp number`() {
        assertEquals("ECDSA_P384", IdentityKeys.keyTypeName("10"))
        assertEquals("ECDSA P-384", IdentityKeys.keyTypeLabel("10"))
        assertEquals("ECDSA P-384", IdentityKeys.keyTypeLabel("ecdsa_p384"))
        assertEquals(10, KeyType.ECDSA_P384.ffiValue)
    }

    @Test
    fun `should name the ML-DSA-65 ECDSA P-384 key type by its rs-dpp number`() {
        assertEquals("ML_DSA_65_ECDSA_P384", IdentityKeys.keyTypeName("11"))
        assertEquals("ML-DSA-65 ECDSA P-384", IdentityKeys.keyTypeLabel("11"))
        assertEquals("ML-DSA-65 ECDSA P-384", IdentityKeys.keyTypeLabel("ml_dsa_65_ecdsa_p384"))
        assertEquals(11, KeyType.ML_DSA_65_ECDSA_P384.ffiValue)
    }

    @Test
    fun `should name the ML-DSA-44 key type by its rs-dpp number`() {
        assertEquals("ML_DSA_44", IdentityKeys.keyTypeName("12"))
        assertEquals("ML-DSA-44", IdentityKeys.keyTypeLabel("12"))
        assertEquals("ML-DSA-44", IdentityKeys.keyTypeLabel("ml_dsa_44"))
        assertEquals(12, KeyType.ML_DSA_44.ffiValue)
        assertEquals(KeyType.ML_DSA_44, KeyType.entries.single { it.ffiValue == 12 })
    }

    @Test
    fun `should name the ML-KEM-768 ECDH P-384 key type by its rs-dpp number`() {
        assertEquals("ML_KEM_768_ECDH_P384", IdentityKeys.keyTypeName("13"))
        assertEquals("ML-KEM-768 ECDH P-384", IdentityKeys.keyTypeLabel("13"))
        assertEquals("ML-KEM-768 ECDH P-384", IdentityKeys.keyTypeLabel("ml_kem_768_ecdh_p384"))
        assertEquals(13, KeyType.ML_KEM_768_ECDH_P384.ffiValue)
        assertEquals(KeyType.ML_KEM_768_ECDH_P384, KeyType.entries.single { it.ffiValue == 13 })
    }

    @Test
    fun `should name the ML-DSA-65 ECDSA P-384 Hash256 key type by its rs-dpp number`() {
        val hashed = KeyType.ML_DSA_65_ECDSA_P384_HASH256
        assertEquals("ML_DSA_65_ECDSA_P384_HASH256", IdentityKeys.keyTypeName("14"))
        assertEquals("ML-DSA-65 ECDSA P-384 Hash256", IdentityKeys.keyTypeLabel("14"))
        assertEquals(
            "ML-DSA-65 ECDSA P-384 Hash256",
            IdentityKeys.keyTypeLabel("ml_dsa_65_ecdsa_p384_hash256"),
        )
        assertEquals(14, hashed.ffiValue)
        assertEquals(hashed, KeyType.entries.single { it.ffiValue == 14 })
        // The next number names no key type yet.
        assertEquals("Type 15", IdentityKeys.keyTypeLabel("15"))
    }

    @Test
    fun securityLevelRankOrdersMasterStrongest() {
        assertEquals(0, IdentityKeys.securityLevelRank("MASTER"))
        assertEquals(1, IdentityKeys.securityLevelRank("1"))
        assertEquals(3, IdentityKeys.securityLevelRank("medium"))
    }

    @Test
    fun nextKeyIdExtendsPastHighestEverUsed() {
        assertEquals(1, IdentityKeyAdditionFlow.nextKeyId(emptyList()))
        // Non-recyclable: a disabled key's hole (id 1) is never reused.
        assertEquals(6, IdentityKeyAdditionFlow.nextKeyId(listOf(0, 2, 5)))
    }

    @Test
    fun keySpecValidationMirrorsDriveRules() {
        assertNotNull(
            IdentityKeyAdditionFlow.validationError(
                IdentityKeyAdditionFlow.KeySpec(
                    KeyType.BLS12_381, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH,
                ),
            ),
        )
        // Encryption without bounds is refused; authentication needs none.
        assertNotNull(
            IdentityKeyAdditionFlow.validationError(
                IdentityKeyAdditionFlow.KeySpec(
                    KeyType.ECDSA_SECP256K1, KeyPurpose.ENCRYPTION, SecurityLevel.MEDIUM,
                ),
            ),
        )
        assertNull(
            IdentityKeyAdditionFlow.validationError(
                IdentityKeyAdditionFlow.KeySpec(
                    KeyType.ECDSA_SECP256K1, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH,
                ),
            ),
        )
    }
}
