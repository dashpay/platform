package org.dashfoundation.dashsdk.ffi

/**
 * One asset-lock row with its operation bindings, mirror of
 * `AssetLockOperationEntryFFI`: the [TrackedAssetLockRestoreData] fields,
 * then the 16-byte [operationId], the [operationRevision], the
 * [expectedRevision] (meaningful only when [hasExpectedRevision]) and the
 * 43-byte [shieldedRecipientRaw43]. Null [proofBytes], [operationId] and
 * [shieldedRecipientRaw43] are absent.
 */
class AssetLockOperationRow(
    @JvmField val outPoint: ByteArray,
    @JvmField val transactionBytes: ByteArray,
    @JvmField val accountIndex: Int,
    @JvmField val fundingType: Byte,
    @JvmField val identityIndex: Int,
    @JvmField val amountDuffs: Long,
    @JvmField val status: Byte,
    @JvmField val proofBytes: ByteArray?,
    @JvmField val operationId: ByteArray?,
    @JvmField val operationRevision: Long,
    @JvmField val hasExpectedRevision: Boolean,
    @JvmField val expectedRevision: Long,
    @JvmField val shieldedRecipientRaw43: ByteArray?,
)

/**
 * Raw JNI surface for the wallet's asset-lock persistence rules, mirrors the
 * `AssetLockOperationNative` exports in `rs-unified-sdk-jni/src/persistence.rs`.
 * Pure: neither call takes the wallet-manager lock, so a persistence
 * callback may call them.
 */
internal object AssetLockOperationNative {
    init { NativeLoader.ensureLoaded() }

    /**
     * `asset_lock_operation_persistence_action` for writing [incoming] over
     * [stored] (null: no row). 1 apply, 2 keep the stored row, 0 reject.
     */
    external fun persistenceAction(incoming: AssetLockOperationRow, stored: AssetLockOperationRow?): Int

    /** `asset_lock_operation_permits_removal` for a stored row. */
    external fun permitsRemoval(
        status: Int,
        hasOperationId: Boolean,
        hasShieldedRecipient: Boolean,
        revision: Long,
    ): Boolean
}
