package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

/**
 * The last Platform address sync pass the manager keeps
 * ([PlatformWalletManager.lastPlatformAddressSyncEvent]): a pass's wallet
 * results are those delivered before its boundary, a reset forgets it, and
 * nothing is published once the manager closes.
 */
class PlatformAddressSyncPassRecorderTest {

    private fun result(id: Int, success: Boolean = true) = WalletSyncEvent.PlatformAddressResult(
        walletId = ByteArray(32) { id.toByte() },
        success = success,
        foundCount = 1,
        absentCount = 0,
        checkpointHeight = 10,
        newSyncHeight = 20,
        newSyncTimestamp = 30,
        lastKnownRecentBlock = 40,
        errorMessage = if (success) null else "failed",
    )

    @Test
    fun shouldKeepThePassWithTheResultsDeliveredBeforeItsBoundary() {
        val recorder = PlatformAddressSyncPassRecorder()
        assertNull(recorder.last.value)

        recorder.walletResult(result(1))
        recorder.walletResult(result(2, success = false))
        recorder.passCompleted(1_700_000_000)

        val pass = recorder.last.value!!
        assertEquals(1_700_000_000, pass.syncUnixSeconds)
        assertEquals(listOf(result(1), result(2, success = false)), pass.walletResults)
        assertEquals(result(2, success = false), pass.result(ByteArray(32) { 2 }))
        assertNull(pass.result(ByteArray(32) { 3 }))

        // The next pass starts empty: a wallet removed meanwhile is not carried over.
        recorder.walletResult(result(3))
        recorder.passCompleted(1_700_000_015)
        assertEquals(listOf(result(3)), recorder.last.value!!.walletResults)
    }

    @Test
    fun shouldKeepAPassWithoutWallets() {
        val recorder = PlatformAddressSyncPassRecorder()
        recorder.passCompleted(5)
        assertEquals(PlatformAddressSyncPass(5, emptyList()), recorder.last.value)
    }

    @Test
    fun shouldForgetThePassOnAResetAndStartTheNextOneEmpty() {
        val recorder = PlatformAddressSyncPassRecorder()
        recorder.walletResult(result(1))
        recorder.passCompleted(5)
        recorder.walletResult(result(2))
        recorder.clear()
        assertNull(recorder.last.value)

        recorder.passCompleted(6)
        assertEquals(PlatformAddressSyncPass(6, emptyList()), recorder.last.value)
    }

    @Test
    fun shouldPublishNothingOnceClosed() {
        val recorder = PlatformAddressSyncPassRecorder()
        recorder.passCompleted(5)
        val flow = recorder.last
        recorder.close()
        assertNull(flow.value)

        recorder.walletResult(result(1))
        recorder.passCompleted(6)
        assertNull(recorder.last.value)
        assertSame(flow, recorder.last)
    }
}
