package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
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
 * Round trips of `QueriesNative.contractGroupGetInfo` (`rs-unified-sdk-jni/src/queries.rs`)
 * through `rs-sdk-ffi`'s `dash_sdk_contract_group_get_info` on a device: the symbol name, the
 * method descriptor, the argument marshalling and the error code Kotlin maps. Every call here
 * is refused before anything reaches the network, so `createTrusted` only builds the client.
 * The read that reaches Platform is exercised through KotlinExampleApp's query catalog.
 */
@RunWith(AndroidJUnit4::class)
class ContractGroupInfoFfiTest {

    private val validGroupId = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"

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
            platformVersion = 0,
        )
        assertNotEquals("createTrusted must return a live handle", 0L, handle)
    }

    @After
    fun destroySdk() {
        SdkNative.destroy(handle)
    }

    /** rs-sdk-ffi refuses a null SDK handle with InvalidParameter (1). */
    @Test
    fun shouldRefuseANullSdkHandle() {
        assertCode(1) { QueriesNative.contractGroupGetInfo(0L, validGroupId) }
    }

    /**
     * rs-sdk-ffi refuses an id that is not base58 or not 32 bytes, and the JNI layer one with
     * an interior NUL, as InvalidParameter (1) before asking the network.
     */
    @Test
    fun shouldRefuseAMalformedContractGroupIdBeforeTheNetwork() {
        for (id in listOf("not-base58-0OIl", "", "1111", "${validGroupId}zz", "1\u0000")) {
            assertCode(1) { QueriesNative.contractGroupGetInfo(handle, id) }
        }
    }

    private fun assertCode(code: Int, call: () -> Unit): DashSDKException {
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, code, error.code)
        return error
    }
}
