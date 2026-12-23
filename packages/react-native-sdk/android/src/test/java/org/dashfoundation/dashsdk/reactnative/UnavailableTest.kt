package org.dashfoundation.dashsdk.reactnative

import org.junit.Assert.assertEquals
import org.junit.Test

class UnavailableTest {
    @Test
    fun `should name the call and the missing Kotlin SDK call`() {
        assertEquals(
            "keychainService is not available on Android: the Kotlin SDK has no Keychain service",
            Unavailable.onAndroid("keychainService", "Keychain service"),
        )
    }

    @Test
    fun `should reject as a bridge error with that message`() {
        val info = ErrorInfo.of(BridgeException(Unavailable.onAndroid("keychainService", "Keychain service")))

        assertEquals("bridge", info.domain)
        assertEquals(null, info.code)
        assertEquals(false, info.retryable)
        assertEquals("keychainService is not available on Android: the Kotlin SDK has no Keychain service", info.message)
    }
}
