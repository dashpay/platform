package org.dashfoundation.dashsdk.identity

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [NewIdentityKeySet.decodeProvisioned] reads the blob
 * `IdentityNative.provisionNewIdentity` returns (the slot the wallet picked,
 * whether the classical DashPay pair is among the rows, then the rows of
 * `IdentityNative.newIdentityKeys`) strictly and owns the private keys it
 * copies out, and [IdentityRegistration.provisionNewIdentity] marshals one
 * native call: it forwards its arguments, maps the native error codes, and
 * hands back the slot and Rust's rows unchanged.
 */
class ProvisionNewIdentityTest {

    /** One row, as the JNI export writes it; [documentType] binds it to a contract's type. */
    private class Row(
        val keyId: Int,
        val keyType: Int,
        val purpose: Int,
        val securityLevel: Int,
        val publicKey: ByteArray,
        val privateKey: ByteArray,
        val documentType: String? = null,
    )

    private fun blob(
        rows: List<Row>,
        identityIndex: Int = 3,
        includesClassicalDashPayKeys: Int = 1,
        takesClassicalDashPayKeys: Int = 1,
        fundingMinimumCredits: Long = WITH_DASHPAY_MINIMUM_CREDITS,
        trailing: ByteArray = ByteArray(0),
    ): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            writeInt(identityIndex)
            writeByte(includesClassicalDashPayKeys)
            writeLong(fundingMinimumCredits)
            writeByte(takesClassicalDashPayKeys)
            writeInt(rows.size)
            for (row in rows) {
                writeInt(row.keyId)
                writeByte(row.keyType)
                writeByte(row.purpose)
                writeByte(row.securityLevel)
                writeShort(row.publicKey.size)
                write(row.publicKey)
                val path = "m/9'/1'/5'/0'/${row.keyType}'/$identityIndex'/${row.keyId}'".encodeToByteArray()
                writeShort(path.size)
                write(path)
                writeShort(row.privateKey.size)
                write(row.privateKey)
                val documentType = row.documentType
                if (documentType == null) {
                    writeByte(0)
                } else {
                    writeByte(2)
                    write(DASHPAY_CONTRACT_ID)
                    val name = documentType.encodeToByteArray()
                    writeShort(name.size)
                    write(name)
                }
            }
            write(trailing)
        }
        return out.toByteArray()
    }

    /**
     * Rust's answer before protocol version 16 with the pair asked for: the
     * four classical keys, then the DashPay ENCRYPTION and DECRYPTION keys
     * bound to `contactRequest`.
     */
    private fun withPairRows(): List<Row> = listOf(
        0 to 0, // AUTHENTICATION MASTER
        0 to 1, // AUTHENTICATION CRITICAL
        0 to 2, // AUTHENTICATION HIGH
        3 to 1, // TRANSFER CRITICAL
        1 to 3, // ENCRYPTION MEDIUM
        2 to 3, // DECRYPTION MEDIUM
    ).mapIndexed { keyId, (purpose, level) ->
        Row(
            keyId = keyId,
            keyType = 0,
            purpose = purpose,
            securityLevel = level,
            publicKey = ByteArray(33) { (keyId + 2).toByte() },
            privateKey = ByteArray(32) { (keyId + 0x40).toByte() },
            documentType = if (keyId >= 4) "contactRequest" else null,
        )
    }

    @Test
    fun `should decode the slot the wallet picked and the rows with the pair as they come`() {
        val rows = withPairRows()
        val encoded = blob(rows, identityIndex = 7)

        NewIdentityKeySet.decodeProvisioned(encoded).use { keys ->
            assertEquals(7, keys.identityIndex)
            assertTrue(keys.includesClassicalDashPayKeys)
            assertTrue(keys.takesClassicalDashPayKeys)
            assertEquals(WITH_DASHPAY_MINIMUM_CREDITS, keys.fundingMinimumCredits)
            assertEquals(listOf(0, 1, 2, 3, 4, 5), keys.keys.map { it.keyId })
            for ((index, key) in keys.keys.withIndex()) {
                assertArrayEquals(rows[index].publicKey, key.publicKey)
                assertArrayEquals(rows[index].privateKey, key.privateKey)
                assertEquals("m/9'/1'/5'/0'/0'/7'/$index'", key.derivationPath)
            }
            val contactRequest = ContractBounds.SingleContractDocumentType(DASHPAY_CONTRACT_ID, "contactRequest")
            // Rust's rows reach the registration unchanged, the pair's bounds included.
            assertEquals(
                listOf(null, null, null, null, contactRequest, contactRequest),
                keys.registrationRows().map { it.contractBounds },
            )
            assertEquals(
                listOf(KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION),
                keys.registrationRows().drop(4).map { it.purpose },
            )
            assertFalse(keys.toString().contains("privateKey"))
        }
        // The blob carried the private keys: it is wiped once decoded.
        assertTrue(encoded.all { it == 0.toByte() })
    }

    @Test
    fun `should decode a set without the pair where the network takes none`() {
        val rows = withPairRows().take(4)
        NewIdentityKeySet.decodeProvisioned(
            blob(rows, identityIndex = 0, includesClassicalDashPayKeys = 0, takesClassicalDashPayKeys = 0),
        ).use { keys ->
            assertEquals(0, keys.identityIndex)
            assertFalse(keys.includesClassicalDashPayKeys)
            assertFalse(keys.takesClassicalDashPayKeys)
            assertEquals(4, keys.size)
        }
    }

    @Test
    fun `should leave includesClassicalDashPayKeys false for a set built without it`() {
        val keys = NewIdentityKeySet(
            identityIndex = 0,
            keys = emptyList(),
            fundingMinimumCredits = 0,
            takesClassicalDashPayKeys = true,
        )
        assertFalse(keys.includesClassicalDashPayKeys)
    }

    @Test
    fun `should refuse a pair included byte other than 0 or 1`() {
        assertRefused(blob(withPairRows(), includesClassicalDashPayKeys = 2))
    }

    @Test
    fun `should refuse a slot that does not fit an Int`() {
        assertRefused(blob(withPairRows(), identityIndex = Int.MIN_VALUE))
    }

    @Test
    fun `should refuse the blob of newIdentityKeys without the header`() {
        // The layout without the slot and the pair byte: the funding minimum
        // is read as the header and the rows no longer line up.
        val full = blob(withPairRows())
        assertRefused(full.copyOfRange(5, full.size))
    }

    @Test
    fun `should refuse trailing bytes and wipe the blob`() {
        assertRefused(blob(withPairRows(), trailing = byteArrayOf(0)))
    }

    @Test
    fun `should forward the call and return the slot and Rust's rows`() = runTest {
        val forwarded = mutableListOf<Triple<Long, Long, Boolean>>()
        val registration = IdentityRegistration(
            provisionNewIdentityNative = ProvisionNewIdentityNativeCall { wallet, resolver, withPair ->
                forwarded += Triple(wallet, resolver, withPair)
                if (withPair) {
                    blob(withPairRows(), identityIndex = 4)
                } else {
                    blob(withPairRows().take(4), identityIndex = 5, includesClassicalDashPayKeys = 0)
                }
            },
        )

        registration.provisionNewIdentity(
            walletHandle = 11,
            mnemonicResolverHandle = 22,
            withClassicalDashPayKeys = true,
        ).use { keys ->
            assertEquals(4, keys.identityIndex)
            assertTrue(keys.includesClassicalDashPayKeys)
            assertEquals(6, keys.size)
        }
        registration.provisionNewIdentity(11, 22, withClassicalDashPayKeys = false).use { keys ->
            assertEquals(5, keys.identityIndex)
            assertFalse(keys.includesClassicalDashPayKeys)
            assertEquals(4, keys.size)
        }
        assertEquals(listOf(Triple(11L, 22L, true), Triple(11L, 22L, false)), forwarded)
    }

    @Test
    fun `should map the native error codes like the key call`() = runTest {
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
                provisionNewIdentityNative = ProvisionNewIdentityNativeCall { _, _, _ -> throw native },
            )
            val failure = runCatching { registration.provisionNewIdentity(1, 2, true) }.exceptionOrNull()
            assertTrue("code $code: $failure", type.isInstance(failure))
            failure as DashSdkError
            assertEquals(code, failure.native?.code)
        }
    }

    @Test
    fun `should zero the blob when it does not decode`() = runTest {
        val encoded = blob(withPairRows(), trailing = byteArrayOf(1, 2))
        val registration = IdentityRegistration(
            provisionNewIdentityNative = ProvisionNewIdentityNativeCall { _, _, _ -> encoded },
        )
        val failure = runCatching { registration.provisionNewIdentity(1, 2, true) }.exceptionOrNull()
        assertTrue(failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }

    /**
     * A provisioning that completed natively after its caller was cancelled
     * never reaches the caller, so the caller cannot register at its slot or
     * give it back: the wrapper gives it back, gated or not.
     */
    @Test
    fun `should give the slot back when a cancelled caller never received it`() = runBlocking {
        for (gate in listOf(TeardownGate(), null)) {
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val released = CopyOnWriteArrayList<Pair<Long, Int>>()
            val registration = IdentityRegistration(
                gate = gate,
                provisionNewIdentityNative = ProvisionNewIdentityNativeCall { _, _, _ ->
                    entered.countDown()
                    // The blocking JNI call does not observe cancellation; it
                    // completes only after the caller has been cancelled.
                    release.await()
                    blob(withPairRows(), identityIndex = 6)
                },
                releaseProvisionedIdentitySlotNative = ReleaseProvisionedIdentitySlotNativeCall { wallet, index ->
                    released += wallet to index
                    true
                },
            )

            var received: NewIdentityKeySet? = null
            val op = launch(Dispatchers.Default) {
                received = registration.provisionNewIdentity(11, 22, withClassicalDashPayKeys = true)
            }
            try {
                assertTrue("native provisioning never started", entered.await(5, TimeUnit.SECONDS))
            } finally {
                // Always release the simulated native call, so a failed start
                // assertion cannot hang runBlocking.
                op.cancel()
                release.countDown()
            }
            withTimeout(5_000) { op.join() }

            assertTrue(op.isCancelled)
            assertEquals(null, received)
            assertEquals(listOf(11L to 6), released.toList())
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }

    @Test
    fun `should give no slot back when the caller received the set`() = runTest {
        val released = mutableListOf<Int>()
        val registration = IdentityRegistration(
            provisionNewIdentityNative = ProvisionNewIdentityNativeCall { _, _, _ -> blob(withPairRows()) },
            releaseProvisionedIdentitySlotNative = ReleaseProvisionedIdentitySlotNativeCall { _, index ->
                released += index
                true
            },
        )
        registration.provisionNewIdentity(1, 2, true).close()
        assertTrue(released.isEmpty())
    }

    @Test
    fun `should forward a slot release and return Rust's answer unchanged`() = runTest {
        for (answer in listOf(true, false)) {
            val forwarded = mutableListOf<Pair<Long, Int>>()
            val registration = IdentityRegistration(
                releaseProvisionedIdentitySlotNative = ReleaseProvisionedIdentitySlotNativeCall { wallet, index ->
                    forwarded += wallet to index
                    answer
                },
            )
            assertEquals(answer, registration.releaseProvisionedIdentitySlot(walletHandle = 11, identityIndex = 4))
            assertEquals(listOf(11L to 4), forwarded)
        }
    }

    @Test
    fun `should refuse a negative slot before the release reaches Rust`() = runTest {
        var called = false
        val registration = IdentityRegistration(
            releaseProvisionedIdentitySlotNative = ReleaseProvisionedIdentitySlotNativeCall { _, _ ->
                called = true
                true
            },
        )
        val failure = runCatching { registration.releaseProvisionedIdentitySlot(1, -1) }.exceptionOrNull()
        assertTrue(failure is IllegalArgumentException)
        assertFalse(called)
    }

    @Test
    fun `should map the slot release's native error codes`() = runTest {
        val expected = mapOf(
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                releaseProvisionedIdentitySlotNative = ReleaseProvisionedIdentitySlotNativeCall { _, _ -> throw native },
            )
            val failure = runCatching { registration.releaseProvisionedIdentitySlot(1, 0) }.exceptionOrNull()
            assertTrue("code $code: $failure", type.isInstance(failure))
            failure as DashSdkError
            assertEquals(code, failure.native?.code)
        }
    }

    private fun assertRefused(encoded: ByteArray) {
        val failure = runCatching { NewIdentityKeySet.decodeProvisioned(encoded) }.exceptionOrNull()
        assertTrue("expected a SerializationError, got $failure", failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }

    private companion object {
        /** A funding minimum for the six keys, the pair's included; Rust's figure is opaque here. */
        const val WITH_DASHPAY_MINIMUM_CREDITS = 434_953_100L

        val DASHPAY_CONTRACT_ID: ByteArray = RegistrationKeys.DASHPAY_CONTRACT_ID
    }
}
