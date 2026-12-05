package org.dashfoundation.dashsdk.wallet

import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * Host-JVM coverage for [ManagedCoreWallet.pooledSpendableBalance] and
 * [ManagedCoreWallet.pooledMaxSendable]: the paths that stop before any
 * `external fun` (the native library does not load on the host). The JNI
 * symbols, the descriptors and the FFI answers are covered by the
 * instrumented `CoreWalletPooledMaxSendableBindingTest`.
 */
class ManagedCoreWalletPooledTest {

    private fun assertRejected(name: String, needle: String, call: () -> Unit) {
        try {
            call()
            fail("$name: expected IllegalArgumentException")
        } catch (e: IllegalArgumentException) {
            assertTrue("$name: message should name $needle: ${e.message}", e.message!!.contains(needle))
        }
    }

    @Test
    fun shouldRejectANegativeAccountIndexBeforeAnyNativeCall() {
        // A live (non-zero) handle: had validation not fired first, the call
        // would reach the unloadable native lib and throw UnsatisfiedLinkError.
        val wallet = ManagedCoreWallet(handle = 1L)
        assertRejected("pooledSpendableBalance", "-1") { wallet.pooledSpendableBalance(accountIndex = -1) }
        assertRejected("pooledMaxSendable", "-1") { wallet.pooledMaxSendable(accountIndex = -1) }
    }

    @Test
    fun shouldRejectANegativeFeeRateBeforeAnyNativeCall() {
        val wallet = ManagedCoreWallet(handle = 1L)
        assertRejected("pooledMaxSendable", "feeRateSatPerKb") {
            wallet.pooledMaxSendable(feeRateSatPerKb = -1)
        }
    }

    @Test
    fun shouldThrowIllegalStateOnAClosedWalletBeforeAnyNativeCall() {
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

    @Test
    fun shouldWrapBothNativeCallsInMapNativeErrors() {
        val sources = findSdkMainSources()
        val src = File(sources, "wallet/ManagedCoreWallet.kt").readText()
        for (method in listOf("pooledSpendableBalance", "pooledMaxSendable")) {
            val header = "fun $method("
            val start = src.indexOf(header)
            assertTrue("ManagedCoreWallet.$method not found", start >= 0)
            val end = src.indexOf("fun ", start + header.length).let { if (it < 0) src.length else it }
            val body = src.substring(start, end)
            val native = body.indexOf("WalletManagerNative.")
            val wrapper = body.indexOf("mapNativeErrors")
            assertTrue("$method makes no native call?", native >= 0)
            assertTrue(
                "$method must wrap its WalletManagerNative call in mapNativeErrors",
                wrapper in 0 until native,
            )
        }
    }

    /** Same walk-up lookup as [GateCoverageLintTest]. */
    private fun findSdkMainSources(): File {
        var dir: File? = File(System.getProperty("user.dir") ?: ".")
        while (dir != null) {
            for (candidate in listOf(
                File(dir, "src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "packages/kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
            )) {
                if (candidate.isDirectory) return candidate
            }
            dir = dir.parentFile
        }
        error("could not locate the SDK main source set from ${System.getProperty("user.dir")}")
    }
}
