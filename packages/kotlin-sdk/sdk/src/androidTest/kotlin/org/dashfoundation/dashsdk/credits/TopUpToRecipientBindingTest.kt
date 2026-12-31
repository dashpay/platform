package org.dashfoundation.dashsdk.credits

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for the three JNI exports behind topping up any
 * identity from Core (`topUpExternalIdentityFromCore`,
 * `resumeTopUpToRecordedRecipient`, `assignTopUpRecipient`), with the
 * no-wallet discipline of [org.dashfoundation.dashsdk.wallet.FundFromAssetLockBindingTest].
 * The JNI resolves these by short name, so a Kotlin/Rust arity mismatch
 * would still link; each validation branch is pinned to the message it
 * throws, which doubles as a parameter-order pin. No network, no wallet,
 * no funds: every call stops at JNI validation (raw code 1) or crosses into
 * the FFI with the dead handle 0 and fails there (a platform-wallet code).
 */
@RunWith(AndroidJUnit4::class)
class TopUpToRecipientBindingTest {

    private val noopBridge = AssetLockBuiltBridge { }

    @Before
    fun loadNative() = NativeLoader.ensureLoaded()

    private fun topUp(
        identityId: ByteArray = ByteArray(32) { 3 },
        amountDuffs: Long = 60_000L,
        maxFeeDuffs: Long = CreditsNative.NO_FEE_CEILING,
        accountIndex: Int = 0,
        outOutpoint: ByteArray = ByteArray(36),
        bridge: AssetLockBuiltBridge? = noopBridge,
    ): DashSDKException = assertThrows(DashSDKException::class.java) {
        CreditsNative.topUpExternalIdentityFromCore(
            0L, identityId, amountDuffs, maxFeeDuffs, accountIndex, 0L, outOutpoint, bridge,
        )
    }

    private fun resume(txid: ByteArray = ByteArray(32), vout: Int = 0): DashSDKException =
        assertThrows(DashSDKException::class.java) {
            CreditsNative.resumeTopUpToRecordedRecipient(0L, txid, vout, 0L, null)
        }

    private fun assign(
        txid: ByteArray = ByteArray(32),
        vout: Int = 0,
        identityId: ByteArray = ByteArray(32) { 3 },
    ): DashSDKException = assertThrows(DashSDKException::class.java) {
        CreditsNative.assignTopUpRecipient(0L, txid, vout, identityId, false)
    }

    private fun assertJniRejection(e: DashSDKException, branch: String) {
        assertEquals("JNI-side rejection carries raw code 1: ${e.message}", 1, e.code)
        assertTrue(
            "the rejection must name the $branch branch, got: ${e.message}",
            e.message.orEmpty().startsWith(branch),
        )
    }

    private fun assertReachedFfi(e: DashSDKException) {
        assertTrue(
            "must fail inside the FFI (code >= ${DashSdkError.PLATFORM_WALLET_CODE_OFFSET}), " +
                "got ${e.code}: ${e.message}",
            e.code >= DashSdkError.PLATFORM_WALLET_CODE_OFFSET,
        )
    }

    @Test
    fun shouldRejectBadTopUpArgumentsBeforeTheFfi() {
        assertJniRejection(topUp(amountDuffs = -1L), "amountDuffs")
        assertJniRejection(topUp(maxFeeDuffs = -2L), "maxFeeDuffs")
        assertJniRejection(topUp(accountIndex = -1), "accountIndex")
        assertJniRejection(topUp(identityId = ByteArray(31)), "identityId")
        assertJniRejection(topUp(outOutpoint = ByteArray(35)), "outOutpoint")
    }

    @Test
    fun shouldCrossIntoTheFfiWithValidTopUpArguments() {
        assertReachedFfi(topUp())
        assertReachedFfi(topUp(bridge = null))
    }

    @Test
    fun shouldRejectBadResumeArgumentsBeforeTheFfi() {
        assertJniRejection(resume(txid = ByteArray(31)), "outpointTxid")
        assertJniRejection(resume(vout = -1), "outpointVout")
        assertReachedFfi(resume())
    }

    @Test
    fun shouldRejectBadAssignArgumentsBeforeTheFfi() {
        assertJniRejection(assign(txid = ByteArray(31)), "outpointTxid")
        assertJniRejection(assign(vout = -1), "outpointVout")
        assertJniRejection(assign(identityId = ByteArray(31)), "identityId")
        assertReachedFfi(assign())
    }
}
