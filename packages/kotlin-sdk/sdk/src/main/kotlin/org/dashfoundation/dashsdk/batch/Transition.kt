package org.dashfoundation.dashsdk.batch

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.TransitionNative
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import java.lang.ref.Reference

/** Exact bytes and id returned by Rust. Only a verified lookup can populate [receipt]. */
class TransitionPair internal constructor(
    val transaction: ByteArray,
    val witness: ByteArray?,
    val id: ByteArray,
    val receipt: VerifiedTransactionReceipt?,
) {
    companion object {
        /** Copy the pair and ask DPP for its id without validating or sending it. */
        fun fromBytes(transaction: ByteArray, witness: ByteArray? = null): TransitionPair =
            BatchJson.transition(mapNativeErrors { TransitionNative.pair(transaction, witness) })
    }
}

/** Send the exact signed bytes. A successful broadcast does not prove inclusion. */
suspend fun Sdk.broadcastTransition(transaction: ByteArray, witness: ByteArray? = null): TransitionPair =
    queryGate.opReturningCompletedResult {
        try {
            val text = mapNativeErrors { TransitionNative.broadcast(handle, transaction, witness) }
            readingPaidOutput("transition broadcast") { BatchJson.transition(text) }
        } finally {
            Reference.reachabilityFence(this)
        }
    }

/** A missing receipt means the SDK has not proved inclusion. A pruned witness may be omitted. */
suspend fun Sdk.verifiedTransitionReceipt(
    transaction: ByteArray,
    witness: ByteArray? = null,
): VerifiedTransactionReceipt? = queryGate.op {
    try {
        BatchJson.transition(mapNativeErrors { TransitionNative.verifiedReceipt(handle, transaction, witness) }).receipt
    } finally {
        Reference.reachabilityFence(this)
    }
}
