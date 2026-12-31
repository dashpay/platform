package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.voting.isVotingOnlyIdentity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.RecipientPicker
import org.dashfoundation.example.ui.components.RecipientSelectionSaver
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * Transfer credits from one identity to another — port of
 * `TransferCreditsView.swift`. Wraps
 * `platform_wallet_transfer_credits_with_signer` via
 * [org.dashfoundation.dashsdk.credits.IdentityCredits.transfer]; the
 * sender's balance refreshes through the persistence changeset (no balance
 * returned). A `submitGeneration` guard ignores stale completions if the
 * screen is re-entered mid-broadcast (← Swift `submitGeneration`).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TransferCreditsScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)

    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(identity?.walletId)

    var recipient by rememberSaveable(stateSaver = RecipientSelectionSaver) { mutableStateOf(null) }
    var amountText by rememberSaveable { mutableStateOf("") }
    var isSubmitting by remember { mutableStateOf(false) }
    var submitGeneration by remember { mutableStateOf(0) }
    var error by remember { mutableStateOf<String?>(null) }
    // Whom the last transfer went to, as shown when it was submitted.
    var submittedTo by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    val amount = amountText.toLongOrNull()
    val balance = identity?.balance ?: 0L
    val canSubmit = wallet != null && recipient != null && amount != null && amount > 0 && amount <= balance

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Transfer Credits") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !isSubmitting) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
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
                .imePadding()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "From") {
                LabeledContent("Identity", identity?.mainDpnsName ?: identityIdHex.take(16) + "…")
                LabeledContent("Balance", "$balance credits")
            }

            FormSection(title = "Recipient") {
                identity?.let {
                    RecipientPicker(
                        selection = recipient,
                        onSelectionChange = { picked -> recipient = picked },
                        networkRaw = it.networkRaw,
                        excludeIdentityIdHex = idBytes.toHex(),
                    )
                }
            }

            FormSection(title = "Amount") {
                OutlinedTextField(
                    value = amountText,
                    onValueChange = { amountText = it.filter(Char::isDigit) },
                    label = { Text("Amount (credits)") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth().testTag("transferCredits.amount"),
                )
            }

            submittedTo?.let {
                Text(
                    "Transfer to $it submitted.",
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.testTag("transferCredits.done"),
                )
            }

            SubmitButton(
                text = "Transfer Credits",
                isLoading = isSubmitting,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag("transferCredits.submit"),
            ) {
                val mgr = manager ?: return@SubmitButton
                val w = wallet ?: return@SubmitButton
                val amt = amount ?: return@SubmitButton
                val to = recipient ?: return@SubmitButton
                val toId = to.identityIdHex.hexToBytes()
                isSubmitting = true
                submittedTo = null
                val generation = ++submitGeneration
                scope.launch {
                    try {
                        // A recipient this device knows as a masternode's voter identity holds
                        // only a voting key, so credits sent to it could not be spent (Swift
                        // `TransitionDetailView`, after #6145).
                        votingOnlyRecipientRefusal(
                            container.database.identityDao().getByIdentityId(toId),
                            networkRaw = identity?.networkRaw ?: return@launch,
                            what = "credits",
                        )?.let { throw IllegalArgumentException(it) }
                        mgr.identityCredits.transfer(
                            walletHandle = w.handle,
                            fromIdentityId = idBytes,
                            toIdentityId = toId,
                            amount = amt,
                            signerHandle = mgr.signerHandle,
                        )
                        if (generation == submitGeneration) submittedTo = to.label
                    } catch (e: Exception) {
                        if (generation == submitGeneration) error = e.message ?: "Transfer failed"
                    } finally {
                        if (generation == submitGeneration) isSubmitting = false
                    }
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/**
 * Why [what] (credits, tokens) cannot go to [recipient], the stored row of the recipient id,
 * picked or pasted: a masternode's voter identity holds only a voting key, so what is sent to it
 * could not be spent. Only a row on [networkRaw], the sender's network, counts. Null for any
 * other recipient, stored or not. The caller reads the row at submit; a failed read throws, so
 * it is never taken for an unknown recipient (Swift, after #6145).
 */
internal fun votingOnlyRecipientRefusal(recipient: IdentityEntity?, networkRaw: Int, what: String): String? =
    if (recipient?.takeIf { it.networkRaw == networkRaw }?.isVotingOnlyIdentity == true) {
        "The recipient is a masternode's voter identity, which holds only a voting key, so " +
            "$what sent to it could not be spent."
    } else {
        null
    }
