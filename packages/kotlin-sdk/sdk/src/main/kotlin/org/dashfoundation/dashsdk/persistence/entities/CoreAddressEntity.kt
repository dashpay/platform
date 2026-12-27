package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import java.util.Date

/**
 * Port of `PersistentCoreAddress.swift` — a single on-chain address in a
 * wallet's address pool (external / internal / absent).
 *
 * Keyed by `(walletId, address)`, not by the address alone as Swift's
 * `@Attribute(.unique)` is. Two wallets can hold the same address: testnet,
 * devnet and regtest share address strings, so one phrase imported on two of
 * them derives the same ones. Under a key of the address alone the wallet
 * stored last took the other's rows, and deleting it deleted them. Every
 * lookup by address names its wallet.
 *
 * Parent [accountId] FK CASCADEs (Swift `PersistentAccount.coreAddresses`
 * declares `.cascade`); nullable because the Swift `account` relationship
 * is optional.
 */
@Entity(
    tableName = "core_addresses",
    primaryKeys = ["walletId", "address"],
    indices = [Index(value = ["accountId"])],
    foreignKeys = [
        ForeignKey(
            entity = AccountEntity::class,
            parentColumns = ["id"],
            childColumns = ["accountId"],
            onDelete = ForeignKey.CASCADE,
        ),
    ],
)
data class CoreAddressEntity(
    /** 32-byte owning wallet id: the wallet of [accountId]. */
    val walletId: ByteArray,
    /** Base58check-encoded address. */
    val address: String,
    /** 33-byte compressed secp256k1 pubkey, or empty when unavailable. */
    val publicKey: ByteArray = ByteArray(0),
    /**
     * `AddressPoolTypeTagFFI`: 0 External, 1 Internal, 2 Absent,
     * 3 AbsentHardened. Swift `UInt8` → [Int].
     */
    val poolTypeTag: Int,
    /** Derivation index within this pool. Swift `UInt32` → [Int]. */
    val addressIndex: Int,
    /** BIP32 derivation path, e.g. `m/44'/1'/0'/0/3`. */
    val derivationPath: String,
    val isUsed: Boolean = false,
    /** Swift `UInt32` → [Int]. Zero until seen on-chain. */
    val firstSeenHeight: Int = 0,
    /** Swift `UInt32` → [Int]. */
    val lastSeenHeight: Int = 0,
    /**
     * Unused: key-wallet keeps no per-address balance and the persistence
     * callbacks neither write nor read it. Kept so the schema needs no migration.
     */
    val balance: Long = 0,
    val createdAt: Date = Date(),
    val lastUpdated: Date = Date(),
    /** Parent account rowid (Swift `account` relationship, optional). */
    val accountId: Long? = null,
)
