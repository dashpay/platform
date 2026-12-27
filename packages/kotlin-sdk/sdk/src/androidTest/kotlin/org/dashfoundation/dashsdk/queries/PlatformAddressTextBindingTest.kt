package org.dashfoundation.dashsdk.queries

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage without a network for `PlatformAddressTextNative.storageBytes`
 * (`(Ljava/lang/String;)[B`) and the row-framed `QueriesNative.addressesFetchInfosRows`
 * (`(J[B)Ljava/lang/String;`): a symbol or descriptor mismatch surfaces as
 * `UnsatisfiedLinkError`.
 *
 * The bech32m strings are pinned in the Rust test `should_decode_the_strings_the_host_tests_pin`
 * (rs-sdk-ffi `src/address/mod.rs`) and the Swift `PlatformAddressTextTests`. Change them
 * together.
 */
@RunWith(AndroidJUnit4::class)
class PlatformAddressTextBindingTest {

    private val pinned = listOf(
        "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl" to byteArrayOf(0x00) + ByteArray(20) { 0x11 },
        "tdash1sq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg56x7tw" to byteArrayOf(0x01) + ByteArray(20) { 0x22 },
        "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q" to
            byteArrayOf(0x02) + ByteArray(32) { 0x33 },
        "dash1mpzyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygqxksq8" to
            byteArrayOf(0x03) + ByteArray(32) { 0x44 },
    )

    @Before
    fun loadNative() = NativeLoader.ensureLoaded()

    @Test
    fun shouldDecodeEveryAddressTypeToItsStorageForm() {
        for ((text, storage) in pinned) {
            assertArrayEquals(text, storage, PlatformAddressText.storageBytes(text))
        }
    }

    @Test
    fun shouldRefuseABadChecksumWithRustsReason() {
        val text = "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592p"
        val e = assertThrows(DashSdkError.InvalidParameter::class.java) {
            PlatformAddressText.storageBytes(text)
        }
        assertTrue(e.message.orEmpty(), e.message.orEmpty().contains("checksum"))
    }

    /** A 21- and a 33-byte address cross into `dash_sdk_addresses_fetch_infos` in one frame. */
    @Test
    fun shouldCarryMixedAddressRowsIntoTheInfosFfi() {
        val rows = encodeAddressRows(listOf(byteArrayOf(0x02) + ByteArray(32) { 0x33 }, byteArrayOf(0x00) + ByteArray(20)))
        val e = assertThrows(DashSDKException::class.java) {
            QueriesNative.addressesFetchInfosRows(0L, rows)
        }
        assertTrue(e.message.orEmpty(), e.message.orEmpty().contains("SDK handle"))
    }

    @Test
    fun shouldRefuseATruncatedInfosFrameInJni() {
        val e = assertThrows(DashSDKException::class.java) {
            QueriesNative.addressesFetchInfosRows(0L, byteArrayOf(0, 0, 0, 1, 33))
        }
        assertEquals(1, e.code)
        assertTrue(e.message.orEmpty(), e.message.orEmpty().startsWith("addresses"))
    }
}
