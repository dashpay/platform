package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.DocumentActionNotPermitted
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.persistence.hexToByteArray

/**
 * Signed attempts in signing order. An unresolved batch may still execute.
 * Never sign its items again, individually or together, while unresolved.
 * Wallet calls also return the signer, nonce records and spent notes.
 */
data class BatchIntent(
    val intentId: String,
    val attempts: List<Attempt>,
    val state: State,
    val identityId: String? = null,
    val nonces: List<NonceRange>? = null,
    val heldNonces: List<NonceRange>? = null,
    val consumedNonces: List<ConsumedNonce>? = null,
    val notesSpentElsewhere: List<String>? = null,
    val firstContract: String? = null,
) {
    /** Unknown states are not proof of settlement. */
    val mayStillExecute: Boolean get() = state is State.Unresolved || state is State.Other

    @Serializable
    data class Attempt @JvmOverloads constructor(
        val id: String,
        val form: String,
        @SerialName("transaction") private val transactionHex: String? = null,
        @SerialName("witness") private val witnessHex: String? = null,
    ) {
        /** Older records may have only id and form. */
        val transaction: ByteArray? get() = transactionHex?.hexToByteArray()
        val witness: ByteArray? get() = witnessHex?.hexToByteArray()

        override fun toString(): String = "Attempt(id=$id, form=$form)"
    }

    @Serializable
    data class NonceRange(val contractId: String, val first: ULong, val last: ULong)

    @Serializable
    data class ConsumedNonce(val contractId: String, val nonce: ULong)

    sealed interface State {
        data object Unresolved : State
        data class Included(val attemptId: String, val receipt: VerifiedTransactionReceipt) : State
        data object FirstNonceConsumed : State
        data class Other(val tag: Int, val payload: JsonObject) : State
    }
}

/** Only [receipt] proves the result code. All [hints] are unverified. */
data class BatchRefusal(
    val receipt: VerifiedTransactionReceipt?,
    val provedIncludedPaid: Boolean,
    val hints: Hints,
    /**
     * The verified state of the batch's keys around [receipt]'s block, as
     * Rust read it beside the receipt (`BatchRefusal::state_around_block`):
     * what they held at the block before and at that block. It shows what the
     * block changed in those keys, the other transitions of that block
     * included; the cost of the batch alone is [VerifiedTransactionReceipt.gasUsed].
     * `null` without a receipt and when the node sent no pair.
     */
    val stateAroundBlock: RefusalStateAroundBlock? = null,
) {
    @Serializable
    data class Hints(
        val consensusCode: UInt,
        val consensusKind: String?,
        val message: String,
        val itemIndex: UInt?,
        private val consensusDetail: JsonElement? = null,
        /** Required and available credits when the refusal reports a balance shortfall. */
        val required: ULong? = null,
        val found: ULong? = null,
    ) {
        /** Unverified permission detail, mirroring SwiftDashSDK's BatchRefusal.NodeHint. */
        val documentActionNotPermitted: DocumentActionNotPermitted?
            get() = if (consensusCode == DocumentActionNotPermitted.CONSENSUS_CODE.toUInt()) {
                DocumentActionNotPermitted.decode(consensusDetail)
            } else null
    }
}

sealed class BatchError(open val intent: BatchIntent?) {
    /** An incomplete report cannot establish that signing never happened. */
    data class UnreadableOutcome(val message: String) : BatchError(null)

    val mayStillExecute: Boolean get() = this is UnreadableOutcome || intent?.mayStillExecute == true

    data class InsufficientBalance(
        val required: ULong,
        val found: ULong,
        override val intent: BatchIntent?,
    ) : BatchError(intent)

    data class Refused(val refusal: BatchRefusal, override val intent: BatchIntent?) : BatchError(intent)

    /** Code, message and item index are node hints. Read the proved code from [receipt]. */
    data class MissingDetail(
        val code: UInt,
        val message: String,
        val itemIndex: UInt?,
        val receipt: VerifiedTransactionReceipt?,
        val provedIncludedPaid: Boolean,
        override val intent: BatchIntent?,
        /** The verified state around [receipt]'s block, as [BatchRefusal.stateAroundBlock] holds it. */
        val stateAroundBlock: RefusalStateAroundBlock? = null,
    ) : BatchError(intent)

    data class ExecutionNotProved(val message: String, override val intent: BatchIntent?) : BatchError(intent)

    /** The failure had no typed detail. [BatchIntent.state] may already prove inclusion. */
    data class FailedAfterSigning(
        val underlyingMessage: String,
        override val intent: BatchIntent,
    ) : BatchError(intent)

    data class Other(val tag: Int, val payload: JsonObject, override val intent: BatchIntent?) : BatchError(intent)

    data class SdkError(val message: String, override val intent: BatchIntent? = null) : BatchError(intent)
}

/** Preserves the native error classification and the original failure envelope. */
class BatchException internal constructor(
    val error: BatchError,
    val underlying: DashSdkError,
    val errorJson: String?,
) : Exception(underlying.message, underlying) {
    val mayStillExecute: Boolean
        get() = error.mayStillExecute || underlying.delivery == PaymentDelivery.MAYBE_SENT
}
