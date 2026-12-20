package org.dashfoundation.dashsdk.reactnative

import org.junit.Assert.assertEquals
import org.junit.Test

class UnavailableTest {
    @Test
    fun `should name the call and the missing Kotlin SDK call`() {
        assertEquals(
            "validateMnemonic is not available on Android: the Kotlin SDK has no Mnemonic.validate",
            Unavailable.onAndroid("validateMnemonic", "Mnemonic.validate"),
        )
    }

    @Test
    fun `should reject as a bridge error with that message`() {
        val info = ErrorInfo.of(BridgeException(Unavailable.onAndroid("validateMnemonic", "Mnemonic.validate")))

        assertEquals("bridge", info.domain)
        assertEquals(null, info.code)
        assertEquals(false, info.retryable)
        assertEquals("validateMnemonic is not available on Android: the Kotlin SDK has no Mnemonic.validate", info.message)
    }
}
