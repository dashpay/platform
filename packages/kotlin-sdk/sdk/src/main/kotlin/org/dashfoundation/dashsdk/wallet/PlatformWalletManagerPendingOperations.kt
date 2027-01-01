package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.BlobReader
import org.dashfoundation.dashsdk.ffi.PendingOperationsNative

// A wallet's pending operations: the ones sent with an outcome the wallet did
// not see, and the ones it closed lately. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerPendingOperations.swift`,
// kept in its own file as there.

/**
 * One pending operation of a wallet. Every field is Rust's; Kotlin derives
 * nothing from them. Port of Swift's `PendingOperation`.
 *
 * @property id the 16-byte id, which [DashSdkError.PlatformWallet.PendingOperationInProgress]
 *   and [DashSdkError.PlatformWallet.EarlierOperationExecuted] name.
 * @property isOpen whether it still holds what it reserved: while it does, the
 *   same operation and any spend from its inputs are refused.
 * @property outcomeApplied whether its outcome is written to the wallet's state.
 * @property isStalled whether the wallet stopped sending it again. The wallet
 *   still looks for its outcome, and the operation still holds what it reserved.
 * @property canAbandon whether [abandonPendingOperation] takes it.
 * @property createdAtUnixSeconds when it was recorded.
 * @property lastAttemptAtUnixSeconds when it was last handed to the network,
 *   null if it never was.
 * @property closedAtUnixSeconds when it was closed, null while it is open.
 * @property rebroadcasts how many times it was sent again after the first send.
 */
class PendingOperation(
    val id: ByteArray,
    val walletId: ByteArray,
    val kind: PendingOperationKind,
    val status: PendingOperationStatus,
    val isOpen: Boolean,
    val outcomeApplied: Boolean,
    val isStalled: Boolean,
    val canAbandon: Boolean,
    val createdAtUnixSeconds: Long,
    val lastAttemptAtUnixSeconds: Long?,
    val closedAtUnixSeconds: Long?,
    val rebroadcasts: Long,
) {
    /** The id as the 32 lowercase hex digits Rust prints it with. */
    val idHex: String get() = id.toLowerHex()

    override fun equals(other: Any?): Boolean =
        this === other ||
            other is PendingOperation &&
            id.contentEquals(other.id) &&
            walletId.contentEquals(other.walletId) &&
            kind == other.kind &&
            status == other.status &&
            isOpen == other.isOpen &&
            outcomeApplied == other.outcomeApplied &&
            isStalled == other.isStalled &&
            canAbandon == other.canAbandon &&
            createdAtUnixSeconds == other.createdAtUnixSeconds &&
            lastAttemptAtUnixSeconds == other.lastAttemptAtUnixSeconds &&
            closedAtUnixSeconds == other.closedAtUnixSeconds &&
            rebroadcasts == other.rebroadcasts

    override fun hashCode(): Int = 31 * id.contentHashCode() + status.hashCode()

    override fun toString(): String = "PendingOperation($idHex, $kind, $status, open=$isOpen)"
}

/** What kind of operation a [PendingOperation] is. */
sealed interface PendingOperationKind {
    /** A top-up of the identity [identityId] (32 bytes) from Platform addresses. */
    class IdentityTopUpFromAddresses(val identityId: ByteArray) : PendingOperationKind {
        override fun equals(other: Any?): Boolean =
            other is IdentityTopUpFromAddresses && identityId.contentEquals(other.identityId)

        override fun hashCode(): Int = identityId.contentHashCode()

        override fun toString(): String = "IdentityTopUpFromAddresses(${identityId.toLowerHex()})"
    }

    /** A withdrawal of the credits of the identity [identityId] (32 bytes) to a Core address. */
    class IdentityCreditWithdrawal(val identityId: ByteArray) : PendingOperationKind {
        override fun equals(other: Any?): Boolean =
            other is IdentityCreditWithdrawal && identityId.contentEquals(other.identityId)

        override fun hashCode(): Int = identityId.contentHashCode()

        override fun toString(): String = "IdentityCreditWithdrawal(${identityId.toLowerHex()})"
    }

    /**
     * A transfer of the credits of the identity [identityId] to the identity [recipientId]
     * (32 bytes each).
     */
    class IdentityCreditTransfer(val identityId: ByteArray, val recipientId: ByteArray) : PendingOperationKind {
        override fun equals(other: Any?): Boolean =
            other is IdentityCreditTransfer &&
                identityId.contentEquals(other.identityId) &&
                recipientId.contentEquals(other.recipientId)

        override fun hashCode(): Int = 31 * identityId.contentHashCode() + recipientId.contentHashCode()

        override fun toString(): String =
            "IdentityCreditTransfer(${identityId.toLowerHex()} -> ${recipientId.toLowerHex()})"
    }

    /** A transfer of the credits of the identity [identityId] (32 bytes) to Platform addresses. */
    class IdentityCreditTransferToAddresses(val identityId: ByteArray) : PendingOperationKind {
        override fun equals(other: Any?): Boolean =
            other is IdentityCreditTransferToAddresses && identityId.contentEquals(other.identityId)

        override fun hashCode(): Int = identityId.contentHashCode()

        override fun toString(): String = "IdentityCreditTransferToAddresses(${identityId.toLowerHex()})"
    }

    /** A transfer from Platform addresses of the wallet to other Platform addresses. */
    data object PlatformAddressTransfer : PendingOperationKind

    /** A withdrawal from Platform addresses of the wallet to Core. */
    data object PlatformAddressWithdrawal : PendingOperationKind

    /**
     * A shield from Platform addresses of the wallet into the shielded pool, for this wallet or
     * for someone else.
     */
    data object ShieldFromAddresses : PendingOperationKind

    /**
     * A shield of the credits of the identity [identityId] (32 bytes) into the shielded pool, for
     * this wallet or for someone else.
     */
    class ShieldFromIdentity(val identityId: ByteArray) : PendingOperationKind {
        override fun equals(other: Any?): Boolean =
            other is ShieldFromIdentity && identityId.contentEquals(other.identityId)

        override fun hashCode(): Int = identityId.contentHashCode()

        override fun toString(): String = "ShieldFromIdentity(${identityId.toLowerHex()})"
    }

    /**
     * A kind this build does not know. [tag] is the tag Rust stores it under
     * when Rust does not know it either, and otherwise the number Rust's
     * library gave a kind this Kotlin layer has no case for.
     */
    data class Unknown(val tag: Int) : PendingOperationKind
}

/** Where a [PendingOperation] stands. */
sealed interface PendingOperationStatus {
    /** Recorded, and nothing was sent: it is being signed now. */
    data object Recorded : PendingOperationStatus

    /** Sent, or possibly sent, and its outcome is not known yet. */
    data object Dispatched : PendingOperationStatus

    /** It executed, by [height]. */
    data class Landed(val height: Long) : PendingOperationStatus

    /** The block at [height] holds it with an error it paid for. */
    data class FailedPaid(val height: Long, val code: Long) : PendingOperationStatus

    /** It did not execute and never will. */
    data object CannotLand : PendingOperationStatus

    /**
     * Its inputs were used up by [height], and the wallet could not tell
     * whether this operation was the one that used them.
     */
    data class Unattributed(val height: Long) : PendingOperationStatus

    /** The user gave up on it. It may have executed, or may still execute. */
    data object Abandoned : PendingOperationStatus

    /** This build of the wallet cannot read where it stands. */
    data object Unreadable : PendingOperationStatus

    /**
     * A status the native library reported under the number [raw], which this
     * Kotlin layer has no case for. Whether the operation is open and whether
     * it can be given up on are still Rust's, on the operation itself.
     */
    data class Unknown(val raw: Long) : PendingOperationStatus
}

/** Where a manager keeps its pending operations. */
enum class PendingOperationStoreStatus {
    /** In memory: a restart forgets them. */
    IN_MEMORY,

    /** In a file Rust owns. No Kotlin configuration asks for one. */
    FILE,

    /**
     * In the host's database. A new request refused with
     * [DashSdkError.PlatformWallet.PendingOperationStore] was not sent.
     * Listing or giving up on an earlier operation can also fail with that
     * error, which says nothing about whether that operation was sent or
     * executed.
     */
    DATABASE,
}

/**
 * Where this manager keeps its pending operations. Port of Swift's
 * `pendingOperationStoreStatus()`.
 */
suspend fun PlatformWalletManager.pendingOperationStoreStatus(): PendingOperationStoreStatus =
    teardownGate.op {
        mapNativeErrors {
            decodePendingOperationStoreStatus(
                PendingOperationsNative.pendingOperationStoreStatus(managerHandle),
            )
        }
    }

/**
 * Every pending operation of the wallet the store holds, oldest first: the
 * open ones, and the closed ones the store still keeps. Port of Swift's
 * `pendingOperations(walletId:)`.
 *
 * A kind or a status this build has no case for is listed as
 * [PendingOperationKind.Unknown] or [PendingOperationStatus.Unknown], so one
 * operation of a newer wallet does not hide the others.
 */
suspend fun PlatformWalletManager.pendingOperations(walletId: ByteArray): List<PendingOperation> =
    teardownGate.op {
        require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
        mapNativeErrors {
            decodePendingOperations(PendingOperationsNative.pendingOperations(managerHandle, walletId))
        }
    }

/**
 * Give up on a pending operation whose outcome is not known: it is closed
 * without an outcome, the wallet stops sending and resolving it, and what it
 * reserved is free again. Port of Swift's `abandonPendingOperation`.
 *
 * This is not a cancel. The operation may already have executed, and it may
 * still execute later. Giving up does not make asking for the same thing
 * again safe: a new spend from the same Platform addresses competes with the
 * old one only while the old one has not executed, and one from other inputs
 * never does, so both can execute. The user checks the balance before sending
 * again. Say so to the user first, and pass [acknowledgingPossibleExecution]
 * only once they accepted it; Rust refuses the call without it, and refuses an
 * operation whose [PendingOperation.canAbandon] is not set
 * ([DashSdkError.PlatformWallet.PendingOperationNotAbandoned]).
 *
 * A give-up that finished is reported even when the caller was cancelled
 * meanwhile. Read [pendingOperations] again afterwards either way: Rust does
 * not promise an event for it.
 */
suspend fun PlatformWalletManager.abandonPendingOperation(
    walletId: ByteArray,
    operationId: ByteArray,
    acknowledgingPossibleExecution: Boolean,
) {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(operationId.size == 16) { "operationId must be exactly 16 bytes, got ${operationId.size}" }
    teardownGate.opReturningCompletedResult {
        mapNativeErrors {
            PendingOperationsNative.abandonPendingOperation(
                managerHandle,
                walletId,
                operationId,
                acknowledgingPossibleExecution,
            )
        }
    }
}

/** The BLOB of `PendingOperationsNative.pendingOperations` as values, in its order. */
internal fun decodePendingOperations(blob: ByteArray): List<PendingOperation> {
    val reader = BlobReader(blob, "pending operations")
    val count = reader.count()
    val rows = ArrayList<PendingOperation>(count)
    repeat(count) { rows.add(reader.pendingOperation()) }
    reader.finish()
    return rows
}

/** One row alone, as the resolved event carries it. */
internal fun decodePendingOperation(row: ByteArray): PendingOperation {
    val reader = BlobReader(row, "pending operation")
    val operation = reader.pendingOperation()
    reader.finish()
    return operation
}

internal fun decodePendingOperationStoreStatus(raw: Int): PendingOperationStoreStatus = when (raw) {
    0 -> PendingOperationStoreStatus.IN_MEMORY
    1 -> PendingOperationStoreStatus.FILE
    2 -> PendingOperationStoreStatus.DATABASE
    else -> throw DashSdkError.SerializationError("Unknown pending operation store status $raw")
}

/** One row in the layout `pending_operations.rs` documents for `encode_row`. */
private fun BlobReader.pendingOperation(): PendingOperation {
    val id = fixed(16)
    val walletId = fixed(32)
    val kindRaw = u32()
    val kindTag = u16()
    val identityId = fixed(32)
    val counterpartyId = fixed(32)
    val statusRaw = u32()
    val height = u64Bits()
    val errorCode = u32()
    val isOpen = u8() != 0
    val outcomeApplied = u8() != 0
    val isStalled = u8() != 0
    val canAbandon = u8() != 0
    val createdAt = u64Bits()
    val lastAttemptAt = if (u8() != 0) u64Bits() else null
    val closedAt = if (u8() != 0) u64Bits() else null
    val rebroadcasts = u32()
    val kind = when (kindRaw) {
        0L -> PendingOperationKind.Unknown(kindTag)
        1L -> PendingOperationKind.IdentityTopUpFromAddresses(identityId)
        2L -> PendingOperationKind.IdentityCreditWithdrawal(identityId)
        16L -> PendingOperationKind.IdentityCreditTransfer(identityId, recipientId = counterpartyId)
        17L -> PendingOperationKind.IdentityCreditTransferToAddresses(identityId)
        19L -> PendingOperationKind.PlatformAddressTransfer
        20L -> PendingOperationKind.PlatformAddressWithdrawal
        21L -> PendingOperationKind.ShieldFromAddresses
        23L -> PendingOperationKind.ShieldFromIdentity(identityId)
        else -> PendingOperationKind.Unknown(kindRaw.toInt())
    }
    val status = when (statusRaw) {
        0L -> PendingOperationStatus.Recorded
        1L -> PendingOperationStatus.Dispatched
        2L -> PendingOperationStatus.Landed(height)
        3L -> PendingOperationStatus.FailedPaid(height, errorCode)
        4L -> PendingOperationStatus.CannotLand
        5L -> PendingOperationStatus.Unattributed(height)
        6L -> PendingOperationStatus.Abandoned
        7L -> PendingOperationStatus.Unreadable
        else -> PendingOperationStatus.Unknown(statusRaw)
    }
    return PendingOperation(
        id = id,
        walletId = walletId,
        kind = kind,
        status = status,
        isOpen = isOpen,
        outcomeApplied = outcomeApplied,
        isStalled = isStalled,
        canAbandon = canAbandon,
        createdAtUnixSeconds = createdAt,
        lastAttemptAtUnixSeconds = lastAttemptAt,
        closedAtUnixSeconds = closedAt,
        rebroadcasts = rebroadcasts,
    )
}

private fun ByteArray.toLowerHex(): String = joinToString("") { "%02x".format(it) }

/**
 * Keeps the last pending operation Rust reported closed. The event arrives on
 * a native thread, from inside the wallet call or the resume pass that closed
 * the operation, so [resolved] only decodes and publishes: it never calls the
 * manager. Every method takes one lock, so an event arriving while the manager
 * closes can not publish after it.
 */
internal class PendingOperationResolvedRecorder {
    private val lock = Any()
    private var closed = false
    private val _last = MutableStateFlow<PendingOperation?>(null)

    /** The last operation reported closed, null before one or after [close]. */
    val last: StateFlow<PendingOperation?> = _last.asStateFlow()

    /**
     * Publish the row Rust sent. A row that does not decode is dropped: the
     * operation is still found by listing. Never throws, as an exception must
     * not travel back into Rust.
     */
    fun resolved(row: ByteArray) {
        val operation = try {
            decodePendingOperation(row)
        } catch (e: DashSdkError) {
            android.util.Log.w("PlatformWalletManager", "Dropped a resolved pending operation: ${e.message}")
            return
        }
        synchronized(lock) {
            if (!closed) _last.value = operation
        }
    }

    /** Forget the last operation and publish none again: the manager is closing. */
    fun close() {
        synchronized(lock) {
            closed = true
            _last.value = null
        }
    }
}
