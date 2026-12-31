package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.WalletDrainNative
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.UUID

/**
 * Decoding of what `WalletDrainNative` returns, with no native library: the
 * layouts are pinned on the Rust side by
 * `rs-unified-sdk-jni/src/wallet_drain.rs`'s `pack_outcome` / `pack_preview`
 * tests, and here against the same bytes. Mirrors the decoding cases of
 * `packages/swift-sdk/SwiftTests/SwiftDashSDKTests/WalletDrainTests.swift`.
 */
class WalletDrainTest {

    /** A packed outcome as `pack_outcome` lays it out. */
    private fun packedOutcome(
        state: Int,
        hasOutpoint: Boolean,
        txid: ByteArray = ByteArray(32),
        vout: Int = 0,
        errorCode: Int = 0,
        consensusCode: Int = 0,
        consensusKind: Int = 0,
        paymentDelivery: Int = 0,
        retryable: Boolean = false,
        heldAssetLock: ByteArray? = null,
        platformRefusal: Boolean = false,
        message: String = "",
    ): ByteArray {
        val text = message.toByteArray(Charsets.UTF_8)
        return ByteBuffer.allocate(WalletDrainOutcome.HEADER_SIZE + text.size)
            .order(ByteOrder.LITTLE_ENDIAN)
            .put(state.toByte())
            .put(if (hasOutpoint) 1 else 0)
            .put(txid)
            .putInt(vout)
            .putInt(errorCode)
            .putInt(consensusCode)
            .putInt(consensusKind)
            .putInt(paymentDelivery)
            .put(if (retryable) 1 else 0)
            .put(if (heldAssetLock != null) 1 else 0)
            .put(heldAssetLock ?: ByteArray(36))
            .put(if (platformRefusal) 1 else 0)
            .put(text)
            .array()
    }

    @Test
    fun shouldDecodeAPendingOutcomeWithItsOutpointAndTheErrorBesideIt() {
        val txid = ByteArray(32) { (it + 1).toByte() }
        // 1020: ErrorTransactionBroadcastUnconfirmed (20) in the wallet range.
        val outcome = WalletDrainOutcome.decode(
            packedOutcome(
                state = 1,
                hasOutpoint = true,
                txid = txid,
                vout = 3,
                errorCode = 1020,
                message = "résumé: unresolved",
            ),
        )

        assertEquals(WalletDrainOutcome.State.Pending, outcome.state)
        assertEquals(WalletDrainOutpoint(txid, 3), outcome.outpoint)
        assertArrayEquals(txid, outcome.outpoint!!.txidWire)
        assertTrue(
            "the error keeps its type",
            outcome.error is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed,
        )
        // The typed error appends its own do-not-retry notice to Rust's text.
        assertTrue(
            "the message is read as UTF-8: ${outcome.error!!.message}",
            outcome.error!!.message!!.startsWith("résumé: unresolved"),
        )
    }

    /**
     * A failed drain's error keeps Rust's payment class, as a thrown
     * exception would: its delivery, the wallet's retry and the held lock.
     */
    @Test
    fun shouldKeepThePaymentClassOfTheErrorBesideTheOutcome() {
        val held = ByteArray(36) { if (it < 32) 5 else 0 }.also { it[32] = 2 }
        // 1006: ErrorWalletOperation (6); delivery 3: LockHeld.
        val lockHeld = WalletDrainOutcome.decode(
            packedOutcome(
                state = 1,
                hasOutpoint = true,
                errorCode = 1006,
                paymentDelivery = 3,
                heldAssetLock = held,
                message = "proof wait timed out",
            ),
        ).error!!
        assertEquals(PaymentDelivery.LOCK_HELD, lockHeld.delivery)
        assertFalse(lockHeld.isRetryable)
        assertEquals(AssetLockBuiltOutPoint.fromRawBytes(held), lockHeld.heldAssetLock)

        // delivery 1: NotSent, with the wallet's retry (the only class Rust
        // sends it with).
        val notSent = WalletDrainOutcome.decode(
            packedOutcome(
                state = 1,
                hasOutpoint = true,
                errorCode = 1006,
                paymentDelivery = 1,
                retryable = true,
            ),
        ).error!!
        assertEquals(PaymentDelivery.NOT_SENT, notSent.delivery)
        assertTrue(notSent.isRetryable)
        assertNull(notSent.heldAssetLock)

        // delivery 2: MaybeSent; no held lock, no retry.
        val maybeSent = WalletDrainOutcome.decode(
            packedOutcome(state = 1, hasOutpoint = true, errorCode = 1006, paymentDelivery = 2),
        ).error!!
        assertEquals(PaymentDelivery.MAYBE_SENT, maybeSent.delivery)
        assertFalse(maybeSent.isRetryable)
        assertNull(maybeSent.heldAssetLock)
        assertFalse(maybeSent.isPlatformRefusal)
    }

    /**
     * A drain Platform refused keeps Rust's marker beside its consensus code
     * and its MAYBE_SENT class, as a thrown exception would.
     */
    @Test
    fun shouldKeepThePlatformRefusalMarkerOfTheErrorBesideTheOutcome() {
        val refused = WalletDrainOutcome.decode(
            packedOutcome(
                state = 1,
                hasOutpoint = true,
                errorCode = 1099,
                consensusCode = 40706,
                consensusKind = 4,
                paymentDelivery = 2,
                platformRefusal = true,
                message = "refused",
            ),
        ).error!!
        assertTrue(refused.isPlatformRefusal)
        assertEquals(40706, refused.consensusError?.code)
        assertEquals(PaymentDelivery.MAYBE_SENT, refused.delivery)
        assertTrue(refused.message!!.startsWith("refused"))
    }

    /**
     * The packed-outcome layout and the drain's arguments are named by the
     * JNI entry points: a native library that still packs an older header
     * (the 50-byte one, or the 92-byte one without the Platform refusal
     * flag), or whose drain lacks the recipient minimum or the evidence slot,
     * exports no `fundFromWalletDrainV6`, so this SDK fails to link it before a
     * drain runs instead of misreading its arguments or decoding the old bytes
     * after funds moved. Change the suffix with the layout or the arguments.
     */
    @Test
    fun shouldReachTheDrainThroughTheEntryPointsThatNameItsLayout() {
        val natives = WalletDrainNative::class.java.declaredMethods
            .filter { java.lang.reflect.Modifier.isNative(it.modifiers) }
            .map { it.name }
            .toSet()
        assertTrue(natives.containsAll(setOf("fundFromWalletDrainV6", "statusV3")))
        assertFalse("fundFromWalletDrain" in natives)
        assertFalse("fundFromWalletDrainV5" in natives)
        assertFalse("fundFromWalletDrainV4" in natives)
        assertFalse("fundFromWalletDrainV3" in natives)
        assertFalse("fundFromWalletDrainV2" in natives)
        assertFalse("status" in natives)
        assertFalse("statusV2" in natives)
        assertEquals(93, WalletDrainOutcome.HEADER_SIZE)
    }

    @Test
    fun shouldDecodeACompletedOutcomeThatAlsoCarriesAnError() {
        // A repeated operation id reports "already consumed" (24) beside Completed.
        val outcome = WalletDrainOutcome.decode(
            packedOutcome(state = 2, hasOutpoint = true, vout = 0, errorCode = 1024, message = "used"),
        )

        assertEquals(WalletDrainOutcome.State.Completed, outcome.state)
        assertNotNull(outcome.outpoint)
        assertTrue(outcome.error is DashSdkError.PlatformWallet.AssetLockAlreadyConsumed)
    }

    @Test
    fun shouldDecodeASuccessfulOutcomeWithNoOutpointAndNoError() {
        val outcome = WalletDrainOutcome.decode(packedOutcome(state = 0, hasOutpoint = false))

        assertEquals(WalletDrainOutcome.State.NotSent, outcome.state)
        assertNull(outcome.outpoint)
        assertNull(outcome.error)
    }

    @Test
    fun shouldKeepAnOutcomeItCannotReadPendingAndNeverThrow() {
        val unknownState = WalletDrainOutcome.decode(
            packedOutcome(state = 9, hasOutpoint = true, vout = 1),
        )
        assertEquals(WalletDrainOutcome.State.Pending, unknownState.state)
        assertNotNull("a readable outpoint survives", unknownState.outpoint)
        assertTrue(unknownState.error is DashSdkError.SerializationError)

        val truncated = WalletDrainOutcome.decode(ByteArray(WalletDrainOutcome.HEADER_SIZE - 1))
        assertEquals(WalletDrainOutcome.State.Pending, truncated.state)
        assertNull(truncated.outpoint)
        assertTrue(truncated.error is DashSdkError.SerializationError)

        // A "completed" whose outpoint cannot be used is not reported as completed.
        val badVout = WalletDrainOutcome.decode(
            packedOutcome(state = 2, hasOutpoint = true, vout = -1),
        )
        assertEquals(WalletDrainOutcome.State.Pending, badVout.state)
        assertNull(badVout.outpoint)
        assertTrue(badVout.error is DashSdkError.SerializationError)
    }

    @Test
    fun shouldReportAnUnresolvedCallAsPendingWithoutAnOutpoint() {
        val error = DashSdkError.InvalidState("closed")
        val outcome = WalletDrainOutcome.unresolved(error)

        assertEquals(WalletDrainOutcome.State.Pending, outcome.state)
        assertNull(outcome.outpoint)
        assertSame(error, outcome.error)
    }

    @Test
    fun shouldDecodeAPreviewAndItsAbsentEstimates() {
        val ready = WalletDrainPreview.decode(
            longArrayOf(0, 4, 31_200_000, 100_000_000, 1, 985, 1, 31_099_015_000, 1, 31_199_015),
        )
        assertEquals(
            WalletDrainPreview(
                candidateInputCount = 4,
                candidateBalanceDuffs = 31_200_000,
                poolFeeCredits = 100_000_000,
                estimatedL1FeeDuffs = 985,
                estimatedRecipientCredits = 31_099_015_000,
                estimatedLockDuffs = 31_199_015,
                status = WalletDrainPreview.Status.Ready,
            ),
            ready,
        )

        // The flags decide, not the value slots beside them.
        val limited = WalletDrainPreview.decode(longArrayOf(2, 101, 1_000_000, 100_000, 0, 77, 0, 88, 0, 99))
        assertEquals(WalletDrainPreview.Status.InputLimitMayBeExceeded, limited.status)
        assertNull(limited.estimatedL1FeeDuffs)
        assertNull(limited.estimatedRecipientCredits)
        assertNull(limited.estimatedLockDuffs)
    }

    @Test
    fun shouldRefuseAMalformedPreview() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            WalletDrainPreview.decode(longArrayOf(0, 1, 2))
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            WalletDrainPreview.decode(longArrayOf(3, 0, 0, 0, 0, 0, 0, 0, 0, 0))
        }
        // An unsigned amount past Long.MAX_VALUE arrives negative.
        assertThrows(DashSdkError.SerializationError::class.java) {
            WalletDrainPreview.decode(longArrayOf(0, 1, -1, 0, 0, 0, 0, 0, 0, 0))
        }
    }

    @Test
    fun shouldEncodeAnOperationIdAsTheUuidsBytesMostSignificantFirst() {
        val uuid = UUID.fromString("00112233-4455-6677-8899-aabbccddeeff")
        val bytes = uuid.toWalletDrainOperationIdBytes()

        // The same 16 bytes Swift's `UUID.uuid` holds for this string.
        assertArrayEquals(
            byteArrayOf(
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
                0x88.toByte(), 0x99.toByte(), 0xaa.toByte(), 0xbb.toByte(),
                0xcc.toByte(), 0xdd.toByte(), 0xee.toByte(), 0xff.toByte(),
            ),
            bytes,
        )
        assertEquals(uuid, walletDrainOperationIdFromBytes(bytes))
        assertNull(walletDrainOperationIdFromBytes(ByteArray(15)))
        assertNull(walletDrainOperationIdFromBytes(ByteArray(17)))
    }

    /**
     * The host's own fact: whether one of its drain calls is active. What a
     * status read reports while one is, is Rust's rule (instrumented
     * `WalletDrainFfiTest`).
     */
    @Test
    fun shouldCountActiveCallsPerManagerWalletAndOperationId() {
        val walletId = ByteArray(32) { 3 }
        val id = UUID.randomUUID()
        assertTrue(!WalletDrainActiveCalls.isActive(7L, walletId, id))
        val first = WalletDrainActiveCalls.enter(7L, walletId, id)
        val second = WalletDrainActiveCalls.enter(7L, walletId, id)
        WalletDrainActiveCalls.leave(first)
        assertTrue("one returning call does not clear another's", WalletDrainActiveCalls.isActive(7L, walletId, id))
        assertTrue("another manager's call is not this one's", !WalletDrainActiveCalls.isActive(8L, walletId, id))
        WalletDrainActiveCalls.leave(second)
        assertTrue(!WalletDrainActiveCalls.isActive(7L, walletId, id))
    }

    /**
     * Leaving only decrements the counter it was handed (nothing is built or
     * removed after the drain ran); the next call in drops counters left at
     * zero, and an operation entered again is counted afresh.
     */
    @Test
    fun shouldDropFinishedCallsOnTheNextEnterAndCountAReturningOperationAgain() {
        val walletId = ByteArray(32) { 4 }
        val first = UUID.randomUUID()
        val second = UUID.randomUUID()
        val a = WalletDrainActiveCalls.enter(9L, walletId, first)
        val b = WalletDrainActiveCalls.enter(9L, walletId, second)
        WalletDrainActiveCalls.leave(a)
        WalletDrainActiveCalls.leave(b)
        assertTrue(!WalletDrainActiveCalls.isActive(9L, walletId, first))
        val tracked = WalletDrainActiveCalls.trackedForTest()
        assertTrue(tracked >= 2)

        // An unrelated operation enters: both finished counters are dropped.
        val other = WalletDrainActiveCalls.enter(9L, walletId, UUID.randomUUID())
        assertTrue("finished counters are removed", WalletDrainActiveCalls.trackedForTest() <= tracked - 1)
        WalletDrainActiveCalls.leave(other)

        val again = WalletDrainActiveCalls.enter(9L, walletId, first)
        assertTrue("an operation entered again is counted afresh", WalletDrainActiveCalls.isActive(9L, walletId, first))
        WalletDrainActiveCalls.leave(again)
        assertTrue(!WalletDrainActiveCalls.isActive(9L, walletId, first))
    }

    /**
     * Both drain forms take their fallback from [preparedDrainOutcome], which runs the loader
     * before it reads Rust's prepared handback failure: the loader is what installs it, so on the
     * first drain of a process, read first, it could still be null, and an outcome the heap could
     * not hold after the drain ran would surface as a bare OutOfMemoryError. A library that cannot
     * prepare it throws from the loader, before anything is read.
     */
    @Test
    fun shouldRunTheLoaderBeforeReadingThePreparedOutcome() {
        val seen = mutableListOf<String>()
        val error = DashSdkError.InternalError("prepared")
        val outcome = preparedDrainOutcome(load = { seen += "load" }, prepared = { seen += "read"; error })
        assertEquals(listOf("load", "read"), seen)
        assertSame(error, outcome?.error)
        assertEquals(WalletDrainOutcome.State.Pending, outcome?.state)
        assertNull(outcome?.outpoint)
        assertNull(preparedDrainOutcome(load = {}, prepared = { null }))

        seen.clear()
        val refused = runCatching {
            preparedDrainOutcome(
                load = { throw IllegalStateException("the handback failure could not be prepared") },
                prepared = { seen += "read"; error },
            )
        }.exceptionOrNull()
        assertTrue(refused is IllegalStateException)
        assertEquals(emptyList<String>(), seen)
    }

    /**
     * After the drain ran, an outcome the heap cannot hold for its error
     * falls back to the one built before dispatch (Rust's prepared handback
     * failure), not to a bare OutOfMemoryError; with none prepared, the OOM
     * propagates.
     */
    @Test
    fun shouldReturnThePreparedOutcomeWhenTheHeapCannotHoldOne() {
        val error = DashSdkError.SerializationError("unreadable")
        val prepared = WalletDrainOutcome.unresolved(DashSdkError.InternalError("prepared"))
        val oom: (DashSdkError) -> WalletDrainOutcome = { throw OutOfMemoryError("heap") }
        assertSame(prepared, unresolvedOrPrepared(error, prepared, oom))
        assertSame(error, unresolvedOrPrepared(error, prepared).error)
        assertThrows(OutOfMemoryError::class.java) { unresolvedOrPrepared(error, null, oom) }
    }

    /**
     * A drain that ran and whose outcome Kotlin could not read in full
     * reports the handback class, not decode's classless error; an error
     * Rust returned keeps its own class, and an outcome with none is kept.
     */
    @Test
    fun shouldClassAnUnreadableOutcomeOfADrainThatRan() {
        val handback = DashSdkError.InternalError("handback")
        val failure: (String, Throwable) -> DashSdkError = { _, _ -> handback }
        val unreadable = WalletDrainOutcome.decode(ByteArray(3)).withHandbackClass(failure)
        assertSame(handback, unreadable.error)
        assertEquals(WalletDrainOutcome.State.Pending, unreadable.state)
        val returned = DashSdkError.SerializationError("rust", DashSDKException(4, "rust"))
        val fromRust = WalletDrainOutcome(WalletDrainOutcome.State.Pending, null, returned)
        assertSame(fromRust, fromRust.withHandbackClass(failure))
        val clean = WalletDrainOutcome(WalletDrainOutcome.State.Pending, null)
        assertSame(clean, clean.withHandbackClass(failure))
    }

    @Test
    fun shouldCompareOutpointsByValueAndPrintTheDisplayTxid() {
        val txid = ByteArray(32) { it.toByte() }
        val outpoint = WalletDrainOutpoint(txid, 2)
        txid[0] = 0x7f
        assertEquals("the outpoint copied its bytes", 0, outpoint.txidWire[0].toInt())
        assertEquals(WalletDrainOutpoint(ByteArray(32) { it.toByte() }, 2), outpoint)
        assertTrue(outpoint.toString().startsWith("1f1e1d"))
        assertTrue(outpoint.toString().endsWith(":2"))
        assertThrows(IllegalArgumentException::class.java) { WalletDrainOutpoint(ByteArray(31), 0) }
    }
}
