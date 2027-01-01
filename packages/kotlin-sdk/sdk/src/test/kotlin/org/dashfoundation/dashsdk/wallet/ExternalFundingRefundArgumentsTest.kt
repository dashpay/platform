package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What `externalFundingIsUnpayable` and `refundUnpayableExternalFunding`, and
 * the refund's `...WithWaitResult` twin, refuse before the native library is
 * called, which JVM tests cannot load.
 * `FundFromAssetLockBindingTest` covers the native side.
 */
class ExternalFundingRefundArgumentsTest {

    @Test
    fun shouldRefuseAnOutpointThatNamesNoLockBeforeAnyNativeCall() = runTest {
        val wallet = ManagedPlatformWallet(0L, ByteArray(32))
        val calls = listOf<suspend (ByteArray, Int) -> Unit>(
            { txid, vout -> wallet.externalFundingIsUnpayable(txid, vout) },
            { txid, vout -> wallet.refundUnpayableExternalFunding(txid, vout, emptyList(), 1L, 1L) },
            { txid, vout -> wallet.refundUnpayableExternalFundingWithWaitResult(txid, vout, emptyList(), 1L, 1L) },
        )
        for (call in calls) {
            for ((txid, vout, message) in listOf(
                Triple(ByteArray(31), 0, "outPointTxid must be exactly 32 bytes, got 31"),
                Triple(ByteArray(33), 0, "outPointTxid must be exactly 32 bytes, got 33"),
                Triple(ByteArray(32), -1, "outPointVout must be non-negative, got -1"),
            )) {
                val refusal = runCatching { call(txid, vout) }.exceptionOrNull()
                assertTrue("$refusal", refusal is IllegalArgumentException)
                assertEquals(message, refusal?.message)
            }
        }
    }
}
