package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import java.util.Date

/**
 * Port of `PersistentTransactionAccounting.swift`: one transaction's Core
 * accounting for ONE wallet, exactly as `rs-platform-wallet` emitted it
 * (`TransactionAccountingFFI`, through `onPersistTransactionAccounting`).
 *
 * A transaction shared by several local wallets has one row per wallet, so
 * each wallet shows its own side of it. A missing row means "not yet
 * accounted, will be filled", never "accounted as zero": a payload-only
 * provider transaction, a stored row the load-time backfill has not reached,
 * or one whose wallet-signed input Rust cannot resolve yet. Rust writes the
 * row once it can and never writes a guessed one. Pure storage: nothing on
 * the Kotlin side derives, corrects or vetoes these values. Read them
 * through [org.dashfoundation.dashsdk.persistence.WalletTransaction].
 *
 * Rows go with their transaction and with their wallet (both CASCADE).
 */
@Entity(
    tableName = "transaction_accounting",
    primaryKeys = ["walletId", "txid"],
    indices = [Index(value = ["txid"])],
    foreignKeys = [
        ForeignKey(
            entity = WalletEntity::class,
            parentColumns = ["walletId"],
            childColumns = ["walletId"],
            onDelete = ForeignKey.CASCADE,
        ),
        ForeignKey(
            entity = TransactionEntity::class,
            parentColumns = ["txid"],
            childColumns = ["txid"],
            onDelete = ForeignKey.CASCADE,
        ),
    ],
)
data class TransactionAccountingEntity(
    /** The wallet this accounting belongs to (32 bytes). */
    val walletId: ByteArray,
    /** Raw wire-order txid, as [TransactionEntity.txid]. */
    val txid: ByteArray,
    /** Net Core amount in duffs for this wallet (positive = received). */
    val netAmount: Long,
    /** 0=incoming, 1=outgoing, 2=internal, 3=coinJoin. Swift `UInt32` → [Int]. */
    val direction: Int,
    /** Fee in duffs, unsigned; null unless this wallet funded every input. */
    val fee: Long?,
    val lastUpdated: Date = Date(),
)
