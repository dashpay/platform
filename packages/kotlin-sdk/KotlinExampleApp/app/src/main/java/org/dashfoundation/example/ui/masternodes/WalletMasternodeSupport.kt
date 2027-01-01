package org.dashfoundation.example.ui.masternodes

import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalSigningKey
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.dashsdk.wallet.identityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.masternodeProTxHashes
import org.dashfoundation.dashsdk.wallet.masternodeWithdraw
import org.dashfoundation.dashsdk.wallet.masternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.masternodes
import org.dashfoundation.dashsdk.wallet.withdrawalPayout
import org.dashfoundation.example.util.PLATFORM_REFUSAL_NOTE
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * The SDK calls the screens of a wallet's own masternodes make, behind an
 * interface so the view models are tested on the JVM without the native
 * library. Each function is one SDK call; nothing is decided here.
 */
internal interface WalletMasternodeCalls {
    suspend fun masternodes(walletId: ByteArray): List<PlatformMasternode>

    /**
     * Which of the masternode's withdrawal keys the wallet holds: local, no
     * network. [ownerKeyIndexHint] is the stored index of its owner key, which
     * Rust verifies; without it a restored wallet misses one past the scan.
     */
    suspend fun withdrawalKeys(
        walletId: ByteArray,
        proTxHash: ByteArray,
        ownerKeyIndexHint: Long?,
    ): MasternodeWithdrawalKeys

    /** The index the wallet stored for [address], or null when it stored none. */
    suspend fun storedAddressIndex(walletId: ByteArray, address: String): Long?

    /** The masternodes on the local list that vote with [votingKeyId], in wire order. */
    suspend fun proTxHashes(votingKeyId: ByteArray): List<ByteArray>

    suspend fun withdrawalAmounts(balance: Long): IdentityWithdrawalAmounts

    suspend fun withdrawalPayout(amount: Long): WithdrawalPayout

    /** Withdraw with a key of the wallet; answers the balance that remains. */
    suspend fun withdraw(
        walletId: ByteArray,
        proTxHash: ByteArray,
        amountCredits: Long,
        signingKey: MasternodeWithdrawalSigningKey,
        destinationAddress: String?,
        ownerKeyIndexHint: Long?,
    ): Long
}

/** [WalletMasternodeCalls] over a live [PlatformWalletManager] and the addresses it stored in [database]. */
internal class ManagerWalletMasternodeCalls(
    private val manager: PlatformWalletManager,
    private val database: DashDatabase,
) : WalletMasternodeCalls {
    override suspend fun masternodes(walletId: ByteArray): List<PlatformMasternode> = manager.masternodes(walletId)

    override suspend fun withdrawalKeys(
        walletId: ByteArray,
        proTxHash: ByteArray,
        ownerKeyIndexHint: Long?,
    ): MasternodeWithdrawalKeys = manager.masternodeWithdrawalKeys(walletId, proTxHash, ownerKeyIndexHint)

    override suspend fun storedAddressIndex(walletId: ByteArray, address: String): Long? =
        database.coreAddressDao().getByAddress(walletId, address)?.addressIndex?.toLong()

    override suspend fun proTxHashes(votingKeyId: ByteArray): List<ByteArray> =
        manager.masternodeProTxHashes(votingKeyId)

    override suspend fun withdrawalAmounts(balance: Long): IdentityWithdrawalAmounts =
        manager.identityWithdrawalAmounts(balance)

    override suspend fun withdrawalPayout(amount: Long): WithdrawalPayout = manager.withdrawalPayout(amount)

    override suspend fun withdraw(
        walletId: ByteArray,
        proTxHash: ByteArray,
        amountCredits: Long,
        signingKey: MasternodeWithdrawalSigningKey,
        destinationAddress: String?,
        ownerKeyIndexHint: Long?,
    ): Long = manager.masternodeWithdraw(
        walletId, proTxHash, amountCredits, signingKey, destinationAddress, ownerKeyIndexHint,
    )
}

/** One masternode of one loaded wallet. */
internal data class WalletMasternode(val walletIdHex: String, val masternode: PlatformMasternode) {
    /** "Evonode 1": its type and its number among the wallet's of that type. */
    val title: String
        get() = "${MasternodeDisplay.typeName(masternode.isEvonode)} ${masternode.typeIndex}"
}

/**
 * The masternodes of [walletIdHexes], wallet by wallet in registration order,
 * as [read] answers each. A failed read of one wallet fails the whole: a
 * wallet left out would read as one without masternodes.
 */
internal suspend fun readWalletMasternodes(
    walletIdHexes: List<String>,
    read: suspend (walletId: ByteArray) -> List<PlatformMasternode>,
): List<WalletMasternode> = walletIdHexes.flatMap { walletIdHex ->
    read(walletIdHex.hexToBytes())
        .sortedBy { it.orderIndex }
        .map { WalletMasternode(walletIdHex, it) }
}

/** The status discriminant of a masternode that is no longer on the list. */
private const val RETIRED = 2

/** [rows] without the retired ones, unless [showRetired] (← `visibleMasternodes`, IdentitiesContentView.swift). */
internal fun visibleMasternodes(rows: List<WalletMasternode>, showRetired: Boolean): List<WalletMasternode> =
    if (showRetired) rows else rows.filter { it.masternode.status != RETIRED }

/**
 * The masternodes that can be picked to vote with a wallet's own key: those
 * with a voting key on record. Whether that key is the wallet's is Rust's to
 * decide when the vote is cast (← `loadMasternodes`, WalletMasternodeVoteSheet.swift).
 */
internal fun votingMasternodes(rows: List<WalletMasternode>): List<WalletMasternode> =
    rows.filter { it.masternode.votingKeyHash != null }

/** The masternode picked before, while it is still [offered], else the first one. */
internal fun keptPick(picked: WalletMasternode?, offered: List<WalletMasternode>): WalletMasternode? =
    offered.firstOrNull {
        it.walletIdHex == picked?.walletIdHex && it.masternode.proTxHash.contentEquals(picked.masternode.proTxHash)
    } ?: offered.firstOrNull()

/** [row] as the vote's picker names it, with its wallet when several wallets are offered. */
internal fun votingMasternodeLabel(row: WalletMasternode, severalWallets: Boolean): String {
    val wallet = if (severalWallets) ", wallet ${row.walletIdHex.take(8)}" else ""
    return "${row.title} (${row.masternode.proTxHashHex.take(8)}…$wallet)"
}

/** Who holds the withdrawal keys, in the words of `MasternodeDetailView.swift`. */
internal fun withdrawalKeysNote(keys: MasternodeWithdrawalKeys): String = when {
    keys.canChooseDestination -> "Payout address key in this wallet: withdraw to any address."
    keys.ownerKeyInWallet -> "Owner key in this wallet: withdrawals pay the registered payout address."
    else -> "Neither the owner key nor the payout address key is in this wallet."
}

/** The key a claim signs with, in words. */
internal fun claimSigningKeyLabel(keys: MasternodeWithdrawalKeys): String = when (keys.preferredSigningKey) {
    MasternodeWithdrawalSigningKey.TRANSFER -> "Payout address key (TRANSFER)"
    MasternodeWithdrawalSigningKey.OWNER -> "Owner key #${keys.ownerKeyIndex}"
    null -> "Not in this wallet"
}

/** A failed claim in words: one that may have gone through says what to check before another. */
internal fun claimFailureText(failure: PaymentFailure): String = if (failure.holdsSlot) {
    val note = if (failure.platformRefusal) PLATFORM_REFUSAL_NOTE else MasternodeCredits.UNCONFIRMED_NOTE
    "$note\n\n${failure.detail}"
} else {
    failure.message
}

/** The collateral outpoint as explorers print it, or null without one. */
internal fun collateralText(masternode: PlatformMasternode): String? =
    masternode.collateralTxid?.let { "${it.reversedArray().toHex()}:${masternode.collateralVout}" }
