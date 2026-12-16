package org.dashfoundation.example

import android.util.Log
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.security.SecureRandom
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Live testnet check of `DocumentTransactions.create(..., entropy)`: wallet-utils `txMetadata`
 * documents created by an identity of the app's own wallet, through the wallet-managed signer.
 *
 * Opt-in and writing to testnet, so it runs only with the instrumentation arguments
 * `testnet=true` and `ownerId=<64 hex chars>`, an identity with credits in the app's only
 * wallet. The device must be unlocked; each signature may ask for the device credential.
 *
 * It creates one document with omitted entropy, one with all-zero entropy, and two with the same
 * random entropy and the same encrypted properties. From protocol version 14 the identity-contract
 * nonce is part of the document id, so the second of those is expected to be a second document
 * with a different id; on an entropy-only network it would be refused as a duplicate.
 */
@RunWith(AndroidJUnit4::class)
class LiveDocumentCreateEntropyTest {

    private val walletUtilsContractId = byteArrayOf(
        92, 20, 14, 101, 92, 2, 101, 187.toByte(), 194.toByte(), 168.toByte(), 8, 113, 109,
        225.toByte(), 132.toByte(), 121, 133.toByte(), 19, 89, 24, 173.toByte(), 81,
        205.toByte(), 253.toByte(), 11, 118, 102, 75, 169.toByte(), 91, 163.toByte(), 124,
    )

    @Test
    fun shouldCreateTxMetadataWithCallerSuppliedEntropyOnTestnet() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue("needs -e testnet true", args.getString("testnet") == "true")
        val ownerHex = args.getString("ownerId").orEmpty()
        require(ownerHex.length == 64) { "pass -e ownerId <64 hex chars>" }
        val ownerId = ownerHex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

        ActivityScenario.launch(MainActivity::class.java).use {
            val app = InstrumentationRegistry.getInstrumentation()
                .targetContext.applicationContext as ExampleApplication
            runBlocking {
                val manager = withTimeout(120_000) {
                    app.container.walletManagerStore.activeManager.filterNotNull().first()
                }
                val wallet = withTimeout(120_000) {
                    manager.wallets.filter { it.isNotEmpty() }.first()
                }.values.single()

                val random = SecureRandom()
                val ciphertext = ByteArray(48).also(random::nextBytes)
                val properties = JSONObject()
                    .put("keyIndex", 0)
                    .put("encryptionKeyIndex", 0)
                    .put("encryptedMetadata", ciphertext.toHex())
                    .toString()

                suspend fun create(label: String, entropy: ByteArray?): Result<String> =
                    runCatching {
                        manager.documentTransactions.create(
                            walletHandle = wallet.handle,
                            ownerId = ownerId,
                            contractId = walletUtilsContractId,
                            documentType = "txMetadata",
                            propertiesJson = properties,
                            signerHandle = manager.signerHandle,
                            entropy = entropy,
                        )
                    }.map { JSONObject(it).getString("\$id") }
                        .also { result ->
                            Log.i(TAG, "$label entropy=${entropy?.toHex()} -> " +
                                (result.getOrNull() ?: describe(result.exceptionOrNull())))
                        }

                val omitted = create("omitted", null).getOrThrow()
                val zero = create("all-zero", ByteArray(32)).getOrThrow()
                val entropy = ByteArray(32).also(random::nextBytes)
                val first = create("first", entropy).getOrThrow()
                val second = create("second, same entropy", entropy)

                Log.i(TAG, "owner=$ownerHex ids omitted=$omitted zero=$zero first=$first " +
                    "second=${second.getOrNull() ?: describe(second.exceptionOrNull())}")
                assertEquals(4, setOf(omitted, zero, first, second.getOrThrow()).size)
                assertNotEquals(first, second.getOrThrow())
            }
        }
    }

    private fun describe(error: Throwable?): String = when (error) {
        is DashSdkError -> "${error::class.simpleName}(consensus=${error.consensusError?.code}): " +
            error.message
        else -> error.toString()
    }

    private fun ByteArray.toHex() = joinToString("") { "%02x".format(it) }

    private companion object {
        const val TAG = "LiveCreateEntropy"
    }
}
