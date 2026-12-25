package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.dashfoundation.dashsdk.ffi.SubscriptionNative
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The event subscription JNI exports (`rs-unified-sdk-jni/src/subscriptions.rs`) on a device:
 * the symbol names, the method descriptors and the argument refusals of `rs-sdk-ffi`. Every
 * call here is refused before anything reaches the network (the C functions read the filters
 * before asking the network for its protocol version), so no network at protocol version 16
 * is needed. Opening a subscription is exercised through KotlinExampleApp's Live Events
 * screen.
 */
@RunWith(AndroidJUnit4::class)
class EventSubscriptionFfiTest {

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

    private fun open(sdk: Long, filtersJson: String, hasConfig: Boolean = false): Long =
        SubscriptionNative.open(
            sdk, filtersJson, false, 0L, hasConfig, true, 2, false, 0L, true, -1L, false, 0,
        )

    /** rs-sdk-ffi refuses a null SDK or subscription handle with InvalidParameter (1). */
    @Test
    fun shouldRefuseANullHandleInEveryExportThatReturnsSomething() {
        assertCode(1) { open(0L, "[]") }
        assertCode(1) { SubscriptionNative.next(0L) }
        assertCode(1) { SubscriptionNative.resumeHeight(0L) }
    }

    /** Cancel and destroy of a null handle are no-ops, as the C functions say. */
    @Test
    fun shouldIgnoreANullHandleOnCancelAndDestroy() {
        SubscriptionNative.cancel(0L)
        SubscriptionNative.destroy(0L)
    }

    /** Filters that do not read are refused before the network, with or without settings. */
    @Test
    fun shouldRefuseFiltersThatDoNotReadBeforeTheNetwork() {
        for (filters in listOf("not json", """[{"documents":{}}]""", """[{"unknown":{}}]""")) {
            assertCode(1) { open(handle, filters) }
            assertCode(1) { open(handle, filters, hasConfig = true) }
        }
        assertCode(1) { open(handle, "[]\u0000") }
    }

    private fun assertCode(code: Int, call: () -> Unit): DashSDKException {
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, code, error.code)
        return error
    }
}
