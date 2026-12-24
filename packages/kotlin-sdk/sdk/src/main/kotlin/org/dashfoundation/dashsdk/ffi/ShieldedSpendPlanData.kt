package org.dashfoundation.dashsdk.ffi

/**
 * JNI transport for `ShieldedSpendPlanFFI`, built by the native
 * `FundingNative.shieldedPlanSpend` and `shieldedPlanWithdrawal` with
 * descriptor `(IIJJJJJI[B)V`.
 * Unsigned integers keep their native bit patterns.
 */
internal class ShieldedSpendPlanData(
    val kind: Int,
    val coreFeePerByte: Int,
    val amount: Long,
    val recipientAmount: Long,
    val fee: Long,
    val totalInput: Long,
    val totalDebited: Long,
    val noteCount: Int,
    val digest: ByteArray,
)
