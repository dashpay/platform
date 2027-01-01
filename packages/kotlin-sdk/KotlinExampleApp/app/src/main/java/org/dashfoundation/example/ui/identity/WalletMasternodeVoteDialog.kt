package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.masternodes
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.masternodes.ErrorText
import org.dashfoundation.example.ui.masternodes.Note
import org.dashfoundation.example.ui.masternodes.WalletMasternode
import org.dashfoundation.example.ui.masternodes.describeError
import org.dashfoundation.example.ui.masternodes.keptPick
import org.dashfoundation.example.ui.masternodes.readWalletMasternodes
import org.dashfoundation.example.ui.masternodes.votingMasternodeLabel
import org.dashfoundation.example.ui.masternodes.votingMasternodes

/**
 * Cast a contested name's vote as one of the wallets' own masternodes, signed
 * inside the wallet with its HD voting key: port of
 * `WalletMasternodeVoteSheet.swift`. No voting private key is loaded, typed
 * or shown: the dialog names the masternode and the choice, and Rust finds
 * and derives the key. iOS offers the masternodes of the viewing identity's
 * wallet; here every loaded wallet's are offered, since a contest is also
 * opened without an identity.
 *
 * The dialog stays while the vote is broadcast.
 */
@Composable
internal fun WalletMasternodeVoteDialog(
    contestName: String,
    options: List<VoteSelection>,
    optionLabel: (VoteSelection) -> String,
    manager: PlatformWalletManager?,
    isCasting: Boolean,
    onDismiss: () -> Unit,
    onSubmit: (VoteSelection, WalletMasternode) -> Unit,
) {
    var selection by remember { mutableStateOf<VoteSelection>(VoteSelection.Abstain) }
    var masternodes by remember(manager) { mutableStateOf<List<WalletMasternode>?>(null) }
    var error by remember(manager) { mutableStateOf<String?>(null) }
    var picked by remember(manager) { mutableStateOf<WalletMasternode?>(null) }

    // Read again as wallets load: the manager is there before its wallets are.
    val wallets by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap())
    }.collectAsStateWithLifecycle()
    val walletIdHexes = wallets.keys.sorted()

    LaunchedEffect(manager, walletIdHexes) {
        try {
            val read = manager?.let { current -> readWalletMasternodes(walletIdHexes) { current.masternodes(it) } }
            val offered = votingMasternodes(read.orEmpty())
            masternodes = offered
            picked = keptPick(picked, offered)
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = describeError(e)
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(dismissOnBackPress = !isCasting, dismissOnClickOutside = !isCasting),
        title = { Text("Vote with Wallet Masternode · $contestName.dash") },
        text = {
            Column(
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.verticalScroll(rememberScrollState()),
            ) {
                AccessiblePicker(
                    label = "Vote",
                    options = options,
                    selected = selection,
                    optionLabel = optionLabel,
                    testTag = "walletMasternodeVote.choice",
                    enabled = !isCasting,
                    onSelected = { selection = it },
                )
                val offered = masternodes
                val shown = picked
                when {
                    error != null -> ErrorText(error.orEmpty(), "walletMasternodeVote.error")
                    offered == null -> Note("Reading the wallets' masternodes…")
                    shown == null -> Note(
                        "No wallet on this device has a masternode with a registered voting key.",
                        Modifier.testTag("walletMasternodeVote.noMasternode"),
                    )
                    else -> {
                        val severalWallets = offered.distinctBy { it.walletIdHex }.size > 1
                        AccessiblePicker(
                            label = "Masternode",
                            options = offered,
                            selected = shown,
                            optionLabel = { votingMasternodeLabel(it, severalWallets) },
                            testTag = "walletMasternodeVote.masternode",
                            enabled = !isCasting,
                            onSelected = { picked = it },
                        )
                    }
                }
                Text(
                    "The wallet signs with the voting key the masternode registered, if that key is " +
                        "one of its own. The key is derived inside the wallet and is not shown or " +
                        "stored here.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        },
        confirmButton = {
            TextButton(
                // Not while a failed read hides which masternode is picked.
                enabled = !isCasting && error == null && picked != null,
                onClick = { picked?.let { onSubmit(selection, it) } },
                modifier = Modifier.testTag("walletMasternodeVote.submit"),
            ) { Text(if (isCasting) "Broadcasting…" else "Submit Vote") }
        },
        dismissButton = {
            TextButton(
                enabled = !isCasting,
                onClick = onDismiss,
                modifier = Modifier.testTag("walletMasternodeVote.cancel"),
            ) { Text("Cancel") }
        },
    )
}
