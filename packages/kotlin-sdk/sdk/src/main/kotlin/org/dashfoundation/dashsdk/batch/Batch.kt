package org.dashfoundation.dashsdk.batch

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.BatchNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.persistence.hexToByteArray
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import java.lang.ref.Reference

/**
 * Execute one atomic batch using caller-owned native IdentityPublicKeyHandle
 * and SignerHandle pointers. Both must stay live until this call returns.
 * Rust checks the fee floor and the signing key. Admission may require a higher reserve.
 * [proveStateBeforeBlock] `false` asks the node for no state before the
 * batch's block, and [BatchResult.stateBeforeBlock] is then
 * [StateBeforeBlockVerification.NotInResponse].
 *
 * @return the result, or why a batch that went through has none to read
 *   ([BatchOutcome]). Never sign its items again, whichever it is. The SDK
 *   keeps no record of the batch.
 * @throws BatchException Do not re-sign while `mayStillExecute`. Any other exception
 *   during or after submission can also mean the batch was sent. Do not
 *   re-sign even if no intent was returned.
 */
internal suspend fun Sdk.executeBatch(
    ownerId: ByteArray,
    items: List<BatchItem>,
    keyHandle: Long,
    signerHandle: Long,
    userFeeIncrease: UShort = 0u,
    proveStateBeforeBlock: Boolean = true,
): BatchOutcome = queryGate.submitBatch(items) { json, error ->
    try {
        BatchNative.executeSdk(
            handle,
            ownerId,
            json,
            keyHandle,
            signerHandle,
            userFeeIncrease.toInt(),
            proveStateBeforeBlock,
            error,
        )
    } finally {
        // The gate protects against explicit close. Keep the cleaner from reclaiming the borrowed handle too.
        Reference.reachabilityFence(this)
    }
}

/**
 * Sign and submit once with the wallet's signer. Rust chooses the key and
 * tracks the signed attempts. A batch is never split, even when the balance
 * is below the required reserve. Check the receipt separately from the state.
 *
 * The wallet keeps the signed attempts in the shielded store its manager opens:
 * call [PlatformWalletManager.configureShielded] once per manager, in every
 * process. Every wallet of the manager then has the store, with no
 * `bindShielded` and no seed. Before that call nothing is signed and the
 * failure is `DashSdkError.PlatformWallet.PendingBatchStoreUnavailable`
 * (native code 110). The same holds for [listPendingBatches],
 * [resolvePendingBatch] and [retryPendingBatch].
 *
 * @return the result, or why a batch that went through has none to read
 *   ([BatchOutcome]). Never sign its items again, whichever it is. Without a
 *   result the wallet's record is missing too: [listPendingBatches] shows
 *   whether the wallet still holds the batch.
 * @throws BatchException Inspect `mayStillExecute` before signing its items again.
 *   This includes incomplete failure reports, even when the intent is missing.
 *   Any non-`BatchException` failure during or after submission can also mean
 *   the batch was signed and sent. Do not re-sign even if the intent is null.
 */
suspend fun PlatformWalletManager.executeBatch(
    walletId: ByteArray,
    identityId: ByteArray,
    items: List<BatchItem>,
    userFeeIncrease: UShort = 0u,
): BatchOutcome = teardownGate.submitBatch(items) { json, error ->
    withBatchWallet(walletId) { handle ->
        BatchNative.executeWallet(handle, identityId, json, userFeeIncrease.toInt(), signerHandle, error)
    }
}

/** Read this identity's stored signed batches, oldest first, including after a restart. */
suspend fun PlatformWalletManager.listPendingBatches(
    walletId: ByteArray,
    identityId: ByteArray,
): List<BatchIntent> = teardownGate.op {
    withBatchWallet(walletId) { handle ->
        BatchJson.pending(mapNativeErrors { BatchNative.listPendingBatches(handle, identityId) })
    }
}

/**
 * Check proofs for [BatchIntent.intentId] (hex) after submission has returned.
 * This never signs or resends. An unresolved result or a [BatchException] is
 * not permission to sign again, even if the record could not be found.
 */
suspend fun PlatformWalletManager.resolvePendingBatch(
    walletId: ByteArray,
    identityId: ByteArray,
    intentId: String,
): BatchIntent = teardownGate.batchCall(BatchJson::resolved) { error ->
    withBatchWallet(walletId) { handle ->
        BatchNative.resolvePendingBatch(handle, identityId, intentId.hexToByteArray(), error)
    }
}

/** Resend the stored signed bytes. Do not sign again while the batch remains unresolved. */
suspend fun PlatformWalletManager.retryPendingBatch(
    walletId: ByteArray,
    identityId: ByteArray,
    intentId: String,
): BatchIntent = teardownGate.batchCall(BatchJson::resolved) { error ->
    withBatchWallet(walletId) { handle ->
        BatchNative.retryPendingBatch(handle, identityId, intentId.hexToByteArray(), error)
    }
}

private inline fun <T> PlatformWalletManager.withBatchWallet(walletId: ByteArray, call: (Long) -> T): T {
    val wallet = checkNotNull(wallet(walletId)) { "Wallet is not loaded" }
    return try {
        call(wallet.handle)
    } finally {
        Reference.reachabilityFence(wallet)
        Reference.reachabilityFence(this)
    }
}

// Carry failures as completed results too. Cancellation on the way back from
// a blocking call must not hide a signed intent from the caller.
// A submission that succeeded is never a failure here: [batchOutcomeOf] gives
// the reason for an outcome that is missing or does not read.
internal suspend fun TeardownGate?.submitBatch(
    items: List<BatchItem>,
    call: (String, Array<String?>) -> String?,
): BatchOutcome = batchCall(::batchOutcomeOf, isRecovery = false) { error -> call(BatchJson.encode(items), error) }

// [isRecovery]: the call settles or resends a stored batch, so its failure is
// about a signed batch also when it brings none. [decode] throws only for a
// recovery's record; either way a throw from it is a hand-back failure.
internal suspend fun <O, T> TeardownGate?.batchCall(
    decode: (O) -> T,
    isRecovery: Boolean = true,
    call: (Array<String?>) -> O,
): T = opReturningCompletedResult {
    val error = arrayOfNulls<String>(1)
    val outcome = try {
        call(error)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Throwable) {
        // JNI can fill the slot and then fall back to a plain RuntimeException
        // if it cannot construct the usual exception.
        val envelope = error[0]
        if (e !is DashSDKException && envelope == null) throw e
        val failure = readingPaidOutput("batch failure") {
            val underlying = when (e) {
                is DashSDKException -> DashSdkError.fromNative(e)
                else -> DashSdkError.InternalError(e.message.orEmpty(), e)
            }
            BatchException(BatchJson.failure(envelope, e.message.orEmpty()), underlying, envelope, isRecovery)
        }
        return@opReturningCompletedResult Result.failure<T>(failure)
    }
    Result.success(readingPaidOutput("batch outcome") { decode(outcome) })
}.getOrThrow()
