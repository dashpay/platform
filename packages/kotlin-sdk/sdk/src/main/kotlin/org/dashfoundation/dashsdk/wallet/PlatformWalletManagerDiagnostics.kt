package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ManagerSnapshotsNative
import org.dashfoundation.dashsdk.ffi.TrackedAssetLockNativeData
import org.dashfoundation.dashsdk.ffi.WalletManagerNative

// The wallet manager's read-only in-memory diagnostic snapshots. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerDiagnostics.swift`,
// kept in its own file as there. Each call marshals one Rust snapshot
// accessor (`platform_wallet::manager::accessors`); nothing is decided here.
//
// Unlike the Swift SDK, which answers nil or an empty list for a failed read,
// a failed read throws the platform-wallet error, so a caller can tell a
// failure from an empty state. A per-wallet state of a wallet the manager does
// not hold is null, as in the Swift SDK.

/** Platform address sync configuration: Swift `PlatformAddressSyncConfigSnapshot`. */
data class PlatformAddressSyncConfigSnapshot(
    val intervalSeconds: ULong,
    val watchListSize: Long,
    val lastEventUnixSeconds: ULong,
)

/** Identity sync configuration: Swift `IdentitySyncConfigSnapshot`. */
data class IdentitySyncConfigSnapshot(
    val intervalSeconds: ULong,
    val queueDepth: Long,
)

/** A wallet's Core state: Swift `CoreWalletStateSnapshot`. Heights are unsigned 32-bit values. */
data class CoreWalletStateSnapshot(
    val syncedHeight: Long,
    val lastProcessedHeight: Long,
)

/** A wallet's identity scan state: Swift `IdentityWalletStateSnapshot`. */
data class IdentityWalletStateSnapshot(
    val lastScannedIndex: Long,
    val scanPending: Boolean,
)

/** A wallet's Platform address provider state: Swift `PlatformAddressProviderStateSnapshot`. */
data class PlatformAddressProviderStateSnapshot(
    val initialized: Boolean,
    val accountsWatched: Long,
    val foundCount: Long,
    val knownBalancesCount: Long,
    val watermarkHeight: Long,
)

/**
 * One tracked asset lock as the manager holds it in memory: Swift
 * `TrackedAssetLockSnapshot`. Every lock is listed, whatever its type and
 * status ([TrackedAssetLock] lists only those identity recovery offers).
 * [lockType] and [status] are Rust's numbers (`TrackedAssetLockEntryFFI`);
 * [outpointVout], [registrationIndex] and [chainLockHeight] are unsigned
 * 32-bit values.
 */
class TrackedAssetLockSnapshot(
    val outpointTxid: ByteArray,
    val outpointVout: Long,
    val lockType: Int,
    val status: Int,
    val registrationIndex: Long,
    val instantLockPresent: Boolean,
    val chainLockHeight: Long,
    /** The 32-byte identity an unbound identity top-up was built or assigned to pay; null when none. */
    val identityRecipient: ByteArray?,
    /** An unbound identity top-up at a live status that records no identity (Rust decides it). */
    val identityRecipientUnassigned: Boolean,
    /**
     * An external Platform-address funding ([lockType] 4) that recorded the addresses it pays:
     * it resumes only to those, through
     * [ManagedPlatformWallet.resumeFundFromAssetLockToRecordedRecipients]. Read them with
     * [ManagedPlatformWallet.assetLockPlatformAddressRecipients]. False is no proof that a lock
     * funds this wallet: a payment to someone else tracked before recipients were recorded, or
     * rebuilt from the chain, has none either.
     */
    val hasPlatformAddressRecipients: Boolean = false,
) {
    internal companion object {
        fun fromNative(row: TrackedAssetLockNativeData) = TrackedAssetLockSnapshot(
            outpointTxid = row.outpointTxid,
            outpointVout = row.outpointVout.toUInt().toLong(),
            lockType = row.fundingType,
            status = row.status.toInt() and 0xFF,
            registrationIndex = row.registrationIndex.toUInt().toLong(),
            instantLockPresent = row.instantLockPresent,
            chainLockHeight = row.chainLockHeight.toUInt().toLong(),
            identityRecipient = row.identityRecipient,
            identityRecipientUnassigned = row.identityRecipientUnassigned,
            hasPlatformAddressRecipients = row.hasPlatformAddressRecipients,
        )
    }
}

/** One identity of a wallet's identity manager: Swift `WalletIdentityRow`. */
class WalletIdentityRow(
    /** The identity's registration index, an unsigned 32-bit value. */
    val registrationIndex: Long,
    val identityId: ByteArray,
)

/** The 32-byte ids in [flat], in order. */
internal fun splitIds32(flat: ByteArray): List<ByteArray> {
    require(flat.size % 32 == 0) { "id list of ${flat.size} bytes is not a list of 32-byte ids" }
    return List(flat.size / 32) { flat.copyOfRange(it * 32, it * 32 + 32) }
}

/** The rows of [flat], the layout `ManagerSnapshotsNative.identityManagerWalletIdentities` returns. */
internal fun walletIdentityRows(flat: ByteArray): List<WalletIdentityRow> {
    require(flat.size % 36 == 0) { "identity rows of ${flat.size} bytes are not 36-byte rows" }
    return List(flat.size / 36) { row ->
        val at = row * 36
        val index = (flat[at].toLong() and 0xFF) or
            ((flat[at + 1].toLong() and 0xFF) shl 8) or
            ((flat[at + 2].toLong() and 0xFF) shl 16) or
            ((flat[at + 3].toLong() and 0xFF) shl 24)
        WalletIdentityRow(index, flat.copyOfRange(at + 4, at + 36))
    }
}

private fun requireWalletId(walletId: ByteArray) =
    require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }

/**
 * Every wallet id registered on the Rust manager, read in one snapshot. Port
 * of Swift `listWalletIdsAtomic()`: it reads Rust, not [PlatformWalletManager.wallets],
 * so a caller can compare the two.
 */
suspend fun PlatformWalletManager.listWalletIdsAtomic(): List<ByteArray> = teardownGate.op {
    withContext(Dispatchers.IO) {
        splitIds32(mapNativeErrors { ManagerSnapshotsNative.listWalletIds(managerHandle) })
    }
}

/** The Platform address sync configuration: Swift `platformAddressSyncConfigSnapshot()`. */
suspend fun PlatformWalletManager.platformAddressSyncConfigSnapshot(): PlatformAddressSyncConfigSnapshot =
    teardownGate.op {
        withContext(Dispatchers.IO) {
            val values = mapNativeErrors { ManagerSnapshotsNative.platformAddressSyncConfig(managerHandle) }
            PlatformAddressSyncConfigSnapshot(values[0].toULong(), values[1], values[2].toULong())
        }
    }

/** The identity sync configuration: Swift `identitySyncConfigSnapshot()`. */
suspend fun PlatformWalletManager.identitySyncConfigSnapshot(): IdentitySyncConfigSnapshot = teardownGate.op {
    withContext(Dispatchers.IO) {
        val values = mapNativeErrors { ManagerSnapshotsNative.identitySyncConfig(managerHandle) }
        IdentitySyncConfigSnapshot(values[0].toULong(), values[1])
    }
}

/** The Core state of [walletId]; null when the manager does not hold it. Swift `coreWalletState(for:)`. */
suspend fun PlatformWalletManager.coreWalletState(walletId: ByteArray): CoreWalletStateSnapshot? {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            mapNativeErrors { ManagerSnapshotsNative.coreWalletState(managerHandle, walletId) }
                ?.let { CoreWalletStateSnapshot(it[0], it[1]) }
        }
    }
}

/** The identity scan state of [walletId]; null when the manager does not hold it. Swift `identityWalletState(for:)`. */
suspend fun PlatformWalletManager.identityWalletState(walletId: ByteArray): IdentityWalletStateSnapshot? {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            mapNativeErrors { ManagerSnapshotsNative.identityWalletState(managerHandle, walletId) }
                ?.let { IdentityWalletStateSnapshot(it[0], it[1] != 0L) }
        }
    }
}

/**
 * The Platform address provider state of [walletId]; null when the manager
 * does not hold it. Swift `platformAddressProviderState(for:)`.
 */
suspend fun PlatformWalletManager.platformAddressProviderState(
    walletId: ByteArray,
): PlatformAddressProviderStateSnapshot? {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            mapNativeErrors { ManagerSnapshotsNative.platformAddressProviderState(managerHandle, walletId) }
                ?.let { PlatformAddressProviderStateSnapshot(it[0] != 0L, it[1], it[2], it[3], it[4]) }
        }
    }
}

/**
 * Every asset lock the manager tracks in memory for [walletId], of any type
 * and status: Swift `trackedAssetLocks(for:)`. A failed read throws, as it
 * does in the Swift SDK.
 */
suspend fun PlatformWalletManager.trackedAssetLocksSnapshot(walletId: ByteArray): List<TrackedAssetLockSnapshot> {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            mapNativeErrors { WalletManagerNative.trackedAssetLocks(managerHandle, walletId) }
                .entries.map(TrackedAssetLockSnapshot::fromNative)
        }
    }
}

/** The txids of the InstantSend locks of [walletId]: Swift `instantSendLockTxids(for:)`. */
suspend fun PlatformWalletManager.instantSendLockTxids(walletId: ByteArray): List<ByteArray> {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            splitIds32(mapNativeErrors { ManagerSnapshotsNative.instantSendLockTxids(managerHandle, walletId) })
        }
    }
}

/**
 * The ids of the identities the identity manager of [walletId] tracks outside
 * the wallet: Swift `identityManagerOutOfWalletIds(for:)`.
 */
suspend fun PlatformWalletManager.identityManagerOutOfWalletIds(walletId: ByteArray): List<ByteArray> {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            splitIds32(
                mapNativeErrors { ManagerSnapshotsNative.identityManagerOutOfWalletIds(managerHandle, walletId) },
            )
        }
    }
}

/** The identities of [walletId] by registration index: Swift `identityManagerWalletIdentities(for:)`. */
suspend fun PlatformWalletManager.identityManagerWalletIdentities(walletId: ByteArray): List<WalletIdentityRow> {
    requireWalletId(walletId)
    return teardownGate.op {
        withContext(Dispatchers.IO) {
            walletIdentityRows(
                mapNativeErrors { ManagerSnapshotsNative.identityManagerWalletIdentities(managerHandle, walletId) },
            )
        }
    }
}
