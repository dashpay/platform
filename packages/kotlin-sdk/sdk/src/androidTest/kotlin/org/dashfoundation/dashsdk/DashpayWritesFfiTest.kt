package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The DashPay writes that publish a document or claim an invitation bind under the names they
 * took with their evidence slot (`sendContactRequestV2`, `sendContactRequestFromQrV2`,
 * `acceptContactRequestV2`, `setContactInfoV2`, `createOrUpdateProfileWithAddressesV2`,
 * `claimInvitationV2`), with the descriptors `TokensNative` and `DashpayNative` declare.
 *
 * Each is called twice. With a slot that is not one element, the JNI layer refuses it with code
 * 1 before it reads any other argument. With no slot, the call goes past the slot check and is
 * refused further on, by the JNI layer's own argument checks or by the C function, which knows
 * no wallet 0. Nothing is signed and nothing reaches the network. The Rust tests of
 * `rs-unified-sdk-jni` check the parameter lists against these declarations.
 */
@RunWith(AndroidJUnit4::class)
class DashpayWritesFfiTest {

    private val id = ByteArray(32) { 7 }
    private val other = ByteArray(32) { 8 }
    private val uri = "dash:?du=alice&dapk=1"

    private fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

    private fun writes(slot: Array<String?>?): List<() -> Unit> = listOf(
        { TokensNative.sendContactRequestV2(0L, id, other, 0, false, null, null, 0L, 0L, slot) },
        { DashpayNative.sendContactRequestFromQrV2(0L, id, uri, 0, false, 0L, 0L, slot) },
        { TokensNative.acceptContactRequestV2(0L, 0L, false, 0L, 0L, slot) },
        { DashpayNative.setContactInfoV2(0L, id, other, null, null, false, 0L, 0L, slot) },
        {
            DashpayNative.createOrUpdateProfileWithAddressesV2(
                0L, id, "name", null, null, null, 0, null, 0, null, 0, null, true, 0L, slot,
            )
        },
        { DashpayNative.claimInvitationV2(0L, "dashpay://invite?x", 0, ByteArray(0), 0L, 0L, slot) },
    )

    @Test
    fun shouldRefuseAnEvidenceSlotThatIsNotOneElement() {
        NativeLoader.ensureLoaded()
        for ((index, write) in writes(arrayOfNulls(2)).withIndex()) {
            assertEquals("write $index", 1, code(write))
        }
    }

    @Test
    fun shouldGoPastTheSlotCheckWithNoEvidenceSlot() {
        NativeLoader.ensureLoaded()
        for ((index, write) in writes(null).withIndex()) {
            assertNotEquals("write $index", 0, code(write))
        }
    }
}
