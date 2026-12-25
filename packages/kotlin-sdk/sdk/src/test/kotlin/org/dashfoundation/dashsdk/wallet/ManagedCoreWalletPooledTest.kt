package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * Host-JVM coverage for [ManagedCoreWallet.pooledSpendableBalance] and
 * [ManagedCoreWallet.pooledMaxSendable]: only the closed-handle guard runs
 * before the `external fun` (the native library does not load on the host).
 * Argument rejection, error mapping and the FFI answers are covered by the
 * instrumented `CoreWalletPooledMaxSendableBindingTest`.
 */
class ManagedCoreWalletPooledTest {

    @Test
    fun shouldThrowIllegalStateOnAClosedWalletBeforeAnyNativeCall() {
        // Handle 0 is the closed state; close() on it never reaches the
        // native destroy, so the test stays on the host side.
        val wallet = ManagedCoreWallet(handle = 0L)
        wallet.close()
        for (call in listOf(
            { wallet.pooledSpendableBalance() },
            { wallet.pooledMaxSendable() },
        )) {
            try {
                call()
                fail("expected IllegalStateException on a closed wallet")
            } catch (e: IllegalStateException) {
                assertTrue("message should say closed: ${e.message}", e.message!!.contains("closed"))
            }
        }
    }
}
