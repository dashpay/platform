package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.TransactionsNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Round trips of `TransactionsNative.documentDeleteByValuesV2`
 * (`rs-unified-sdk-jni/src/transactions.rs`) through platform-wallet-ffi's
 * `platform_wallet_document_delete_by_values` on a device: the symbol name, the method
 * descriptor, the argument marshalling and the error code Kotlin maps. Every call here is
 * refused before a wallet is read or anything is signed, so no wallet or network is needed.
 */
@RunWith(AndroidJUnit4::class)
class DocumentDeleteByValuesFfiTest {

    private val id = ByteArray(32)
    private val properties = """{"label":"a"}"""

    @Before
    fun load() {
        NativeLoader.ensureLoaded()
    }

    /** The JNI layer refuses an id that is not 32 bytes with InvalidParameter (1). */
    @Test
    fun shouldRefuseAnIdThatIsNot32Bytes() {
        for (wrong in listOf(ByteArray(0), ByteArray(31), ByteArray(33))) {
            assertCode(1) { delete(ownerId = wrong) }
            assertCode(1) { delete(contractId = wrong) }
            assertCode(1) { delete(documentId = wrong) }
        }
    }

    /** The JNI layer refuses a string with an interior NUL with InvalidParameter (1). */
    @Test
    fun shouldRefuseAStringWithAnInteriorNul() {
        assertCode(1) { delete(documentType = "note\u0000") }
        assertCode(1) { delete(propertiesJson = "{}\u0000") }
    }

    /** platform-wallet-ffi refuses a null signer handle as a null pointer (platform-wallet 3, 1003). */
    @Test
    fun shouldRefuseANullSignerHandle() {
        assertCode(1003) { delete(signerHandle = 0L) }
    }

    /** Text that is not an agreement is refused (code 1): the write never goes out without it. */
    @Test
    fun shouldRefuseAnActionFeeAgreementItCannotRead() {
        assertCode(1) { delete(actionFeeAgreement = """{"owner":1}""") }
        // One it can read leaves the null signer handle to be refused.
        assertCode(1003) { delete(actionFeeAgreement = """{"owner":1,"moderators":0,"fee_multiplier":null}""") }
    }

    private fun delete(
        ownerId: ByteArray = id,
        contractId: ByteArray = id,
        documentType: String = "note",
        documentId: ByteArray = id,
        propertiesJson: String = properties,
        actionFeeAgreement: String? = null,
        signerHandle: Long = 0L,
    ) {
        TransactionsNative.documentDeleteByValuesV2(
            0L, ownerId, contractId, documentType, documentId, propertiesJson, actionFeeAgreement, signerHandle,
        )
    }

    private fun assertCode(code: Int, call: () -> Unit): DashSDKException {
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, code, error.code)
        return error
    }
}
