package org.dashfoundation.dashsdk.queries

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.AddressPublicKeysNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for `AddressPublicKeysNative.fetchPublicKeys` (`(J[B)[B`) without a
 * network: a symbol or descriptor mismatch surfaces as `UnsatisfiedLinkError`, a malformed
 * row frame is refused by JNI, and a well-formed frame with a 33-byte address crosses into
 * `dash_sdk_addresses_fetch_public_keys` with the dead SDK handle 0, which refuses it.
 */
@RunWith(AndroidJUnit4::class)
class AddressPublicKeysBindingTest {

    private val p2pqkh = byteArrayOf(0x02) + ByteArray(32) { 0x33 }

    @Before
    fun loadNative() = NativeLoader.ensureLoaded()

    @Test
    fun shouldRefuseATruncatedFrameInJni() {
        val e = assertThrows(DashSDKException::class.java) {
            AddressPublicKeysNative.fetchPublicKeys(0L, byteArrayOf(0, 0, 0, 1, 33))
        }
        assertEquals(1, e.code)
        assertTrue(e.message.orEmpty(), e.message.orEmpty().startsWith("addresses"))
    }

    @Test
    fun shouldCarryAWellFormedFrameIntoTheFfi() {
        val e = assertThrows(DashSDKException::class.java) {
            AddressPublicKeysNative.fetchPublicKeys(0L, encodeAddressRows(listOf(p2pqkh)))
        }
        assertTrue(e.message.orEmpty(), e.message.orEmpty().contains("SDK handle"))
    }
}
