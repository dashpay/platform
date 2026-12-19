package org.dashfoundation.dashsdk.documents

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.fail
import org.junit.Test

/**
 * The entropy length is checked before the native library is reached, so
 * these run on the JVM without `libdash_sdk_jni`.
 */
class DocumentCreateEntropyTest {
    private fun createWith(entropy: ByteArray) = runBlocking {
        DocumentTransactions().create(
            walletHandle = 1L,
            ownerId = ByteArray(32) { 1 },
            contractId = ByteArray(32) { 2 },
            documentType = "note",
            propertiesJson = "{}",
            signerHandle = 3L,
            entropy = entropy,
        )
    }

    @Test
    fun shouldRejectEntropyThatIsNot32BytesBeforeTheNativeCall() {
        for (size in listOf(0, 31, 33, 64)) {
            try {
                createWith(ByteArray(size))
                fail("a $size-byte entropy was accepted")
            } catch (e: IllegalArgumentException) {
                assertEquals("entropy must be 32 bytes, got $size", e.message)
            }
        }
    }
}
