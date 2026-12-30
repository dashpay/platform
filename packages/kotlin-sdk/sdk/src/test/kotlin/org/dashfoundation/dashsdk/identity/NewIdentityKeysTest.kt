package org.dashfoundation.dashsdk.identity

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.TeardownGate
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
        /** The bounds kind byte: 0 none, 1 a contract, 2 a document type, 3 a contract group. */
        val boundsKind: Int = 0,
        val boundsId: ByteArray = ByteArray(32),
        val boundsDocumentType: ByteArray = ByteArray(0),
    )

    private fun blob(
        rows: List<Row>,
        count: Int = rows.size,
        trailing: ByteArray = ByteArray(0),
        fundingMinimumCredits: Long = POST_QUANTUM_MINIMUM_CREDITS,
        takesClassicalDashPayKeys: Int = 1,
    ): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            writeLong(fundingMinimumCredits)
            writeByte(takesClassicalDashPayKeys)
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
                writeByte(row.boundsKind)
                if (row.boundsKind != 0) write(row.boundsId)
                if (row.boundsKind == 2) {
                    writeShort(row.boundsDocumentType.size)
                    write(row.boundsDocumentType)
                }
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
            // Rust's minimum for exactly these keys, unchanged.
            assertEquals(POST_QUANTUM_MINIMUM_CREDITS, keys.fundingMinimumCredits)
            assertTrue(keys.takesClassicalDashPayKeys)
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

    /**
     * Version 16's six keys as Rust gives them: a composite master, an
     * ML_DSA_44 HIGH key, two ML_DSA_65 keys, and the two keys for key
     * exchanges bound to the key exchange contract's `keyExchange` type: an
     * ML_KEM_768_ECDH_P384 key and the ECDSA_P384 key that signs them.
     */
    private fun keyExchangeRows(): List<Row> = listOf(
        // keyType, purpose, securityLevel, public key size, private key size, bound
        listOf(11, 0, 0, 2001, 80, 0),
        listOf(12, 0, 2, 1312, 32, 0),
        listOf(5, 0, 1, 1952, 32, 0),
        listOf(5, 3, 1, 1952, 32, 0),
        listOf(13, 2, 3, 1233, 112, 2),
        listOf(10, 0, 3, 49, 48, 2),
    ).mapIndexed { keyId, spec ->
        val (keyType, purpose, level, publicSize, privateSize) = spec
        val bounds = spec[5]
        Row(
            keyId = keyId.toLong(),
            keyType = keyType,
            purpose = purpose,
            securityLevel = level,
            publicKey = ByteArray(publicSize) { (keyId + 1).toByte() },
            path = "m/9'/1'/5'/0'/$keyType'/7'/$keyId'".encodeToByteArray(),
            privateKey = ByteArray(privateSize) { (keyId + 0x40).toByte() },
            boundsKind = bounds,
            boundsId = ByteArray(32) { 0x4B },
            boundsDocumentType = "keyExchange".encodeToByteArray(),
        )
    }

    @Test
    fun `should decode version 16's six keys with their types, private key sizes and bounds`() {
        val rows = keyExchangeRows()
        NewIdentityKeySet.decode(identityIndex = 7, blob = blob(rows, takesClassicalDashPayKeys = 0)).use { keys ->
            assertEquals(6, keys.size)
            // Rust's answer, read as it comes: this network takes no pair.
            assertFalse(keys.takesClassicalDashPayKeys)
            assertEquals(
                listOf(
                    KeyType.ML_DSA_65_ECDSA_P384,
                    KeyType.ML_DSA_44,
                    KeyType.ML_DSA_65,
                    KeyType.ML_DSA_65,
                    KeyType.ML_KEM_768_ECDH_P384,
                    KeyType.ECDSA_P384,
                ),
                keys.keys.map { it.keyType },
            )
            assertEquals(listOf(80, 32, 32, 32, 112, 48), keys.keys.map { it.privateKey.size })
            val keyExchange = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x4B }, "keyExchange")
            // Rust's bounds reach the registration rows unchanged; nothing is stamped.
            assertEquals(
                listOf(null, null, null, null, keyExchange, keyExchange),
                keys.registrationRows().map { it.contractBounds },
            )
            assertEquals(
                listOf(
                    KeyPurpose.AUTHENTICATION to SecurityLevel.MASTER,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.HIGH,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.CRITICAL,
                    KeyPurpose.TRANSFER to SecurityLevel.CRITICAL,
                    KeyPurpose.DECRYPTION to SecurityLevel.MEDIUM,
                    KeyPurpose.AUTHENTICATION to SecurityLevel.MEDIUM,
                ),
                keys.registrationRows().map { it.purpose to it.securityLevel },
            )
            assertFalse(keys.toString().contains("privateKey"))
        }
    }

    @Test
    fun `should decode a contract bound and a contract group bound key`() {
        val base = postQuantumRows()
        val rows = listOf(
            base[0].copy(boundsKind = 1, boundsId = ByteArray(32) { 1 }),
            base[1].copy(boundsKind = 3, boundsId = ByteArray(32) { 3 }),
        )
        NewIdentityKeySet.decode(0, blob(rows)).use { keys ->
            assertEquals(
                listOf(
                    ContractBounds.SingleContract(ByteArray(32) { 1 }),
                    ContractBounds.ContractGroup(ByteArray(32) { 3 }),
                ),
                keys.keys.map { it.contractBounds },
            )
        }
    }

    @Test
    fun `should refuse a classical DashPay pair byte other than 0 or 1`() {
        assertRefused(blob(postQuantumRows(), takesClassicalDashPayKeys = 2))
    }

    @Test
    fun `should refuse the blob without its classical DashPay pair byte`() {
        // The layout before the pair byte: the count is read one byte late.
        val withByte = blob(postQuantumRows())
        assertRefused(withByte.copyOfRange(0, 8) + withByte.copyOfRange(9, withByte.size))
    }

    @Test
    fun `should refuse an unknown contract bounds kind and zero the keys already copied`() {
        assertRefused(blob(listOf(postQuantumRows()[0], postQuantumRows()[1].copy(boundsKind = 4))))
    }

    @Test
    fun `should refuse a contract bounds document type that is not UTF-8`() {
        assertRefused(
            blob(
                listOf(
                    keyExchangeRows()[4].copy(boundsDocumentType = byteArrayOf(0xC3.toByte(), 0x28)),
                ),
            ),
        )
    }

    @Test
    fun `should refuse a row cut inside its contract bounds`() {
        val full = blob(listOf(keyExchangeRows()[4]))
        // Cut inside the document type, the row's last field.
        assertRefused(full.copyOf(full.size - 3))
    }

    @Test
    fun `should refuse a row without its contract bounds byte`() {
        // The layout before rows carried bounds: the last row ends at its private key.
        val full = blob(postQuantumRows())
        assertRefused(full.copyOf(full.size - 1))
    }

    @Test
    fun `should decode the classical answer with its 33 byte keys`() {
        val rows = listOf(0 to 0, 0 to 1, 0 to 2, 3 to 1).mapIndexed { keyId, (purpose, level) ->
            Row(keyId.toLong(), 0, purpose, level, ByteArray(33) { 2 }, "m/0'".encodeToByteArray(), ByteArray(32) { 9 })
        }
        NewIdentityKeySet.decode(0, blob(rows, fundingMinimumCredits = CLASSICAL_MINIMUM_CREDITS)).use { keys ->
            assertEquals(List(4) { KeyType.ECDSA_SECP256K1 }, keys.keys.map { it.keyType })
            assertEquals(List(4) { 33 }, keys.keys.map { it.publicKey.size })
            assertEquals(CLASSICAL_MINIMUM_CREDITS, keys.fundingMinimumCredits)
        }
    }

    @Test
    fun `should refuse a funding minimum past Long MAX_VALUE and wipe the blob`() {
        // u64::MAX as Rust writes it: all bits set, -1 as a signed Long.
        assertRefused(blob(postQuantumRows(), fundingMinimumCredits = -1L))
    }

    @Test
    fun `should refuse a blob cut inside the funding minimum`() {
        assertRefused(blob(postQuantumRows()).copyOf(5))
    }

    @Test
    fun `should refuse the blob without its funding minimum`() {
        // The layout before the funding minimum led the blob: the count is
        // read as the minimum's high half and the rows no longer line up.
        val withMinimum = blob(postQuantumRows())
        assertRefused(withMinimum.copyOfRange(8, withMinimum.size))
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
            // The public key's u16 length, right after the 8-byte funding
            // minimum, the pair byte, the 4-byte count, the 4-byte key id and
            // the three role bytes: 0xFFFF.
            it[20] = 0xFF.toByte()
            it[21] = 0xFF.toByte()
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

    @Test
    fun `should forward the funding minimum call and return Rust's credits unchanged`() = runTest {
        val forwarded = mutableListOf<Pair<Long, Boolean>>()
        val registration = IdentityRegistration(
            newIdentityFundingMinimumNative = NewIdentityFundingMinimumNativeCall { wallet, includeDashpayKeys ->
                forwarded += wallet to includeDashpayKeys
                if (includeDashpayKeys) WITH_DASHPAY_MINIMUM_CREDITS else POST_QUANTUM_MINIMUM_CREDITS
            },
        )

        assertEquals(
            WITH_DASHPAY_MINIMUM_CREDITS,
            registration.newIdentityFundingMinimumCredits(walletHandle = 11, includeDashPayKeys = true),
        )
        assertEquals(
            POST_QUANTUM_MINIMUM_CREDITS,
            registration.newIdentityFundingMinimumCredits(walletHandle = 12, includeDashPayKeys = false),
        )
        assertEquals(listOf(11L to true, 12L to false), forwarded)
    }

    @Test
    fun `should forward the classical DashPay pair query and return Rust's answer unchanged`() = runTest {
        for (answer in listOf(true, false)) {
            val forwarded = mutableListOf<Long>()
            val registration = IdentityRegistration(
                newIdentityTakesClassicalDashPayKeysNative = NewIdentityTakesClassicalDashPayKeysNativeCall { wallet ->
                    forwarded += wallet
                    answer
                },
            )
            assertEquals(answer, registration.newIdentityTakesClassicalDashPayKeys(walletHandle = 11))
            assertEquals(listOf(11L), forwarded)
        }
    }

    @Test
    fun `should map the classical DashPay pair query's native error codes`() = runTest {
        val expected = mapOf(
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
            1081 to DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                newIdentityTakesClassicalDashPayKeysNative = NewIdentityTakesClassicalDashPayKeysNativeCall {
                    throw native
                },
            )
            val failure = runCatching { registration.newIdentityTakesClassicalDashPayKeys(1) }.exceptionOrNull()
            assertTrue("code $code: $failure", type.isInstance(failure))
            failure as DashSdkError
            assertEquals(code, failure.native?.code)
        }
    }

    @Test
    fun `should map the funding minimum's native error codes`() = runTest {
        val expected = mapOf(
            1098 to DashSdkError.PlatformWallet.NotFound::class.java,
            1006 to DashSdkError.PlatformWallet.WalletOperation::class.java,
            1075 to DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion::class.java,
            1081 to DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported::class.java,
        )
        for ((code, type) in expected) {
            val native = DashSDKException(code, "refused $code")
            val registration = IdentityRegistration(
                newIdentityFundingMinimumNative = NewIdentityFundingMinimumNativeCall { _, _ -> throw native },
            )
            val failure = runCatching { registration.newIdentityFundingMinimumCredits(1, true) }.exceptionOrNull()
            assertTrue("code $code: $failure", type.isInstance(failure))
            failure as DashSdkError
            assertEquals(code, failure.native?.code)
        }
    }

    @Test
    fun `should hand Rust the account and the amount and let it pick the inputs`() = runTest {
        var forwarded: List<Any>? = null
        val identityId = ByteArray(32) { 4 }
        val registration = IdentityRegistration(
            registerFromAddressesAutoNative = RegisterFromAddressesAutoNativeCall {
                    wallet, identityIndex, pubkeysBlob, signer, accountIndex, amountCredits ->
                forwarded = listOf(wallet, identityIndex, pubkeysBlob.toList(), signer, accountIndex, amountCredits)
                identityId
            },
        )
        val rows = NewIdentityKeySet.decode(2, blob(postQuantumRows())).use { it.registrationRows() }

        val registered = registration.registerFromAddressesAuto(
            walletHandle = 11,
            identityIndex = 2,
            keys = rows,
            signerHandle = 33,
            accountIndex = 1,
            amountCredits = 30_000_000L,
        )

        assertArrayEquals(identityId, registered)
        assertEquals(
            listOf(11L, 2, IdentityPubkeyCodec.encode(rows).toList(), 33L, 1, 30_000_000L),
            forwarded,
        )
    }

    @Test
    fun `should hand Rust the account and both signers to register from either address type`() = runTest {
        var forwarded: List<Any>? = null
        val identityId = ByteArray(32) { 4 }
        val registration = IdentityRegistration(
            registerFromAccountAddressesNative = RegisterFromAccountAddressesNativeCall {
                    wallet, identityIndex, pubkeysBlob, signer, resolver, account, amount, _ ->
                forwarded = listOf(wallet, identityIndex, pubkeysBlob.toList(), signer, resolver, account, amount)
                identityId
            },
            managerSignerHandle = { 33 },
            managerMnemonicResolverHandle = { 44 },
        )
        val rows = NewIdentityKeySet.decode(2, blob(postQuantumRows())).use { it.registrationRows() }

        val registered = registration.registerFromAccountAddresses(
            walletHandle = 11,
            identityIndex = 2,
            keys = rows,
            accountIndex = 1,
            amountCredits = 30_000_000L,
        )

        assertArrayEquals(identityId, registered)
        assertEquals(
            listOf(11L, 2, IdentityPubkeyCodec.encode(rows).toList(), 33L, 44L, 1, 30_000_000L),
            forwarded,
        )
    }

    @Test
    fun `should refuse a negative index or a non-positive amount before the registration call`() = runTest {
        var called = false
        val registration = IdentityRegistration(
            registerFromAddressesAutoNative = RegisterFromAddressesAutoNativeCall { _, _, _, _, _, _ ->
                called = true
                ByteArray(32)
            },
        )
        val rows = NewIdentityKeySet.decode(0, blob(postQuantumRows())).use { it.registrationRows() }
        for ((identityIndex, accountIndex, amountCredits) in listOf(
            Triple(-1, 0, 1L),
            Triple(0, -1, 1L),
            Triple(0, 0, 0L),
            Triple(0, 0, -5L),
        )) {
            val failure = runCatching {
                registration.registerFromAddressesAuto(1, identityIndex, rows, 2, accountIndex, amountCredits)
            }.exceptionOrNull()
            assertTrue("$failure", failure is IllegalArgumentException)
        }
        assertFalse(called)
    }

    @Test
    fun `should map a selection Rust refused before signing with its class`() = runTest {
        // ErrorNoSelectableInputs (14), marked as not sent.
        val native = DashSDKException(1014, "no selectable inputs", null, PaymentDelivery.NOT_SENT)
        val registration = IdentityRegistration(
            registerFromAddressesAutoNative = RegisterFromAddressesAutoNativeCall { _, _, _, _, _, _ -> throw native },
        )
        val rows = NewIdentityKeySet.decode(0, blob(postQuantumRows())).use { it.registrationRows() }
        val failure = runCatching { registration.registerFromAddressesAuto(1, 0, rows, 2, 0, 1L) }.exceptionOrNull()
        assertTrue("$failure", failure is DashSdkError.PlatformWallet.Generic)
        failure as DashSdkError.PlatformWallet.Generic
        assertEquals(14, failure.nativeCode)
        assertEquals(PaymentDelivery.NOT_SENT, failure.delivery)
    }

    /**
     * An address-funded registration that completed natively after its
     * caller was cancelled still hands the identity id back, gated or not,
     * so the caller can tell the identity exists and does not register
     * again with fresh inputs.
     */
    @Test
    fun `should give a cancelled caller the id of an identity the auto registration created`() = runBlocking {
        val rows = NewIdentityKeySet.decode(0, blob(postQuantumRows())).use { it.registrationRows() }
        val identityId = ByteArray(32) { 6 }
        for (gate in listOf(TeardownGate(), null)) {
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val received = CompletableDeferred<ByteArray>()
            val registration = IdentityRegistration(
                gate = gate,
                registerFromAddressesAutoNative = RegisterFromAddressesAutoNativeCall { _, _, _, _, _, _ ->
                    entered.countDown()
                    // The blocking JNI call does not observe cancellation; it
                    // completes only after the caller has been cancelled.
                    release.await()
                    identityId
                },
            )

            val op = launch(Dispatchers.Default) {
                received.complete(registration.registerFromAddressesAuto(1, 0, rows, 2, 0, 30_000_000L))
            }
            try {
                assertTrue("native registration never started", entered.await(5, TimeUnit.SECONDS))
            } finally {
                // Always release the simulated native call: a failed start
                // assertion would otherwise leave it blocked and hang runBlocking.
                op.cancel()
                release.countDown()
            }
            withTimeout(5_000) { op.join() }

            assertTrue(op.isCancelled)
            assertTrue("the created identity's id was dropped", received.isCompleted)
            assertArrayEquals(identityId, received.await())
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }

    private fun Row.copy(
        keyId: Long = this.keyId,
        keyType: Int = this.keyType,
        purpose: Int = this.purpose,
        securityLevel: Int = this.securityLevel,
        path: ByteArray = this.path,
        boundsKind: Int = this.boundsKind,
        boundsId: ByteArray = this.boundsId,
        boundsDocumentType: ByteArray = this.boundsDocumentType,
    ) = Row(
        keyId, keyType, purpose, securityLevel, publicKey.copyOf(), path, privateKey.copyOf(),
        boundsKind, boundsId, boundsDocumentType,
    )

    private companion object {
        /** Version 16's four ML_DSA_65 keys: 366,789 duffs once rounded up. */
        const val POST_QUANTUM_MINIMUM_CREDITS = 366_788_500L

        /** The same four keys and the DashPay pair: 434,954 duffs once rounded up. */
        const val WITH_DASHPAY_MINIMUM_CREDITS = 434_953_100L

        /** Version 15's classical four keys: 228,000 duffs. */
        const val CLASSICAL_MINIMUM_CREDITS = 228_000_000L
    }

    /** [encoded] is refused as malformed, and wiped. */
    private fun assertRefused(encoded: ByteArray) {
        val failure = runCatching { NewIdentityKeySet.decode(0, encoded) }.exceptionOrNull()
        assertTrue("expected a SerializationError, got $failure", failure is DashSdkError.SerializationError)
        assertTrue(encoded.all { it == 0.toByte() })
    }
}
