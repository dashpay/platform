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
 * [NewIdentityKeySet.decode] reads the blob `IdentityNative.newIdentityKeys`
 * returns strictly and owns the private keys it copies out, and
 * [IdentityRegistration.newIdentityKeys] marshals one native call: it
 * forwards its arguments, maps the native error codes like every other
 * registration call, and hands back Rust's rows unchanged.
 */
class NewIdentityKeysTest {

    /** One row of the blob, written as the JNI export writes it. */
    private class Row(
        val keyId: Long,
        val keyType: Int,
        val purpose: Int,
        val securityLevel: Int,
        val publicKey: ByteArray,
        val path: ByteArray,
        val privateKey: ByteArray,
    )

    private fun blob(rows: List<Row>, count: Int = rows.size, trailing: ByteArray = ByteArray(0)): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            writeInt(count)
            for (row in rows) {
                writeInt(row.keyId.toInt())
                writeByte(row.keyType)
                writeByte(row.purpose)
                writeByte(row.securityLevel)
                writeShort(row.publicKey.size)
                write(row.publicKey)
                writeShort(row.path.size)
                write(row.path)
                writeShort(row.privateKey.size)
                write(row.privateKey)
            }
            write(trailing)
        }
        return out.toByteArray()
    }

    /** The post-quantum answer: four ML_DSA_65 keys, in Rust's order of roles. */
    private fun postQuantumRows(): List<Row> = listOf(
        0 to 0, // AUTHENTICATION MASTER
        0 to 2, // AUTHENTICATION HIGH
        0 to 1, // AUTHENTICATION CRITICAL
        3 to 1, // TRANSFER CRITICAL
    ).mapIndexed { keyId, (purpose, securityLevel) ->
        Row(
            keyId = keyId.toLong(),
            keyType = 5,
            purpose = purpose,
            securityLevel = securityLevel,
            publicKey = ByteArray(1952) { (keyId + 1).toByte() },
            path = "m/9'/1'/5'/0'/5'/7'/$keyId'".encodeToByteArray(),
            privateKey = ByteArray(32) { (keyId + 0x40).toByte() },
        )
    }

    @Test
    fun `should decode Rust's rows with their 1952 byte keys as they come`() {
        val rows = postQuantumRows()
        val encoded = blob(rows)

        NewIdentityKeySet.decode(identityIndex = 7, blob = encoded).use { keys ->
            assertEquals(7, keys.identityIndex)
            assertEquals(4, keys.size)
            for ((index, key) in keys.keys.withIndex()) {
                val row = rows[index]
                assertEquals(index, key.keyId)
                assertEquals(KeyType.ML_DSA_65, key.keyType)
                assertEquals(row.purpose, key.purpose.ffiValue)
                assertEquals(row.securityLevel, key.securityLevel.ffiValue)
                assertEquals(1952, key.publicKey.size)
                assertArrayEquals(row.publicKey, key.publicKey)
                assertEquals(String(row.path), key.derivationPath)
                assertArrayEquals(row.privateKey, key.privateKey)
                assertEquals(row.publicKey.joinToString("") { "%02x".format(it) }, key.publicKeyHex)
            }
            // The roles are Rust's, in Rust's order: nothing is stamped.
            assertEquals(
                listOf(
                    KeyPurpose.AUTHENTICATION to SecurityLevel.MASTER,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.HIGH,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.CRITICAL,
                    KeyPurpose.TRANSFER to SecurityLevel.CRITICAL,
                ),
                keys.registrationRows().map { it.purpose to it.securityLevel },
            )
            keys.registrationRows().forEachIndexed { index, row ->
                assertEquals(index, row.keyId)
                assertEquals(KeyType.ML_DSA_65, row.keyType)
                assertArrayEquals(rows[index].publicKey, row.pubkeyBytes)
                assertEquals(null, row.contractBounds)
            }
        }
        // The blob carried the private keys: it is wiped once decoded.
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should decode the classical answer with its 33 byte keys`() {
        val rows = listOf(0 to 0, 0 to 1, 0 to 2, 3 to 1).mapIndexed { keyId, (purpose, level) ->
            Row(keyId.toLong(), 0, purpose, level, ByteArray(33) { 2 }, "m/0'".encodeToByteArray(), ByteArray(32) { 9 })
        }
        NewIdentityKeySet.decode(0, blob(rows)).use { keys ->
            assertEquals(List(4) { KeyType.ECDSA_SECP256K1 }, keys.keys.map { it.keyType })
            assertEquals(List(4) { 33 }, keys.keys.map { it.publicKey.size })
        }
    }

    @Test
    fun `should zero every private key when the set closes`() {
        val keys = NewIdentityKeySet.decode(1, blob(postQuantumRows()))
        val privateKeys = keys.keys.map { it.privateKey }
        assertTrue(privateKeys.all { key -> key.any { it != 0.toByte() } })

        keys.close()

        assertTrue(privateKeys.all { key -> key.all { it == 0.toByte() } })
        // Closing again changes nothing.
        keys.close()
        assertFalse(keys.toString().contains("privateKey"))
    }

    @Test
    fun `should refuse a truncated blob and wipe it`() {
        val full = blob(postQuantumRows())
        // Cut inside the last row's private key, after three rows were copied
        // out (the decoder zeroes their private keys as it refuses).
        val truncated = full.copyOf(full.size - 5)
        assertRefused(truncated)
    }

    @Test
    fun `should refuse a count past the rows`() {
        assertRefused(blob(postQuantumRows(), count = 5))
    }

    @Test
    fun `should refuse trailing bytes`() {
        val encoded = blob(postQuantumRows(), trailing = byteArrayOf(0))
        assertRefused(encoded)
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should refuse a length past the bytes left`() {
        val row = postQuantumRows().first()
        val encoded = blob(listOf(row)).also {
            // The public key's u16 length, right after the 4-byte count, the
            // 4-byte key id and the three role bytes: 0xFFFF.
            it[11] = 0xFF.toByte()
            it[12] = 0xFF.toByte()
        }
        assertRefused(encoded)
    }

    @Test
    fun `should refuse an unknown key type purpose or security level byte`() {
        for (unknown in listOf(
            postQuantumRows().first().copy(keyType = 200),
            postQuantumRows().first().copy(purpose = 7),
            postQuantumRows().first().copy(securityLevel = 4),
        )) {
            assertRefused(blob(listOf(postQuantumRows()[1], unknown)))
        }
    }

    @Test
    fun `should refuse a key id that does not fit an Int`() {
        assertRefused(blob(listOf(postQuantumRows().first().copy(keyId = 0x8000_0000L))))
    }

    @Test
    fun `should refuse a derivation path that is not UTF-8`() {
        assertRefused(blob(listOf(postQuantumRows().first().copy(path = byteArrayOf(0xC3.toByte(), 0x28)))))
    }

    @Test
    fun `should forward the call and return Rust's rows`() = runTest {
        var forwarded: Triple<Long, Long, Int>? = null
        val registration = IdentityRegistration(
            newIdentityKeysNative = NewIdentityKeysNativeCall { wallet, resolver, index ->
                forwarded = Triple(wallet, resolver, index)
                blob(postQuantumRows())
            },
        )

        registration.newIdentityKeys(walletHandle = 11, mnemonicResolverHandle = 22, identityIndex = 3).use { keys ->
            assertEquals(Triple(11L, 22L, 3), forwarded)
            assertEquals(3, keys.identityIndex)
            assertEquals(4, keys.size)
            assertEquals(listOf(0, 1, 2, 3), keys.keys.map { it.keyId })
        }
    }

    @Test
    fun `should refuse a negative identity index before the native call`() = runTest {
        var called = false
        val registration = IdentityRegistration(
            newIdentityKeysNative = NewIdentityKeysNativeCall { _, _, _ ->
                called = true
                ByteArray(4)
            },
        )
        val failure = runCatching { registration.newIdentityKeys(1, 2, -1) }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
        assertFalse(called)
    }

    @Test
    fun `should map the native error codes like the registration calls`() = runTest {
        val expected = mapOf(
            1003 to DashSdkError.PlatformWallet.Generic::class.java,
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
            1081 to DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported::class.java,
            1099 to DashSdkError.PlatformWallet.Generic::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                newIdentityKeysNative = NewIdentityKeysNativeCall { _, _, _ -> throw native },
            )
            val failure = runCatching { registration.newIdentityKeys(1, 2, 0) }.exceptionOrNull()
            assertTrue("code $code: $failure", type.isInstance(failure))
            failure as DashSdkError
            assertEquals(code, failure.native?.code)
        }
    }

    @Test
    fun `should zero the blob when it does not decode`() = runTest {
        val encoded = blob(postQuantumRows(), trailing = byteArrayOf(1, 2))
        val registration = IdentityRegistration(
            newIdentityKeysNative = NewIdentityKeysNativeCall { _, _, _ -> encoded },
        )
        val failure = runCatching { registration.newIdentityKeys(1, 2, 0) }.exceptionOrNull()
        assertTrue(failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }

    private fun Row.copy(
        keyId: Long = this.keyId,
        keyType: Int = this.keyType,
        purpose: Int = this.purpose,
        securityLevel: Int = this.securityLevel,
        path: ByteArray = this.path,
    ) = Row(keyId, keyType, purpose, securityLevel, publicKey.copyOf(), path, privateKey.copyOf())

    /** [encoded] is refused as malformed, and wiped. */
    private fun assertRefused(encoded: ByteArray) {
        val failure = runCatching { NewIdentityKeySet.decode(0, encoded) }.exceptionOrNull()
        assertTrue("expected a SerializationError, got $failure", failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }
}
