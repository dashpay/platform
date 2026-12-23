package org.dashfoundation.dashsdk.persistence

import androidx.room.ColumnInfo
import androidx.room.Embedded
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity

/**
 * One stored Core transaction as ONE wallet sees it: port of
 * `WalletTransaction.swift`. Read it with
 * [org.dashfoundation.dashsdk.persistence.dao.TransactionDao.observeWalletTransactions]
 * and its siblings, which take the wallet id.
 *
 * [record] is shared by every wallet of the store. The amount, direction and
 * fee are this wallet's own, as Rust emitted them
 * ([org.dashfoundation.dashsdk.persistence.entities.TransactionAccountingEntity]).
 * They are null while Rust has not written this wallet's row yet: show that
 * as unavailable. A known zero amount is `0`.
 *
 * It has no `equals` by key on purpose: two reads never compare equal, so a
 * screen that collects them always draws the newer one.
 */
class WalletTransaction(
    @Embedded val record: TransactionEntity,
    /** This wallet's signed net change in duffs (positive = received). */
    @ColumnInfo(name = "walletNetAmount") val netAmount: Long?,
    /** This wallet's `DIRECTION_*` code. */
    @ColumnInfo(name = "walletDirection") val direction: Int?,
    /**
     * The fee in duffs, unsigned. Known only to a wallet that funded every
     * input, so null for a payment received or one another wallet co-funded.
     */
    @ColumnInfo(name = "walletFee") val fee: Long?,
) {
    /**
     * The `PLATFORM_WALLET_TRANSACTION_DIRECTION_*` codes of
     * rs-platform-wallet-ffi (`core_wallet_types.rs`), as Swift's
     * `CoreDirectionCode`.
     */
    companion object {
        const val DIRECTION_INCOMING = 0
        const val DIRECTION_OUTGOING = 1
        const val DIRECTION_INTERNAL = 2
        const val DIRECTION_COIN_JOIN = 3
    }
}
