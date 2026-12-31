package org.dashfoundation.dashsdk.identity

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityRegistrationNativeResult
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class IdentityAssetLockRecoveryTest {

    @Test
    fun `registration resume forwards same outpoint and false voucher flag then frees handle`() = runTest {
        val lock = lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION)
        val destroyed = mutableListOf<Long>()
        var capturedTxid: ByteArray? = null
        var capturedVout = -1
        var consumeVoucher = true
        val registration = IdentityRegistration(
            resumeNative = ResumeIdentityNativeCall { _, txid, vout, _, _, _, _, consume, _ ->
                capturedTxid = txid.copyOf()
                capturedVout = vout
                consumeVoucher = consume
                IdentityRegistrationNativeResult(ByteArray(32) { 8 }, 77L)
            },
            destroyManagedIdentity = destroyed::add,
        )

        val identityId = registration.resumeWithExistingAssetLock(
            walletHandle = 1,
            lock = lock,
            identityIndex = 7,
            keys = keySet(),
            signerHandle = 2,
            coreSignerHandle = 3,
        )

        assertTrue(lock.outpointTxid.contentEquals(capturedTxid!!))
        assertEquals(lock.outpointVout, capturedVout)
        assertFalse(consumeVoucher)
        assertEquals(listOf(77L), destroyed)
        assertEquals(32, identityId.size)
    }

    @Test
    fun `managed identity handle is freed when native result validation fails`() = runTest {
        val destroyed = mutableListOf<Long>()
        val registration = IdentityRegistration(
            resumeNative = ResumeIdentityNativeCall { _, _, _, _, _, _, _, _, _ ->
                IdentityRegistrationNativeResult(ByteArray(31), 91L)
            },
            destroyManagedIdentity = destroyed::add,
            handbackFailure = { what, cause ->
                DashSdkError.fromNative(
                    DashSDKException(
                        code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5,
                        message = what,
                        consensusError = null,
                        paymentDelivery = PaymentDelivery.MAYBE_SENT,
                    ),
                ).also { it.addSuppressed(cause) }
            },
        )

        val failure = runCatching {
            registration.resumeWithExistingAssetLock(
                1, lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION),
                7, keySet(), 2, 3,
            )
        }
        // The identity is registered: a result Kotlin cannot read carries
        // Rust's handback class, and the handle is still freed.
        val error = failure.exceptionOrNull() as DashSdkError
        assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
        assertTrue(error.suppressed.single() is IllegalStateException)
        assertEquals(listOf(91L), destroyed)
    }

    @Test
    fun `registration rejects topup lock before JNI`() = runTest {
        var called = false
        val registration = IdentityRegistration(
            resumeNative = ResumeIdentityNativeCall { _, _, _, _, _, _, _, _, _ ->
                called = true
                IdentityRegistrationNativeResult(ByteArray(32), 1)
            },
        )

        val failure = runCatching {
            registration.resumeWithExistingAssetLock(
                1, lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP),
                7, keySet(), 2, 3,
            )
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
        assertFalse(called)
    }

    @Test
    fun `registration leaves the slot check to Rust and surfaces its refusal`() = runTest {
        var forwardedIndex = -1
        val registration = IdentityRegistration(
            resumeNative = ResumeIdentityNativeCall { _, _, _, index, _, _, _, _, _ ->
                forwardedIndex = index
                throw DashSDKException(
                    code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 114,
                    message = """{"outPoint":"04:3","recordedIdentityIndex":7,"requestedIdentityIndex":8}""",
                    consensusError = null,
                    paymentDelivery = PaymentDelivery.NOT_SENT,
                )
            },
        )

        val failure = runCatching {
            registration.resumeWithExistingAssetLock(
                1, lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION),
                8, keySet(identityIndex = 8), 2, 3,
            )
        }
        // No Kotlin check: the slot reaches Rust, whose refusal is typed.
        assertEquals(8, forwardedIndex)
        val error = failure.exceptionOrNull()
        assertTrue("$error", error is DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch)
        error as DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch
        assertEquals(7L, error.recordedIdentityIndex)
        assertEquals(8L, error.requestedIdentityIndex)
        assertEquals(PaymentDelivery.NOT_SENT, error.delivery)
    }

    @Test
    fun `registration leaves the key check to Rust and surfaces its refusal`() = runTest {
        var called = false
        val registration = IdentityRegistration(
            resumeNative = ResumeIdentityNativeCall { _, _, _, _, _, _, _, _, _ ->
                called = true
                throw DashSDKException(
                    code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 115,
                    message = """{"outPoint":"04:3","identityIndex":7,"keyIds":[0]}""",
                    consensusError = null,
                    paymentDelivery = PaymentDelivery.LOCK_HELD,
                )
            },
        )

        val failure = runCatching {
            registration.resumeWithExistingAssetLock(
                1,
                lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION),
                7,
                keySet(identityIndex = 8),
                2,
                3,
            )
        }
        assertTrue(called)
        val error = failure.exceptionOrNull()
        assertTrue("$error", error is DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot)
        error as DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot
        assertEquals(7L, error.identityIndex)
        assertEquals(listOf(0L), error.keyIds)
        assertEquals(PaymentDelivery.LOCK_HELD, error.delivery)
    }

    @Test
    fun `manager teardown waits for registration resolver borrow`() = runBlocking {
        val gate = TeardownGate()
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val registration = IdentityRegistration(
            gate = gate,
            resumeNative = ResumeIdentityNativeCall { _, _, _, _, _, _, _, _, _ ->
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                IdentityRegistrationNativeResult(ByteArray(32), 55)
            },
            destroyManagedIdentity = {},
        )
        val operation = async(Dispatchers.Default) {
            registration.resumeWithExistingAssetLock(
                1, lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION),
                7, keySet(), 2, 3,
            )
        }
        assertTrue(entered.await(5, TimeUnit.SECONDS))
        var closed = false
        val closer = launch(Dispatchers.Default) {
            gate.closeAndAwait()
            closed = true
        }
        delay(100)
        assertFalse(closed)
        release.countDown()
        operation.await()
        closer.join()
        assertTrue(closed)
    }

    private fun keySet(identityIndex: Int = 7) = RegistrationKeySet(
        identityIndex = identityIndex,
        rows = listOf(key()),
    )

    // Resume carries the rich base MASTER row; Rust checks it against the
    // key the wallet derives at the tracked lock's slot, below JNI.
    private fun key() = IdentityPubkey(
        keyId = 0,
        keyType = KeyType.ECDSA_SECP256K1,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.MASTER,
        pubkeyBytes = ByteArray(33) { 2 },
    )

    private fun lock(type: TrackedAssetLock.FundingType) = TrackedAssetLock(
        outpointTxid = ByteArray(32) { 4 },
        outpointVout = 3,
        fundingType = type,
        status = TrackedAssetLock.Status.BUILT,
        registrationIndex = 7,
        instantLockPresent = false,
        chainLockHeight = 0,
    )
}
