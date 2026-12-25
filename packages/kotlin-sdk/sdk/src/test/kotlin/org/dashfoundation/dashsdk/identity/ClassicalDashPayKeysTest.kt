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
 * [ClassicalDashPayKeySet.decode] reads the blob
 * `IdentityNative.classicalDashPayKeys` returns (the layout and the strictness
 * [KeyExchangeKeysTest] covers in full) and owns the private keys it copies
 * out, and [IdentityRegistration.classicalDashPayKeys] and
 * [IdentityRegistration.identityNeedsClassicalDashPayKeys] each marshal one
 * native call.
 */
class ClassicalDashPayKeysTest {

    private val identityId = ByteArray(32) { 7 }
    private val dashPayContractId = ByteArray(32) { 0x2D }

    /**
     * The blob Rust gives for an identity created at protocol version 16: the
     * ENCRYPTION key at key id 6 and the DECRYPTION key at 7, both secp256k1
     * and bound to `contactRequest`.
     */
    private fun blob(
        rows: Int = 2,
        fundingMinimumCredits: Long = 0,
        trailing: ByteArray = ByteArray(0),
    ): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            writeLong(fundingMinimumCredits)
            writeByte(0)
            writeInt(rows)
            for ((keyId, purpose) in listOf(6 to 1, 7 to 2).take(rows)) {
                writeInt(keyId)
                writeByte(0)
                writeByte(purpose)
                writeByte(3)
                writeShort(33)
                write(ByteArray(33) { keyId.toByte() })
                val path = "m/9'/1'/5'/0'/0'/0'/$keyId'".encodeToByteArray()
                writeShort(path.size)
                write(path)
                writeShort(32)
                write(ByteArray(32) { (keyId + 0x40).toByte() })
                writeByte(2)
                write(dashPayContractId)
                val documentType = "contactRequest".encodeToByteArray()
                writeShort(documentType.size)
                write(documentType)
            }
            write(trailing)
        }
        return out.toByteArray()
    }

    @Test
    fun `should decode the classical keys an identity lacks with their roles, private keys and bounds`() {
        val encoded = blob()
        ClassicalDashPayKeySet.decode(encoded).use { keys ->
            assertFalse(keys.isEmpty)
            assertEquals(listOf(6, 7), keys.keys.map { it.keyId })
            assertEquals(listOf(32, 32), keys.keys.map { it.privateKey.size })
            val contactRequest = ContractBounds.SingleContractDocumentType(dashPayContractId, "contactRequest")
            val rows = keys.identityUpdateRows()
            assertEquals(listOf(KeyType.ECDSA_SECP256K1, KeyType.ECDSA_SECP256K1), rows.map { it.keyType })
            assertEquals(
                listOf(
                    KeyPurpose.ENCRYPTION to SecurityLevel.MEDIUM,
                    KeyPurpose.DECRYPTION to SecurityLevel.MEDIUM,
                ),
                rows.map { it.purpose to it.securityLevel },
            )
            assertEquals(listOf(contactRequest, contactRequest), rows.map { it.contractBounds })
            assertArrayEquals(ByteArray(33) { 6 }, rows[0].pubkeyBytes)
            assertTrue(keys.toString().startsWith("ClassicalDashPayKeySet("))
            assertFalse(keys.toString().contains("privateKey"))
        }
        // The blob carried the private keys: it is wiped once decoded.
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should decode no rows as an identity that needs no classical key`() {
        ClassicalDashPayKeySet.decode(blob(rows = 0)).use { keys -> assertTrue(keys.isEmpty) }
    }

    @Test
    fun `should zero every private key when the classical set closes`() {
        val keys = ClassicalDashPayKeySet.decode(blob())
        val privateKeys = keys.keys.map { it.privateKey }
        assertTrue(privateKeys.none { key -> key.all { it == 0.toByte() } })
        keys.close()
        assertTrue(privateKeys.all { key -> key.all { it == 0.toByte() } })
    }

    @Test
    fun `should refuse and wipe a blob with a funding minimum or trailing bytes`() {
        for (encoded in listOf(blob(fundingMinimumCredits = 1), blob(trailing = byteArrayOf(0)))) {
            val failure = runCatching { ClassicalDashPayKeySet.decode(encoded) }.exceptionOrNull()
            assertTrue("$failure", failure is DashSdkError.SerializationError)
            assertTrue("$failure", failure?.message.orEmpty().contains("classical DashPay keys"))
            assertTrue(encoded.all { it == 0.toByte() })
        }
    }

    @Test
    fun `should forward the classical key call and return Rust's keys`() = runTest {
        var forwarded: Triple<Long, Long, List<Byte>>? = null
        val registration = IdentityRegistration(
            classicalDashPayKeysNative = AddedIdentityKeysNativeCall { wallet, resolver, id ->
                forwarded = Triple(wallet, resolver, id.toList())
                blob()
            },
        )

        registration.classicalDashPayKeys(walletHandle = 11, mnemonicResolverHandle = 22, identityId = identityId)
            .use { keys -> assertEquals(listOf(6, 7), keys.keys.map { it.keyId }) }
        assertEquals(Triple(11L, 22L, identityId.toList()), forwarded)
    }

    @Test
    fun `should forward the classical needs check and return Rust's answer unchanged`() = runTest {
        for (answer in listOf(true, false)) {
            var forwarded: Pair<Long, List<Byte>>? = null
            val registration = IdentityRegistration(
                identityNeedsClassicalDashPayKeysNative = IdentityNeedsKeysNativeCall { wallet, id ->
                    forwarded = wallet to id.toList()
                    answer
                },
            )
            assertEquals(answer, registration.identityNeedsClassicalDashPayKeys(11, identityId))
            assertEquals(11L to identityId.toList(), forwarded)
        }
    }

    @Test
    fun `should map both classical calls' native error codes`() = runTest {
        val expected = mapOf(
            1007 to DashSdkError.NotFound::class.java,
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
            1119 to DashSdkError.PlatformWallet.Generic::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                classicalDashPayKeysNative = AddedIdentityKeysNativeCall { _, _, _ -> throw native },
                identityNeedsClassicalDashPayKeysNative = IdentityNeedsKeysNativeCall { _, _ -> throw native },
            )
            for (failure in listOf(
                runCatching { registration.classicalDashPayKeys(1, 2, identityId) }.exceptionOrNull(),
                runCatching { registration.identityNeedsClassicalDashPayKeys(1, identityId) }.exceptionOrNull(),
            )) {
                assertTrue("code $code: $failure", type.isInstance(failure))
                assertEquals(code, (failure as DashSdkError).native?.code)
                if (failure is DashSdkError.PlatformWallet.Generic) assertEquals(119, failure.nativeCode)
            }
        }
    }
}
