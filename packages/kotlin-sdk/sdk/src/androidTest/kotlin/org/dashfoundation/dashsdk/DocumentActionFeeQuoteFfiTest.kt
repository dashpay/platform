package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.batch.BatchJson
import org.dashfoundation.dashsdk.documents.AgreedFeeMultiplier
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement
import org.dashfoundation.dashsdk.documents.DocumentActionFeeQuote
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Round trips of `QueriesNative.documentActionFeeQuote` through `rs-sdk-ffi`'s
 * `dash_sdk_document_action_fee_quote` on a device: what Rust quotes, decoded as the SDK decodes
 * it, and the error codes. No network access: `createTrusted` only builds the client. Kotlin
 * counterpart of the quote tests in the Swift SDK's `DocumentActionFeesTests`.
 */
@RunWith(AndroidJUnit4::class)
class DocumentActionFeeQuoteFfiTest {

    /**
     * The Swift test's fixture, a contract serialized at protocol version 15: `post` charges 1001
     * and 2000 for a create by the fee multiplier, `note` a fixed 1001 for a delete.
     */
    private val feeContract = (
        "015389cb54116f6e9c931fa39f3ec84f984a16e4a0f739c9d8fc5d879673bcc2540200000000010100000100010101010101" +
            "0101010101010101010101010101010101010101010101010101010002046e6f7465160412047479706512066f626a656374" +
            "120a616374696f6e466565731602120770726963696e6712056669786564120664656c657465160112056f776e657205fb07" +
            "d2120a70726f70657274696573160112047465787416031204747970651206737472696e6712096d61784c656e6774680580" +
            "1208706f736974696f6e050012146164646974696f6e616c50726f70657274696573130004706f7374160412047479706512" +
            "066f626a656374120a616374696f6e4665657316021206637265617465160212056f776e657205fb07d2120a6d6f64657261" +
            "746f727305fb0fa0120c7570646174655f7072696365160112056f776e6572050e120a70726f706572746965731601120474" +
            "65787416031204747970651206737472696e6712096d61784c656e67746805801208706f736974696f6e0500121461646469" +
            "74696f6e616c50726f70657274696573130000000000000000000000"
        ).chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private var handle = 0L

    @Before
    fun createSdk() {
        NativeLoader.ensureLoaded()
        handle = SdkNative.createTrusted(
            network = 1,
            dapiAddresses = null,
            quorumUrl = null,
            skipAssetLockProofVerification = false,
            requestRetryCount = 3,
            requestTimeoutMs = 30_000,
            platformVersion = 15,
        )
        assertNotEquals("createTrusted must return a live handle", 0L, handle)
    }

    @After
    fun destroySdk() {
        SdkNative.destroy(handle)
    }

    private fun quote(type: String, action: String, permille: ULong = 1500u, tolerance: Int = 20): DocumentActionFeeQuote? =
        BatchJson.actionFeeQuote(
            QueriesNative.documentActionFeeQuote(handle, feeContract, type, action, permille.toLong(), tolerance)!!,
        )

    @Test
    fun shouldQuoteWhatRustChargesBesideTheDeclaredAmounts() {
        assertEquals(
            DocumentActionFeeQuote(
                1501u, 3000u, DocumentActionFeeAgreement(1001u, 2000u, AgreedFeeMultiplier(1500u, 20u)),
            ),
            quote("post", "create"),
        )
        // A fixed fee ignores the multiplier, here one that only an unsigned 64-bit number holds.
        assertEquals(
            DocumentActionFeeQuote(1001u, 0u, DocumentActionFeeAgreement(1001u, 0u, null)),
            quote("note", "delete", permille = ULong.MAX_VALUE),
        )
        assertEquals(null, quote("note", "create"))
    }

    @Test
    fun shouldKeepTheNativeErrorCodes() {
        // DashSDKErrorCode: 1 InvalidParameter, 7 NotFound
        fun assertCode(code: Int, call: () -> Unit) =
            assertEquals(code, assertThrows(DashSDKException::class.java) { call() }.code)
        assertCode(7) { quote("letter", "create") }
        assertCode(1) { quote("post", "rename") }
        assertCode(1) { quote("post", "create", tolerance = 65_536) }
    }
}
