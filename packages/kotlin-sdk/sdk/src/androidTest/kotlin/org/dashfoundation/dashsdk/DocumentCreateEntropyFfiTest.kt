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
 * Round trips of `TransactionsNative.documentCreate` (`rs-unified-sdk-jni/src/transactions.rs`)
 * through platform-wallet-ffi's `platform_wallet_create_document_with_signer_and_entropy` on a
 * device: the symbol name, the method descriptor with its nullable `byte[] entropy`, and the
 * error codes Kotlin maps. Every call here is refused before a wallet is read or anything is
 * signed, so no wallet or network is needed.
 */
@RunWith(AndroidJUnit4::class)
class DocumentCreateEntropyFfiTest {

    private val id = ByteArray(32)

    @Before
    fun load() {
        NativeLoader.ensureLoaded()
    }

    /** The JNI layer refuses entropy that is not 32 bytes with InvalidParameter (1). */
    @Test
    fun shouldRefuseEntropyThatIsNot32Bytes() {
        for (size in listOf(0, 31, 33, 64)) {
            val error = assertCode(1) { create(entropy = ByteArray(size)) }
            assertEquals("entropy must be 32 bytes, got $size", error.message)
        }
    }

    /**
     * Null entropy and any 32 bytes, all zeroes included, pass the JNI layer and reach
     * platform-wallet-ffi, which refuses the null signer handle as a null pointer
     * (platform-wallet 3, 1003).
     */
    @Test
    fun shouldPassNullOr32ByteEntropyToTheFfi() {
        assertCode(1003) { create(entropy = null) }
        assertCode(1003) { create(entropy = ByteArray(32)) }
        assertCode(1003) { create(entropy = ByteArray(32) { it.toByte() }) }
    }

    private fun create(entropy: ByteArray?) {
        TransactionsNative.documentCreate(0L, id, id, "note", "{}", 0L, entropy, 0L)
    }

    private fun assertCode(code: Int, call: () -> Unit): DashSDKException {
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, code, error.code)
        return error
    }
}
