package org.dashfoundation.dashsdk.ffi

/**
 * The host's storage of pending operations, as Rust calls it: the receiver
 * of the trampolines in `rs-unified-sdk-jni/src/pending_operation_store.rs`,
 * which carry `PendingOperationStoreCallbacksFFI`
 * (`rs-platform-wallet-ffi/src/pending_operation_store.rs`).
 *
 * Rust decides everything about a row. An implementation stores, replaces,
 * deletes and returns rows; `body` is the whole record in Rust's encoding
 * and is returned untouched.
 *
 * ## Contract of every callback
 *
 * - Synchronous: the row is saved before the method returns.
 * - Never calls back into the wallet.
 * - May be called from any native thread, one call at a time.
 * - A failure is thrown. The trampoline answers "failed" and passes Rust
 *   the exception's class name; the message is not passed on.
 *
 * The method names and signatures are looked up from Rust by name: the JNI
 * descriptors are pinned by `NativePendingOperationStoreBridgeTest` and by
 * the Rust test of the same constants.
 */
abstract class NativePendingOperationStoreBridge {

    /**
     * Store the row, unless an open row of [walletId] has [intentKey] or one
     * of [gateKeys]; the lookup and the insert are one step.
     *
     * @param outHolder 20 bytes this method writes for [INTENT_HELD] and
     *   [GATE_HELD]: the holder's id in bytes 0 to 15 and, for [GATE_HELD],
     *   the index of the held key in [gateKeys] in bytes 16 to 19, big-endian.
     * @return [OK], [INTENT_HELD] or [GATE_HELD].
     */
    @Suppress("LongParameterList")
    abstract fun onInsert(
        id: ByteArray,
        walletId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        hasClosedAt: Boolean,
        closedAt: Long,
        gateKeys: Array<ByteArray>,
        body: ByteArray,
        outHolder: ByteArray,
    ): Int

    /**
     * Replace the row with [id]: plain fields, gate keys and body.
     *
     * @return [OK], or [NOT_FOUND] when no row has [id].
     */
    @Suppress("LongParameterList")
    abstract fun onPut(
        id: ByteArray,
        walletId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        hasClosedAt: Boolean,
        closedAt: Long,
        gateKeys: Array<ByteArray>,
        body: ByteArray,
    ): Int

    /** Remove the row with [id]. [OK], or [NOT_FOUND] when there is none. */
    abstract fun onDelete(id: ByteArray): Int

    /** The body of the row with [id], or null when there is none. */
    abstract fun onGet(id: ByteArray): ByteArray?

    /**
     * The body of every row of [walletId], or of every wallet when it is
     * null; only the open ones when [openOnly]. In any order.
     */
    abstract fun onList(walletId: ByteArray?, openOnly: Boolean): Array<ByteArray>

    /** Remove every row of [walletId]; how many there were. */
    abstract fun onPurgeWallet(walletId: ByteArray): Long

    companion object {
        /** `PENDING_OPERATION_STORE_OK`. */
        const val OK: Int = 0

        /** `PENDING_OPERATION_STORE_NOT_FOUND`. */
        const val NOT_FOUND: Int = 1

        /** `PENDING_OPERATION_STORE_INTENT_HELD`. */
        const val INTENT_HELD: Int = 2

        /** `PENDING_OPERATION_STORE_GATE_HELD`. */
        const val GATE_HELD: Int = 3

        /** Length of an operation id. */
        const val OPERATION_ID_LENGTH: Int = 16

        /** Length of the `outHolder` array [onInsert] writes into. */
        const val OUT_HOLDER_LENGTH: Int = 20
    }
}
