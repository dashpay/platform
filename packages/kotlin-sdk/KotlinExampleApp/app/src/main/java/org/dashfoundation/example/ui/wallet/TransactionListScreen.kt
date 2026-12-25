package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.HelpOutline
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.History
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.Shuffle
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.flow.map
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.WalletTransactionDetail
import org.dashfoundation.example.ui.theme.appStatusColors
import org.dashfoundation.example.util.formatRelative
import org.dashfoundation.example.util.toDisplayHashHex
import java.util.Date
import kotlin.math.absoluteValue

/**
 * Per-wallet transaction timeline — port of `TransactionListView.swift`:
 * the wallet's [WalletTransaction] history, mempool rows first then the
 * newest, each with this wallet's own amount and direction. One Rust has not
 * accounted for yet stays listed as "unavailable", never with another
 * wallet's values. Asset-lock rows show the linked `asset_locks.amountDuffs`
 * (the amount turned into Platform credits) rather than the wallet's net
 * Core debit, which also includes the network fee.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalStdlibApi::class)
@Composable
fun TransactionListScreen(
    walletIdHex: String,
    navController: NavHostController,
) {
    val container = LocalAppContainer.current
    val walletId = remember(walletIdHex) { walletIdHex.hexToByteArray() }

    val transactions by remember(walletIdHex) {
        container.database.transactionDao().observeWalletTransactions(walletId)
    }.collectAsStateWithLifecycle(initialValue = emptyList())

    // Display-order txid hex → total locked duffs, from this wallet's
    // asset-lock rows (← TransactionListView.assetLockAmountByTxid).
    // `outPointHex` is `"<display txid>:<vout>"`; one funding tx can carry
    // multiple credit outputs (DIP-0027 allows up to 255), so sum across
    // vouts to show the total DASH burned by that tx.
    val assetLockAmounts by remember(walletIdHex) {
        container.database.assetLockDao().observeByWallet(walletId).map { locks ->
            locks.groupBy { it.outPointHex.substringBefore(':') }
                .mapValues { (_, rows) -> rows.sumOf { it.amountDuffs } }
        }
    }.collectAsStateWithLifecycle(initialValue = emptyMap())

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Transactions") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        if (transactions.isEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(
                    modifier = Modifier
                        .size(72.dp)
                        .clip(CircleShape)
                        .background(MaterialTheme.colorScheme.primaryContainer),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Filled.History,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onPrimaryContainer,
                        modifier = Modifier.size(36.dp),
                    )
                }
                Text("No transactions found.", style = MaterialTheme.typography.titleLarge)
                Text(
                    "Transactions will appear here once you send or receive Dash.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        } else {
            LazyColumn(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding),
                contentPadding = PaddingValues(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                items(transactions, key = { it.record.txid.toHexString() }) { tx ->
                    val txidHex = tx.record.txid.toHexString()
                    // asset_locks keys by *display-order* txid; the entity
                    // stores wire order, so flip before the lookup.
                    val lockedDuffs = assetLockAmounts[tx.record.txid.toDisplayHashHex()]
                    Card(
                        onClick = {
                            navController.navigate(
                                WalletTransactionDetail(
                                    walletIdHex = walletIdHex,
                                    txidHex = txidHex,
                                    assetLockAmountDuffs = lockedDuffs
                                        ?: WalletTransactionDetail.AMOUNT_ABSENT,
                                ),
                            )
                        },
                        modifier = Modifier.testTag("transactions.row.$txidHex"),
                        shape = MaterialTheme.shapes.large,
                        colors = CardDefaults.cardColors(
                            containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
                        ),
                        elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                    ) {
                        TransactionRow(tx, assetLockAmountDuffs = lockedDuffs)
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalStdlibApi::class)
@Composable
private fun TransactionRow(tx: WalletTransaction, assetLockAmountDuffs: Long? = null) {
    val confirmed = tx.record.context >= 2
    val amountColor = transactionColor(tx)
    val statusColor = if (confirmed) appStatusColors.success else appStatusColors.warning
    // Asset-lock / asset-unlock override the direction arrows (← typeIcon):
    // the `direction` classifier sees the credit output as self-owned, but
    // the intent is L1↔L2 credit conversion, not a send to myself.
    val icon = when {
        tx.record.isAssetLock -> Icons.Filled.Lock
        tx.record.isAssetUnlock -> Icons.Filled.LockOpen
        else -> directionIcon(tx.direction)
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(
            modifier = Modifier
                .size(40.dp)
                .clip(CircleShape)
                .background(MaterialTheme.colorScheme.primaryContainer),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                icon,
                contentDescription = directionName(tx.direction),
                tint = MaterialTheme.colorScheme.onPrimaryContainer,
                modifier = Modifier.size(20.dp),
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                displayAmount(tx, assetLockAmountDuffs),
                style = MaterialTheme.typography.titleMedium,
                color = amountColor,
            )
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                transactionTypeLabel(tx.record)?.let { label ->
                    Text(
                        label,
                        style = MaterialTheme.typography.labelSmall,
                        color = amountColor,
                        modifier = Modifier
                            .clip(MaterialTheme.shapes.small)
                            .background(amountColor.copy(alpha = 0.12f))
                            .padding(horizontal = 6.dp, vertical = 1.dp),
                    )
                }
                Text(
                    if (confirmed) "Confirmed" else "Pending",
                    style = MaterialTheme.typography.labelMedium,
                    color = statusColor,
                )
                if (tx.record.firstSeen > 0) {
                    Text(
                        "·",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        formatRelative(Date(tx.record.firstSeen * 1000)),
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

/**
 * This wallet's signed net amount, or that it is not known yet: never a zero
 * in its place (← `WalletTransaction.formattedAmount`).
 */
internal fun formattedNetAmount(tx: WalletTransaction): String {
    val duffs = tx.netAmount ?: return "Amount unavailable"
    // Unsigned magnitude, so Long.MIN_VALUE needs no special case.
    val magnitude = duffs.absoluteValue.toULong()
    val fraction = (magnitude % DUFFS_PER_DASH).toString().padStart(8, '0')
    return "${if (duffs >= 0) "+" else "-"}${magnitude / DUFFS_PER_DASH}.$fraction DASH"
}

private const val DUFFS_PER_DASH = 100_000_000uL

/** This wallet's side of a transaction (← `WalletTransaction.directionName`). */
internal fun directionName(direction: Int?): String = when (direction) {
    null -> "Direction unavailable"
    WalletTransaction.DIRECTION_INCOMING -> "Incoming"
    WalletTransaction.DIRECTION_OUTGOING -> "Outgoing"
    WalletTransaction.DIRECTION_INTERNAL -> "Internal"
    WalletTransaction.DIRECTION_COIN_JOIN -> "CoinJoin"
    else -> "Unknown"
}

/** ← `TransactionDirectionStyle.icon`; null reads as unknown. */
private fun directionIcon(direction: Int?): ImageVector = when (direction) {
    WalletTransaction.DIRECTION_INCOMING -> Icons.Filled.ArrowDownward
    WalletTransaction.DIRECTION_OUTGOING -> Icons.Filled.ArrowUpward
    WalletTransaction.DIRECTION_INTERNAL -> Icons.Filled.SwapHoriz
    WalletTransaction.DIRECTION_COIN_JOIN -> Icons.Filled.Shuffle
    else -> Icons.AutoMirrored.Filled.HelpOutline
}

// `TransactionTypeKind` discriminants (mirror of the Swift enum pinned to
// `transaction_type_to_u8` in rs-platform-wallet-ffi). Only the kinds the UI
// branches on; 0xFF is the "not yet populated" sentinel and matches none of
// them, so no branch fires falsely on pre-feature rows.
private const val KIND_ASSET_LOCK = 6
private const val KIND_ASSET_UNLOCK = 7

/** L1 burn minting L2 credits (← `PersistentTransaction.isAssetLock`). */
internal val TransactionEntity.isAssetLock: Boolean
    get() = transactionTypeKind == KIND_ASSET_LOCK

/** Withdrawal back to L1 (← `PersistentTransaction.isAssetUnlock`). */
internal val TransactionEntity.isAssetUnlock: Boolean
    get() = transactionTypeKind == KIND_ASSET_UNLOCK

/**
 * Masternode special transactions, null for every other kind
 * (← `PersistentTransaction.providerSpecialName`). One can match a wallet
 * only through a key in its payload and move none of its coins.
 */
internal val TransactionEntity.providerSpecialName: String?
    get() = when (transactionTypeKind) {
        2 -> "Provider Registration"
        3 -> "Provider Update Registrar"
        4 -> "Provider Update Service"
        5 -> "Provider Update Revocation"
        else -> null
    }

/**
 * Chip label for special tx types, `null` for plain sends/receives. The
 * asset-lock/unlock names come from the typed kind; anything else
 * non-Standard falls back to the human-readable `transactionType`.
 */
internal fun transactionTypeLabel(tx: TransactionEntity): String? = when {
    tx.isAssetLock -> "Asset Lock"
    tx.isAssetUnlock -> "Asset Unlock"
    tx.transactionType.isEmpty() || tx.transactionType == "Standard" -> null
    else -> tx.transactionType
}

/**
 * Amount label (← `TransactionRowView.displayAmount`): asset locks show
 * the linked `asset_locks.amountDuffs`, the DASH turned into Platform
 * credits, because the wallet's own net amount for one is its Core debit,
 * which also includes the network fee. When the row is a known asset lock but its tracking row is gone
 * (e.g. a restored wallet, which gets none for a lock already used), the amount
 * comes from the wallet's accounting ([accountedLockAmount]), and without that
 * it says so instead of showing the debit as the amount. A masternode
 * transaction that moved none of the wallet's coins shows its name, not a zero.
 */
internal fun displayAmount(tx: WalletTransaction, assetLockAmountDuffs: Long?): String = when {
    tx.record.isAssetLock ->
        (assetLockAmountDuffs ?: accountedLockAmount(tx))
            ?.let { "-%.8f DASH".format(it.toDouble() / 100_000_000.0) }
            ?: "Asset Lock (amount unavailable)"
    tx.netAmount == 0L -> tx.record.providerSpecialName ?: formattedNetAmount(tx)
    else -> formattedNetAmount(tx)
}

/**
 * The duffs an asset lock turned into credits, from Rust's accounting for this wallet: its
 * debit without the fee. Exact only where Rust says that nothing left the wallet
 * ([WalletTransaction.DIRECTION_INTERNAL]) and that it paid the whole fee; null otherwise.
 */
private fun accountedLockAmount(tx: WalletTransaction): Long? {
    val net = tx.netAmount ?: return null
    val fee = tx.fee ?: return null
    if (tx.direction != WalletTransaction.DIRECTION_INTERNAL) return null
    return (-net - fee).takeIf { it > 0 }
}

/** ← `typeColor`; a side Rust has not worked out yet is grey. */
internal fun transactionColor(tx: WalletTransaction): Color = when {
    // Purple = credit conversion, a third axis off the send/receive
    // red/green so funding rows stand out while scanning (← iOS .purple).
    tx.record.isAssetLock || tx.record.isAssetUnlock -> Color(0xFF6A1B9A)
    tx.direction == WalletTransaction.DIRECTION_INCOMING -> Color(0xFF2E7D32)
    tx.direction == WalletTransaction.DIRECTION_OUTGOING ||
        tx.direction == WalletTransaction.DIRECTION_INTERNAL -> Color(0xFFC62828)
    tx.direction == WalletTransaction.DIRECTION_COIN_JOIN -> Color(0xFF1565C0)
    else -> Color.Gray
}

/** The detail header (← `TransactionDetailView.typeDescription`). */
internal fun typeDescription(tx: WalletTransaction): String = when {
    tx.record.isAssetLock -> "Asset Lock"
    tx.record.isAssetUnlock -> "Asset Unlock"
    else -> tx.record.providerSpecialName ?: when (tx.direction) {
        null -> directionName(null)
        WalletTransaction.DIRECTION_INCOMING -> "Received"
        WalletTransaction.DIRECTION_OUTGOING -> "Sent"
        WalletTransaction.DIRECTION_COIN_JOIN -> "CoinJoin"
        else -> "Self-Transfer"
    }
}
