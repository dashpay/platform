package org.dashfoundation.dashsdk.identity

import java.nio.BufferUnderflowException
import java.nio.ByteBuffer
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.AppTransitionNative
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

// Port of `AppTransition.swift` (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet).

/**
 * The identity key that signs an app's transition. MASTER deserves a warning.
 *
 * @property id the `u32` key id as its bit pattern, so one above [Int.MAX_VALUE] is negative:
 *   show `id.toUInt()`, and hand [id] itself back to [AppTransitions.sign].
 */
data class AppTransitionSigningKey(
    val id: Int,
    val purpose: KeyPurpose,
    val securityLevel: SecurityLevel,
    val keyType: KeyType,
)

/**
 * What an app's transition asks for, and the key that would sign it.
 *
 * @property ownerId the identity whose key signs (32 bytes); the voter identity of a
 *   masternode vote.
 * @property transitionHash SHA-256 of the unsigned transition as the app sent it (32 bytes).
 * @property summary what to show. When [ParsedStateTransition.complete] is false, its details
 *   and those of its batch rows must be on screen before approval.
 */
class AppTransitionReview(
    val ownerId: ByteArray,
    val transitionHash: ByteArray,
    val signingKey: AppTransitionSigningKey,
    val summary: ParsedStateTransition,
)

/**
 * A signed transition that has not been sent.
 *
 * @property signedBytes what [AppTransitions.submit] sends. Store them before the first call.
 * @property transactionId SHA-256 of [signedBytes] (32 bytes).
 */
class SignedAppTransition(
    val signedBytes: ByteArray,
    val transactionId: ByteArray,
)

/**
 * How one submission of a signed app transition ended. Once a copy may have reached a node,
 * every outcome but [Pending] rests on a proof. [Stale], [InsufficientCredits] and [Rejected]
 * are also reported when every node the first submission reached refused it outright.
 */
sealed class AppTransitionOutcome {
    /** Proved to have executed on Platform. */
    data object Confirmed : AppTransitionOutcome()

    /**
     * A copy may have reached a node and its result is not known. Submit the same bytes again,
     * with `mayHaveBeenSent = true`, to find out. One that a node accepted and no block took
     * leaves no proof. If it can no longer execute, it stays [Pending] however often it is
     * submitted: the app decides when to stop.
     */
    data object Pending : AppTransitionOutcome()

    /** No node took it and no earlier copy was sent. Submitting the same bytes is safe. */
    data object NotSent : AppTransitionOutcome()

    /** Its nonce or revision is out of date: the app has to rebuild it. */
    data object Stale : AppTransitionOutcome()

    /** The identity cannot pay for it. */
    data object InsufficientCredits : AppTransitionOutcome()

    /** Platform refused it. */
    data class Rejected(val message: String) : AppTransitionOutcome()
}

/** Why an app's transition was not reviewed or signed. Nothing was sent. */
sealed class AppTransitionException(message: String) : Exception(message) {
    /**
     * A type or version this SDK does not know, one no identity key signs, or one that is not
     * active on the network. The wallet may need an update.
     */
    class Unsupported(message: String) : AppTransitionException(message)

    /**
     * Malformed, already signed, not in its one canonical encoding, or asking for a key, key
     * limits or a recipient address type that Platform refuses.
     */
    class Invalid(message: String) : AppTransitionException(message)

    /** [ownerId] (32 bytes) has to sign, and this wallet does not hold it. */
    class NotHeld(val ownerId: ByteArray, message: String) : AppTransitionException(message)

    /** The wallet holds no key of the identity that may sign it. */
    class NoEligibleKey(message: String) : AppTransitionException(message)

    /** [currentKeyId] (as [AppTransitionSigningKey.id]) would sign now, not the reviewed key. Review again. */
    class KeyChanged(val currentKeyId: Int, message: String) : AppTransitionException(message)

    /** Platform could not be read. Safe to try again. */
    class ReadFailed(message: String) : AppTransitionException(message)

    /** The signer did not sign, for example because the user cancelled its prompt. */
    class SigningFailed(message: String) : AppTransitionException(message)
}

/**
 * Signing and broadcasting a state transition an app built and cannot sign itself (App Connect
 * `dashpay://sign`): [review] it, [sign] what the user approved, store the signed bytes, then
 * [submit] them. Every decision is Rust's (`IdentityWallet`); the caller owns the URI, its
 * expiry, the approval and storage.
 *
 * Signs with the owning manager's signer, borrowed inside the teardown gate.
 */
class AppTransitions internal constructor(
    private val gate: TeardownGate?,
    private val signerHandle: () -> Long,
) {

    /**
     * Check the unsigned [transition] (the bytes of `st`) and describe it for approval, with
     * the key that would sign it. Signs and sends nothing. Reads Platform.
     *
     * @throws AppTransitionException when it is refused.
     */
    suspend fun review(walletHandle: Long, transition: ByteArray): AppTransitionReview {
        val bytes = transition.copyOf()
        return gate.op {
            AppTransitionCodec.review(
                mapNativeErrors { AppTransitionNative.review(walletHandle, bytes, signerHandle()) },
            )
        }
    }

    /**
     * Sign [transition] after the same checks, with the reviewed key [expectedKeyId]
     * ([AppTransitionReview.signingKey]) or not at all. Sends nothing. [expectedHash] is
     * [AppTransitionReview.transitionHash]: other bytes than the reviewed ones are
     * [AppTransitionException.Invalid], before the signer is asked.
     *
     * @throws AppTransitionException when it is refused, [AppTransitionException.KeyChanged]
     *   when another key would sign now.
     */
    suspend fun sign(
        walletHandle: Long,
        transition: ByteArray,
        expectedKeyId: Int,
        expectedHash: ByteArray,
    ): SignedAppTransition {
        val bytes = transition.copyOf()
        val hash = expectedHash.copyOf()
        return gate.opReturningCompletedResult {
            AppTransitionCodec.signed(
                mapNativeErrors {
                    AppTransitionNative.sign(walletHandle, bytes, expectedKeyId, hash, signerHandle())
                },
            )
        }
    }

    /**
     * Send exactly [signedBytes] and wait for their result, for up to about a minute after the
     * broadcast. Pass [mayHaveBeenSent] as true unless this is known to be the first submission
     * of these bytes.
     *
     * A [DashSdkError] means nothing was sent, for example because the wallet was removed. The
     * one that does not mean it never reaches the caller: an error whose
     * [DashSdkError.delivery] is [PaymentDelivery.MAYBE_SENT] is returned as
     * [AppTransitionOutcome.Pending]. That is a result that could not be handed to Kotlin, or a
     * panic in the wallet, which is reported so where panics unwind (Android, host builds; an
     * iOS build still ends the process). For [AppTransitionOutcome.Pending], submit the same
     * signed bytes again with [mayHaveBeenSent] set, so that their result is looked up with a
     * proof; do not pass false for these bytes again, and sign no new transition for the same
     * change before that. Treat any other throwable the same way. After an identity update is
     * confirmed, call [IdentityUpdates.refreshIdentity] so the wallet's own copy follows.
     */
    suspend fun submit(
        walletHandle: Long,
        signedBytes: ByteArray,
        mayHaveBeenSent: Boolean,
    ): AppTransitionOutcome {
        val bytes = signedBytes.copyOf()
        return gate.opReturningCompletedResult {
            AppTransitionCodec.submitted {
                mapNativeErrors { AppTransitionNative.submit(walletHandle, bytes, mayHaveBeenSent) }
            }
        }
    }
}

/** Decodes the BLOBs `rs-unified-sdk-jni/src/app_transition.rs` documents. */
internal object AppTransitionCodec {

    private const val STATUS_OK = 0
    private const val STATUS_UNSUPPORTED = 1
    private const val STATUS_INVALID = 2
    private const val STATUS_NOT_HELD = 3
    private const val STATUS_NO_ELIGIBLE_KEY = 4
    private const val STATUS_KEY_CHANGED = 5
    private const val STATUS_READ_FAILED = 6
    private const val STATUS_SIGNING_FAILED = 7

    private const val OUTCOME_CONFIRMED = 0
    private const val OUTCOME_NOT_SENT = 2
    private const val OUTCOME_STALE = 3
    private const val OUTCOME_INSUFFICIENT_CREDITS = 4
    private const val OUTCOME_REJECTED = 5

    fun review(blob: ByteArray): AppTransitionReview = decode(blob) { buffer ->
        val ownerId = buffer.bytes(32)
        val transitionHash = buffer.bytes(32)
        val signingKey = AppTransitionSigningKey(
            id = buffer.int,
            purpose = buffer.u8().let { value -> KeyPurpose.entries.first { it.ffiValue == value } },
            securityLevel = buffer.u8().let { value -> SecurityLevel.entries.first { it.ffiValue == value } },
            keyType = buffer.u8().let { value -> KeyType.entries.first { it.ffiValue == value } },
        )
        AppTransitionReview(
            ownerId,
            transitionHash,
            signingKey,
            StateTransitionParser.parseBlob(buffer.bytes(buffer.remaining())),
        )
    }

    fun signed(blob: ByteArray): SignedAppTransition = decode(blob) { buffer ->
        val transactionId = buffer.bytes(32)
        SignedAppTransition(buffer.bytes(buffer.int), transactionId)
    }

    /**
     * The submission has already run, so an outcome this build cannot read is
     * [AppTransitionOutcome.Pending], never an error: the transition may have landed.
     */
    fun outcome(blob: ByteArray): AppTransitionOutcome =
        try {
            val buffer = ByteBuffer.wrap(blob)
            val outcome = buffer.u8()
            val message = buffer.text()
            when (outcome) {
                OUTCOME_CONFIRMED -> AppTransitionOutcome.Confirmed
                OUTCOME_NOT_SENT -> AppTransitionOutcome.NotSent
                OUTCOME_STALE -> AppTransitionOutcome.Stale
                OUTCOME_INSUFFICIENT_CREDITS -> AppTransitionOutcome.InsufficientCredits
                OUTCOME_REJECTED -> AppTransitionOutcome.Rejected(message)
                else -> AppTransitionOutcome.Pending
            }
        } catch (e: BufferUnderflowException) {
            AppTransitionOutcome.Pending
        }

    /**
     * [outcome] of the BLOB [submit] returns, or [AppTransitionOutcome.Pending] when it throws
     * an error Rust classed as [PaymentDelivery.MAYBE_SENT]: its handback failure (the
     * submission ran, and only its result was lost) or a panic in the wallet (the bytes may or
     * may not have been sent).
     */
    inline fun submitted(submit: () -> ByteArray): AppTransitionOutcome =
        try {
            outcome(submit())
        } catch (e: DashSdkError) {
            if (e.delivery != PaymentDelivery.MAYBE_SENT) throw e
            AppTransitionOutcome.Pending
        }

    private fun <T> decode(blob: ByteArray, accepted: (ByteBuffer) -> T): T = marshaling {
        val buffer = ByteBuffer.wrap(blob)
        val status = buffer.u8()
        if (status != STATUS_OK) throw refusal(status, buffer)
        accepted(buffer).also {
            require(!buffer.hasRemaining()) { "${buffer.remaining()} bytes left over" }
        }
    }

    private fun refusal(status: Int, buffer: ByteBuffer): AppTransitionException {
        val message = buffer.text()
        val ownerId = buffer.bytes(32)
        val currentKeyId = buffer.int
        return when (status) {
            STATUS_UNSUPPORTED -> AppTransitionException.Unsupported(message)
            STATUS_INVALID -> AppTransitionException.Invalid(message)
            STATUS_NOT_HELD -> AppTransitionException.NotHeld(ownerId, message)
            STATUS_NO_ELIGIBLE_KEY -> AppTransitionException.NoEligibleKey(message)
            STATUS_KEY_CHANGED -> AppTransitionException.KeyChanged(currentKeyId, message)
            STATUS_READ_FAILED -> AppTransitionException.ReadFailed(message)
            STATUS_SIGNING_FAILED -> AppTransitionException.SigningFailed(message)
            else -> throw IllegalArgumentException("unknown status $status")
        }
    }

    private inline fun <T> marshaling(block: () -> T): T =
        try {
            block()
        } catch (e: BufferUnderflowException) {
            throw DashSdkError.SerializationError("app transition result is truncated")
        } catch (e: NoSuchElementException) {
            throw DashSdkError.SerializationError("app transition result names an unknown key kind")
        } catch (e: IllegalArgumentException) {
            throw DashSdkError.SerializationError("app transition result: ${e.message}")
        }

    private fun ByteBuffer.u8(): Int = get().toInt() and 0xFF

    private fun ByteBuffer.bytes(size: Int): ByteArray {
        if (size < 0 || size > remaining()) throw BufferUnderflowException()
        return ByteArray(size).also { get(it) }
    }

    private fun ByteBuffer.text(): String = String(bytes(int), Charsets.UTF_8)
}
