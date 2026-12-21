package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.Index

/**
 * Port of `PersistentPlatformP2pqkhAddress.swift`: one of a wallet's own
 * post-quantum (P2PQKH) Platform addresses, where its key is derived, its
 * hash and what Platform is proven to hold for it.
 *
 * Written and read back by the persistence callbacks
 * (`onPersistP2pqkhAddresses`, `onLoadWalletP2pqkhAddresses`), and only on a
 * manager built to store such addresses
 * (`PlatformWalletManager(storesP2pqkhAddresses = true)`); on every other
 * manager the table stays empty. The row is what lets a restarted wallet
 * watch the address: every level of its derivation path is hardened, so it
 * cannot be derived again without the mnemonic.
 *
 * One row per `(walletId, accountIndex, keyClass, keyType, addressIndex)`,
 * and an address hash is stored at one slot of a wallet only. Keyed by the
 * network-scoped wallet id; no foreign key, so deleting the wallet purges it
 * explicitly (`deleteWalletDataLocked`). 32-bit unsigned values are held as
 * [Long], 64-bit ones as their bit pattern.
 */
@Entity(
    tableName = "platform_p2pqkh_addresses",
    primaryKeys = ["walletId", "accountIndex", "keyClass", "keyType", "addressIndex"],
    indices = [Index(value = ["walletId", "addressHash"], unique = true)],
)
data class PlatformP2pqkhAddressEntity(
    val walletId: ByteArray,
    /** Platform payment account, the `account'` level of the path. */
    val accountIndex: Long,
    /** The `key_class'` level of the path. */
    val keyClass: Long,
    /** The key type of the address (`KeyType` raw value), the `key_type'` level. */
    val keyType: Int,
    /** The `index'` level of the path. */
    val addressIndex: Long,
    /** The 32-byte hash of the address. */
    val addressHash: ByteArray,
    /**
     * Credits Platform is proven to hold for the address, a `u64` bit
     * pattern. Null, with [nonce] and [asOfHeight], until a proof has spoken
     * for it: not known, which is not zero.
     */
    val balance: Long? = null,
    val nonce: Long? = null,
    /** Platform block height [balance] is current as of, a `u64` bit pattern. */
    val asOfHeight: Long? = null,
    /** Whether the address is known to have held credits at some time. Only ever set. */
    val isUsed: Boolean = false,
    val createdAtMillis: Long,
    val lastUpdatedMillis: Long,
) {
    override fun equals(other: Any?): Boolean =
        other is PlatformP2pqkhAddressEntity &&
            walletId.contentEquals(other.walletId) &&
            accountIndex == other.accountIndex &&
            keyClass == other.keyClass &&
            keyType == other.keyType &&
            addressIndex == other.addressIndex &&
            addressHash.contentEquals(other.addressHash) &&
            balance == other.balance &&
            nonce == other.nonce &&
            asOfHeight == other.asOfHeight &&
            isUsed == other.isUsed &&
            createdAtMillis == other.createdAtMillis &&
            lastUpdatedMillis == other.lastUpdatedMillis

    override fun hashCode(): Int {
        var result = walletId.contentHashCode()
        result = 31 * result + addressHash.contentHashCode()
        result = 31 * result + addressIndex.hashCode()
        return result
    }
}
