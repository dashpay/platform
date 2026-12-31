package org.dashfoundation.dashsdk.ffi

/** JNI transport only. Unsigned integers retain their native bit patterns. */
internal data class ShieldedUnresolvedTransferData(
    val accountIndex: Int,
    val activityId: ByteArray,
    val recipient: ByteArray?,
    val hasAmount: Boolean,
    val amount: Long,
    val hasFee: Boolean,
    val fee: Long,
    val hasStartedAtMs: Boolean,
    val startedAtMs: Long,
    val rebroadcasts: Int,
)

/** JNI transport only. */
internal data class ShieldedTransferHoldData(
    val unreadable: Boolean,
    val transfers: Array<ShieldedUnresolvedTransferData>,
)
