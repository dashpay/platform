package org.dashfoundation.dashsdk.batch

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
 * Prefer the manager overload for wallet identities. Rust checks the fee
 * floor and the signing key. Admission may require a higher reserve.
 *
 * @throws BatchException Inspect the intent before considering another signature.
 */
suspend fun Sdk.executeBatch(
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
 * @throws BatchException An unresolved intent may still execute. Do not re-sign.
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
    try {
        val outcome = call(json, error)
        Result.success(readingPaidOutput("batch outcome") { BatchJson.outcome(outcome) })
    } catch (e: DashSDKException) {
        val failure = readingPaidOutput("batch failure") {
            BatchException(
                BatchJson.failure(error[0], e.message.orEmpty()),
                DashSdkError.fromNative(e),
                error[0],
            )
        }
        Result.failure(failure)
    }
}.getOrThrow()
