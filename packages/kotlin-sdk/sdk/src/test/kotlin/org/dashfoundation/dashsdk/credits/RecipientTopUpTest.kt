package org.dashfoundation.dashsdk.credits

import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityTopUpNativeResult
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * [IdentityCredits]' bindings of the top-up to any identity
 * (dashpay/platform#5924): each forwards its arguments unchanged to one JNI
 * call and decides nothing — which locks resume, and to whom, is Rust's.
 */
class RecipientTopUpTest {

    private val lockTxid = ByteArray(32) { 5 }

    private fun lock(
        type: TrackedAssetLock.FundingType,
        recipient: ByteArray? = null,
        unassigned: Boolean = false,
    ) = TrackedAssetLock(
        outpointTxid = lockTxid,
        outpointVout = 9,
        fundingType = type,
        status = TrackedAssetLock.Status.CHAIN_LOCKED,
        registrationIndex = 3,
        instantLockPresent = true,
        chainLockHeight = 100,
        identityRecipient = recipient,
        identityRecipientUnassigned = unassigned,
    )

    /** Records every call; answers with [resumeResult] or throws [failure]. */
    private class FakeNative(
        val resumeResult: IdentityTopUpNativeResult =
            IdentityTopUpNativeResult(ByteArray(32) { 7 }, 4_000L),
        val failure: DashSDKException? = null,
        /** The 36-byte outpoint the external top-up reports, if it built a lock. */
        val built: ByteArray? = null,
        /** Whether native reaches the build callback, as the JNI does. */
        val reportsAtBuild: Boolean = false,
        /**
         * What native writes to the outpoint output on return, when it differs
         * from [built] (Rust clears it for a lock abandoned before send).
         */
        val returned: ByteArray? = built,
    ) : UnexpectedTopUpNative() {
        val calls = mutableListOf<List<Any>>()

        /** What the external top-up did, in order, the build callback included. */
        val events = mutableListOf<String>()

        override fun topUpExternalIdentityFromCore(
            walletHandle: Long,
            identityId: ByteArray,
            amountDuffs: Long,
            maxFeeDuffs: Long,
            accountIndex: Int,
            coreSignerHandle: Long,
            outOutpoint: ByteArray,
            onAssetLockBuilt: AssetLockBuiltBridge?,
        ): Long {
            calls += listOf("external", walletHandle, identityId, amountDuffs, accountIndex, coreSignerHandle, maxFeeDuffs)
            if (reportsAtBuild) built?.let { onAssetLockBuilt?.onAssetLockBuilt(it.copyOf()) }
            events += "native returns"
            returned?.copyInto(outOutpoint)
            failure?.let { throw it }
            return 9_000L
        }

        override fun resumeTopUpToRecordedRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): IdentityTopUpNativeResult {
            calls += listOf("resume", walletHandle, outpointTxid, outpointVout, coreSignerHandle)
            failure?.let { throw it }
            return resumeResult
        }

        override fun assignTopUpRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            identityId: ByteArray,
            acknowledgeUnknownConsumption: Boolean,
        ) {
            calls += listOf(
                "assign",
                walletHandle,
                outpointTxid,
                outpointVout,
                identityId,
                acknowledgeUnknownConsumption,
            )
            failure?.let { throw it }
        }
    }

    @Test
    fun shouldForwardAnExternalTopUpUnchangedAndReturnTheProvedBalance() = runTest {
        val native = FakeNative()
        val identity = ByteArray(32) { 3 }

        val balance = IdentityCredits(native = native)
            .topUpExternalIdentityFromCore(1L, identity, 60_000L, 0, 2L) { fail("nothing was built") }

        assertEquals(9_000L, balance)
        val call = native.calls.single()
        assertEquals(listOf("external", 1L), call.take(2))
        assertArrayEquals(identity, call[2] as ByteArray)
        assertEquals(60_000L, call[3])
        assertEquals(0, call[4])
        assertEquals(2L, call[5])
        assertEquals("no ceiling by default", CreditsNative.NO_FEE_CEILING, call[6])
    }

    /** The fee the user approved reaches native unchanged; Rust enforces it. */
    @Test
    fun shouldForwardTheApprovedFeeCeiling() = runTest {
        val native = FakeNative()

        IdentityCredits(native = native).topUpExternalIdentityFromCore(
            1L,
            ByteArray(32) { 3 },
            60_000L,
            0,
            2L,
            maxFeeDuffs = 22_600L,
        ) { fail("nothing was built") }

        assertEquals(22_600L, native.calls.single()[6])
    }

    /** A negative ceiling is refused before native is called. */
    @Test
    fun shouldRefuseANegativeFeeCeiling() = runTest {
        val native = FakeNative()

        val failure = runCatching {
            IdentityCredits(native = native).topUpExternalIdentityFromCore(
                1L,
                ByteArray(32) { 3 },
                60_000L,
                0,
                2L,
                maxFeeDuffs = -1L,
            ) {}
        }.exceptionOrNull()

        assertTrue(failure is IllegalArgumentException)
        assertTrue(native.calls.isEmpty())
    }

    /**
     * A refusal over the ceiling builds nothing, so no outpoint is reported,
     * and it reaches the host typed with the fee it would have paid.
     */
    @Test
    fun shouldTypeAFeeAboveTheCeilingAndReportNoLock() = runTest {
        val native = FakeNative(
            failure = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 94,
                """{"feeDuffs":37400,"maxFeeDuffs":22600}""",
            ),
        )

        val failure = runCatching {
            IdentityCredits(native = native).topUpExternalIdentityFromCore(
                1L,
                ByteArray(32) { 3 },
                60_000L,
                0,
                2L,
                maxFeeDuffs = 22_600L,
            ) { fail("nothing was built") }
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling)
        failure as DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling
        assertEquals(37_400uL, failure.feeDuffs)
        assertEquals(22_600uL, failure.maxFeeDuffs)
    }

    /**
     * A lock built before the call failed is reported before the error, so the
     * host resumes that outpoint instead of re-sending with a new lock.
     */
    @Test
    fun shouldReportTheBuiltOutpointBeforeAnUnconfirmedOutcome() = runTest {
        val raw = ByteArray(36) { (it + 1).toByte() }
        val native = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "may have been sent"),
            built = raw,
        )
        val reported = mutableListOf<ManagedPlatformWallet.AssetLockBuiltOutPoint>()

        val failure = runCatching {
            IdentityCredits(native = native)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { reported += it }
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed)
        assertEquals(listOf(ManagedPlatformWallet.AssetLockBuiltOutPoint.fromRawBytes(raw)), reported)
        assertArrayEquals(raw.copyOf(32), reported.single().txid)
        assertEquals(0x24232221, reported.single().vout)
    }

    /** Stands in for Rust's handback failure, which needs the native library. */
    private val handback: (String, Throwable) -> DashSdkError = { what, cause ->
        DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed("handback: $what", cause)
    }

    /**
     * A callback that throws after the top-up paid does not hide the
     * payment: the call fails with Rust's handback class, never a classless
     * host exception, a cancellation included.
     */
    @Test
    fun shouldReportAPaidTopUpWithTheHandbackClassWhenTheCallbackThrows() = runTest {
        for (thrown in listOf(IllegalStateException("receipt"), kotlinx.coroutines.CancellationException("gone"))) {
            val native = FakeNative(built = ByteArray(36) { 1 })

            val failure = runCatching {
                IdentityCredits(native = native, handback = handback)
                    .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { throw thrown }
            }.exceptionOrNull()

            assertTrue("$thrown: $failure", failure is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed)
            assertTrue(failure!!.message!!.startsWith("handback: the asset lock built callback"))
            assertEquals(thrown, failure.cause)
        }
    }

    /** A callback that throws after a native failure keeps the native error. */
    @Test
    fun shouldKeepTheNativeFailureWhenTheCallbackThrows() = runTest {
        val native = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "may have been sent"),
            built = ByteArray(36) { 1 },
        )
        val thrown = IllegalStateException("receipt")

        val failure = runCatching {
            IdentityCredits(native = native, handback = handback)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { throw thrown }
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed)
        assertTrue(failure!!.message!!.startsWith("may have been sent"))
        assertTrue(failure.suppressed.contains(thrown))
    }

    /**
     * Native reports the lock at build time, inside the call, so a host
     * killed during the call has already recorded it; the callback is not
     * called again once the call returns.
     */
    @Test
    fun shouldReportTheBuiltOutpointAtBuildTimeOnlyOnce() = runTest {
        val raw = ByteArray(36) { (it + 1).toByte() }
        val native = FakeNative(built = raw, reportsAtBuild = true)

        val balance = IdentityCredits(native = native)
            .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {
                assertEquals(ManagedPlatformWallet.AssetLockBuiltOutPoint.fromRawBytes(raw), it)
                native.events += "reported"
            }

        assertEquals(9_000L, balance)
        assertEquals("reported inside the call, once", listOf("reported", "native returns"), native.events)
    }

    /**
     * A build-time callback that throws does not stop the top-up, and a
     * paid top-up is still reported with Rust's handback class; a native
     * failure keeps its error with the callback's suppressed.
     */
    @Test
    fun shouldHoldAPaidTopUpWhenTheBuildTimeCallbackThrows() = runTest {
        val thrown = IllegalStateException("receipt")
        val paid = FakeNative(built = ByteArray(36) { 1 }, reportsAtBuild = true)
        val failure = runCatching {
            IdentityCredits(native = paid, handback = handback)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { throw thrown }
        }.exceptionOrNull()
        assertTrue("$failure", failure is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed)
        assertTrue(failure!!.message!!.startsWith("handback: the asset lock built callback"))
        assertEquals(listOf("native returns"), paid.events)

        val unconfirmed = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "may have been sent"),
            built = ByteArray(36) { 1 },
            reportsAtBuild = true,
        )
        val kept = runCatching {
            IdentityCredits(native = unconfirmed, handback = handback)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { throw thrown }
        }.exceptionOrNull()
        assertTrue(kept!!.message!!.startsWith("may have been sent"))
        assertTrue(kept.suppressed.contains(thrown))
    }

    /**
     * A lock reported at build time and then removed before anything was
     * sent fails with code 93, which tells the host to drop its record.
     * Rust clears the outpoint output for code 93, so the build-time
     * callback is the only place the host sees this lock.
     */
    @Test
    fun shouldFailWithAbandonedBeforeSendAfterReportingTheBuild() = runTest {
        val raw = ByteArray(36) { (it + 1).toByte() }
        val native = FakeNative(
            failure = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 93,
                "asset lock abandoned before it was sent",
            ),
            built = raw,
            reportsAtBuild = true,
            returned = ByteArray(36),
        )
        val reported = mutableListOf<ManagedPlatformWallet.AssetLockBuiltOutPoint>()

        val failure = runCatching {
            IdentityCredits(native = native)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {
                    reported += it
                    native.events += "reported"
                }
        }.exceptionOrNull()

        assertTrue("$failure", failure is DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend)
        assertEquals(listOf(ManagedPlatformWallet.AssetLockBuiltOutPoint.fromRawBytes(raw)), reported)
        assertEquals("reported before native returns", listOf("reported", "native returns"), native.events)
    }

    /**
     * An outpoint that cannot be decoded at build time never reaches the
     * host there, so the outpoint native returns is still delivered after
     * the call.
     */
    @Test
    fun shouldDeliverTheReturnedOutpointWhenTheBuildTimeOneCannotBeDecoded() = runTest {
        val raw = ByteArray(36) { (it + 1).toByte() }
        val native = FakeNative(built = ByteArray(35), reportsAtBuild = true, returned = raw)
        val reported = mutableListOf<ManagedPlatformWallet.AssetLockBuiltOutPoint>()

        val balance = IdentityCredits(native = native)
            .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) { reported += it }

        assertEquals(9_000L, balance)
        assertEquals(listOf(ManagedPlatformWallet.AssetLockBuiltOutPoint.fromRawBytes(raw)), reported)
    }

    /**
     * A build-time decoding failure with no outpoint returned (a lock
     * abandoned before send) is not dropped: the host never saw the lock.
     */
    @Test
    fun shouldNotDropABuildTimeDecodingFailureWhenNoOutpointIsReturned() = runTest {
        val native = FakeNative(
            failure = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 93,
                "asset lock abandoned before it was sent",
            ),
            built = ByteArray(35),
            reportsAtBuild = true,
            returned = ByteArray(36),
        )

        val failure = runCatching {
            IdentityCredits(native = native)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {
                    fail("nothing could be decoded")
                }
        }.exceptionOrNull()

        assertTrue("$failure", failure is DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend)
        // Coroutine stack-trace recovery may rethrow a copy whose cause is
        // the original, which carries the suppressed decoding failure.
        val suppressed = generateSequence(failure) { it.cause }.flatMap { it.suppressed.asSequence() }
        assertTrue(suppressed.any { it is IllegalArgumentException })
    }

    @Test
    fun shouldNotReportAnOutpointWhenNothingWasBuilt() = runTest {
        val native = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 7, "identity not found"),
        )
        val failure = runCatching {
            IdentityCredits(native = native)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {
                    fail("nothing was built")
                }
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.NotFound)
    }

    /**
     * A lock built but removed before anything was sent (its row could not be
     * stored) comes back as [DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend]
     * (code 93) with an all-zero outpoint: the callback is not called, which
     * tells the host a retry is safe.
     */
    @Test
    fun shouldNotReportAnOutpointForALockAbandonedBeforeItWasSent() = runTest {
        val native = FakeNative(
            failure = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 93,
                "asset lock abandoned before it was sent",
            ),
            built = ByteArray(36),
        )
        val failure = runCatching {
            IdentityCredits(native = native)
                .topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {
                    fail("nothing was sent")
                }
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend)
    }

    /**
     * Assigning a lock that records no recipient without the acknowledgement
     * is refused natively with 90, typed for the host to ask the user.
     */
    @Test
    fun shouldSurfaceAnUnacknowledgedAssignmentAsAssetLockConsumptionUnknown() = runTest {
        val native = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 90, "may already be spent"),
        )
        val failure = runCatching {
            IdentityCredits(native = native).assignTopUpRecipient(
                1L,
                lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, unassigned = true),
                ByteArray(32) { 4 },
                acknowledgeUnknownConsumption = false,
            )
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.AssetLockConsumptionUnknown)
    }

    @Test
    fun shouldResumeEveryIdentityTopUpLockByOutpointWithoutNamingAnIdentity() = runTest {
        val paid = ByteArray(32) { 7 }
        val native = FakeNative(resumeResult = IdentityTopUpNativeResult(paid, 4_000L))
        val credits = IdentityCredits(native = native)

        // Bound, unbound with a recipient, and unassigned alike: Rust decides.
        for (lock in listOf(
            lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP),
            lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, recipient = paid),
            lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, unassigned = true),
        )) {
            assertEquals(
                IdentityTopUpResult(paid, 4_000L),
                credits.resumeTopUpToRecordedRecipient(1L, lock, 2L),
            )
        }

        assertEquals(3, native.calls.size)
        for (call in native.calls) {
            assertEquals("resume", call[0])
            assertArrayEquals(lockTxid, call[2] as ByteArray)
            assertEquals(9, call[3])
            assertEquals(2L, call[4])
        }
    }

    /**
     * A resume whose recorded identity could not be looked up keeps the lock
     * held: the error carries Rust's `LockHeld` class, the held outpoint and
     * no retry, so the app resumes that lock and never funds a second one.
     * The same code (80) from a fresh top-up that built nothing is retryable;
     * only the native result tells them apart.
     */
    @Test
    fun shouldCarryAHeldLockAndNoRetryWhenAResumesLookupFails() = runTest {
        val held = lockTxid + byteArrayOf(9, 0, 0, 0)
        val native = FakeNative(
            failure = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 80,
                "identity lookup failed",
                0,
                0,
                3, // LockHeld
                false,
                held,
            ),
        )
        val failure = runCatching {
            IdentityCredits(native = native).resumeTopUpToRecordedRecipient(
                1L,
                lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND),
                2L,
            )
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.IdentityLookupFailed)
        val error = failure as DashSdkError
        assertEquals(PaymentDelivery.LOCK_HELD, error.delivery)
        assertFalse(error.isRetryable)
        assertArrayEquals(lockTxid, error.heldAssetLock!!.txid)
        assertEquals(9, error.heldAssetLock!!.vout)
    }

    @Test
    fun shouldSurfaceAnUnassignedLockRefusalAsAssetLockRecipientUnknown() = runTest {
        val native = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 89, "assign a recipient"),
        )
        val failure = runCatching {
            IdentityCredits(native = native).resumeTopUpToRecordedRecipient(
                1L,
                lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, unassigned = true),
                2L,
            )
        }.exceptionOrNull()

        assertTrue(failure is DashSdkError.PlatformWallet.AssetLockRecipientUnknown)
    }

    @Test
    fun shouldForwardAnAssignmentUnchangedAndMapAMismatch() = runTest {
        val identity = ByteArray(32) { 4 }
        val native = FakeNative()
        val unassigned = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, unassigned = true)

        IdentityCredits(native = native).assignTopUpRecipient(
            1L,
            unassigned,
            identity,
            acknowledgeUnknownConsumption = false,
        )
        IdentityCredits(native = native).assignTopUpRecipient(
            1L,
            unassigned,
            identity,
            acknowledgeUnknownConsumption = true,
        )

        val (call, acknowledged) = native.calls
        assertEquals(listOf("assign", 1L), call.take(2))
        assertArrayEquals(lockTxid, call[2] as ByteArray)
        assertEquals(9, call[3])
        assertArrayEquals(identity, call[4] as ByteArray)
        assertEquals(false, call[5])
        assertEquals(true, acknowledged[5])

        val mismatch = FakeNative(
            failure = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 61, "cannot be resumed to"),
        )
        val failure = runCatching {
            IdentityCredits(native = mismatch).assignTopUpRecipient(
                1L,
                unassigned,
                identity,
                acknowledgeUnknownConsumption = true,
            )
        }.exceptionOrNull()
        assertTrue(failure is DashSdkError.PlatformWallet.AssetLockRecipientMismatch)
    }

    @Test
    fun shouldRefuseAnIdentityIdThatIsNot32BytesBeforeJni() = runTest {
        val native = FakeNative()
        val credits = IdentityCredits(native = native)

        assertTrue(
            runCatching {
                credits.topUpExternalIdentityFromCore(1L, ByteArray(31), 60_000L, 0, 2L) {}
            }.exceptionOrNull() is IllegalArgumentException,
        )
        assertTrue(
            runCatching {
                credits.assignTopUpRecipient(
                    1L,
                    lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND),
                    ByteArray(33),
                    acknowledgeUnknownConsumption = true,
                )
            }.exceptionOrNull() is IllegalArgumentException,
        )
        assertTrue(native.calls.isEmpty())
    }

    /** Blocks every payment until [release], as a native call that cannot see cancellation. */
    private class BlockingNative : UnexpectedTopUpNative() {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)

        private fun block() {
            entered.countDown()
            release.await()
        }

        override fun topUpExternalIdentityFromCore(
            walletHandle: Long,
            identityId: ByteArray,
            amountDuffs: Long,
            maxFeeDuffs: Long,
            accountIndex: Int,
            coreSignerHandle: Long,
            outOutpoint: ByteArray,
            onAssetLockBuilt: AssetLockBuiltBridge?,
        ): Long {
            block()
            return 9_000L
        }

        override fun resumeTopUpToRecordedRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): IdentityTopUpNativeResult {
            block()
            return IdentityTopUpNativeResult(ByteArray(32) { 7 }, 4_000L)
        }

        override fun assignTopUpRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            identityId: ByteArray,
            acknowledgeUnknownConsumption: Boolean,
        ) = Unit
    }

    /**
     * A payment that completes after its caller was cancelled is still
     * returned: dropping it would hide a top-up that happened, and a retry
     * with a new lock would pay the identity twice.
     */
    @Test
    fun shouldReturnACompletedPaymentToACancelledCaller() = runBlocking {
        val payments: List<Pair<Long, suspend (IdentityCredits) -> Long>> = listOf(
            9_000L to { it.topUpExternalIdentityFromCore(1L, ByteArray(32) { 3 }, 60_000L, 0, 2L) {} },
            4_000L to {
                it.resumeTopUpToRecordedRecipient(
                    1L,
                    lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, ByteArray(32) { 7 }),
                    2L,
                ).newBalance
            },
        )
        for ((expected, pay) in payments) {
            val native = BlockingNative()
            val credits = IdentityCredits(native = native)
            val received = CompletableDeferred<Long>()
            val caller = launch(Dispatchers.Default) {
                received.complete(pay(credits))
            }
            try {
                assertTrue("payment never started", native.entered.await(5, TimeUnit.SECONDS))
                caller.cancel()
            } finally {
                // Released even when the start check fails, so the blocked
                // worker cannot hang runBlocking.
                native.release.countDown()
            }
            withTimeout(5_000) { caller.join() }

            assertTrue("completed payment was dropped", received.isCompleted)
            assertEquals(expected, received.await())
        }
    }
}
