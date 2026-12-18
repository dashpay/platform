package org.dashfoundation.dashsdk.identity

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [KeyExchangeKeySet.decode] reads the blob `IdentityNative.keyExchangeKeys`
 * returns (the `newIdentityKeys` layout, its header 0 and 0) strictly and owns
 * the private keys it copies out, and [IdentityRegistration.keyExchangeKeys]
 * and [IdentityRegistration.identityNeedsKeyExchangeKeys] each marshal one
 * native call: they forward their arguments, map the native error codes, and
 * hand back Rust's answer unchanged.
 */
class KeyExchangeKeysTest {

    private val identityId = ByteArray(32) { 7 }
    private val keyExchangeContractId = ByteArray(32) { 0x4B }

    /**
     * The blob Rust gives for an identity lacking both keys, at key ids 6 and
     * 7: the ML-KEM hybrid recipient key first, then the composite signing
     * key, both bound to `keyExchange`.
     */
    private fun blob(
        rows: Int = 2,
        fundingMinimumCredits: Long = 0,
        takesClassicalDashPayKeys: Int = 0,
        trailing: ByteArray = ByteArray(0),
    ): ByteArray {
        val keys = listOf(
            listOf(6, 13, 2, 3, 1233, 112),
            listOf(7, 11, 0, 2, 2001, 80),
        ).take(rows)
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            writeLong(fundingMinimumCredits)
            writeByte(takesClassicalDashPayKeys)
            writeInt(keys.size)
            for ((keyId, keyType, purpose, level, publicSize, privateSize) in keys) {
                writeInt(keyId)
                writeByte(keyType)
                writeByte(purpose)
                writeByte(level)
                writeShort(publicSize)
                write(ByteArray(publicSize) { keyId.toByte() })
                val path = "m/9'/1'/5'/0'/$keyType'/0'/$keyId'".encodeToByteArray()
                writeShort(path.size)
                write(path)
                writeShort(privateSize)
                write(ByteArray(privateSize) { (keyId + 0x40).toByte() })
                writeByte(2)
                write(keyExchangeContractId)
                val documentType = "keyExchange".encodeToByteArray()
                writeShort(documentType.size)
                write(documentType)
            }
            write(trailing)
        }
        return out.toByteArray()
    }

    private operator fun <T> List<T>.component6(): T = this[5]

    @Test
    fun `should decode the keys an identity lacks with their roles, private keys and bounds`() {
        val encoded = blob()
        KeyExchangeKeySet.decode(encoded).use { keys ->
            assertFalse(keys.isEmpty)
            assertEquals(listOf(6, 7), keys.keys.map { it.keyId })
            assertEquals(
                listOf(KeyType.ML_KEM_768_ECDH_P384, KeyType.ML_DSA_65_ECDSA_P384),
                keys.keys.map { it.keyType },
            )
            assertEquals(listOf(112, 80), keys.keys.map { it.privateKey.size })
            val keyExchange = ContractBounds.SingleContractDocumentType(keyExchangeContractId, "keyExchange")
            val rows = keys.identityUpdateRows()
            assertEquals(
                listOf(
                    KeyPurpose.DECRYPTION to SecurityLevel.MEDIUM,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.HIGH,
                ),
                rows.map { it.purpose to it.securityLevel },
            )
            assertEquals(listOf(keyExchange, keyExchange), rows.map { it.contractBounds })
            assertArrayEquals(ByteArray(1233) { 6 }, rows[0].pubkeyBytes)
            assertFalse(keys.toString().contains("privateKey"))
        }
        // The blob carried the private keys: it is wiped once decoded.
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should decode no rows as an identity that needs no key`() {
        KeyExchangeKeySet.decode(blob(rows = 0)).use { keys ->
            assertTrue(keys.isEmpty)
            assertTrue(keys.identityUpdateRows().isEmpty())
        }
    }

    @Test
    fun `should zero every private key when the set closes`() {
        val keys = KeyExchangeKeySet.decode(blob())
        val privateKeys = keys.keys.map { it.privateKey }
        keys.close()
        assertTrue(privateKeys.all { key -> key.all { it == 0.toByte() } })
        keys.close()
    }

    @Test
    fun `should refuse a header other than 0 and 0 and zero the keys`() {
        for (encoded in listOf(blob(fundingMinimumCredits = 1), blob(takesClassicalDashPayKeys = 1))) {
            assertRefused(encoded)
        }
    }

    @Test
    fun `should refuse trailing bytes and a truncated blob`() {
        assertRefused(blob(trailing = byteArrayOf(0)))
        val full = blob()
        assertRefused(full.copyOf(full.size - 4))
    }

    @Test
    fun `should forward the key call and return Rust's keys`() = runTest {
        var forwarded: Triple<Long, Long, List<Byte>>? = null
        val registration = IdentityRegistration(
            keyExchangeKeysNative = KeyExchangeKeysNativeCall { wallet, resolver, id ->
                forwarded = Triple(wallet, resolver, id.toList())
                blob()
            },
        )

        registration.keyExchangeKeys(walletHandle = 11, mnemonicResolverHandle = 22, identityId = identityId)
            .use { keys -> assertEquals(listOf(6, 7), keys.keys.map { it.keyId }) }
        assertEquals(Triple(11L, 22L, identityId.toList()), forwarded)
    }

    @Test
    fun `should zero the key blob when it does not decode`() = runTest {
        val encoded = blob(trailing = byteArrayOf(1))
        val registration = IdentityRegistration(
            keyExchangeKeysNative = KeyExchangeKeysNativeCall { _, _, _ -> encoded },
        )
        val failure = runCatching { registration.keyExchangeKeys(1, 2, identityId) }.exceptionOrNull()
        assertTrue("$failure", failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should forward the needs check and return Rust's answer unchanged`() = runTest {
        for (answer in listOf(true, false)) {
            var forwarded: Pair<Long, List<Byte>>? = null
            val registration = IdentityRegistration(
                identityNeedsKeyExchangeKeysNative = IdentityNeedsKeyExchangeKeysNativeCall { wallet, id ->
                    forwarded = wallet to id.toList()
                    answer
                },
            )
            assertEquals(answer, registration.identityNeedsKeyExchangeKeys(walletHandle = 11, identityId = identityId))
            assertEquals(11L to identityId.toList(), forwarded)
        }
    }

    @Test
    fun `should map both calls' native error codes`() = runTest {
        val expected = mapOf(
            1007 to DashSdkError.NotFound::class.java,
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1075 to DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                keyExchangeKeysNative = KeyExchangeKeysNativeCall { _, _, _ -> throw native },
                identityNeedsKeyExchangeKeysNative = IdentityNeedsKeyExchangeKeysNativeCall { _, _ -> throw native },
            )
            for (failure in listOf(
                runCatching { registration.keyExchangeKeys(1, 2, identityId) }.exceptionOrNull(),
                runCatching { registration.identityNeedsKeyExchangeKeys(1, identityId) }.exceptionOrNull(),
            )) {
                assertTrue("code $code: $failure", type.isInstance(failure))
                failure as DashSdkError
                assertEquals(code, failure.native?.code)
            }
        }
    }

    /** [encoded] is refused as malformed, and wiped. */
    private fun assertRefused(encoded: ByteArray) {
        val failure = runCatching { KeyExchangeKeySet.decode(encoded) }.exceptionOrNull()
        assertTrue("expected a SerializationError, got $failure", failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }
}
