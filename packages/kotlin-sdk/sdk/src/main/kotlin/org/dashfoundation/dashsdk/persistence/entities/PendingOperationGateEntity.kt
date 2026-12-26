package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import androidx.room.PrimaryKey

/**
 * One resource a pending operation holds while it is open (an address it
 * spends, say), as the key Rust gave it. A second operation that needs the
 * same key is refused until the first is closed.
 *
 * Rows go with their [PendingOperationEntity] (`ON DELETE CASCADE`). [id]
 * keeps the order Rust gave the keys in.
 */
@Entity(
    tableName = "pending_operation_gates",
    foreignKeys = [
        ForeignKey(
            entity = PendingOperationEntity::class,
            parentColumns = ["operationId"],
            childColumns = ["operationId"],
            onDelete = ForeignKey.CASCADE,
        ),
    ],
    indices = [Index(value = ["operationId"]), Index(value = ["key"])],
)
class PendingOperationGateEntity(
    @PrimaryKey(autoGenerate = true) val id: Long = 0,
    /** The operation holding the key. */
    val operationId: ByteArray,
    /** The key, in Rust's encoding. */
    val key: ByteArray,
) {
    override fun equals(other: Any?): Boolean =
        other is PendingOperationGateEntity &&
            id == other.id &&
            operationId.contentEquals(other.operationId) &&
            key.contentEquals(other.key)

    override fun hashCode(): Int = 31 * operationId.contentHashCode() + key.contentHashCode()
}
