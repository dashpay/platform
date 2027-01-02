package org.dashfoundation.dashsdk.errors

import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class DashSdkErrorTest {

    @Test
    fun shouldExposeBothNativeConstructorSignatures() {
        val int = Integer.TYPE
        val text = String::class.java
        val boolean = Boolean::class.javaPrimitiveType!!
        val exception = DashSDKException::class.java
        exception.getConstructor(int, text, int, int, text, text, text)
        exception.getConstructor(int, text, int, int, int, boolean, ByteArray::class.java, boolean, text)
    }

    /**
     * The receipt JSON rs-sdk-ffi writes beside a refusal reaches [DashSdkError.refusalReceipt]
     * as it was written, on a settled refusal with its consensus code and on an unconfirmed one
     * without; the class Rust gave the error is kept either way. A receipt that does not decode
     * is dropped, never the error.
     */
    @Test
    fun shouldReadTheRefusalReceiptRustWroteBesideTheError() {
        val json = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"
        val receipt = VerifiedTransactionReceipt(42u, 41107u, 4321L)

        val settled = DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4, null, json))
        assertEquals(receipt, settled.refusalReceipt)
        assertEquals(41107, settled.consensusError?.code)
        assertFalse(settled is DashSdkError.StateTransitionResultUnconfirmed)

        val unconfirmed = DashSdkError.fromNative(DashSDKException(11, "unconfirmed", 0, 0, null, json))
        assertEquals(receipt, unconfirmed.refusalReceipt)
        assertNull(unconfirmed.consensusError)
        assertTrue(unconfirmed is DashSdkError.StateTransitionResultUnconfirmed)

        for (unreadable in listOf(null, "", "{", "[]", "{\"block_height\":42}")) {
            val error = DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4, null, unreadable))
            assertNull(unreadable, error.refusalReceipt)
            assertEquals(41107, error.consensusError?.code)
        }
        assertNull(DashSdkError.fromNative(DashSDKException(5, "refused")).refusalReceipt)
    }

    /**
     * The state around a refusal's block rs-sdk-ffi writes beside its receipt
     * reaches [DashSdkError.refusalStateAroundBlock] as it was written, each
     * side decoded into the type the state before a block already has, on a
     * settled refusal and on an unconfirmed one; the class Rust gave the error
     * is kept either way. A pair that does not decode is dropped, never the
     * error or its receipt.
     */
    @Test
    fun shouldReadTheStateAroundTheRefusalsBlockRustWroteBesideItsReceipt() {
        val receiptJson = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"
        fun side(height: Int, balance: Int) = "{\"type\":\"verified_identity\",\"tag\":4," +
            "\"identity\":{\"identity_id\":\"a\",\"balance\":$balance,\"revision\":2}," +
            "\"owner_balance\":null,\"metadata\":{\"height\":$height,\"core_chain_locked_height\":7," +
            "\"epoch\":3,\"time_ms\":1,\"protocol_version\":16,\"chain_id\":\"c\"}}"
        val pairJson = "{\"before\":${side(41, 10000)},\"after\":${side(42, 5679)}}"
        fun verified(height: Int, balance: Int) = StateBeforeBlockVerification.VerifiedIdentity(
            IdentityStateBeforeBlock("a", balance.toULong(), 2u),
            null,
            BatchResponseMetadata(height.toULong(), 7u, 3u, 1u, 16u, "c"),
        )
        val pair = RefusalStateAroundBlock(verified(41, 10000), verified(42, 5679))

        val settled = DashSdkError.fromNative(
            DashSDKException(5, "refused", 41107, 4, null, receiptJson, pairJson),
        )
        assertEquals(pair, settled.refusalStateAroundBlock)
        assertEquals(42uL, settled.refusalReceipt?.blockHeight)
        assertEquals(41107, settled.consensusError?.code)
        assertFalse(settled is DashSdkError.StateTransitionResultUnconfirmed)

        val unconfirmed = DashSdkError.fromNative(
            DashSDKException(11, "unconfirmed", 0, 0, null, receiptJson, pairJson),
        )
        assertEquals(pair, unconfirmed.refusalStateAroundBlock)
        assertNull(unconfirmed.consensusError)
        assertTrue(unconfirmed is DashSdkError.StateTransitionResultUnconfirmed)

        for (unreadable in listOf(null, "", "{", "[]", "{\"before\":${side(41, 1)}}")) {
            val error = DashSdkError.fromNative(
                DashSDKException(5, "refused", 41107, 4, null, receiptJson, unreadable),
            )
            assertNull(unreadable, error.refusalStateAroundBlock)
            assertEquals(42uL, error.refusalReceipt?.blockHeight)
            assertEquals(41107, error.consensusError?.code)
        }
        assertNull(DashSdkError.fromNative(DashSDKException(5, "refused")).refusalStateAroundBlock)
    }

    @Test
    fun shouldDecodeOnlyCompleteDocumentRefusalsThroughBothNativeConstructors() {
        val fields = mapOf(
            "type" to "documentActionNotPermitted",
            "documentId" to "1".repeat(32),
            "documentTypeName" to "page",
            "action" to "replace",
            "actorId" to "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi",
            "reason" to "FieldsNotGranted",
        )
        fun json(values: Map<String, String>) = values.entries.joinToString(",", "{", "}") { (key, value) ->
            "\"$key\":\"$value\""
        }
        fun checkDetail(detail: String?, expected: DocumentActionNotPermitted?, code: Int = 40156) {
            val verdict = if (code == 0) null else PlatformConsensusError(code, ConsensusErrorKind.STATE, expected)
            for (native in listOf(
                DashSDKException(5, "refused", code, 4, detail),
                DashSDKException(1099, "refused", code, 4, MAYBE_SENT, false, null, true, detail),
            )) {
                assertEquals(verdict, native.consensusError)
                assertEquals(verdict, DashSdkError.fromNative(native).consensusError)
            }
        }
        for ((name, reason) in listOf(
            "FieldsNotGranted" to DocumentActionNotPermitted.Reason.FIELDS_NOT_GRANTED,
            "NotPermitted" to DocumentActionNotPermitted.Reason.NOT_PERMITTED,
        )) {
            checkDetail(
                json(fields + ("reason" to name)),
                DocumentActionNotPermitted(fields.getValue("documentId"), "page", "replace", fields.getValue("actorId"), reason),
            )
        }
        val valid = json(fields)
        for ((key, value) in fields) {
            checkDetail(json(fields - key), null)
            checkDetail(valid.replace("\"$key\":\"$value\"", "\"$key\":1"), null)
        }
        for (invalid in listOf(null, "{", "[]", "1", "null", json(fields + ("reason" to "future")),
            json(fields + ("type" to "future")))) {
            checkDetail(invalid, null)
        }
        checkDetail(valid, null, 40722)
        checkDetail(valid, null, 0)
    }

    /**
     * When the heap cannot hold a mapped error, the failure falls back to the
     * error Rust prepared for its class, mapped at load: the same instance
     * each time, carrying Rust's exception and nothing Kotlin decided. A
     * class Rust gives no prepared fallback lets the OutOfMemoryError
     * through. The table is a stand-in shaped like Rust's
     * (`support::prepared_fallbacks`); FfiSmokeTest reads the real one.
     */
    @Test
    fun shouldFallBackToRustsPreparedErrorForTheClassWhenTheMappedOneCannotBeAllocated() {
        val handback = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 4, "handback", 0, 0, MAYBE_SENT, false,
        )
        val unclassified = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99, "unclassified", 0, 0, UNKNOWN, false,
        )
        DashSdkError.prepareFallbacks(handback, arrayOf(null, null, handback, handback, unclassified))
        val outOfMemory: (DashSDKException) -> DashSdkError = { throw OutOfMemoryError("heap") }

        val prepared = DashSdkError.preparedHandbackFailure!!
        assertSame(handback, prepared.native)
        assertEquals(PaymentDelivery.MAYBE_SENT, prepared.delivery)
        assertFalse(prepared.isRetryable)
        for (delivery in listOf(MAYBE_SENT, LOCK_HELD)) {
            val native = DashSDKException(1020, "broadcast", 0, 0, delivery, false, heldOutPoint)
            assertSame(prepared, DashSdkError.classedOrPrepared(native, outOfMemory))
        }
        val read = DashSDKException(1099, "read", 0, 0, UNKNOWN, false)
        val unclassifiedError = DashSdkError.classedOrPrepared(read, outOfMemory)
        assertSame(unclassified, unclassifiedError.native)
        assertNull(unclassifiedError.delivery)
        assertTrue(DashSdkError.isPrepared(prepared))
        assertTrue(DashSdkError.isPrepared(unclassifiedError))

        for (native in listOf(
            DashSDKException(1006, "refused", 0, 0, NOT_SENT, false),
            DashSDKException(3, "network"),
        )) {
            try {
                DashSdkError.classedOrPrepared(native, outOfMemory)
                throw AssertionError("${native.message}: the OutOfMemoryError must propagate")
            } catch (expected: OutOfMemoryError) {
                // Rust prepared no fallback for the class: no payment to protect.
            }
        }
        assertFalse(DashSdkError.isPrepared(DashSdkError.fromNative(DashSDKException(3, "network"))))

        // A class with no slot in Rust's table finds no fallback: the
        // OutOfMemoryError propagates rather than an index error.
        val unlisted = DashSDKException(1020, "unlisted", 0, 0, 9, false)
        assertNull(DashSdkError.preparedFallback(unlisted))
    }

    /**
     * Reading a failed payment's class allocates nothing, so a payment screen
     * can install its hold under the heap pressure that produced the
     * prepared error.
     */
    @Test
    fun shouldReadTheClassOfAFailedPaymentWithoutAllocating() {
        val error = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "broadcast", 0, 0, MAYBE_SENT, false,
            ),
        )
        // The host JVM's allocation counter, by reflection: the Android
        // stubs these tests compile against have no java.lang.management.
        val threads = Class.forName("java.lang.management.ManagementFactory")
            .getMethod("getThreadMXBean").invoke(null)
        val counter = Class.forName("com.sun.management.ThreadMXBean")
            .getMethod("getCurrentThreadAllocatedBytes")
        val allocated = { counter.invoke(threads) as Long }
        var delivery: PaymentDelivery? = null
        var retryable = true
        // Warm up, so class loading and the counter's own path settle.
        repeat(50) {
            delivery = error.delivery
            retryable = error.isRetryable
            allocated()
        }
        // The counter's own cost, measured with nothing between two reads.
        val idleStart = allocated()
        val idle = allocated() - idleStart
        val before = allocated()
        delivery = error.delivery
        retryable = error.isRetryable
        val reading = allocated() - before
        assertEquals("bytes allocated reading the class", idle, reading)
        assertEquals(PaymentDelivery.MAYBE_SENT, delivery)
        assertFalse(retryable)
    }

    private companion object {
        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NOT_SENT = 1
        const val MAYBE_SENT = 2
        const val LOCK_HELD = 3
        const val UNKNOWN = 4

        /** A raw outpoint (`txid_le[32] || vout_le[4]`): txid of 7s, vout 2. */
        val heldOutPoint: ByteArray = ByteArray(32) { 7 } + byteArrayOf(2, 0, 0, 0)
    }

    @Test
    fun shouldPreserveAssetLockInputCapWithoutRetryingAPartialDrain() {
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 60, "101 exceeds 100")
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockTooManyInputs)
        assertEquals(native.message, mapped.message)
        assertEquals(native, mapped.cause)
        assertFalse(mapped.isRetryable)
    }

    @Test
    fun shouldPreserveAssetLockRecipientMismatchAsATypedRefusal() {
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 61, "cannot be resumed to")
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockRecipientMismatch)
        assertEquals(native.message, mapped.message)
        assertFalse(mapped.isRetryable)
    }

    @Test
    fun shouldTypeAnUnassignedUnboundTopUpAsAssetLockRecipientUnknown() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 89,
            "records no identity to top up; assign a recipient before resuming it",
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockRecipientUnknown)
        assertEquals(native.message, mapped.message)
        assertFalse(mapped.isRetryable)
    }

    @Test
    fun shouldTypeAnAbandonedLockAsAssetLockAbandonedBeforeSend() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 93,
            "asset lock was not sent and its row was removed",
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend)
        assertEquals(native.message, mapped.message)
    }

    @Test
    fun shouldTypeAFeeAboveTheCeilingAsAssetLockFeeAboveCeiling() {
        val mapped = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 94,
                """{"feeDuffs":37400,"maxFeeDuffs":22600}""",
            ),
        )
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling)
        mapped as DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling
        assertEquals(37_400uL, mapped.feeDuffs)
        assertEquals(22_600uL, mapped.maxFeeDuffs)
        assertFalse(mapped.isRetryable)

        val malformed = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 94, "not json"),
        )
        assertTrue(malformed is DashSdkError.PlatformWallet.Generic)
    }

    @Test
    fun shouldTypeAnUnknownConsumptionAsAssetLockConsumptionUnknown() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 90,
            "Platform may already have used this lock; nothing was assigned",
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.AssetLockConsumptionUnknown)
        assertEquals(native.message, mapped.message)
        assertFalse(mapped.isRetryable)
    }

    @Test
    fun shouldExposeThePaymentDeliveryThePlatformWalletResultCarried() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        // `ErrorWalletOperation` (6) folds failures of both classes; the
        // native result says which one this was.
        val notSent = DashSdkError.fromNative(DashSDKException(offset + 6, "build failed", 0, 0, 1))
        assertEquals(PaymentDelivery.NOT_SENT, notSent.delivery)
        assertNull(notSent.consensusError)

        val maybeSent = DashSdkError.fromNative(DashSDKException(offset + 18, "unconfirmed", 0, 0, 2))
        assertEquals(PaymentDelivery.MAYBE_SENT, maybeSent.delivery)
        assertFalse(maybeSent.isRetryable)

        // A consensus rejection still arrives with its code and kind.
        val rejected = DashSdkError.fromNative(DashSDKException(offset + 21, "nonce", 40603, 4, 2))
        assertEquals(PlatformConsensusError(40603, ConsensusErrorKind.STATE), rejected.consensusError)
        assertEquals(PaymentDelivery.MAYBE_SENT, rejected.delivery)

        // A class this build does not know never invites a second payment.
        val future = DashSdkError.fromNative(DashSDKException(offset + 6, "future", 0, 0, 7))
        assertEquals(PaymentDelivery.MAYBE_SENT, future.delivery)

        // A failure no wallet error classified (`Unknown`, 4) has no class.
        val unknown = DashSdkError.fromNative(DashSDKException(offset + 1, "null pointer", 0, 0, 4))
        assertNull(unknown.delivery)
        assertFalse(unknown.isRetryable)

        // Errors that carry no class: rs-sdk-ffi's, and the legacy constructor.
        assertNull(DashSdkError.fromNative(DashSDKException(3, "network")).delivery)
        assertNull(DashSdkError.fromNative(DashSDKException(offset + 6, "legacy")).delivery)
    }

    /**
     * Whether a failure reads as Platform's refusal is the native result's
     * marker, read as it is: Kotlin derives nothing from the consensus code
     * or the class, and the class stays MAYBE_SENT beside it.
     */
    @Test
    fun shouldReadThePlatformRefusalMarkerFromTheNativeResultAlone() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        val refused = DashSdkError.fromNative(
            DashSDKException(offset + 99, "refused", 40706, 4, MAYBE_SENT, false, null, true),
        )
        assertTrue(refused.isPlatformRefusal)
        assertEquals(PaymentDelivery.MAYBE_SENT, refused.delivery)
        assertFalse(refused.isRetryable)
        assertEquals(40706, refused.consensusError?.code)

        // The same code and class without Rust's marker are not a refusal:
        // nothing here decides it from them.
        val unmarked = DashSdkError.fromNative(
            DashSDKException(offset + 99, "refused", 40706, 4, MAYBE_SENT, false),
        )
        assertFalse(unmarked.isPlatformRefusal)

        // Errors with no platform-wallet result behind them carry no marker.
        assertFalse(DashSdkError.fromNative(DashSDKException(5, "refused", 40706, 4)).isPlatformRefusal)
        assertFalse(DashSdkError.fromNative(DashSDKException(offset + 6, "legacy")).isPlatformRefusal)
        assertFalse(DashSdkError.PlatformWallet.WalletOperation("raised by Kotlin").isPlatformRefusal)
    }

    @Test
    fun shouldReadRetryabilityFromTheNativeResultAlone() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        // The native wallet allowed the retry: Kotlin reports it.
        val refused = DashSdkError.fromNative(DashSDKException(offset + 16, "refused", 0, 0, NOT_SENT, true))
        assertTrue(refused is DashSdkError.PlatformWallet.ShieldedBroadcastFailed)
        assertTrue(refused.isRetryable)
        // Kotlin decides nothing from the kind or the class: the kinds that
        // used to be retryable answer no when the native result says no, and
        // when the native layer gave no answer at all.
        for (code in listOf(16, 19, 27, 49, 51, 74)) {
            for (delivery in listOf(NOT_SENT, MAYBE_SENT, LOCK_HELD)) {
                val refusedRetry = DashSdkError.fromNative(
                    DashSDKException(offset + code, "no", 0, 0, delivery, false),
                )
                assertFalse("code $code delivery $delivery", refusedRetry.isRetryable)
            }
            val unclassified = DashSdkError.fromNative(DashSDKException(offset + code, "legacy"))
            assertFalse("code $code without a native answer", unclassified.isRetryable)
        }
    }

    @Test
    fun shouldExposeAHeldAssetLockAsResumableWithItsOutpointAndNotRetryable() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        // A held lock under the shared code (a proof wait that timed out), the
        // contested lock (48) and the recipient mismatch (61): whatever the
        // type, the native delivery says resume, and names the lock. Not a
        // retry: running the payment again would fund a second one.
        for (code in listOf(6, 48, 61)) {
            val held = DashSdkError.fromNative(
                DashSDKException(offset + code, "held", 0, 0, LOCK_HELD, false, heldOutPoint),
            )
            assertEquals("code $code", PaymentDelivery.LOCK_HELD, held.delivery)
            assertFalse("code $code resumes, never retries", held.isRetryable)
            val outPoint = held.heldAssetLock!!
            assertArrayEquals(ByteArray(32) { 7 }, outPoint.txid)
            assertEquals(2, outPoint.vout)
        }
        // No outpoint unless the delivery holds a lock.
        val maybe = DashSdkError.fromNative(DashSDKException(offset + 48, "maybe", 0, 0, MAYBE_SENT))
        assertNull(maybe.heldAssetLock)
        assertFalse(maybe.isRetryable)
    }

    @Test
    fun mapsNativeCodesToHierarchy() {
        // Codes mirror DashSDKErrorCode in rs-sdk-ffi/src/error.rs.
        val cases = mapOf(
            1 to DashSdkError.InvalidParameter::class,
            2 to DashSdkError.InvalidState::class,
            3 to DashSdkError.NetworkError::class,
            4 to DashSdkError.SerializationError::class,
            5 to DashSdkError.ProtocolError::class,
            6 to DashSdkError.CryptoError::class,
            7 to DashSdkError.NotFound::class,
            8 to DashSdkError.Timeout::class,
            9 to DashSdkError.NotImplemented::class,
            10 to DashSdkError.DriveInternalError::class,
            11 to DashSdkError.StateTransitionResultUnconfirmed::class,
            99 to DashSdkError.InternalError::class,
        )
        cases.forEach { (code, expected) ->
            val mapped = DashSdkError.fromNative(DashSDKException(code, "boom"))
            assertEquals("code $code", expected, mapped::class)
            assertEquals("boom", mapped.message)
        }
    }

    @Test
    fun shouldPreserveUnconfirmedSubmissionWithoutRetrying() {
        val detail = "State transition may have executed: wait timeout after nonce rejection"
        val native = DashSDKException(11, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.StateTransitionResultUnconfirmed)
        assertEquals(detail, mapped.message)
        assertEquals(native, mapped.cause)
        assertNull(mapped.consensusError)
        assertFalse(mapped.isRetryable)
        assertTrue(mapped.userMessage.contains("before submitting again"))
    }

    @Test
    fun shouldPreserveShieldedIdentityDebitPendingWithoutClaimingSubmission() {
        val message = "Identity has an unresolved shielded debit; " +
            "this request was not started. Wait for shielded sync"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 55, message)
        val mapped = DashSdkError.fromNative(native)

        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedIdentityDebitPending)
        assertEquals(message, mapped.message)
        assertEquals(native, mapped.cause)
        assertFalse("wait for the earlier debit to reconcile before retrying", mapped.isRetryable)
    }

    @Test
    fun shouldPreserveRecoveryErrorTypesWithoutRetryingBlindly() {
        for ((code, expected) in mapOf(
            56 to DashSdkError.PlatformWallet.ShieldedRecoveryCorrupted::class,
            57 to DashSdkError.PlatformWallet.ShieldedRecoveryKeysRequired::class,
        )) {
            val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, "record unreadable")
            val mapped = DashSdkError.fromNative(native)
            assertEquals(expected, mapped::class)
            assertEquals("record unreadable", mapped.message)
            assertEquals(native, mapped.cause)
            assertFalse(mapped.isRetryable)
        }
    }

    @Test
    fun shouldMapAnUnreadableIdentityBalanceToItsOwnType() {
        val message = "identity balance unavailable for 7y3Q"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 58, message)
        val mapped = DashSdkError.fromNative(native)

        assertTrue(mapped is DashSdkError.PlatformWallet.IdentityBalanceUnavailable)
        assertEquals(message, mapped.message)
        assertEquals(native, mapped.cause)
    }

    @Test
    fun unknownNativeCodesFallBackToInternalError() {
        // A code in the rs-sdk-ffi range (< the platform-wallet offset) with
        // no dedicated mapping stays an InternalError.
        val mapped = DashSdkError.fromNative(DashSDKException(234, "?"))
        assertTrue(mapped is DashSdkError.InternalError)
    }

    @Test
    fun retryabilityFollowsErrorClass() {
        // Retryable as a category (a read), as Swift's `SDKError` is; they
        // carry no payment class, so a payment never reads this as a retry.
        assertTrue(DashSdkError.NetworkError("x").isRetryable)
        assertTrue(DashSdkError.Timeout("x").isRetryable)
        assertNull(DashSdkError.NetworkError("x").delivery)
        assertNull(DashSdkError.Timeout("x").delivery)
        assertFalse(DashSdkError.InvalidParameter("x").isRetryable)
    }

    @Test
    fun platformWalletCodesMapToPlatformWalletSubtree() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        // Retry-semantics-bearing + typed platform-wallet codes.
        val invalidHandle = DashSdkError.fromNative(DashSDKException(offset + 1, "bad handle"))
        assertTrue(invalidHandle is DashSdkError.PlatformWallet.InvalidHandle)

        val walletOp = DashSdkError.fromNative(DashSDKException(offset + 6, "op failed"))
        assertTrue(walletOp is DashSdkError.PlatformWallet.WalletOperation)
        // Distinct from the rs-sdk-ffi CryptoError that shares raw code 6.
        assertFalse(walletOp is DashSdkError.CryptoError)

        listOf(7, 8).forEach { code ->
            val notFound = DashSdkError.fromNative(DashSDKException(offset + code, "missing"))
            assertTrue("platform-wallet code $code must be typed NotFound", notFound is DashSdkError.NotFound)
            assertEquals("missing", notFound.message)
        }

        // 98 (PlatformWalletFFIResultCode::NotFound, the blanket Option → result
        // miss) stays in the PlatformWallet subtree as the typed
        // PlatformWallet.NotFound — parity with Swift's PlatformWalletError
        // .notFound (also in the wallet-error family) — distinct from the typed
        // top-level NotFound that 7/8 map to. Local reads still recognize it at
        // the raw code via translateManagedIdentityNotFoundToZero (#4051) before
        // this mapping runs.
        val optionMiss = DashSdkError.fromNative(DashSDKException(offset + 98, "missing"))
        assertTrue(optionMiss is DashSdkError.PlatformWallet.NotFound)
        assertFalse(optionMiss is DashSdkError.NotFound)
        assertEquals("missing", optionMiss.message)

        val noAnchor = DashSdkError.fromNative(DashSDKException(offset + 19, "mid-block tree", 0, 0, NOT_SENT, true))
        assertTrue(noAnchor is DashSdkError.PlatformWallet.ShieldedNoRecordedAnchor)
        assertTrue("ShieldedNoRecordedAnchor is retryable", noAnchor.isRetryable)

        val spendUnconfirmed =
            DashSdkError.fromNative(DashSDKException(offset + 18, "ambiguous spend"))
        assertTrue(spendUnconfirmed is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
        assertFalse(
            "ShieldedSpendUnconfirmed must NOT be retryable (a retry signs a second transition)",
            spendUnconfirmed.isRetryable,
        )
        // The message must warn against retrying, like the broadcast sibling.
        assertTrue(spendUnconfirmed.message!!.contains("do NOT retry"))
        assertNull(spendUnconfirmed.consensusError)

        // A node's refusal gives the reason and settles nothing: still no retry.
        val spendRefused = DashSdkError.fromNative(
            DashSDKException(offset + 18, "refused", 40719, 4, MAYBE_SENT, false),
        )
        assertTrue(spendRefused is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
        assertEquals(
            PlatformConsensusError(40719, ConsensusErrorKind.STATE),
            spendRefused.consensusError,
        )
        assertFalse(spendRefused.isRetryable)

        val broadcastUnconfirmed =
            DashSdkError.fromNative(DashSDKException(offset + 20, "ambiguous broadcast"))
        assertTrue(
            broadcastUnconfirmed is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed,
        )

        val coreInsufficientFunds =
            DashSdkError.fromNative(DashSDKException(offset + 22, "inputs reserved"))
        assertTrue(coreInsufficientFunds is DashSdkError.PlatformWallet.CoreInsufficientFunds)

        // The asset-lock coin-selection shortfall (29) must reach callers as its
        // own type rather than Generic, and must stay DISTINCT from the atomic
        // Core-send shortfall (22) — the two selectors report over different
        // funding sets (the asset-lock figures span the pooled sources on an
        // exact-amount build and exactly one account on a drain), so hosts
        // message the two differently. Its available/required duffs ride the
        // message, which must survive verbatim.
        val assetLockShort = DashSdkError.fromNative(
            DashSDKException(
                offset + 29,
                "asset lock coin selection is short: available 18000000 duffs, " +
                    "required 100000000 duffs",
            ),
        )
        assertTrue(
            "code 29 must not fall through to Generic",
            assetLockShort is DashSdkError.PlatformWallet.AssetLockInsufficientFunds,
        )
        assertFalse(
            "the asset-lock shortfall must not be conflated with the Core-send one",
            assetLockShort is DashSdkError.PlatformWallet.CoreInsufficientFunds,
        )
        assertTrue(
            "shortfall amounts must survive in the message",
            assetLockShort.message!!.contains("available 18000000 duffs"),
        )

        val recoveryCodes = mapOf(
            23 to DashSdkError.PlatformWallet.AssetLockNotTracked::class,
            24 to DashSdkError.PlatformWallet.AssetLockAlreadyConsumed::class,
            25 to DashSdkError.PlatformWallet.AssetLockFundingMismatch::class,
        )
        recoveryCodes.forEach { (code, expected) ->
            val mapped = DashSdkError.fromNative(DashSDKException(offset + code, "recovery"))
            assertEquals("platform-wallet code $code", expected, mapped::class)
        }
        assertFalse(
            "TransactionBroadcastUnconfirmed must NOT be retryable",
            broadcastUnconfirmed.isRetryable,
        )
        // The message must warn against retrying (distinct from the anchor case).
        assertTrue(broadcastUnconfirmed.message!!.contains("do NOT retry"))
        assertTrue(broadcastUnconfirmed.message!!.contains("reconcile the original operation"))
        assertFalse(broadcastUnconfirmed.message!!.contains("inputs reserved"))

        // Definitive broadcast rejection (26) must reach callers as its own type,
        // NOT as Generic: it is the definitive counterpart to the ambiguous
        // TransactionBroadcastUnconfirmed (20), and on the deferred path the
        // reservation was released and the token consumed — so it is not
        // retryable in place, it must be rebuilt.
        val rejected = DashSdkError.fromNative(DashSDKException(offset + 26, "bad-txns-inputs-spent"))
        assertTrue(
            "code 26 must not fall through to Generic",
            rejected is DashSdkError.PlatformWallet.TransactionBroadcastRejected,
        )
        assertFalse(
            "TransactionBroadcastRejected must NOT be retryable in place (rebuild the payment)",
            rejected.isRetryable,
        )
        assertEquals("bad-txns-inputs-spent", rejected.message)

        // Deferred build/broadcast: the three sibling reservation-token failures
        // map to three distinct typed errors, none retryable.
        val agedOut = DashSdkError.fromNative(DashSDKException(offset + 34, "stale token 7"))
        assertTrue(agedOut is DashSdkError.PlatformWallet.StaleReservationToken)
        assertFalse(
            "StaleReservationToken must NOT be retryable (rebuild the payment)",
            agedOut.isRetryable,
        )
        assertEquals("stale token 7", agedOut.message)

        val consumed = DashSdkError.fromNative(DashSDKException(offset + 35, "already broadcast"))
        assertTrue(consumed is DashSdkError.PlatformWallet.ReservationTokenConsumed)
        assertFalse(
            "ReservationTokenConsumed must NOT be retryable (rebuild the payment)",
            consumed.isRetryable,
        )
        assertEquals("already broadcast", consumed.message)

        val walletMismatch =
            DashSdkError.fromNative(DashSDKException(offset + 36, "different generation"))
        assertTrue(walletMismatch is DashSdkError.PlatformWallet.ReservationWalletMismatch)
        assertFalse(
            "ReservationWalletMismatch must NOT be retryable (rebuild the payment)",
            walletMismatch.isRetryable,
        )
        assertEquals("different generation", walletMismatch.message)
    }

    @Test
    fun unmappedPlatformWalletCodesFallBackToGeneric() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        // ErrorUnknown = 99 has no dedicated type → Generic carrying the code.
        val mapped = DashSdkError.fromNative(DashSDKException(offset + 99, "boom"))
        assertTrue(mapped is DashSdkError.PlatformWallet.Generic)
        assertEquals(99, (mapped as DashSdkError.PlatformWallet.Generic).nativeCode)
        assertEquals("boom", mapped.message)
        assertFalse("Generic platform-wallet errors are not retryable", mapped.isRetryable)
    }

    @Test
    fun spvTeardownCodes27And59MapTypedWithOppositeRetryability() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET

        val incomplete =
            DashSdkError.fromNative(DashSDKException(offset + 27, "SPV teardown timed out", 0, 0, NOT_SENT, true))
        assertTrue(incomplete is DashSdkError.PlatformWallet.ShutdownIncomplete)
        assertEquals("SPV teardown timed out", incomplete.message)
        assertTrue("a tracked teardown completes on a repeated stop", incomplete.isRetryable)

        val panicDetail = "teardown task 12 panicked with message \"boom\""
        val restart = DashSdkError.fromNative(DashSDKException(offset + 59, panicDetail))
        assertTrue(restart is DashSdkError.PlatformWallet.SpvProcessRestartRequired)
        assertEquals(panicDetail, restart.message)
        assertFalse("no retry recovers a panicked teardown", restart.isRetryable)
        assertEquals(
            "the panic detail is diagnostic and must not be the displayed text",
            "Sync could not be stopped cleanly. Restart the app to use it again.",
            restart.userMessage,
        )
    }

    @Test
    fun shouldRouteARequestThatNeedsAPrivateReplyByItsOwnCode() {
        // PlatformWalletFFIResultCode::ErrorPrivateContactRequestNeedsPrivateReply = 68
        // (rs-platform-wallet-ffi/src/error.rs); a host catches this type to
        // accept privately, as the Swift app does on its typed error.
        val detail = "the contact requests with 9fRYTJZW came or went privately; " +
            "reply to or rotate with it privately"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 68, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PrivateContactRequestNeedsPrivateReply)
        assertEquals(detail, mapped.message)
        assertEquals(detail, mapped.userMessage)
        assertEquals(native, mapped.cause)
        assertFalse("the same public call is refused again", mapped.isRetryable)
    }

    @Test
    fun shouldTellAPrivateReplyOnABuildWithoutShieldedSupportByItsOwnCode() {
        val detail = "this contact request needs a private reply, which is paid " +
            "from the shielded pool; this build has no shielded support"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 69, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedBuildRequired)
        assertEquals(detail, mapped.message)
        assertFalse("the same build refuses it again", mapped.isRetryable)
    }

    @Test
    fun shouldTellARequestTheNetworkDoesNotServeYetByItsOwnCode() {
        val detail = "get_private_document_entries needs protocol version 15; " +
            "the network is proven at protocol version 14"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 70, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ProtocolVersionNotActive)
        assertEquals(detail, mapped.message)
    }

    @Test
    fun shouldReportAPendingPrivateRequestByItsOwnCode() {
        val detail = "a private contact request to 9fRYTJZW is in flight or not yet read " +
            "back from the store; sync private contact requests to settle it"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 71, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PrivateContactRequestPending)
        assertEquals(detail, mapped.message)
        assertFalse("pending, not a failure to retry", mapped.isRetryable)
    }

    /**
     * Code 71 has two meanings, and Rust's class says which: another request
     * blocks this one, which sent nothing, or this one is paid for and not read
     * back yet. Both arrive through the constructor the JNI library calls, with
     * its last argument, and neither may be sent again as it is.
     */
    @Test
    fun shouldKeepTheClassOfAPendingPrivateRequest() {
        val detail = "a private contact request to 9fRYTJZW is in flight or not yet read back from the store"
        for ((delivery, expected) in mapOf(
            NOT_SENT to PaymentDelivery.NOT_SENT,
            MAYBE_SENT to PaymentDelivery.MAYBE_SENT,
        )) {
            val native = DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 71, detail, 0, 0, delivery, false, null, false, null,
            )
            val mapped = DashSdkError.fromNative(native)
            assertTrue("$expected", mapped is DashSdkError.PlatformWallet.PrivateContactRequestPending)
            assertEquals(71, mapped.nativeResultCode?.value)
            assertEquals(expected, mapped.delivery)
            assertFalse("$expected", mapped.isRetryable)
            assertFalse("not Platform's refusal", mapped.isPlatformRefusal)
            assertEquals(detail, mapped.message)
        }
    }

    /** Unrestored private payments hold the wallet: their own code, apart from 71. */
    @Test
    fun shouldReportUnrestoredPrivatePaymentsByTheirOwnCode() {
        val detail = "the wallet's private payments are not restored from the shielded store yet"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 72, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored)
        assertEquals(detail, mapped.message)
        assertFalse("held, not a failure to retry", mapped.isRetryable)
    }

    /** A store that cannot keep a private payment's recovery state has its own code. */
    @Test
    fun shouldReportUnsupportedPrivateContactRecoveryByItsOwnCode() {
        val detail = "the persister does not keep the private contact request scan state atomically"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 73, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PrivateContactRecoveryUnsupported)
        assertEquals(detail, mapped.message)
        assertFalse("a configuration error, not a retry", mapped.isRetryable)
    }

    /**
     * An unfinished private store read has its own code, apart from a
     * pending request (71): nothing was reserved, and calling again
     * continues the read.
     */
    @Test
    fun shouldReportAnUnfinishedPrivateStoreReadByItsOwnCode() {
        val detail = "the private contact request store was not read to its end for 9fRYTJZW"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 74, detail, 0, 0, NOT_SENT, true)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PrivateContactStoreNotRead)
        assertEquals(detail, mapped.message)
        assertTrue("calling again continues the read", mapped.isRetryable)
    }

    /**
     * An SDK pinned below the protocol version has its own code, apart from a
     * network below it (70), which lifts by itself.
     */
    @Test
    fun shouldReportAnSdkPinnedBelowTheProtocolVersionByItsOwnCode() {
        val detail = "get_private_document_entries needs protocol version 15; " +
            "the SDK is pinned at protocol version 14"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 75, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion)
        assertEquals(detail, mapped.message)
        assertFalse("only raising the pin lifts it", mapped.isRetryable)
    }

    /**
     * A public request awaiting its outcome has its own code, apart from a
     * private request pending (71): a DashPay sync, not a private one,
     * settles it.
     */
    @Test
    fun shouldReportAnUnconfirmedPublicRequestByItsOwnCode() {
        val detail = "a public contact request to this identity awaits its outcome"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 76, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed)
        assertFalse(mapped is DashSdkError.PlatformWallet.PrivateContactRequestPending)
        assertEquals(detail, mapped.message)
        assertFalse("a sync settles it, not a retry", mapped.isRetryable)
    }

    /**
     * A shielded spend run against a plan whose notes moved since has its own
     * code, apart from an unconfirmed spend (18): nothing was sent, and the
     * spend needs a new plan and a new confirmation, not a retry.
     */
    @Test
    fun shouldReportAChangedShieldedPlanByItsOwnCode() {
        val detail = "the shielded spend no longer selects the planned notes"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 77, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedPlanChanged)
        assertFalse(mapped is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
        assertEquals(detail, mapped.message)
        assertFalse("plan again and confirm, not a retry", mapped.isRetryable)
    }

    /**
     * A shielded spend the notes cover only with more notes than one
     * transition spends has its own code: nothing was sent, and a smaller
     * amount fits, so it is neither a retry nor a balance shortfall (41).
     */
    @Test
    fun shouldReportAShieldedSpendOfTooManyNotesByItsOwnCode() {
        val detail = "Shielded spend needs 7 notes, more than the 6 one transition can spend"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 78, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedSpendTooManyNotes)
        assertFalse(mapped is DashSdkError.PlatformWallet.PlatformShieldCapacityExceeded)
        assertEquals(detail, mapped.message)
        assertFalse("a smaller amount fits, not a retry", mapped.isRetryable)
    }

    /**
     * A shielded withdrawal amount outside the protocol bounds has its own
     * code: nothing was sent, and another amount fits, so it is neither a
     * retry nor a balance shortfall (41).
     */
    @Test
    fun shouldReportAWithdrawalAmountOutOfRangeByItsOwnCode() {
        val detail = "Shielded withdrawal amount 1 is outside the allowed range 1000000 to 50000000000000"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 79, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedWithdrawalAmountOutOfRange)
        assertFalse(mapped is DashSdkError.PlatformWallet.PlatformShieldCapacityExceeded)
        assertEquals(detail, mapped.message)
        assertFalse("another amount fits, not a retry", mapped.isRetryable)
    }

    /**
     * A network on a protocol version this SDK has no tables for has its own
     * code, apart from a generic build error, so a host can ask for an app
     * update; a retry does not lift it.
     */
    @Test
    fun shouldReportAnUnsupportedNetworkProtocolVersionByItsOwnCode() {
        val detail = "The network runs protocol version 16, which this SDK does not support (it supports up to 15); update the app"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 81, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported)
        assertEquals(detail, mapped.message)
        assertFalse("only an app update lifts it, not a retry", mapped.isRetryable)
    }

    /**
     * A failed identity lookup sent nothing: its own code, retryable as it is,
     * apart from the unmapped SDK errors a host reads as possibly delivered.
     */
    @Test
    fun shouldReportAFailedIdentityLookupByItsOwnCode() {
        val detail = "could not look up identity on Platform; nothing was sent"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 80, detail, 0, 0, NOT_SENT, true)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.IdentityLookupFailed)
        assertEquals(detail, mapped.message)
        assertTrue("nothing was sent, so it may be retried as it is", mapped.isRetryable)
    }

    /**
     * A note the local tree cannot witness yet is refused before the proof
     * and the broadcast: its own code, retryable, apart from the generic
     * wallet failure a host reads as possibly sent.
     */
    @Test
    fun shouldReportAnUnavailableMerkleWitnessByItsOwnCode() {
        val detail = "Shielded Merkle witness unavailable: no checkpoint of the commitment tree " +
            "covers the note at position 7 yet; try again after the next shielded sync, " +
            "which checkpoints the tree"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 88, detail, 0, 0, NOT_SENT, true)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedMerkleWitnessUnavailable)
        assertEquals(detail, mapped.message)
        assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
        assertTrue("Rust allows a retry after sync", mapped.isRetryable)
        // Retry is Rust's answer, not the code's.
        val unclassified = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 88, detail),
        )
        assertFalse(unclassified.isRetryable)
    }

    @Test
    fun shouldReportAMissingIdentityBalanceAsRetryable() {
        val detail = "Platform returned no balance for the identity"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 58, detail, 0, 0, NOT_SENT, true)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.IdentityBalanceUnavailable)
        assertEquals(detail, mapped.message)
        assertTrue("nothing was sent, so the read may be retried", mapped.isRetryable)
    }

    /**
     * A balance history read that could not reach consistent heights has its own,
     * retryable code (83), as Swift's `balanceHistoryInconsistentHeights`.
     */
    @Test
    fun shouldReportInconsistentBalanceHistoryHeightsByTheirOwnRetryableCode() {
        val detail = "page proved at height 11, below height 12"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 83, detail, 0, 0, NOT_SENT, true,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.BalanceHistoryInconsistentHeights)
        assertEquals(detail, mapped.message)
        assertTrue("the read can be made again", mapped.isRetryable)
    }

    /**
     * A refused tip has its own code (85), apart from a spend that may have
     * left the wallet (18): nothing was sent, and a shielded sync lifts it.
     */
    @Test
    fun shouldReportARefusedShieldedTipByItsOwnCode() {
        val detail = "A shielded payment to this recipient is still being sent or is unresolved"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 85, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedTipPending)
        assertFalse(mapped is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
        assertEquals(detail, mapped.message)
        assertFalse("a shielded sync lifts it, not a retry", mapped.isRetryable)
    }

    /**
     * A payment refused while an earlier shielded transfer of the wallet is
     * not settled has its own code (133), apart from a spend that may have
     * left the wallet (18): nothing was sent, and the wallet lifts the hold
     * when a shielded sync settles the earlier transfer.
     */
    @Test
    fun shouldReportAnUnresolvedShieldedTransferByItsOwnCode() {
        val detail = "An earlier shielded transfer from this wallet is not settled"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 133, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedTransferUnresolved)
        assertFalse(mapped is DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed)
        assertEquals(detail, mapped.message)
        assertFalse("a shielded sync lifts it, not a retry", mapped.isRetryable)
    }

    /**
     * The refusals of a key exchange, and of a contact request through one,
     * each have their own code (120 to 128), so a host tells an empty account
     * from a pending exchange without reading the message. Whether to call
     * again is Rust's to say.
     */
    @Test
    fun shouldReportEveryKeyExchangeRefusalByItsOwnCode() {
        val types = listOf(
            DashSdkError.PlatformWallet.KeyExchangeNoShieldedFunds::class,
            DashSdkError.PlatformWallet.KeyExchangeShieldedBalanceNotKnown::class,
            DashSdkError.PlatformWallet.KeyExchangeSigningKeyMissing::class,
            DashSdkError.PlatformWallet.KeyExchangeRecipientUnavailable::class,
            DashSdkError.PlatformWallet.KeyExchangePending::class,
            DashSdkError.PlatformWallet.KeyExchangeAlreadyEstablished::class,
            DashSdkError.PlatformWallet.KeyExchangeReadNotSettled::class,
            DashSdkError.PlatformWallet.KeyExchangeSigningTurnedOff::class,
            DashSdkError.PlatformWallet.KeyExchangeRequestsUsedUp::class,
        )
        types.forEachIndexed { index, type ->
            val code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 120 + index
            for (retryable in listOf(true, false)) {
                val mapped = DashSdkError.fromNative(DashSDKException(code, "why", 0, 0, NOT_SENT, retryable))
                assertEquals(type, mapped::class)
                assertEquals("why", mapped.message)
                assertEquals(retryable, mapped.isRetryable)
            }
        }
    }

    /**
     * A tip refused because the contact's name moved to another identity has
     * its own code (86): nothing was sent, and sending again does not help.
     */
    @Test
    fun shouldReportATipToAMovedContactNameByItsOwnCode() {
        val detail = "This username now belongs to identity B, not to the expected identity A"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 86, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch)
        assertEquals(detail, mapped.message)
        assertFalse("the recipient is picked again, not retried", mapped.isRetryable)
    }

    /**
     * A tip's name that does not exist (95), a profile with no valid shielded
     * address (96) and a recipient that changed since the review (97) each
     * have their own code: nothing was sent, and the same call does not help.
     */
    @Test
    fun shouldReportTheTipsTypedRecipientRefusalsByTheirOwnCodes() {
        val detail = "the wallet's reason"
        val types = mapOf(
            95 to DashSdkError.PlatformWallet.ShieldedTipNameNotFound::class.java,
            96 to DashSdkError.PlatformWallet.ShieldedTipNoShieldedAddress::class.java,
            97 to DashSdkError.PlatformWallet.ShieldedTipRecipientChanged::class.java,
        )
        for ((code, type) in types) {
            val mapped = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, detail, 0, 0, NOT_SENT, false),
            )
            assertEquals("code $code", type, mapped.javaClass)
            assertEquals(detail, mapped.message)
            assertEquals(detail, mapped.userMessage)
            assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
            assertFalse("code $code is not retried", mapped.isRetryable)
        }
    }

    /**
     * A busy shielded balance read has its own retryable code (87), apart
     * from a read that failed (6): the host keeps the last state and reads
     * again.
     */
    @Test
    fun shouldReportABusyShieldedBalanceReadByItsOwnRetryableCode() {
        val detail = "shielded identity balance busy; retry after sync releases its locks"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 87, detail, 0, 0, NOT_SENT, true,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedBalanceBusy)
        assertEquals(detail, mapped.message)
        assertTrue("the read can be made again", mapped.isRetryable)
    }

    /**
     * A contactInfo save refused over saved details the wallet cannot read in
     * full keeps its own code, so the app can tell the user; not retryable.
     */
    @Test
    fun shouldReportAContactInfoNotFullyReadableByItsOwnCode() {
        val detail = "the details saved on Platform for contact B1 were not changed"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 129, detail, 0, 0, NOT_SENT, false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ContactInfoNotFullyReadable)
        assertEquals(detail, mapped.message)
        assertFalse("saving again meets the same refusal", mapped.isRetryable)
    }

    /**
     * A payment refused while an unsettled one holds other shielded notes
     * keeps its own code, so the app can say where they are; not retryable.
     */
    @Test
    fun shouldReportAHeldShieldedBalanceByItsOwnCode() {
        val detail = "Insufficient shielded balance: available 1, required 2; 3 more is held"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 130, detail, 0, 0, NOT_SENT, false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedBalanceHeld)
        assertEquals(detail, mapped.message)
        assertFalse("the same payment meets the same refusal", mapped.isRetryable)
    }

    /**
     * A private request refused because the public one it waited on was
     * delivered keeps its own code, so the app can say the pair is linked on
     * chain already; nothing was sent, and it is not offered as a retry.
     */
    @Test
    fun shouldReportADeliveredPublicContactRequestByItsOwnCode() {
        val detail = "a public contact request to 4EfA was delivered"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 131, detail, 0, 0, NOT_SENT, false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.PublicContactRequestAlreadyDelivered)
        assertEquals(detail, mapped.message)
        assertFalse("a second private request is the user's choice", mapped.isRetryable)
    }

    @Test
    fun consumedShieldedIdentityCreateCode91MapsTyped() {
        val detail = "Shielded identity create did not create its identity"
        val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 91, detail)
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedIdentityCreateInputsConsumed)
        assertEquals(detail, mapped.message)
        assertFalse("its notes are spent", mapped.isRetryable)
    }

    @Test
    fun platformShieldCapacityCode41MapsTyped() {
        val message =
            "Platform shield capacity exceeded: available 3623849220, required 3623849221"
        val mapped = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 41,
                message,
            ),
        )

        assertTrue(mapped is DashSdkError.PlatformWallet.PlatformShieldCapacityExceeded)
        assertEquals(message, mapped.message)
        assertFalse(
            "unchanged amount must not be retried without refreshing preflight",
            mapped.isRetryable,
        )
    }

    @Test
    fun persisterCodes49Through54MapTypedWithCorrectRetryability() {
        // The whole point of the persister block: a host must be able to tell
        // a busy store from a corrupt one WITHOUT parsing the message. Before
        // these codes all three wallet variants flattened to ErrorUnknown and
        // the classification died at the boundary.
        val cases = listOf(
            Triple(49, DashSdkError.PlatformWallet.PersisterLoadTransient::class.java, true),
            Triple(50, DashSdkError.PlatformWallet.PersisterLoadFatal::class.java, false),
            Triple(51, DashSdkError.PlatformWallet.PersisterStoreTransient::class.java, true),
            Triple(52, DashSdkError.PlatformWallet.PersisterStoreFatal::class.java, false),
            Triple(53, DashSdkError.PlatformWallet.PersisterStoreConstraint::class.java, false),
            Triple(54, DashSdkError.PlatformWallet.PersisterRestore::class.java, false),
        )

        for ((code, type, retryable) in cases) {
            val message = "persistence backend error from code $code"
            val mapped = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, message, 0, 0, NOT_SENT, retryable),
            )

            assertTrue(
                "code $code must not fall through to Generic",
                type.isInstance(mapped),
            )
            assertEquals(message, mapped.message)
            assertEquals(
                "code $code retryability is part of its contract",
                retryable,
                mapped.isRetryable,
            )
        }
    }

    @Test
    fun persisterCodesSplitUserMessageFromDiagnosticMessage() {
        // The native message is a nested Rust error chain naming the
        // operation, the backend classification and the store's phrasing. It
        // must stay on `message` for logs and must never be what a UI shows;
        // `userMessage` is the displayable half, and a failed write must not
        // be described to a person as a failed read.
        val chain = "failed to persist wallet registration changeset: " +
            "persistence backend error (Transient): database is locked"
        // Unclassified (no native retry): no retry is invited.
        val busy = "The wallet database is busy."
        val unreadable = "The wallet data could not be read and may need to be restored."
        val unsaved = "The wallet data could not be saved and may need to be restored."
        val expected = mapOf(
            49 to busy,
            50 to unreadable,
            51 to busy,
            52 to unsaved,
            53 to unsaved,
            54 to unreadable,
        )

        expected.forEach { (code, userMessage) ->
            val mapped = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, chain),
            )

            assertEquals("code $code user text", userMessage, mapped.userMessage)
            assertEquals("code $code must keep the chain for logs", chain, mapped.message)
        }
    }

    @Test
    fun assetLockInputConflictCode47MapsTyped() {
        // TERMINAL and RESERVED: no native path emits it today (that needs a
        // finalized-ancestry proof the wallet cannot make), so this drives
        // the mapping with a hand-built exception. The arm must stay wired —
        // if a future emitter ships, the code must not fall through to
        // Generic and leave the host unable to classify a dead lock.
        val message =
            "Asset lock a:0 can never confirm: it spends b:1, which was already spent by " +
                "confirmed transaction c (block height Some(1234), chainlocked: true) — " +
                "the lock is a double spend and no peer will relay it"
        val mapped = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 47,
                message,
            ),
        )

        assertTrue(
            "code 47 must not fall through to Generic",
            mapped is DashSdkError.PlatformWallet.AssetLockInputConflict,
        )
        assertEquals(message, mapped.message)
        assertFalse(
            "AssetLockInputConflict is terminal — rebuild from unspent inputs, do not retry",
            mapped.isRetryable,
        )
    }

    @Test
    fun assetLockInputContestedCode48MapsTypedAndRetryable() {
        // PROVISIONAL, and the ONLY double-spend verdict the native side
        // emits: the wallet cannot prove the confirmed spender's block is on
        // the finalized chain, so the host keeps the tracked lock and retries
        // later. It must never be treated as the reserved 47's discard
        // licence, and it must never fall through to Generic.
        val message =
            "Asset lock a:0 cannot currently confirm: it spends b:1, which confirmed " +
                "transaction c (block height Some(1234)) has taken — the verdict is " +
                "provisional (the wallet cannot prove the spender's finality); keep " +
                "the lock and retry later"
        val mapped = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 48,
                message,
                0,
                0,
                LOCK_HELD,
                true,
                heldOutPoint,
            ),
        )

        assertTrue(
            "code 48 must not fall through to Generic",
            mapped is DashSdkError.PlatformWallet.AssetLockInputContested,
        )
        assertEquals(message, mapped.message)
        assertTrue(
            "AssetLockInputContested is provisional — keep the lock and retry later",
            mapped.isRetryable,
        )
    }

    @Test
    fun signingKeyUnavailableCode31MapsTyped() {
        // The STRUCTURED discriminator (dashpay/platform#4060 finding 7):
        // PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable (31) maps
        // to the typed error on the code alone — no message inspection.
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        val mapped = DashSdkError.fromNative(
            DashSDKException(offset + 31, "arbitrary human text, no marker"),
        )
        assertTrue(mapped is DashSdkError.PlatformWallet.SigningKeyUnavailable)
        assertFalse(mapped.isRetryable)
    }

    @Test
    fun signingKeyUnavailableIsRecognizedByItsMessageMarker() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        val marker = DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER
        // DEPRECATED fallback for the #4191 merge-order transition: at
        // #4191's revision the completion error travels as free text under
        // the catch-all codes (ErrorUnknown = 99 via the blanket
        // PlatformWalletError conversion, sometimes wrapped as
        // ErrorWalletOperation = 6) — both must keep surfacing typed until
        // the fallback's removal (#4052, #4060 finding 7). Mixed
        // old-native/new-Kotlin artifacts are unsupported (JNI arity
        // change), so that pairing is NOT what this covers.
        for (code in intArrayOf(6, 99)) {
            val mapped = DashSdkError.fromNative(
                DashSDKException(offset + code, "Signing failed: $marker deadbeef00112233…"),
            )
            assertTrue(
                "code $code with marker → SigningKeyUnavailable",
                mapped is DashSdkError.PlatformWallet.SigningKeyUnavailable,
            )
            assertFalse(mapped.isRetryable)
        }
        // Without the marker the catch-all mappings are untouched.
        val walletOp = DashSdkError.fromNative(DashSDKException(offset + 6, "op failed"))
        assertTrue(walletOp is DashSdkError.PlatformWallet.WalletOperation)
        val generic = DashSdkError.fromNative(DashSDKException(offset + 99, "boom"))
        assertTrue(generic is DashSdkError.PlatformWallet.Generic)
    }

    @Test
    fun signingKeyMarkerNeverOverridesRetrySemanticsCodes() {
        val offset = DashSdkError.PLATFORM_WALLET_CODE_OFFSET
        val marker = DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER
        // A dedicated retry-semantics code keeps its type even if the Rust
        // message happens to embed the marker text.
        val mapped = DashSdkError.fromNative(
            DashSDKException(offset + 19, "anchor missing; $marker something"),
        )
        assertTrue(mapped is DashSdkError.PlatformWallet.ShieldedNoRecordedAnchor)
    }

    @Test
    fun platformWalletNotFoundCodeMapsToTypedWalletNotFound() {
        // PlatformWalletFFIResultCode::NotFound (98) — the code the Option →
        // result conversion emits for "requested <thing> not found". Maps to
        // the typed PlatformWallet.NotFound (Swift parity:
        // PlatformWalletError.notFound); Dashpay's managed-identity reads
        // translate the raw code to null before it ever escapes (#4051).
        val mapped = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET +
                    DashSdkError.PLATFORM_WALLET_NOT_FOUND_CODE,
                "requested platform_wallet::identity::ManagedIdentity not found",
            ),
        )
        assertTrue(mapped is DashSdkError.PlatformWallet.NotFound)
    }

    @Test
    fun mapNativeErrorsConvertsAtTheBoundary() {
        try {
            mapNativeErrors { throw DashSDKException(7, "identity not found") }
        } catch (e: DashSdkError) {
            assertTrue(e is DashSdkError.NotFound)
            return
        }
        throw AssertionError("expected DashSdkError")
    }

    @Test
    fun platformWalletNotFoundConvertsAtThePublicBoundary() {
        val error = runCatching {
            mapNativeErrors {
                throw DashSDKException(
                    DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 98,
                    "wallet not found",
                )
            }
        }.exceptionOrNull()

        // Code 98 surfaces (through the public mapNativeErrors boundary) as the
        // typed PlatformWallet.NotFound — the wallet-family NotFound, exactly
        // how Swift surfaces PlatformWalletError.notFound, and NOT the
        // top-level NotFound reserved for rs-sdk-ffi codes 7/8 — so #4051's
        // raw-code translation stays the single place that turns an
        // unmanaged-identity miss into an absence.
        assertTrue(error is DashSdkError.PlatformWallet.NotFound)
        assertFalse(error is DashSdkError.NotFound)
        assertEquals("wallet not found", (error as DashSdkError).message)
    }

    @Test
    fun shouldSurfaceTheConsensusErrorOfARejectedTokenOperation() {
        // What the JNI bridge throws for a claim Platform rejected as already
        // claimed: ErrorUnknown (99), consensus code 40722, kind State (4).
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99,
            "Token operation failed: Token claim failed: state transition broadcast error",
            40722,
            4,
        )
        val mapped = DashSdkError.fromNative(native)

        // The consensus error rides along; the type and message are what they
        // were without it.
        assertTrue(mapped is DashSdkError.PlatformWallet.Generic)
        assertEquals(native.message, mapped.message)
        assertEquals(
            PlatformConsensusError(40722, ConsensusErrorKind.STATE),
            mapped.consensusError,
        )
    }

    @Test
    fun shouldMapEveryNativeConsensusErrorKind() {
        val kinds = mapOf(
            1 to ConsensusErrorKind.BASIC,
            2 to ConsensusErrorKind.SIGNATURE,
            3 to ConsensusErrorKind.FEE,
            4 to ConsensusErrorKind.STATE,
            // A family this build does not know keeps its code.
            9 to ConsensusErrorKind.UNKNOWN,
        )
        kinds.forEach { (native, expected) ->
            val error = DashSdkError.fromNative(DashSDKException(1099, "rejected", 10000, native))
            assertEquals(PlatformConsensusError(10000, expected), error.consensusError)
        }
    }

    @Test
    fun shouldHaveNoConsensusErrorWithoutAConsensusRejection() {
        val plain = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99, "code 40722 in text only"),
        )
        assertNull(plain.consensusError)
        // An SDK error raised on the Kotlin side has no native cause at all.
        assertNull(DashSdkError.InvalidParameter("bad argument").consensusError)
    }

    @Test
    fun shouldSurfaceTheConsensusErrorOfAStateTransitionPlatformRejected() {
        // What the JNI bridge throws for an rs-sdk-ffi DashSDKError Platform
        // refused under a propertyConstraints rule: ProtocolError (5),
        // consensus code 10422, kind Basic (1).
        val native = DashSDKException(
            5,
            "Protocol error: document violates propertyConstraints rule 0",
            10422,
            1,
        )
        val mapped = DashSdkError.fromNative(native)

        // The consensus error rides along; the type and message are what the
        // code alone maps to.
        assertTrue(mapped is DashSdkError.ProtocolError)
        assertEquals(native.message, mapped.message)
        assertEquals(
            PlatformConsensusError(10422, ConsensusErrorKind.BASIC),
            mapped.consensusError,
        )
    }

    /**
     * An asset-lock registration asked to lock less than its keys need has its
     * own code (100), numbered after the 98/99 sentinels, with the amount and
     * the minimum decoded from Rust's JSON detail. Not sent and not retryable
     * as it is, both Rust's. A detail that does not decode keeps the code in
     * Generic rather than inventing a minimum.
     */
    @Test
    fun shouldReportAnIdentityFundingBelowItsMinimumWithTheMinimum() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 100,
            """{"fundingDuffs":250000,"minimumDuffs":434954}""",
            0,
            0,
            NOT_SENT,
            false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue(mapped is DashSdkError.PlatformWallet.IdentityFundingBelowMinimum)
        mapped as DashSdkError.PlatformWallet.IdentityFundingBelowMinimum
        assertEquals(250_000uL, mapped.fundingDuffs)
        assertEquals(434_954uL, mapped.minimumDuffs)
        assertTrue(mapped.userMessage, mapped.userMessage.contains("434954 duffs"))
        assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
        assertFalse("register again with at least the minimum, not a retry", mapped.isRetryable)
        assertSame(native, mapped.native)

        // u64 figures past Long.MAX_VALUE decode exactly.
        val large = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 100,
                """{"fundingDuffs":9223372036854775808,"minimumDuffs":18446744073709551615}""",
            ),
        )
        large as DashSdkError.PlatformWallet.IdentityFundingBelowMinimum
        assertEquals(9_223_372_036_854_775_808uL, large.fundingDuffs)
        assertEquals(ULong.MAX_VALUE, large.minimumDuffs)

        for (detail in listOf("not-json", """{"fundingDuffs":1}""", """{"fundingDuffs":"1","minimumDuffs":-2}""")) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 100, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(100, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * A request refused because an earlier operation's outcome is not known
     * (101), and one the wallet found already executed (102), name the
     * earlier operation by the id the pending operations list shows. The
     * class and the retry are Rust's. A detail that does not decode keeps the
     * code in Generic rather than inventing an id.
     */
    @Test
    fun shouldNameTheEarlierOperationOfARefusedOrAlreadyExecutedRequest() {
        val id = "0a1b2c3d4e5f60718293a4b5c6d7e8f9"
        val inProgress = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 101,
                """{"operationId":"$id"}""",
                0,
                0,
                NOT_SENT,
                false,
            ),
        )
        inProgress as DashSdkError.PlatformWallet.PendingOperationInProgress
        assertEquals(id, inProgress.operationId)
        assertTrue(inProgress.userMessage, inProgress.userMessage.contains("($id) is still in progress"))
        assertTrue(inProgress.userMessage, inProgress.userMessage.contains("Nothing was sent for this request"))
        assertEquals(PaymentDelivery.NOT_SENT, inProgress.delivery)
        assertFalse("not until the earlier operation settles", inProgress.isRetryable)

        val executed = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 102,
                """{"operationId":"$id"}""",
                0,
                0,
                NOT_SENT,
                false,
            ),
        )
        executed as DashSdkError.PlatformWallet.EarlierOperationExecuted
        assertEquals(id, executed.operationId)
        assertTrue(executed.userMessage, executed.userMessage.contains("($id) was found to have executed"))
        assertEquals(PaymentDelivery.NOT_SENT, executed.delivery)
        assertFalse(executed.isRetryable)

        val unreadable = listOf(
            "not-json",
            "{}",
            """{"operationId":7}""",
            """{"operationId":"0a1b"}""",
            """{"operationId":"${id.uppercase()}"}""",
            """{"operationId":"${id.dropLast(1)}g"}""",
        )
        for (code in listOf(101, 102)) {
            for (detail in unreadable) {
                val unread = DashSdkError.fromNative(
                    DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, detail),
                )
                assertTrue("$code $detail", unread is DashSdkError.PlatformWallet.Generic)
                assertEquals(code, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
            }
        }
    }

    /**
     * A failing store of pending operations (103) and a give-up Rust refused
     * (104) have their own types, with Rust's message, class and retry.
     */
    @Test
    fun shouldTypeAFailingPendingOperationStoreAndARefusedGiveUp() {
        val store = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 103,
                "The pending operation store failed: android.database.sqlite.SQLiteFullException",
                0,
                0,
                NOT_SENT,
                true,
            ),
        )
        assertTrue(store is DashSdkError.PlatformWallet.PendingOperationStore)
        assertTrue(store.userMessage, store.userMessage.contains("SQLiteFullException"))
        assertEquals(PaymentDelivery.NOT_SENT, store.delivery)
        assertTrue("a new request can be asked again once the store works", store.isRetryable)

        val refused = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 104, "not open"),
        )
        assertTrue(refused is DashSdkError.PlatformWallet.PendingOperationNotAbandoned)
        assertEquals("not open", refused.userMessage)
        assertFalse(refused.isRetryable)
    }

    /**
     * A new identity's registration carrying the classical DashPay pair on a
     * network with key exchanges has its own code (105), with the key ids and
     * the network's version decoded from Rust's JSON detail. Not sent and not
     * retryable as it is, both Rust's. A detail that does not decode keeps the
     * code in Generic.
     */
    @Test
    fun shouldReportANewIdentityCarryingTheClassicalDashPayPairWithItsKeyIds() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 105,
            """{"keyIds":[4,5],"networkVersion":16}""",
            0,
            0,
            NOT_SENT,
            false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue("$mapped", mapped is DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys)
        mapped as DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys
        assertEquals(listOf(4L, 5L), mapped.keyIds)
        assertEquals(16L, mapped.networkVersion)
        assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
        assertFalse("register without the pair, not a retry", mapped.isRetryable)
        assertSame(native, mapped.native)
        // The type does not claim what was paid: Rust's class does.
        assertFalse(mapped.message!!.contains("nothing was sent"))

        // The resume of a funded lock refused for the pair keeps the lock: the
        // typed error carries Rust's LOCK_HELD class and the lock.
        val held = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 105,
                """{"keyIds":[4,5],"networkVersion":16}""",
                0,
                0,
                LOCK_HELD,
                false,
                heldOutPoint,
            ),
        )
        assertTrue("$held", held is DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys)
        assertEquals(PaymentDelivery.LOCK_HELD, held.delivery)
        assertFalse(held.isRetryable)
        assertArrayEquals(ByteArray(32) { 7 }, held.heldAssetLock!!.txid)

        // The largest u32 key id decodes exactly.
        val large = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 105,
                """{"keyIds":[4294967295],"networkVersion":4294967295}""",
            ),
        )
        large as DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys
        assertEquals(listOf(4_294_967_295L), large.keyIds)

        for (detail in listOf(
            "not-json",
            """{"keyIds":[4,5]}""",
            """{"keyIds":[-1],"networkVersion":16}""",
            """{"keyIds":[4294967296],"networkVersion":16}""",
            """{"keyIds":["4"],"networkVersion":16}""",
            """{"keyIds":4,"networkVersion":16}""",
        )) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 105, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(105, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * A registration lock resumed for another identity slot than the one it
     * was built for has its own code (114), with the lock and both slots
     * decoded from Rust's JSON detail. Not sent and not retryable, both
     * Rust's. A detail that does not decode keeps the code in Generic.
     */
    @Test
    fun shouldReportARegistrationLockResumedForAnotherSlotWithBothSlots() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 114,
            """{"outPoint":"${"0".repeat(62)}ab:3","recordedIdentityIndex":2,"requestedIdentityIndex":5}""",
            0,
            0,
            NOT_SENT,
            false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue("$mapped", mapped is DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch)
        mapped as DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch
        assertEquals("${"0".repeat(62)}ab:3", mapped.outPoint)
        assertEquals(2L, mapped.recordedIdentityIndex)
        assertEquals(5L, mapped.requestedIdentityIndex)
        assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
        assertFalse("resume with the recorded slot, not a retry", mapped.isRetryable)
        assertSame(native, mapped.native)

        for (detail in listOf(
            "not-json",
            """{"outPoint":"x:0","recordedIdentityIndex":2}""",
            """{"outPoint":"x:0","recordedIdentityIndex":-1,"requestedIdentityIndex":5}""",
            """{"outPoint":"x:0","recordedIdentityIndex":4294967296,"requestedIdentityIndex":5}""",
            """{"outPoint":3,"recordedIdentityIndex":2,"requestedIdentityIndex":5}""",
        )) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 114, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(114, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * Resumed registration keys that are not the keys the wallet derives at
     * the lock's slot have their own code (115), with the lock, the slot and
     * the key ids decoded from Rust's JSON detail. Rust names the lock as
     * held while a resume can take it on; the typed error carries that class
     * and the lock, and is never retryable. A detail that does not decode
     * keeps the code in Generic.
     */
    @Test
    fun shouldReportResumeKeysNotDerivedAtTheLockSlotWithTheLockHeld() {
        val detailJson =
            """{"outPoint":"${"0".repeat(62)}ab:3","identityIndex":2,"keyIds":[0,3]}"""
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 115,
            detailJson,
            0,
            0,
            LOCK_HELD,
            false,
            heldOutPoint,
        )
        val held = DashSdkError.fromNative(native)
        assertTrue("$held", held is DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot)
        held as DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot
        assertEquals("${"0".repeat(62)}ab:3", held.outPoint)
        assertEquals(2L, held.identityIndex)
        assertEquals(listOf(0L, 3L), held.keyIds)
        assertEquals(PaymentDelivery.LOCK_HELD, held.delivery)
        assertFalse("derive the keys again and resume, not a retry", held.isRetryable)
        assertArrayEquals(ByteArray(32) { 7 }, held.heldAssetLock!!.txid)
        assertSame(native, held.native)

        for (detail in listOf(
            "not-json",
            """{"outPoint":"x:0","identityIndex":2}""",
            """{"outPoint":"x:0","identityIndex":2,"keyIds":[-1]}""",
            """{"outPoint":"x:0","identityIndex":2,"keyIds":3}""",
        )) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 115, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(115, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * A new payment refused beside unfinished asset locks has its own code
     * (132), with every lock decoded from Rust's JSON detail, whatever class
     * Rust gave it: a registration is not sent, a top-up holds the lock to
     * resume. Never retryable as it is. A detail that does not decode keeps
     * the code in Generic.
     */
    @Test
    fun shouldReportEveryUnfinishedAssetLockThatRefusedANewPayment() {
        val first = "${"0".repeat(62)}ab:3"
        val second = "${"cd".repeat(32)}:0"
        val detailJson = """{"outPoints":["$first","$second"]}"""
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 132, detailJson, 0, 0, NOT_SENT, false,
        )
        val registration = DashSdkError.fromNative(native)
        assertTrue("$registration", registration is DashSdkError.PlatformWallet.UnfinishedAssetLocks)
        registration as DashSdkError.PlatformWallet.UnfinishedAssetLocks
        assertEquals(listOf(first, second), registration.outPoints.map { it.outPointHex })
        // Wire order, as the acknowledgement takes it.
        assertArrayEquals(byteArrayOf(0xab.toByte()) + ByteArray(31), registration.outPoints[0].txid)
        assertEquals(3, registration.outPoints[0].vout)
        assertEquals(PaymentDelivery.NOT_SENT, registration.delivery)
        assertFalse("resume or acknowledge the locks, not a retry", registration.isRetryable)
        assertSame(native, registration.native)

        val topUp = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 132, detailJson, 0, 0, LOCK_HELD, false, heldOutPoint,
            ),
        )
        assertTrue("$topUp", topUp is DashSdkError.PlatformWallet.UnfinishedAssetLocks)
        assertArrayEquals(ByteArray(32) { 7 }, topUp.heldAssetLock!!.txid)

        for (detail in listOf(
            "not-json",
            """{"outPoint":["$first"]}""",
            """{"outPoints":"$first"}""",
            """{"outPoints":["$first","cd:0"]}""",
            """{"outPoints":["$first",3]}""",
        )) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 132, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(132, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * A spend refused for its fee carries both figures, exact past
     * Long.MAX_VALUE, and Rust's class: nothing was sent. A message that does
     * not decode keeps the code in Generic.
     */
    @Test
    fun shouldReportAFeeAboveTheLimitWithBothFigures() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 116,
            """{"feeCredits":18446744073709551615,"maxFeeCredits":20}""",
            null,
            PaymentDelivery.NOT_SENT,
        )
        val refused = DashSdkError.fromNative(native)
        assertTrue("$refused", refused is DashSdkError.PlatformWallet.AddressFeeAboveLimit)
        refused as DashSdkError.PlatformWallet.AddressFeeAboveLimit
        assertEquals(ULong.MAX_VALUE, refused.feeCredits)
        assertEquals(20uL, refused.maxFeeCredits)
        assertEquals(PaymentDelivery.NOT_SENT, refused.delivery)

        for (detail in listOf("not-json", """{"feeCredits":1}""", """{"feeCredits":-1,"maxFeeCredits":2}""")) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 116, detail),
            )
            assertEquals(detail, 116, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    /**
     * An identity update adding a key the identity already holds has its own
     * code (106), with the identity and the key ids decoded from Rust's JSON
     * detail. Not sent and not retryable as it is.
     */
    @Test
    fun shouldReportAnIdentityUpdateAddingKeysAlreadyHeldWithTheKeyIds() {
        val identityId = "8ZqEXnsrfpQwXu7Rn7x3E9QKtSqBGAmZNAGdS7DmqQGj"
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 106,
            """{"identityId":"$identityId","keyIds":[3]}""",
            0,
            0,
            NOT_SENT,
            false,
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue("$mapped", mapped is DashSdkError.PlatformWallet.IdentityUpdateKeysAlreadyHeld)
        mapped as DashSdkError.PlatformWallet.IdentityUpdateKeysAlreadyHeld
        assertEquals(identityId, mapped.identityId)
        assertEquals(listOf(3L), mapped.keyIds)
        assertEquals(PaymentDelivery.NOT_SENT, mapped.delivery)
        assertFalse("plan the keys again, not a retry", mapped.isRetryable)

        for (detail in listOf(
            "not-json",
            """{"keyIds":[3]}""",
            """{"identityId":7,"keyIds":[3]}""",
        )) {
            val unread = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 106, detail),
            )
            assertTrue(detail, unread is DashSdkError.PlatformWallet.Generic)
            assertEquals(106, (unread as DashSdkError.PlatformWallet.Generic).nativeCode)
        }
    }

    @Test
    fun shouldHaveNoConsensusErrorForAnSdkFailureThatWasNotARejection() {
        val plain = DashSdkError.fromNative(
            DashSDKException(99, "Internal error: Failed to mint token and wait: timed out"),
        )
        assertTrue(plain is DashSdkError.InternalError)
        assertNull(plain.consensusError)
    }

    private fun native(code: Int, delivery: Int, retryable: Boolean) =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, "detail", 0, 0, delivery, retryable, null),
        )

    @Test
    fun shouldNotClaimAnOutcomeOrARetryWithoutTheClass() {
        val changed = DashSdkError.PlatformWallet.DocumentPriceChanged("d", 1u, 2u)
        assertFalse(changed.message!!.contains("Nothing was purchased"))

        assertEquals(
            "The wallet database is busy. Try again in a moment.",
            native(51, 1, true).userMessage,
        )
        assertEquals("The wallet database is busy.", native(51, 1, false).userMessage)

        // Retryable as a category (a read) with no class: a payment reads
        // the class, never this (see retryabilityFollowsErrorClass).
        assertNull(DashSdkError.NetworkError("x").delivery)
        assertNull(DashSdkError.Timeout("x").delivery)
        assertTrue(native(19, 1, true).isRetryable)
    }

    /**
     * A coroutine's stack-trace recovery rethrows a copy of the error with
     * the original as its cause: the copy still reads the native class.
     */
    @Test
    fun shouldReadTheNativeClassThroughARecoveredCopy() {
        val original = native(80, 1, true)
        val copy = DashSdkError.PlatformWallet.IdentityLookupFailed("detail", original)
        assertTrue(copy.isRetryable)
        assertEquals(PaymentDelivery.NOT_SENT, copy.delivery)

        val maybeSent = DashSdkError.PlatformWallet.Generic(6, "detail", native(6, 2, false))
        assertEquals(PaymentDelivery.MAYBE_SENT, maybeSent.delivery)
        assertFalse(maybeSent.isRetryable)
    }

    @Test
    fun should_map_pending_batch_recovery_codes() {
        val expected = listOf(
            DashSdkError.PlatformWallet.PendingBatchStoreUnavailable::class,
            DashSdkError.PlatformWallet.PendingBatchNotFound::class,
            DashSdkError.PlatformWallet.PendingBatchLookup::class,
            DashSdkError.PlatformWallet.PendingBatchResolution::class,
        )
        expected.forEachIndexed { index, type ->
            val native = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 110 + index, "batch")
            assertEquals(type, DashSdkError.fromNative(native)::class)
        }
    }
}
