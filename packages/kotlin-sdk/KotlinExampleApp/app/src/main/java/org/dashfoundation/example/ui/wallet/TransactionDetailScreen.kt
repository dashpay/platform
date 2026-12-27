package org.dashfoundation.example.ui.wallet

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.util.formatDate
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.toDisplayHashHex
import java.util.Date

/**
 * One transaction as the wallet [walletIdHex] sees it: port of
 * `TransactionDetailView.swift`: type/amount header, status/date/height/fee
 * rows, and tap-to-copy transaction id + block hash. The type and amount read
 * "unavailable" until Rust has accounted for it in this wallet; the fee row
 * shows only for a wallet that knows the fee.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalStdlibApi::class)
@Composable
fun TransactionDetailScreen(
    walletIdHex: String,
    /** The txid in wire order, the key of the stored row; the screen shows it in display order. */
    txidHex: String,
    navController: NavHostController,
    /**
     * Locked duffs for asset-lock txs, passed from the list row (← the iOS
     * view's `assetLockAmountDuffs`), which the header shows instead of the
     * wallet's Core debit. `null` for other tx types or when the tracking
     * row is gone.
     */
    assetLockAmountDuffs: Long? = null,
) {
    val container = LocalAppContainer.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }

    val transaction by remember(walletIdHex, txidHex) {
        container.database.transactionDao()
            .observeWalletTransaction(walletIdHex.hexToByteArray(), txidHex.hexToByteArray())
    }.collectAsStateWithLifecycle(initialValue = null)

    fun copy(text: String) {
        val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        clipboard.setPrimaryClip(ClipData.newPlainText("Transaction", text))
        scope.launch { snackbar.showSnackbar("Copied to clipboard") }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Transaction Details") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
        snackbarHost = { SnackbarHost(snackbar) },
    ) { padding ->
        val tx = transaction
        if (tx == null) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) { CircularProgressIndicator() }
            return@Scaffold
        }

        val record = tx.record
        val displayTxid = record.txid.toDisplayHashHex()
        val confirmed = record.context >= 2

        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            // Header (← the icon + type + amount stack).
            Column(
                modifier = Modifier.fillMaxWidth(),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    typeDescription(tx),
                    style = MaterialTheme.typography.titleMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    displayAmount(tx, assetLockAmountDuffs),
                    style = MaterialTheme.typography.headlineSmall,
                    color = transactionColor(tx),
                )
            }

            FormSection(title = "Details") {
                LabeledContent("Status", if (confirmed) "Confirmed" else "Pending")
                LabeledContent(
                    "Date",
                    if (record.firstSeen > 0) formatDate(Date(record.firstSeen * 1000)) else "—",
                )
                if (record.blockHeight != 0) {
                    LabeledContent("Block Height", record.blockHeight.toString())
                }
                // Known only to a wallet that funded every input.
                tx.fee?.let { fee -> LabeledContent("Network Fee", formatDuffs(fee)) }
                LabeledContent("Type", record.transactionType)
            }

            FormSection(title = "Transaction ID") {
                Text(
                    displayTxid,
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { copy(displayTxid) }
                        .padding(vertical = 8.dp),
                )
            }

            record.blockHash?.takeIf { it.isNotEmpty() }?.let { hash ->
                val hashHex = hash.toDisplayHashHex()
                FormSection(title = "Block Hash") {
                    Text(
                        hashHex,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { copy(hashHex) }
                            .padding(vertical = 8.dp),
                    )
                }
            }
        }
    }
}
