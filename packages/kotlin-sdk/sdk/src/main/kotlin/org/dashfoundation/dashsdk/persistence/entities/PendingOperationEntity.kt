package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey

/**
 * One pending operation as Rust gave it to the host to keep: an operation
 * the wallet sent, or was about to send, whose outcome it has to learn. Port
 * of `PersistentPendingOperation` in
 * `packages/swift-sdk/Sources/SwiftDashSDK/Persistence/Models/PersistentPendingOperation.swift`.
 *
 * Written only by [org.dashfoundation.dashsdk.persistence.PendingOperationRowStore],
 * on Rust's request. Kotlin reads the plain fields to find rows; [body] is
 * the whole record in Rust's encoding, stored and returned untouched. What a
 * row means is asked of Rust
 * ([org.dashfoundation.dashsdk.wallet.pendingOperations]).
 *
 * No FK to `wallets`: a wallet's rows are removed by Rust's purge and by the
 * wallet-deletion pass. Two devnets share one [networkRaw], so their rows are
 * not told apart (the same limit as on iOS).
 */
@Entity(
    tableName = "pending_operations",
    indices = [Index(value = ["networkRaw", "walletId", "isOpen"])],
)
class PendingOperationEntity(
    /** The operation's id, 16 bytes. */
    @PrimaryKey val operationId: ByteArray,
    /** `Network.ffiValue` of the manager that stored the row. */
    val networkRaw: Int,
    /** 32-byte owning wallet id. */
    val walletId: ByteArray,
    /** What the operation is for; one open row per wallet may hold it. */
    val intentKey: String,
    /** Whether the operation still holds its intent key and its gate keys. */
    val isOpen: Boolean,
    /** Seconds since the Unix epoch. */
    val createdAt: Long,
    /** Seconds since the Unix epoch; null while the operation is open. */
    val closedAt: Long?,
    /** The record in Rust's encoding. Never decoded in Kotlin. */
    val body: ByteArray,
) {
    override fun equals(other: Any?): Boolean =
        other is PendingOperationEntity &&
            operationId.contentEquals(other.operationId) &&
            networkRaw == other.networkRaw &&
            walletId.contentEquals(other.walletId) &&
            intentKey == other.intentKey &&
            isOpen == other.isOpen &&
            createdAt == other.createdAt &&
            closedAt == other.closedAt &&
            body.contentEquals(other.body)

    override fun hashCode(): Int = operationId.contentHashCode()
}
