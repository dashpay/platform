package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.DeviceLockState
import org.dashfoundation.dashsdk.security.KeySecurityPolicyUnavailableException
import org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException
import org.dashfoundation.dashsdk.wallet.WalletCreateRollbackException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class ErrorInfoTest {

    /** A wallet code crosses as Rust numbers it, with Rust's delivery class and retry. */
    @Test
    fun shouldPassAWalletErrorOnAsRustReportedIt() {
        val maybeSent = wallet(18, "spend unconfirmed", delivery = MAYBE_SENT, retryable = false)
        assertEquals(ErrorInfo("wallet", 18, "maybeSent", false, "spend unconfirmed"), ErrorInfo.of(maybeSent))

        val notSent = wallet(85, "tip pending", delivery = NOT_SENT, retryable = true)
        assertEquals(ErrorInfo("wallet", 85, "notSent", true, "tip pending"), ErrorInfo.of(notSent))

        val lockHeld = wallet(20, "lock held", delivery = LOCK_HELD, retryable = false)
        assertEquals("lockHeld", ErrorInfo.of(lockHeld).delivery)

        val unclassified = wallet(6, "operation failed", delivery = UNKNOWN, retryable = false)
        assertEquals(ErrorInfo("wallet", 6, null, false, "operation failed"), ErrorInfo.of(unclassified))
    }

    /** An rs-sdk-ffi code crosses as it is, with the retry the SDK states for its type. */
    @Test
    fun shouldPassAnSdkErrorOnAsTheSdkReportedIt() {
        val network = DashSdkError.fromNative(DashSDKException(3, "unreachable"))
        assertEquals(ErrorInfo("sdk", 3, null, network.isRetryable, "unreachable"), ErrorInfo.of(network))
        val internal = DashSdkError.fromNative(DashSDKException(99, "internal"))
        assertEquals(ErrorInfo("sdk", 99, null, false, "internal"), ErrorInfo.of(internal))
    }

    /**
     * A native exception the SDK did not map (the manager's constructor
     * throws the native refusal of a second manager on one SDK as it is)
     * goes through the SDK's own mapping first.
     */
    @Test
    fun shouldMapANativeExceptionThroughTheSdk() {
        val refusal = "another SPV client already serves this SDK's quorum keys"
        val raw = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 2, refusal)
        assertEquals(ErrorInfo("wallet", 2, null, false, refusal), ErrorInfo.of(raw))
    }

    @Test
    fun shouldReportKeystoreErrorsInTheKeystoreDomain() {
        val locked = KeystoreDeviceLockedException("master", "createWallet", DeviceLockState(true, true))
        val info = ErrorInfo.of(locked)
        assertEquals("keystore", info.domain)
        assertEquals(null, info.code)
        assertFalse(info.retryable)
        assertEquals(locked.message, info.message)

        val unavailable = KeySecurityPolicyUnavailableException("no secure lock screen")
        assertEquals(ErrorInfo("keystore", null, null, false, "no secure lock screen"), ErrorInfo.of(unavailable))
    }

    /** An error with no Rust code behind it is a bridge error: one Kotlin raised, an SDK precondition, the glue's own. */
    @Test
    fun shouldReportErrorsWithoutARustCodeInTheBridgeDomain() {
        assertEquals(
            ErrorInfo("bridge", null, null, false, "Unknown shielded tip recipient change 9"),
            ErrorInfo.of(DashSdkError.SerializationError("Unknown shielded tip recipient change 9")),
        )
        assertEquals(
            ErrorInfo("bridge", null, null, false, "amount must be positive, got 0"),
            ErrorInfo.of(IllegalArgumentException("amount must be positive, got 0")),
        )
        assertEquals(
            ErrorInfo("bridge", null, null, false, "Unknown manager id 'x'"),
            ErrorInfo.of(BridgeException("Unknown manager id 'x'")),
        )
        assertEquals("java.lang.IllegalStateException", ErrorInfo.of(IllegalStateException()).message)
    }

    /** Only an exception's message crosses: a failed create's rollback can hold the mnemonic in a field. */
    @Test
    fun shouldNeverPassAnExceptionsFieldsOn() {
        val mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        val rollback = WalletCreateRollbackException(
            walletId = ByteArray(32),
            mnemonicStored = false,
            mnemonic = mnemonic,
            message = "createWallet failed and its rollback could not delete the persisted rows",
            cause = IllegalStateException("room"),
        )
        val map = ErrorInfo.of(rollback).toMap()
        assertEquals(setOf("domain", "code", "delivery", "retryable", "message"), map.keys)
        assertFalse(map.values.any { it.toString().contains("abandon") })
    }

    private fun wallet(code: Int, message: String, delivery: Int, retryable: Boolean): DashSdkError =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, message, 0, 0, delivery, retryable),
        )

    private companion object {
        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NOT_SENT = 1
        const val MAYBE_SENT = 2
        const val LOCK_HELD = 3
        const val UNKNOWN = 4
    }
}
