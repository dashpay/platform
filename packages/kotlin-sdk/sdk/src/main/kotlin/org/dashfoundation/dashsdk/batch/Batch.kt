package org.dashfoundation.dashsdk.batch

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.BatchNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import java.lang.ref.Reference

/**
 * Execute one atomic batch using caller-owned native IdentityPublicKeyHandle
 * and SignerHandle pointers. Both must stay live until this call returns.
 * Rust checks the fee floor and the signing key. Admission may require a higher reserve.
 *
 * @throws BatchException Do not re-sign if the intent is unresolved or
 *   `underlying.delivery == PaymentDelivery.MAYBE_SENT`. Any other exception
 *   during or after submission can also mean the batch was sent. Do not
 *   re-sign even if no intent was returned.
 */
internal suspend fun Sdk.executeBatch(
    ownerId: ByteArray,
    items: List<BatchItem>,
    keyHandle: Long,
    signerHandle: Long,
    userFeeIncrease: UShort = 0u,
): BatchResult = queryGate.submitBatch(items) { json, error ->
    try {
        BatchNative.executeSdk(handle, ownerId, json, keyHandle, signerHandle, userFeeIncrease.toInt(), error)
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
 * @throws BatchException Inspect `error.intent?.state`. Do not re-sign the batch
 *   or its items if the intent is unresolved or `underlying.delivery == PaymentDelivery.MAYBE_SENT`.
 *   Any non-`BatchException` failure during or after submission can also mean
 *   the batch was signed and sent. Do not re-sign even if the intent is null.
 */
suspend fun PlatformWalletManager.executeBatch(
    walletId: ByteArray,
    identityId: ByteArray,
    items: List<BatchItem>,
    userFeeIncrease: UShort = 0u,
): BatchResult = teardownGate.submitBatch(items) { json, error ->
    val wallet = checkNotNull(wallet(walletId)) { "Wallet is not loaded" }
    try {
        BatchNative.executeWallet(wallet.handle, identityId, json, userFeeIncrease.toInt(), signerHandle, error)
    } finally {
        Reference.reachabilityFence(wallet)
        Reference.reachabilityFence(this)
    }
}

// Carry failures as completed results too. Cancellation on the way back from
// a blocking call must not hide a signed intent from the caller.
internal suspend fun TeardownGate?.submitBatch(
    items: List<BatchItem>,
    call: (String, Array<String?>) -> String,
): BatchResult = opReturningCompletedResult {
    val error = arrayOfNulls<String>(1)
    val json = BatchJson.encode(items)
    val outcome = try {
        call(json, error)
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
            BatchException(
                BatchJson.failure(envelope, e.message.orEmpty()),
                underlying,
                envelope,
            )
        }
        return@opReturningCompletedResult Result.failure<BatchResult>(failure)
    }
    Result.success(readingPaidOutput("batch outcome") { BatchJson.outcome(outcome) })
}.getOrThrow()
