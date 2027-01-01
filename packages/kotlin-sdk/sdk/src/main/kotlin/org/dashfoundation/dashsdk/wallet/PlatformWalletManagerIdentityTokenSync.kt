package org.dashfoundation.dashsdk.wallet

import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.IdentityTokenSyncNative

// The identity-token sync calls beyond start, stop, running, sync now and
// register (those are members of `PlatformWalletManager`). Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerIdentitySync.swift`.
// The sync rules (the interval clamp, what a row holds, what an unregistered
// identity does) are the Rust wallet's.

/**
 * One row of the per-(identity, token) sync cache the Rust
 * `IdentitySyncManager` holds. Swift `IdentityTokenSyncRow`.
 */
class IdentityTokenSyncRow(
    val identityId: ByteArray,
    val tokenId: ByteArray,
    /** The issuing contract; Rust writes zeros until it resolves the contract. */
    val contractId: ByteArray,
    val balance: ULong,
    /** The identity contract nonce of the next transition against [contractId]; 0 until fetched. */
    val identityContractNonce: ULong,
) {
    override fun equals(other: Any?): Boolean =
        other is IdentityTokenSyncRow && identityId.contentEquals(other.identityId) &&
            tokenId.contentEquals(other.tokenId) && contractId.contentEquals(other.contractId) &&
            balance == other.balance && identityContractNonce == other.identityContractNonce

    override fun hashCode(): Int = listOf(
        identityId.contentHashCode(), tokenId.contentHashCode(), contractId.contentHashCode(),
        balance, identityContractNonce,
    ).hashCode()
}

/** One identity's sync rows and its last sync time. Swift `IdentityTokenSyncSnapshot`. */
data class IdentityTokenSyncSnapshot(
    val rows: List<IdentityTokenSyncRow>,
    /** Unix seconds of the identity's last completed sync pass; 0 if never. */
    val lastSyncUnixSeconds: ULong,
)

/** Decoding of the row blobs `rs-unified-sdk-jni/src/identity_token_sync.rs` writes. */
internal object IdentityTokenSyncRows {
    private const val ROW_LEN = 32 * 3 + 8 + 8

    /** `u32 count` (big-endian) then `count` rows of identity, token, contract ids, balance and nonce. */
    fun decodeList(buffer: ByteBuffer): List<IdentityTokenSyncRow> {
        val count = buffer.int.toUInt().toLong()
        require(count * ROW_LEN == buffer.remaining().toLong()) {
            "identity token sync rows: $count rows do not fill ${buffer.remaining()} bytes"
        }
        return List(count.toInt()) {
            IdentityTokenSyncRow(
                identityId = ByteArray(32).also { buffer.get(it) },
                tokenId = ByteArray(32).also { buffer.get(it) },
                contractId = ByteArray(32).also { buffer.get(it) },
                balance = buffer.long.toULong(),
                identityContractNonce = buffer.long.toULong(),
            )
        }
    }

    fun decodeList(blob: ByteArray): List<IdentityTokenSyncRow> = decodeList(ByteBuffer.wrap(blob))

    /** `u64 lastSyncUnixSeconds` (big-endian) then the row list. */
    fun decodeSnapshot(blob: ByteArray): IdentityTokenSyncSnapshot {
        val buffer = ByteBuffer.wrap(blob)
        val lastSync = buffer.long.toULong()
        return IdentityTokenSyncSnapshot(decodeList(buffer), lastSync)
    }
}

/** Whether an identity-token sync pass is in flight. Port of Swift `isIdentityTokenSyncing()`. */
suspend fun PlatformWalletManager.isIdentityTokenSyncing(): Boolean = withContext(Dispatchers.IO) {
    mapNativeErrors { IdentityTokenSyncNative.isSyncing(managerHandle) }
}

/**
 * Set the identity-token sync polling interval, in seconds (Rust clamps it
 * to at least 1). Port of Swift `setIdentityTokenSyncInterval(seconds:)`.
 */
suspend fun PlatformWalletManager.setIdentityTokenSyncInterval(seconds: ULong) = withContext(Dispatchers.IO) {
    mapNativeErrors { IdentityTokenSyncNative.setInterval(managerHandle, seconds.toLong()) }
}

/**
 * Unix seconds of the last completed identity-token sync pass for
 * [identityId] (32 bytes), or 0 if it has never been synced. Port of Swift
 * `lastIdentityTokenSyncUnixSeconds(for:)`.
 */
suspend fun PlatformWalletManager.lastIdentityTokenSyncUnixSeconds(identityId: ByteArray): ULong =
    withContext(Dispatchers.IO) {
        mapNativeErrors { IdentityTokenSyncNative.lastSyncUnixSeconds(managerHandle, identityId) }.toULong()
    }

/** Remove [identityId] from the identity-token sync registry. Idempotent. Port of Swift `unregisterIdentityForTokenSync(identityId:)`. */
suspend fun PlatformWalletManager.unregisterIdentityForTokenSync(identityId: ByteArray) =
    withContext(Dispatchers.IO) {
        mapNativeErrors { IdentityTokenSyncNative.unregisterIdentity(managerHandle, identityId) }
    }

/**
 * Replace the watched-token list (each a 32-byte token id) of an identity
 * already registered with [PlatformWalletManager.registerIdentityForTokenSync].
 * Rust does nothing for an identity that is not registered. Port of Swift
 * `updateWatchedTokensForTokenSync(identityId:tokenIds:)`.
 */
suspend fun PlatformWalletManager.updateWatchedTokensForTokenSync(
    identityId: ByteArray,
    tokenIds: List<ByteArray>,
) = withContext(Dispatchers.IO) {
    val flat = flattenTokenSyncIds(identityId, tokenIds)
    mapNativeErrors { IdentityTokenSyncNative.updateWatchedTokens(managerHandle, identityId, flat) }
}

/**
 * The identity-token sync state Rust holds for [identityId]; `null` when it
 * has none. Port of Swift `identityTokenSyncState(for:)`.
 */
suspend fun PlatformWalletManager.identityTokenSyncState(identityId: ByteArray): IdentityTokenSyncSnapshot? =
    withContext(Dispatchers.IO) {
        mapNativeErrors { IdentityTokenSyncNative.stateForIdentity(managerHandle, identityId) }
            ?.let(IdentityTokenSyncRows::decodeSnapshot)
    }

/** Every identity's identity-token sync rows in one list. Port of Swift `allIdentityTokenSyncRows()`. */
suspend fun PlatformWalletManager.allIdentityTokenSyncRows(): List<IdentityTokenSyncRow> =
    withContext(Dispatchers.IO) {
        IdentityTokenSyncRows.decodeList(mapNativeErrors { IdentityTokenSyncNative.allRows(managerHandle) })
    }
