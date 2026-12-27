package org.dashfoundation.dashsdk.wallet

import androidx.test.core.app.ApplicationProvider
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [payingOverSecretStore], the one paying native call of a send, a rotation and an accept through a
 * key exchange: once it was called, how it ended is what the caller gets.
 */
@RunWith(RobolectricTestRunner::class)
class KeyExchangePaidCallTest {

    private lateinit var storage: WalletStorage
    private val steps = mutableListOf<String>()

    @Before
    fun setUp() {
        storage = WalletStorage(ApplicationProvider.getApplicationContext())
    }

    /** Stands in for the native handback failure, which carries this class. */
    private val handback = { what: String, cause: Throwable ->
        DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5,
                message = "$what: ${cause.message}",
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
                retryable = false,
            ),
        )
    }

    private fun <T> pay(
        create: () -> Long = { 7L },
        destroy: () -> Unit = {},
        call: () -> T,
    ): T = payingOverSecretStore(
        what = "the sent contact request",
        storage = storage,
        onPaying = { steps += "paying" },
        create = { steps += "create"; create() },
        destroy = { steps += "destroy $it"; destroy() },
        failure = handback,
        pay = { steps += "pay $it"; call() },
    )

    private fun panic(): Nothing = throw RuntimeException("Rust panic in dash_sdk_jni")

    @Test
    fun `should say that it pays right before the call, and destroy the store after it`() {
        assertEquals("sent", pay { "sent" })
        assertEquals(listOf("create", "paying", "pay 7", "destroy 7"), steps)
    }

    @Test
    fun `should return what was sent when the store cannot be destroyed`() {
        assertEquals("sent", pay(destroy = ::panic) { "sent" })
        assertEquals("destroy 7", steps.last())
    }

    @Test
    fun `should keep the wallet's class when the store cannot be destroyed`() {
        for (delivery in PaymentDelivery.entries) {
            val native = DashSDKException(1006, "refused", null, paymentDelivery = delivery)
            val failure = assertThrows(DashSdkError::class.java) { pay(destroy = ::panic) { throw native } }
            assertSame(native, failure.native)
            assertEquals(delivery, failure.delivery)
        }
    }

    /** A panic at the native boundary comes back as a plain exception, and an Error says as little. */
    @Test
    fun `should report a call that ended with no answer as possibly sent`() {
        for (raise in listOf<() -> Unit>(::panic, { throw OutOfMemoryError("heap") }, { error("no longs") })) {
            val failure = assertThrows(DashSdkError::class.java) { pay { raise() } }
            assertEquals(PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertEquals(false, failure.isRetryable)
        }
    }

    /** What the native side gave no class stays so: a host holds it too. */
    @Test
    fun `should pass on a native failure with no class as it is`() {
        val native = DashSDKException(1, "accountLabel must not contain a NUL character")
        val failure = assertThrows(DashSdkError::class.java) { pay { throw native } }
        assertSame(native, failure.native)
        assertNull(failure.delivery)
    }

    /** The native side refuses such a label or a code too, but only inside the call that pays. */
    @Test
    fun `should refuse a text that Rust cannot read before anything is paid`() {
        for (text in listOf(null, "", "Savings", "épargne 😀")) requireNativeText("accountLabel", text)
        for (text in listOf("Sav\u0000ings", "half \uD83D", "\uDE00 half")) {
            val refusal = assertThrows(IllegalArgumentException::class.java) { requireNativeText("code", text) }
            assertEquals("a code has a key in it", "code must be valid text without a NUL character", refusal.message)
        }
    }

    @Test
    fun `should not say that it pays when there is no store`() {
        assertThrows(IllegalStateException::class.java) { pay(create = { 0L }) { "sent" } }
        assertThrows(RuntimeException::class.java) { pay(create = ::panic) { "sent" } }
        assertThrows(DashSdkError::class.java) { pay(create = { throw DashSDKException(1, "no store") }) { "sent" } }
        assertEquals(listOf("create", "create", "create"), steps)
    }
}
