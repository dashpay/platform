package org.dashfoundation.example.ui.masternodes

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import org.dashfoundation.dashsdk.wallet.masternodes
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.WalletMasternodeDetail
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.toHex

/**
 * The masternodes the loaded wallets own, as Rust aggregates them from each
 * wallet's provider transactions: port of the Masternodes segment of
 * `IdentitiesContentView.swift`. iOS keeps the rows in its database; here
 * they are read from the wallet each time the screen appears, so a
 * masternode can be missing until Core sync has read its registration.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WalletMasternodesScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallets by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap())
    }.collectAsStateWithLifecycle()
    val walletIdHexes = wallets.keys.sorted()

    var reads by remember { mutableIntStateOf(0) }
    var rows by remember(manager) { mutableStateOf<List<WalletMasternode>?>(null) }
    var error by remember(manager) { mutableStateOf<String?>(null) }
    var showRetired by rememberSaveable { mutableStateOf(false) }

    LaunchedEffect(manager, walletIdHexes, reads) {
        val current = manager ?: return@LaunchedEffect
        try {
            rows = readWalletMasternodes(walletIdHexes) { current.masternodes(it) }
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = describeError(e)
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Masternodes") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                actions = {
                    IconButton(onClick = { reads++ }, modifier = Modifier.testTag("masternodes.refresh")) {
                        Icon(Icons.Default.Refresh, contentDescription = "Refresh")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Masternodes") {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Show retired", modifier = Modifier.weight(1f))
                    Switch(
                        checked = showRetired,
                        onCheckedChange = { showRetired = it },
                        modifier = Modifier.testTag("masternodes.showRetiredToggle"),
                    )
                }
                error?.let { ErrorText(it, "masternodes.error") }
                val all = rows
                if (all == null) {
                    if (error == null) CircularProgressIndicator()
                } else {
                    val visible = visibleMasternodes(all, showRetired)
                    visible.forEachIndexed { index, row ->
                        if (index > 0) HorizontalDivider()
                        MasternodeRow(row) {
                            navController.navigate(
                                WalletMasternodeDetail(row.walletIdHex, row.masternode.proTxHash.toHex()),
                            )
                        }
                    }
                    val hidden = all.size - visible.size
                    when {
                        all.isEmpty() -> Note(
                            "No masternode is registered in the history of a wallet on this device.",
                            Modifier.testTag("masternodes.empty"),
                        )
                        hidden > 0 -> Note("$hidden retired hidden", Modifier.testTag("masternodes.retiredHidden"))
                    }
                }
                Note("Read from the wallets' provider transactions: complete once Core sync has finished.")
            }
        }
    }
}

@Composable
private fun MasternodeRow(row: WalletMasternode, onClick: () -> Unit) {
    val short = MasternodeDisplay.proTxHashShort(row.masternode.proTxHash)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(vertical = 8.dp)
            .testTag("masternodes.row.$short"),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(row.title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
        Note(row.masternode.serviceAddress ?: "No service address")
        Row(Modifier.fillMaxWidth()) {
            Text(
                short,
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f),
            )
            Note(MasternodeDisplay.statusName(row.masternode.status))
        }
    }
}
