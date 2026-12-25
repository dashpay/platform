package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * `QueriesNative.documentPendingRandomValues` and `documentWaitForRandomValues`
 * (`rs-unified-sdk-jni/src/queries.rs`) on a device: the symbol names, the method descriptors
 * and the errors Kotlin maps. The calls are refused before anything reaches the network.
 */
@RunWith(AndroidJUnit4::class)
class RandomValuesFfiTest {

    private fun refused(message: String, call: () -> String?) {
        NativeLoader.ensureLoaded()
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, 1, error.code)
        assertTrue(error.message, error.message!!.contains(message))
    }

    @Test
    fun shouldRefuseANullSdkHandle() {
        refused("SDK handle is null") {
            QueriesNative.documentPendingRandomValues(0L, "contract", "card", "document")
        }
        refused("SDK handle is null") {
            QueriesNative.documentWaitForRandomValues(0L, "contract", "card", "document", 50L)
        }
    }

    @Test
    fun shouldRefuseANegativeTimeout() {
        refused("timeoutMs must be non-negative") {
            QueriesNative.documentWaitForRandomValues(0L, "contract", "card", "document", -1L)
        }
    }
}
