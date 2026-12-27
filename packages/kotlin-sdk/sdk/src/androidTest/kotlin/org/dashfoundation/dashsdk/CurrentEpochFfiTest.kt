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
 * `QueriesNative.systemGetCurrentEpoch` (`rs-unified-sdk-jni/src/queries.rs`) through
 * `rs-sdk-ffi`'s `dash_sdk_system_get_current_epoch` on a device: the symbol name, the method
 * descriptor and the error Kotlin maps. The call is refused before anything reaches the network.
 * The read that reaches Platform runs from KotlinExampleApp's query catalog and Diagnostics.
 */
@RunWith(AndroidJUnit4::class)
class CurrentEpochFfiTest {

    /** rs-sdk-ffi refuses a null SDK handle as an internal error (99), and nothing is returned. */
    @Test
    fun shouldRefuseANullSdkHandleWithAnError() {
        NativeLoader.ensureLoaded()
        val error = assertThrows(DashSDKException::class.java) {
            QueriesNative.systemGetCurrentEpoch(0L)
        }
        assertEquals(error.message, 99, error.code)
        assertTrue(error.message, error.message!!.contains("SDK handle is null"))
    }
}
